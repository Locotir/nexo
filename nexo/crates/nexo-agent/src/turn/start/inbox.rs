use super::*;

/// The time line before a message the person typed, and when they typed it: `None` for a goal mark, which is not
/// the person's message. A message nexo joined from several carries a time on each part already, so it has the time
/// and no line. The gap is measured from `last_person_at`, which the caller sets only after the message is in.
pub(in crate::turn) fn person_clock_line(st: &State, typed: &str) -> Option<(Option<String>, SystemTime)> {
    if typed.starts_with(GOAL_CONTINUE_MARK) || typed.starts_with(GOAL_SET_MARK) {
        return None;
    }
    let now = SystemTime::now();
    if typed.starts_with(nexo_core::agent::JOINED_MARK) {
        return Some((None, now));
    }
    let gap = st.last_person_at.map(|t| now.duration_since(t).unwrap_or_default());
    Some((Some(nexo_core::agent::person_clock(&nexo_core::clock::local_hms(now), gap)), now))
}

/// Whether `typed` is a line nexo writes by itself (the supervisor's resume, a goal's start or continuation), not the person's words.
pub(in crate::turn) fn marked_by_nexo(typed: &str) -> bool {
    typed.trim() == SUPERVISOR_RESUME_MARK || typed.starts_with(GOAL_SET_MARK) || typed.starts_with(GOAL_CONTINUE_MARK)
}

/// The line about compiled programs for a message of the person's, once per session (see `ask_hint.rs`), and again
/// after a compaction took it out.
pub(in crate::turn) fn ask_line(st: &mut State, person: bool, text: &str) -> Option<String> {
    if !person {
        return None;
    }
    if let Some(again) = st.ask_again.take() {
        return Some(again);
    }
    if st.ask_told {
        return None;
    }
    let line = crate::ask_hint::line(text, &st.cwd, offer_of(st))?;
    st.ask_told = true;
    Some(line)
}

/// The largest reply the next request asks for: `agent.max_tokens`, times the boost after a reply cut
/// while thinking, within what the model and its window allow.
pub(in crate::turn) fn reply_tokens(st: &State) -> u32 {
    st.limits.reply_room(st.config.agent.max_tokens, st.reply_boost)
}

/// Adds a user message to the conversation: ``text``, then the project files nexo included by itself (``included``,
/// counted by the start note that ends ``text``), then the person's own attachments expanded. With ``typed`` (the
/// words the person wrote) ``text`` is what nexo adds to them, and the words come after it and after the files, under
/// `PERSON_MARK` (alone when nothing was added). `added` is what nexo put in the message besides the person's
/// words, in the order of the message; the files are told after it, and the interface hears of all
/// (`AgentEvent::Added`) right after the message.
pub(in crate::turn) fn push_user(
    st: &mut State,
    text: String,
    typed: Option<String>,
    included: Vec<orient::Included>,
    attachments: &[Attachment],
    added: Vec<AddedPart>,
) {
    push_user_checked(st, text, typed, included, attachments, added, None);
}

// The cancellation check immediately before history insertion is the linearization point:
// cancellation observed there rejects the directed item; later cancellation cannot undo acceptance.
pub(in crate::turn) fn push_user_checked(
    st: &mut State,
    text: String,
    typed: Option<String>,
    included: Vec<orient::Included>,
    attachments: &[Attachment],
    mut added: Vec<AddedPart>,
    guard: Option<(&InboxItem, &CancellationToken)>,
) -> bool {
    let mut text = text;
    let mut own = Vec::new();
    for f in included {
        text.push_str("\n\n");
        text.push_str(&f.block);
        added.push(AddedPart::new(AddedKind::File, f.shown, f.block));
        own.push((f.path, f.bytes, f.header));
    }
    let (text, images, mut whole) = expand_attachments(text, attachments, &st.cwd, offer_of(st), &mut added);
    // a file the person attached too is known by their header: theirs is recorded last
    own.append(&mut whole);
    let whole = own;
    // Count the actual input, not the layout marker: that marker may occur literally in what the person typed.
    // Measured as the request will be (`crate::meter`): the window check of the words goes by it.
    let words_tokens = typed.as_ref().filter(|s| !s.is_empty()).map_or(0, |s| {
        let (_, cfg, model) = st.target.get();
        st.meters.with(&cfg, &model, |m| m.message_tokens(&Message::user(s)))
    });
    let text = match typed {
        Some(words) if text.trim().is_empty() => words,
        Some(words) => format!("{}\n\n{}\n{words}", text.trim_matches('\n'), nexo_core::agent::PERSON_MARK),
        None => text,
    };
    let m = if images.is_empty() {
        Message::user(text)
    } else {
        let mut parts = vec![Part::text(text)];
        parts.extend(images);
        Message::new(Role::User, parts)
    };
    // taken whatever happens next: a mark never outlives the message it was set for
    let looped = st.loop_mark.take();
    if !may_incorporate(guard) {
        return false;
    }
    st.turn_words_tokens = st.turn_words_tokens.saturating_add(words_tokens);
    st.history.push(m.clone());
    for (path, bytes, header) in whole {
        st.reads.attached(path, &bytes, header);
    }
    let previous_title = st.session.meta().title.clone();
    let _ = st.session.append_looped(&m, looped);
    if st.session.meta().title != previous_title {
        emit(
            &st.events,
            AgentEvent::SessionChanged {
                session_id: st.session.id().to_string(),
                title: st.session.meta().title.clone(),
            },
        );
    }
    saving(st);
    let index = st.history.len() - 1;
    emit(&st.events, AgentEvent::History { index, message: m });
    if !added.is_empty() {
        emit(&st.events, AgentEvent::Added { index, parts: added });
    }
    true
}

pub(in crate::turn) fn may_incorporate(guard: Option<(&InboxItem, &CancellationToken)>) -> bool {
    if let Some((item, cancel)) = guard {
        if cancel.is_cancelled() {
            if let Some((_, reply)) = &item.directed {
                reply.resolve(nexo_core::agent::DirectedResult::Rejected("turn cancelled"));
            }
            return false;
        }
    }
    true
}

/// Bills the usage of an attempt the turn goes on from without keeping its reply.
pub(in crate::turn) async fn bill_attempt(
    state: &Shared,
    events: &EventTx,
    model: &str,
    usage: Usage,
    call: Usage,
    pricing: Option<Pricing>,
) {
    if !usage.is_empty() {
        super::host::add_usage_captured(
            &mut *state.lock().await,
            events,
            model,
            usage,
            call,
            pricing,
            false,
            UsageKind::Main,
        );
    }
}

/// Messages the person sent while the turn ran join it now, right after the tool
/// results, so the next model call already sees them. Tells whether a message of the person joined.
pub(in crate::turn) async fn take_inbox(state: &Shared, cancel: &CancellationToken) -> bool {
    let mut st = state.lock().await;
    // jobs that ended while the tools ran: the model hears of them now
    st.detach.clear();
    let ended = st.jobs.take_ended();
    if !ended.is_empty() {
        let note = room::ended_note(&st, &ended);
        push_user(&mut st, note, None, Vec::new(), &[], Vec::new());
    }
    if st.inbox.is_empty() {
        return false;
    }
    let mut consumed = false;
    let mut deferred = Vec::new();
    while let Some(mut item) = st.pop_inbox() {
        let text = std::mem::take(&mut item.text);
        let attachments = std::mem::take(&mut item.attachments);
        // the files the message names come as in a first request: under nexo's own header, counted by a note
        let home = nexo_core::paths::user_home();
        let found = named::find(
            &text,
            &st.cwd,
            home.as_deref(),
            &attachments,
            &[],
            named::Reach::Direct,
            Instant::now() + named::DIRECT_TIME,
        );
        let admitted = named::admit(&st, found, u64::from(st.config.agent.attach_budget));
        let (named, known) = (admitted.whole, admitted.lines);
        let included = orient::include(&named, &st.cwd);
        let ask = ask_line(&mut st, true, &text);
        let note = orient::start_note(&included, &known, None, None, ask.as_deref());
        let clock = person_clock_line(&st, &text);
        let mut added = Vec::new();
        if !note.is_empty() {
            added.push(AddedPart::new(AddedKind::StartNote, "project at the start of the request", note.clone()));
        }
        // the time of the message follows nexo's note, as in a first request; the interface is not told of it
        let note = match &clock {
            Some((Some(line), _)) if note.is_empty() => line.clone(),
            Some((Some(line), _)) => format!("{note}\n\n{line}"),
            _ => note,
        };
        if !push_user_checked(&mut st, note, Some(text.clone()), included, &attachments, added, Some((&item, cancel))) {
            if item.directed.is_none() {
                item.text = text;
                item.attachments = attachments;
                deferred.push(item);
            }
            continue;
        }
        consumed = true;
        if let Some((_, at)) = clock {
            st.last_person_at = Some(at);
        }
        if let Some((_, reply)) = item.directed.take() {
            reply.resolve(nexo_core::agent::DirectedResult::Accepted);
        }
    }
    for item in deferred.into_iter().rev() {
        st.inbox.push_front(item);
    }
    if consumed {
        // what the model does from here answers the person: a check-in looks only at that
        st.person_at = st.history.len();
        st.page_rounds = None;
        person_spoke(&mut st);
    }
    // the message shows in the transcript where it joined: nothing else to say
    emit(&st.events, AgentEvent::Queued { pending: st.inbox.len() });
    consumed
}
