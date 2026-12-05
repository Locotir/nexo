//! Part of the agent loop; see the parent module.

use super::*;

pub(super) fn summary_of(tools: &ToolSet, name: &str, args: &Value) -> String {
    match tools.get(name) {
        Some(t) => t.summary(args),
        None => {
            let a = args.to_string();
            let a: String = a.chars().take(80).collect();
            format!("{name} {a}")
        }
    }
}

/// The line of a call about to run: as `summary_of`, and a call about a background job names the job.
pub(super) fn live_summary_of(tools: &ToolSet, jobs: &nexo_core::jobs::Jobs, name: &str, args: &Value) -> String {
    match tools.get(name) {
        Some(t) => t.summary_live(args, jobs),
        None => summary_of(tools, name, args),
    }
}

/// The name a session goes by in the mailbox: its title, else the folder it works in.
pub(super) fn mail_name(title: &str, cwd: &Path) -> String {
    let t = title.trim();
    if !t.is_empty() {
        return t.chars().take(40).collect();
    }
    cwd.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| "nexo".into())
}

/// The mailbox follows the session when it changes (resumed, forked, cleared, renamed).
pub(super) fn mail_sync(st: &State) {
    if let Some(m) = &st.mail {
        m.rebind(st.session.id(), &mail_name(&st.session.meta().title, &st.cwd));
    }
}

/// Items done out of the total in a `todo` call's `items`; None for a call that only shows the list.
pub(super) fn todo_counts(args: &Value) -> Option<(u16, u16)> {
    let items = args.get("items")?.as_array()?;
    let done = items
        .iter()
        .filter(|i| matches!(i.get("status").and_then(Value::as_str), Some("done") | Some("completed")))
        .count();
    Some((done.min(u16::MAX as usize) as u16, items.len().min(u16::MAX as usize) as u16))
}

/// Hands mails to the model as one message that is not the person's: the host has them as delivered (receipts go
/// out, `MailDelivered`), and the first answer of the turn marks them read.
pub(super) async fn deliver_mails(state: &Shared, mails: Vec<Mail>, cancel: CancellationToken) -> JoinHandle<TurnEnd> {
    let text = nexo_core::mail::render(&mails);
    {
        let mut st = state.lock().await;
        if let Some(m) = st.mail.clone() {
            emit(&st.events, m.delivered(&mails));
        }
        st.mail_turn = mails;
    }
    start_turn(state, text, Vec::new(), cancel).await
}

/// Starts a request the person wrote: the UserPromptSubmit hooks first. One may stop it (nothing is
/// sent; the person is told why) or add text for the model.
pub(super) async fn start_prompt(
    state: &Shared,
    text: String,
    attachments: Vec<Attachment>,
    ultracode: bool,
    cancel: CancellationToken,
) -> Option<JoinHandle<TurnEnd>> {
    start_prompt_item(state, text, attachments, ultracode, cancel, None).await
}

pub(super) async fn start_prompt_item(
    state: &Shared,
    text: String,
    attachments: Vec<Attachment>,
    ultracode: bool,
    cancel: CancellationToken,
    item: Option<InboxItem>,
) -> Option<JoinHandle<TurnEnd>> {
    start_hooked_prompt(state, text, attachments, ultracode, cancel, item, true).await
}

/// Commit an admitted scheduled prompt after its cancelable hook completes.
pub(super) async fn begin_scheduled_turn(
    state: &Shared,
    text: String,
    person: bool,
    cancel: CancellationToken,
    hook_context: Vec<String>,
) -> JoinHandle<TurnEnd> {
    begin_turn(
        state,
        TurnInput {
            text,
            attachments: Vec::new(),
            person,
            ultracode: false,
            item: None,
            untrusted: false,
            hook_context,
        },
        cancel,
    )
    .await
}

async fn start_hooked_prompt(
    state: &Shared,
    text: String,
    attachments: Vec<Attachment>,
    ultracode: bool,
    cancel: CancellationToken,
    item: Option<InboxItem>,
    person: bool,
) -> Option<JoinHandle<TurnEnd>> {
    // taken: said at once, before the hooks and the start of the turn (they can take seconds)
    let events = state.lock().await.events.clone();
    preparing(&events, PREP_REQUEST);
    let o = fire(state, "user_prompt_submit", None, serde_json::json!({"prompt": text})).await;
    if let Some(why) = o.blocked {
        let st = state.lock().await;
        notice(&st.events, Level::Warn, format!("your message was not sent: a hook stopped it ({why})"));
        emit(&st.events, AgentEvent::Idle { running_jobs: st.jobs.awaited() });
        return None;
    }
    state.lock().await.hook_context.extend(o.context);
    Some(
        begin_turn(
            state,
            TurnInput { text, attachments, person, ultracode, item, untrusted: false, hook_context: Vec::new() },
            cancel,
        )
        .await,
    )
}

/// Starts a turn on a message that is not the person's own words (mail, the goal loop, a job note, the
/// supervisor's resume): what nexo adds follows the text, as it always did.
pub(super) async fn start_turn(
    state: &Shared,
    text: String,
    attachments: Vec<Attachment>,
    cancel: CancellationToken,
) -> JoinHandle<TurnEnd> {
    begin_turn(
        state,
        TurnInput {
            text,
            attachments,
            person: false,
            ultracode: false,
            item: None,
            untrusted: false,
            hook_context: Vec::new(),
        },
        cancel,
    )
    .await
}

/// Monitor output is external data, never a source of implicit resource or file requests.
pub(super) async fn start_monitor_turn(state: &Shared, text: String, cancel: CancellationToken) -> JoinHandle<TurnEnd> {
    begin_turn(
        state,
        TurnInput {
            text,
            attachments: Vec::new(),
            person: false,
            ultracode: false,
            item: None,
            untrusted: true,
            hook_context: Vec::new(),
        },
        cancel,
    )
    .await
}

/// Starts a turn on ``text``. When the person wrote it (``person``), everything nexo adds (shared memory, hook
/// context, ended jobs, MCP resources, the start note, the files attached) goes first and their words come last,
/// under `PERSON_MARK`: the request is the last thing the model reads, and nothing a file says comes after it.
///
/// The work before the first model call (the mentions, the project's check, the message) runs in the turn's own
/// task: the loop takes commands meanwhile, so a message sent then is queued (and said to be) and Esc stops it.
struct TurnInput {
    text: String,
    attachments: Vec<Attachment>,
    person: bool,
    ultracode: bool,
    item: Option<InboxItem>,
    untrusted: bool,
    hook_context: Vec<String>,
}

async fn begin_turn(state: &Shared, input: TurnInput, cancel: CancellationToken) -> JoinHandle<TurnEnd> {
    let TurnInput { ref text, person, .. } = input;
    let events = state.lock().await.events.clone();
    let what = if person {
        PREP_REQUEST
    } else if text.starts_with(nexo_core::agent::GOAL_SET_MARK) {
        PREP_GOAL
    } else if text.trim_start().starts_with(nexo_core::agent::GOAL_CONTINUE_MARK) {
        PREP_GOAL_NEXT
    } else {
        PREP_REQUEST
    };
    preparing(&events, what);
    let state = state.clone();
    tokio::spawn(async move {
        let from = SystemTime::now();
        if !prepare_turn(&state, input, &cancel).await {
            return TurnEnd::Interrupted;
        }
        let end = run_turn(state.clone(), cancel).await;
        orient::worked(&mut state.lock().await.worked, from, SystemTime::now());
        end
    })
}

/// What `begin_turn` does before the turn's rounds: the message the model reads, in the history.
async fn prepare_turn(state: &Shared, input: TurnInput, cancel: &CancellationToken) -> bool {
    let TurnInput { text, attachments, person, ultracode, mut item, untrusted, hook_context } = input;
    // @server:uri mentions become the resources they name (read before the state is taken)
    let hub = state.lock().await.mcp.clone();
    if let Some(h) = &hub {
        // servers still connecting from the start of the session: their tools come with this request
        tokio::select! {
            _ = h.ready() => {}
            _ = cancel.cancelled() => return false,
        }
    }
    let typed = text.clone();
    let text = match &hub {
        Some(h) if !untrusted => h.expand_mentions(text).await,
        _ => text,
    };
    // the expansion only appends: what follows the typed words is what nexo added
    let mut added: Vec<AddedPart> = Vec::new();
    let mut after = Vec::new();
    // what nexo adds to the person's words, in the order the message gives it, before them
    let mut first: Vec<String> = Vec::new();
    if let Some(extra) = text.strip_prefix(typed.as_str()).map(|e| e.trim_matches('\n')).filter(|e| !e.is_empty()) {
        after.push(AddedPart::new(AddedKind::Mention, "MCP resources", extra));
        if person {
            first.push(extra.to_string());
        }
    }
    let text = if person { typed.clone() } else { text };
    // what the message names, looked up on disk before the lock (the file system only): the files, folders and
    // definitions that come with it, and whether it is about code, which decides the project's check
    let (cwd, check_words) = {
        let st = state.lock().await;
        (st.cwd.clone(), if untrusted { Vec::new() } else { check_words_of(&st.cwd) })
    };
    let found = if untrusted {
        Default::default()
    } else {
        let (text, files) = (text.clone(), attachments.clone());
        tokio::task::spawn_blocking(move || {
            let home = nexo_core::paths::user_home();
            named::find(
                &text,
                &cwd,
                home.as_deref(),
                &files,
                &check_words,
                named::Reach::Search,
                Instant::now() + named::FIND_TIME,
            )
        })
        .await
        .unwrap_or_default()
    };
    // the project's check runs once, before the request is built, so its result comes with it
    let check = if untrusted { None } else { orient::start_check(state, cancel, found.code, found.sources).await };
    // what the machine has for the programs and config the person names (nothing while its index is not built)
    let machine =
        if person && !marked_by_nexo(&typed) { orient::machine_found(state, &typed).await } else { Vec::new() };
    {
        let mut st = state.lock().await;
        if let Some(item) = &item {
            if cancel.is_cancelled() {
                if let Some((_, reply)) = &item.directed {
                    reply.resolve(nexo_core::agent::DirectedResult::Rejected("turn cancelled"));
                }
                return false;
            }
            if let Some((target, reply)) = &item.directed {
                if !st.target_matches(target) {
                    reply.resolve(nexo_core::agent::DirectedResult::Rejected("observation changed"));
                    return false;
                }
            }
        }
        if ultracode {
            let (provider, _, model) = st.target.get();
            let now = SystemTime::now().duration_since(SystemTime::UNIX_EPOCH).unwrap_or_default().as_secs() as i64;
            first.push(ultracode::facts(&st.config, &provider, &model, now));
        }
        // the project files nexo includes by itself: the ones the message names, then the small ones in the budget
        let (included, known) = if untrusted {
            (Vec::new(), Vec::new())
        } else {
            let budget = orient::first_budget(&st, &text).saturating_sub(orient::counted(&st, &attachments).1);
            let admitted = named::admit(&st, found, budget);
            let (mut own, mut known, mut spent) = (admitted.whole, admitted.lines, admitted.spent);
            let named: Vec<Attachment> = attachments.iter().chain(&own).cloned().collect();
            let (mapped, lines) = orient::machine_files(&mut st, &text, &named, machine, spent);
            own.extend(mapped);
            spent += lines.iter().map(|l| orient::attached_tokens(l.len())).sum::<u64>();
            known.extend(lines);
            let with: Vec<Attachment> = attachments.iter().chain(&own).cloned().collect();
            own.extend(orient::budget_files(&st, &text, &with, spent));
            let included = orient::include(&own, &st.cwd);
            (included, known)
        };
        // a server changed its tools since the last turn: they take effect now, not in the middle of one
        if let Some(h) = st.mcp.clone() {
            let st = &mut *st;
            h.sync_tools(&mut st.tools, &mut st.mcp_gen);
        }
        // the prompt file may have changed since the last request
        // a turn is under way: mail waits for the next idle point
        if let Some(m) = &st.mail {
            m.set_idle(false);
        }
        st.system = full_system(&st);
        st.turn_start = st.history.len();
        st.person_turn_version = person.then(|| st.history.version());
        st.person_at = st.turn_start;
        st.turn_words_tokens = 0;
        st.request_in = false;
        st.goal_idle.changed = false;
        st.noticed.clear();
        st.turns += 1;
        st.ck_stop = None;
        st.reply_boost = 1;
        let ended = st.jobs.take_ended();
        let text = if ended.is_empty() || text.starts_with("[background jobs ended]") {
            text
        } else {
            let note = room::ended_note(&st, &ended);
            added.push(AddedPart::new(AddedKind::Jobs, "background jobs that ended", note.clone()));
            if person {
                first.insert(0, note);
                text
            } else {
                format!("{note}\n\n{text}")
            }
        };
        // Scheduled hook output belongs to this turn, never a later request if preparation was cancelled.
        st.hook_context.extend(hook_context);
        // what other sessions shared goes first, once: it is part of this request from now on
        let text = if st.hook_context.is_empty() {
            text
        } else {
            // a hook's text is as long as the hook wrote it: it is held to the room one result may take of the window
            let hooked = std::mem::take(&mut st.hook_context).join("\n\n");
            let hooked =
                room::held(hooked, room::result_room(&st), "hook context", "the rest of the hook's output is not kept");
            let block =
                format!("{}\n{}\n{}", nexo_core::agent::HOOK_CONTEXT_START, hooked, nexo_core::agent::HOOK_CONTEXT_END);
            added.insert(0, AddedPart::new(AddedKind::Hook, "hook context", block.clone()));
            if person {
                first.insert(0, block);
                text
            } else {
                format!("{block}\n\n{text}")
            }
        };
        let text = if st.shared.is_empty() {
            text
        } else {
            let shared = std::mem::take(&mut st.shared);
            emit(&st.events, AgentEvent::MemoryShared { pending: Vec::new() });
            let at = shared.iter().enumerate().map(|(i, (id, title, b))| {
                let label = if title.is_empty() { id.clone() } else { title.clone() };
                (i, AddedPart::new(AddedKind::Memory, format!("memory from {label}"), b.clone()))
            });
            for (i, part) in at {
                added.insert(i, part);
            }
            let blocks: Vec<String> = shared.into_iter().map(|(_, _, b)| b).collect();
            if person {
                first.splice(0..0, blocks);
                text
            } else {
                format!("{}\n\n{text}", blocks.join("\n\n"))
            }
        };
        // a goal that is not running is said on every request, so an old one is not taken for the work: the loop's own
        // marks (a goal's start or continuation, the supervisor's resume) carry no such line. A request nexo starts by
        // itself (a mail, a job's end) gets it in front, before the stop line goes in front of it; the person's
        // message gets it in the layout of its notes below.
        let goal_line = if typed.starts_with(GOAL_CONTINUE_MARK)
            || typed.starts_with(GOAL_SET_MARK)
            || typed.starts_with(SUPERVISOR_RESUME_MARK)
        {
            None
        } else {
            goal_state_line(&st)
        };
        let text = match goal_line.as_ref().filter(|_| !person) {
            None => text,
            Some(line) => {
                added.insert(0, AddedPart::new(AddedKind::StartNote, "goal state", line.clone()));
                format!("{line}\n\n{text}")
            }
        };
        // the person stopped the request before this one: the line that says so comes first, so the model reads
        // what happened before it reads anything this request brings; the goal's and the supervisor's marks are
        // read back as they are, so the request after them carries it
        let marked = marked_by_nexo(&typed);
        let stop = st.session.stop().filter(|_| person || !marked).map(str::to_string);
        let text = match stop {
            None => text,
            Some(line) => {
                added.insert(0, AddedPart::new(AddedKind::Stopped, "stop", line.clone()));
                if person {
                    first.insert(0, line);
                    text
                } else {
                    format!("{line}\n\n{text}")
                }
            }
        };
        // the typed words sit between what comes before them (shared memory, hooks, jobs) and what follows
        added.append(&mut after);
        // the supervisor's resume mark is read back as it is, so it carries no note; the next request does
        let tree = if typed.trim() == SUPERVISOR_RESUME_MARK { None } else { prefix::tree_note(&mut st) };
        // a session that goes on past the day it began: its system text keeps that day, so today comes here
        let tree = match (prefix::date_line(&st), tree) {
            (Some(d), Some(t)) => Some(format!("{d}\n{t}")),
            (d, t) => d.or(t),
        };
        let ask = ask_line(&mut st, person, &text);
        let note = orient::start_note(&included, &known, check.as_deref(), tree.as_deref(), ask.as_deref());
        let text = if note.is_empty() {
            text
        } else {
            added.push(AddedPart::new(AddedKind::StartNote, "project at the start of the request", note.clone()));
            if person {
                first.push(note);
                text
            } else {
                format!("{text}\n\n{note}")
            }
        };
        // for the person's message the goal line sits before their words, after the start note
        if let Some(line) = goal_line.filter(|_| person) {
            added.push(AddedPart::new(AddedKind::StartNote, "goal state", line.clone()));
            first.push(line);
        }
        let clock = if person { person_clock_line(&st, &typed) } else { None };
        if let Some((Some(line), _)) = &clock {
            first.push(line.clone());
        }
        if person {
            if !push_user_checked(
                &mut st,
                first.join("\n\n"),
                Some(text),
                included,
                &attachments,
                added,
                item.as_ref().map(|i| (i, cancel)),
            ) {
                return false;
            }
            // the next gap is measured from this message only once the model has it
            if let Some((_, at)) = clock {
                st.last_person_at = Some(at);
            }
        } else {
            if !push_user_checked(
                &mut st,
                text,
                None,
                included,
                &attachments,
                added,
                item.as_ref().map(|i| (i, cancel)),
            ) {
                return false;
            }
        }
        st.request_in = true;
        if let Some((_, reply)) = item.as_mut().and_then(|i| i.directed.take()) {
            reply.resolve(nexo_core::agent::DirectedResult::Accepted);
        }
    }
    true
}

/// The time line before a message the person typed, and when they typed it: `None` for a goal mark, which is not
/// the person's message. A message nexo joined from several carries a time on each part already, so it has the time
/// and no line. The gap is measured from `last_person_at`, which the caller sets only after the message is in.
fn person_clock_line(st: &State, typed: &str) -> Option<(Option<String>, SystemTime)> {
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
fn marked_by_nexo(typed: &str) -> bool {
    typed.trim() == SUPERVISOR_RESUME_MARK || typed.starts_with(GOAL_SET_MARK) || typed.starts_with(GOAL_CONTINUE_MARK)
}

/// The line about compiled programs for a message of the person's, once per session (see `ask_hint.rs`), and again
/// after a compaction took it out.
fn ask_line(st: &mut State, person: bool, text: &str) -> Option<String> {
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
pub(super) fn reply_tokens(st: &State) -> u32 {
    st.limits.reply_room(st.config.agent.max_tokens, st.reply_boost)
}

/// Adds a user message to the conversation: ``text``, then the project files nexo included by itself (``included``,
/// counted by the start note that ends ``text``), then the person's own attachments expanded. With ``typed`` (the
/// words the person wrote) ``text`` is what nexo adds to them, and the words come after it and after the files, under
/// `PERSON_MARK` (alone when nothing was added). `added` is what nexo put in the message besides the person's
/// words, in the order of the message; the files are told after it, and the interface hears of all
/// (`AgentEvent::Added`) right after the message.
pub(super) fn push_user(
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
fn push_user_checked(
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
    let words_tokens =
        typed.as_ref().filter(|s| !s.is_empty()).map_or(0, |s| nexo_core::message::message_tokens(&Message::user(s)));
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
    if !may_incorporate(guard) {
        return false;
    }
    st.turn_words_tokens = st.turn_words_tokens.saturating_add(words_tokens);
    st.history.push(m.clone());
    for (path, bytes, header) in whole {
        st.reads.attached(path, &bytes, header);
    }
    let previous_title = st.session.meta().title.clone();
    let _ = st.session.append(&m);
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

fn may_incorporate(guard: Option<(&InboxItem, &CancellationToken)>) -> bool {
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
pub(super) async fn bill_attempt(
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
pub(super) async fn take_inbox(state: &Shared, cancel: &CancellationToken) -> bool {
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
        person_spoke(&mut st);
    }
    // the message shows in the transcript where it joined: nothing else to say
    emit(&st.events, AgentEvent::Queued { pending: st.inbox.len() });
    consumed
}

/// The media type of an image file nexo attaches as an image, by its extension.
pub(super) fn image_type(p: &Path) -> Option<&'static str> {
    match p.extension()?.to_str()?.to_ascii_lowercase().as_str() {
        "png" => Some("image/png"),
        "jpg" | "jpeg" => Some("image/jpeg"),
        "gif" => Some("image/gif"),
        "webp" => Some("image/webp"),
        _ => None,
    }
}

/// The largest image attached (the vendors take about 5 MB).
pub(super) const IMAGE_BYTES: usize = 5_000_000;

/// A text file attached whole: its path, its bytes and the line that heads it.
pub(super) type Whole = (PathBuf, Vec<u8>, String);

/// The fence around `text`: three backticks, or one more than the longest run of them in it, so that no line of
/// a file closes its own block and reads as what follows it.
fn fence_of(text: &str) -> String {
    let (mut longest, mut run) = (0, 0);
    for c in text.chars() {
        run = if c == '`' { run + 1 } else { 0 };
        longest = longest.max(run);
    }
    "`".repeat(longest.max(2) + 1)
}

/// The text `s` of the file at `p` under the line `header`, fenced.
pub(super) fn fenced(header: &str, p: &Path, s: &str) -> String {
    let fence = fence_of(s);
    let ext = p.extension().map(|e| e.to_string_lossy().to_string()).unwrap_or_default();
    format!("{header}\n{fence}{ext}\n{}\n{fence}", s.trim_end_matches('\n'))
}

/// The text of a request with the person's `@file` attachments as fenced blocks, the images
/// among them as image parts, and the text files attached whole.
pub(super) fn expand_attachments(
    text: String,
    attachments: &[Attachment],
    cwd: &Path,
    offer: crate::hint_cmd::Offer,
    added: &mut Vec<AddedPart>,
) -> (String, Vec<Part>, Vec<Whole>) {
    use base64::Engine;
    let mut out = text;
    let mut images = Vec::new();
    let mut whole = Vec::new();
    // what each attachment appended to the text is what nexo added for it: told as the next one starts
    let mut open: Option<(usize, String)> = None;
    let close = |out: &str, open: &mut Option<(usize, String)>, added: &mut Vec<AddedPart>| {
        if let Some((from, label)) = open.take() {
            if out.len() > from {
                added.push(AddedPart::new(AddedKind::File, label, out[from..].trim_matches('\n')));
            }
        }
    };
    for a in attachments {
        close(&out, &mut open, added);
        let p = if a.path.is_absolute() { a.path.clone() } else { cwd.join(&a.path) };
        let shown = a.path.display();
        open = Some((out.len(), shown.to_string()));
        if let Some(media_type) = image_type(&p) {
            match std::fs::read(&p) {
                Ok(bytes) if bytes.len() > IMAGE_BYTES => out.push_str(&format!(
                    "\n\n@{shown}: not attached, the image is {} bytes (5 MB at most)",
                    bytes.len()
                )),
                Ok(bytes) => {
                    let data = base64::engine::general_purpose::STANDARD.encode(&bytes);
                    images.push(Part::Image { source: ImageSource::Base64 { media_type: media_type.into(), data } });
                    out.push_str(&format!("\n\n@{shown}: attached as an image"));
                }
                Err(e) => out.push_str(&format!("\n\n@{shown}: not attached ({e})")),
            }
            continue;
        }
        // a compiled program is told by what it is and the call that reads it, read from its first bytes only
        if let Some(kind) = nexo_binmagic::kind_at(&p) {
            let size = std::fs::metadata(&p).ok().map(|m| m.len());
            let about = nexo_tools::program::about(&kind, size, &shown.to_string(), offer.bin);
            out.push_str(&format!("\n\n@{shown}: not attached: {about}"));
            continue;
        }
        match std::fs::read(&p) {
            Ok(bytes) if bytes.len() > ATTACHMENT_BYTES => {
                out.push_str(&format!("\n\n@{shown}: not attached, it is {} bytes (read it in parts)", bytes.len()))
            }
            Ok(bytes) => match String::from_utf8(bytes) {
                Ok(s) => {
                    let header = attached_header(&shown.to_string());
                    out.push_str(&format!("\n\n{}", fenced(&header, &p, &s)));
                    whole.push((p.clone(), s.into_bytes(), header));
                }
                Err(_) => out.push_str(&format!("\n\n@{shown}: not attached, it is not text")),
            },
            Err(e) => out.push_str(&format!("\n\n@{shown}: not attached ({e})")),
        }
    }
    close(&out, &mut open, added);
    (out, images, whole)
}

pub(crate) fn reasoning_of(s: &Option<String>) -> Option<ReasoningConfig> {
    let s = s.as_deref()?.trim().to_ascii_lowercase();
    match s.as_str() {
        "" => None,
        "off" | "none" => Some(ReasoningConfig::Off),
        // a model that only thinks or not takes `on` as its middle setting
        "on" => Some(ReasoningConfig::Effort(Effort::Medium)),
        n => Effort::parse(n).map(ReasoningConfig::Effort).or_else(|| n.parse().ok().map(ReasoningConfig::Budget)),
    }
}

/// The context window of the model in use, in tokens, when known.
pub(super) fn window_of(limits: &crate::limits::Limits) -> Option<u64> {
    limits.context_window.map(u64::from)
}

/// Delegation catalogue appended to the `task` tool: one line per provider, no credentials.
/// The active target can change during the session; a line is not an access guarantee.
fn task_model_context(config: &Config, provider: &str, _current: &ProviderConfig, model: &str) -> String {
    const CATALOGUE_LIMIT: usize = 12_000;
    let short = |s: &str| one_line(s).chars().take(256).collect::<String>();
    let mut text =
        format!("\nCurrent session target: {}/{}. Auth and availability not checked.", short(provider), short(model));
    let mut catalogue_size = 0;
    let mut truncated = false;
    for (name, cfg) in &config.providers {
        let explicit = config.explicit_providers.as_ref().and_then(|p| p.get(name));
        let entry = format!("\n{}", catalogue_line(name, cfg, explicit));
        if catalogue_size + entry.len() > CATALOGUE_LIMIT {
            truncated = true;
            continue;
        }
        catalogue_size += entry.len();
        text.push_str(&entry);
    }
    if truncated {
        text.push_str("\nCatalogue truncated due to size; omitted entries are not necessarily unavailable.");
    }
    text.push('\n');
    text.push_str("task takes provider/model/effort; prefer the cheapest adequate target; honor the person's choice.");
    let limit = if config.agent.on_limit == OnLimit::Checkpoint && config.agent.max_checkpoints != Some(0) {
        format!(
            " Main turn checkpoint interval: {} tool rounds; a checkpoint can reset the round count.",
            config.agent.max_turns
        )
    } else {
        format!(" Main turn tool-round limit: {}.", config.agent.max_turns)
    };
    text.push_str(&limit);
    text
}

/// A name or id on one catalogue line: control characters would break the line, and nothing else is escaped.
fn one_line(s: &str) -> String {
    s.chars().map(|c| if c.is_control() { ' ' } else { c }).collect()
}

/// Model ids the line must name: listed models, the default, chosen efforts, known levels, and the same from
/// explicit settings. Known levels on the explicit snapshot are not a second list; the effective map is.
fn catalogue_models(cfg: &ProviderConfig, explicit: Option<&ProviderConfig>) -> Vec<String> {
    let mut models = cfg.models.clone();
    models.extend(cfg.default_model.iter().cloned());
    models.extend(cfg.effort.keys().cloned());
    models.extend(cfg.efforts.keys().cloned());
    if let Some(e) = explicit {
        models.extend(e.models.iter().cloned());
        models.extend(e.default_model.iter().cloned());
        models.extend(e.effort.keys().cloned());
    }
    models.sort();
    models.dedup();
    models
}

/// `a=low|medium|high (default high)` for each model that has known levels, a chosen effort, or both. The levels
/// come from [`setup::resolve_levels`], the resolver the picker and the request use: the provider's own list, the
/// vendor table, then what the configuration lists.
fn effort_field(name: &str, cfg: &ProviderConfig) -> String {
    let mut names: Vec<&str> =
        cfg.efforts.keys().map(String::as_str).chain(cfg.effort.keys().map(String::as_str)).collect();
    names.extend(cfg.models.iter().map(String::as_str));
    names.extend(cfg.default_model.as_deref());
    names.sort_unstable();
    names.dedup();
    names
        .into_iter()
        .filter_map(|model| {
            let levels =
                setup::resolve_levels(name, cfg, model).iter().map(|s| one_line(s)).collect::<Vec<_>>().join("|");
            let chosen = cfg.effort.get(model).map(|s| one_line(s));
            let shown = one_line(model);
            match (Some(levels).filter(|s| !s.is_empty()), chosen) {
                (Some(levels), Some(chosen)) => Some(format!("{shown}={levels} (default {chosen})")),
                (Some(levels), None) => Some(format!("{shown}={levels}")),
                (None, Some(chosen)) => Some(format!("{shown} (default {chosen})")),
                (None, None) => None,
            }
        })
        .collect::<Vec<_>>()
        .join(", ")
}

/// The explicit `(default, effort)` tuple, only when it differs from the effective values.
fn explicit_field(e: &ProviderConfig) -> String {
    let default = e.default_model.as_deref().map(one_line).unwrap_or_else(|| "unset".to_string());
    let effort = if e.effort.is_empty() {
        "unset".to_string()
    } else {
        e.effort.iter().map(|(k, v)| format!("{}={}", one_line(k), one_line(v))).collect::<Vec<_>>().join(", ")
    };
    format!("explicit default {default}, effort {effort}")
}

fn catalogue_line(name: &str, cfg: &ProviderConfig, explicit: Option<&ProviderConfig>) -> String {
    let models = catalogue_models(cfg, explicit);
    let mut parts = Vec::new();
    if let Some(m) = &cfg.default_model {
        parts.push(format!("default {}", one_line(m)));
    }
    if !models.is_empty() {
        let listed = models.iter().map(|m| one_line(m)).collect::<Vec<_>>().join(", ");
        parts.push(format!("models {listed}"));
    }
    let efforts = effort_field(name, cfg);
    if !efforts.is_empty() {
        parts.push(format!("efforts {efforts}"));
    }
    if let Some(e) = explicit {
        if e.default_model != cfg.default_model || e.effort != cfg.effort {
            parts.push(explicit_field(e));
        }
    }
    let name = one_line(name);
    if parts.is_empty() {
        name
    } else {
        format!("{name}: {}", parts.join("; "))
    }
}

/// The tools the model is offered: `exit_plan` only in plan mode, `recall` only when the policy asks for it.
pub(super) fn offered(st: &State) -> Vec<nexo_core::provider::ToolSpec> {
    let plan = st.perm.mode == PermissionMode::Plan;
    // `recall` answers from the whole history what the curator left out: only the curator leaves anything
    // out, and it offers the tool unless `recall=0` (which keeps the tool list the same as without the
    // curator, so that a comparison measures the view alone)
    let curator = st.policy.recall();
    let window = window_of(&st.limits);
    // in a small window the MCP tools are held to their share of this model's window
    let compact = prompt::is_compact(window);
    let specs = st.tools.specs_unlocked(compact, compact.then(|| nexo_core::tool::mcp_share(window)), &st.unlocked);
    specs
        .into_iter()
        .map(|mut s| {
            if s.name == "task" {
                let (provider, current, model) = st.target.get();
                s.description.push_str(&task_model_context(&st.config, &provider, &current, &model));
            }
            s
        })
        .filter(|s| {
            !prompt::left_out(window, &s.name)
                && (plan || s.name != "exit_plan")
                && (st.tools.get("ultracode_execute").is_none() || super::tools::ultracode_planning_tool(&s.name))
                && (curator || s.name != "recall")
                && s.name != "goal_brief"
                && (!st.mounted_projects.is_empty()
                    || !matches!(s.name.as_str(), "project_board" | "project_knowledge"))
        })
        .collect()
}

/// Notes which MCP tools this request offers by name and one line ([`offered`] in a small window), and tells the
/// person what was shortened, with its numbers, once for as long as that stays the same.
fn mcp_offered_short(st: &mut State) {
    let window = window_of(&st.limits);
    let short = if prompt::is_compact(window) {
        st.tools.without_gated().mcp_shortened(true, nexo_core::tool::mcp_share(window))
    } else {
        None
    };
    st.mcp_short = short.as_ref().map_or_else(Vec::new, |s| s.names());
    if let Some(s) = short {
        let note = s.note(window);
        if note != st.mcp_told {
            notice(&st.events, Level::Info, note.clone());
            st.mcp_told = note;
        }
    }
}

/// The request for the next model call, through the context policy.
#[cfg(test)]
pub(super) async fn prepare(
    state: &Shared,
    cancel: &CancellationToken,
    no_tool_call: bool,
) -> anyhow::Result<(ModelRequest, ProviderConfig, Arc<dyn ModelClient>, u32)> {
    let (req, cfg, client, retries, _) = prepare_priced(state, cancel, no_tool_call).await?;
    Ok((req, cfg, client, retries))
}

/// Like `prepare`, retaining the request's prices before a concurrent model switch can change them.
pub(super) async fn prepare_priced(
    state: &Shared,
    cancel: &CancellationToken,
    no_tool_call: bool,
) -> anyhow::Result<(ModelRequest, ProviderConfig, Arc<dyn ModelClient>, u32, Option<Pricing>)> {
    let mut guard = state.lock().await;
    let st = &mut *guard;
    let specs = offered(st);
    mcp_offered_short(st);
    // what rides on this request only is worked out first, so the view's budget leaves room for it
    let hidden = (!st.hidden.is_empty()).then(|| nexo_supervise::watch::hidden_block(&st.hidden));
    // a goal: its restatement and, while it is active, the counts of its run and, once its work brings nothing new,
    // the facts of that (see `goal_note`)
    let goal_facts = goal_note(st);
    // the task list, as it stands now: with this request only, so a change in it leaves the cached prefix alone
    let todo = todo_note(st);
    // mounted detached projects digest: bounded and request-only so cached prefix stays intact
    let projects = project_note(st);
    // dual-graph coordination digest: on explicit-cache providers (Anthropic) it rides in the
    // request-only ephemeral tail; on automatic prefix-cache providers (OpenAI/Codex) it is
    // folded into RACE's append-only pinned tail so subsequent calls stay byte-identical and
    // preserve the provider's KV cache.
    let (_, proto_cfg, _) = st.target.get();
    let pin_ephemeral = st.policy.name() == "curator"
        && matches!(proto_cfg.protocol.as_str(), "openai-responses" | "openai-chat" | "copilot");
    let coord = coordination_note(st, window_of(&st.limits), goal_facts.is_some());
    let (pinned_coord, ephemeral_coord) = if pin_ephemeral { (coord, None) } else { (None, coord) };
    let extra = request_only_tokens(
        &hidden
            .iter()
            .chain(&goal_facts)
            .chain(&todo)
            .chain(&projects)
            .chain(&ephemeral_coord)
            .chain(&pinned_coord)
            .collect::<Vec<_>>(),
    );
    super::window_fit::check_words(st, &specs, extra)?;
    if let Some(at) = st.policy.compact_at() {
        let at = compact_threshold(at, st.limits.context_window, reply_tokens(st));
        if request_tokens(st, &specs) > at {
            // a compaction is worth its call only when what it replaces holds enough that the last one
            // did not: a request kept over the threshold by its tail, the system prompt or the tools is
            // not summarised again every round
            if let Some(keep) = compact::keep_recent(&st.history) {
                let fresh = compact::fresh_tokens(&st.history[..keep]);
                let step = at / COMPACT_MARGIN;
                // after a failed attempt the history is as it was: try again only once it has grown by a step
                let waiting = st.compact_failed_at.is_some_and(|f| fresh >= f && fresh < f + step);
                if fresh >= step && !waiting {
                    st.compact_failed_at = (!compact_locked(st, keep, cancel).await).then_some(fresh);
                }
            }
        }
    }
    let previous = st.last_sent.messages().to_vec();
    st.policy.pin_tails(pin_ephemeral);
    st.policy.host_tail(pinned_coord);
    let mut view = view_with_map(st, extra, false).await;
    let policy_messages = view.messages.clone();
    // the goal's words are in the system prompt: the goal's request carries the mark and not the words a second time
    // (the history and the session file keep them)
    if let Some(words) = goal_words(st) {
        bare_goal_if_inventory_safe(&mut view, words);
    }
    // The goal guard must inspect the policy inventory before it is moved out.
    let memory = view.memory.take();
    let (_, cfg, model) = st.target.get();
    let effort = setup::effective_effort(&cfg, &model, &st.config.agent.reasoning);
    let mut req = ModelRequest::new(model, st.system.clone(), view.messages);
    req.trailing_ephemeral = view.trailing_ephemeral;
    if let Some(block) = &hidden {
        // the person may read what rides on this request only, apart from what they typed
        if st.hidden.len() != st.hidden_told {
            st.hidden_told = st.hidden.len();
            let mut part = AddedPart::new(AddedKind::Supervisor, "supervisor note", block.clone());
            part.request_only = true;
            emit(&st.events, AgentEvent::Added { index: st.turn_start, parts: vec![part] });
        }
    }
    // the notes of this request only go as one text part, and `req.trailing_ephemeral` counts both
    // any trailing block RACE appended and this note so explicit-cache providers place their
    // breakpoint strictly before all request-only blocks
    let notes: Vec<String> =
        hidden.into_iter().chain(ephemeral_coord).chain(goal_facts).chain(todo).chain(projects).collect();
    let notes = (!notes.is_empty()).then(|| notes.join("\n\n"));
    if let Some(n) = &notes {
        attach_hidden(&mut req.messages, n.clone());
        req.trailing_ephemeral += 1;
    }
    req.tools = specs;
    req.no_tool_call = no_tool_call;
    req.max_tokens = reply_tokens(st);
    // the request and its reply within the window, or the person told why not
    super::window_fit::fit(st, &mut req, notes.as_deref(), extra).await?;
    // Strip only the known request-only note for history attribution. Keep the actual
    // request for prefix comparison: cache marks must reflect what is sent.
    crate::cpu::run(|| {
        let mut mapped = req.messages.clone();
        if let Some(note) = &notes {
            if let Some(last) = mapped.last_mut() {
                if matches!(last.content.last(), Some(Part::Text { text }) if text == note) {
                    last.content.pop();
                    if last.content.is_empty() {
                        mapped.pop();
                    }
                }
            }
        }
        let unchanged = mapped == policy_messages;
        let (cells, zones) = if unchanged {
            memory
                .as_ref()
                .and_then(|m| crate::context_map::from_memory(&st.history, m))
                .unwrap_or_else(|| (crate::context_map::map(&st.history, &mapped), Vec::new()))
        } else {
            (crate::context_map::map(&st.history, &mapped), Vec::new())
        };
        let same = previous.iter().zip(&req.messages).take_while(|(a, b)| a == b).count();
        let calls = crate::context_map::calls(&st.history, &cells, &req.messages, same);
        let call_tokens = crate::context_map::call_tokens(&st.history, &cells);
        emit(&st.events, AgentEvent::ContextMap { cells, zones, calls, call_tokens });
        emit(&st.events, crate::context_map::composition(&req));
        // The policy inventory is valid only if the final request kept its view intact.
        let meter = if unchanged { memory.as_ref().and_then(|m| m.meter.clone()) } else { None };
        let (items, relation_quotes) = if unchanged {
            memory.map(|m| (m.curated, m.relation_quotes)).unwrap_or_default()
        } else {
            (Vec::new(), None)
        };
        emit(&st.events, AgentEvent::Curated { items, relation_quotes, quote_heat: None });
        if let Some(meter) = meter {
            emit(&st.events, AgentEvent::Meter { meter });
        }
        st.last_sent.follow(&req.messages);
        req.temperature = st.config.agent.temperature;
        req.reasoning = reasoning_of(&effort);
        req.session_id = Some(st.session.id().to_string());
        // the hour write is for a conversation that has shown it pauses: the prices and the pauses seen decide, the
        // provider decides whether it has one
        st.pauses.start(Instant::now());
        let prices = st.limits.pricing.or_else(|| cfg.pricing_for(&req.model));
        req.cache_long = super::cache_ttl::wants_long(
            st.pauses.seen(),
            request_tokens(st, &req.tools),
            st.config.agent.long_cache_over,
            prices.as_ref(),
        );
        if let (true, Some((key, value))) = (st.fast, fast::option(&cfg)) {
            req.extra.insert(key.into(), Value::from(value));
        }
        st.last_request = Some(req.clone());
        Ok((req, cfg, st.client.clone(), st.config.agent.retries, prices))
    })
}

/// The window the view is kept under, in estimated tokens (4 characters a token): `room` provider
/// tokens divided by the ratio learned, with 5% to spare; before any count, 15% to spare.
pub(crate) fn view_window(room: u32, ratio: Option<f64>) -> u64 {
    match ratio {
        Some(r) => (f64::from(room) * 0.95 / r) as u64,
        None => u64::from(room) * 17 / 20,
    }
}

/// The ceiling of every view once a request of `refused` estimated tokens was refused as too long with no number:
/// three quarters of it. The estimate counts 4 characters a token and dense text (code, logs, Chinese) runs about 3
/// (`FIRST_RATIO` in window_fit.rs), so a later request under it takes no more of the provider's tokens than the
/// refused one did, whatever its mix. At least 1: a window of 0 means no limit to the curator.
pub(super) fn refused_cap(refused: u64) -> u64 {
    (refused * 3 / 4).max(1)
}

/// The most estimated tokens a request may take under the model's window alone: what it leaves after the reply
/// (`view_window`). None when the window is not known, or the reply takes all of it.
pub(super) fn window_ceiling_with(st: &State, ratio: Option<f64>) -> Option<u64> {
    let reply = reply_tokens(st);
    st.limits.context_window.filter(|w| *w > reply).map(|w| view_window(w - reply, ratio))
}

pub(super) fn window_ceiling(st: &State) -> Option<u64> {
    window_ceiling_with(st, st.tok_ratio)
}

/// The most estimated tokens a request may take, the system prompt and tools included: what the model's window
/// leaves after the reply (`window_ceiling`), and under the curator `refused_cap` of the smallest request refused
/// without a number. None when neither is known.
pub(super) fn view_ceiling_with(st: &State, ratio: Option<f64>) -> Option<u64> {
    // only the curator learns from a refusal with no number (`lesson::refit`); the other policies keep their rooms
    let refused = st.refused.filter(|_| st.policy.fits_window()).map(refused_cap);
    window_ceiling_with(st, ratio).into_iter().chain(refused).min()
}

pub(super) fn view_ceiling(st: &State) -> Option<u64> {
    view_ceiling_with(st, st.tok_ratio)
}

/// The ratio of provider tokens to estimated tokens after a request of `est` estimated tokens the
/// provider counted as `real`: the largest of the last ones weighs most, so a request of code after
/// one of prose does not pass the window; small requests, whose count is mostly framing, teach nothing.
pub(crate) fn learn_ratio(prev: Option<f64>, est: u64, real: u64) -> Option<f64> {
    if est < 500 || real == 0 {
        return prev;
    }
    let r = (real as f64 / est as f64).clamp(0.5, 3.0);
    Some(match prev {
        None => r,
        Some(p) if r > p => r,
        Some(p) => p * 0.8 + r * 0.2,
    })
}

/// Where the `compact` policy compacts: `at` tokens of request, or less when the model's window
/// (`window`, less the reply's `reply` tokens) would be passed first.
pub(super) fn compact_threshold(at: u64, window: Option<u32>, reply: u32) -> u64 {
    match window {
        Some(w) if w > reply => at.min(u64::from(w - reply)),
        _ => at,
    }
}

/// The tokens of the next request: the provider's count of the last one (prompt and reply) plus an
/// estimate of what came after it, or, before any count, an estimate of the system prompt, the tools
/// and the history (4 characters a token).
pub(super) fn request_tokens(st: &State, specs: &[nexo_core::provider::ToolSpec]) -> u64 {
    match st.last_prompt {
        Some((tokens, len)) if len <= st.history.len() => tokens + st.history.tokens_from(len),
        _ => {
            let tools = serde_json::to_string(specs).map(|s| s.len() as u64).unwrap_or(0);
            (st.system.len() as u64 + tools) / 4 + st.history.tokens()
        }
    }
}

/// Estimated tokens of what every request carries besides the conversation: the system prompt and the tools.
pub(crate) fn fixed_tokens(system: &str, specs: &[nexo_core::provider::ToolSpec]) -> u64 {
    (system.len() as u64 + serde_json::to_string(specs).map(|s| s.len() as u64).unwrap_or(0)) / 4
}

/// The blocks that ride on this request only, as messages, to count what the view's budget must leave room for.
pub(super) fn request_only_tokens(blocks: &[&String]) -> u64 {
    let msgs: Vec<Message> = blocks.iter().map(|t| Message::user((*t).clone())).collect();
    nexo_core::message::estimate_tokens(&msgs)
}

// Memory describes the policy's original view, not a repaired one.
fn mend_view(view: &mut View) -> Vec<String> {
    let original = std::mem::take(&mut view.messages);
    let (messages, mends) = nexo_core::message::well_formed(original.clone());
    if messages != original {
        view.memory = None;
    }
    view.messages = messages;
    mends
}

// The inventory has no per-item carrier here. Do not remove goal words from a
// possible carrier; retaining those words twice is preferable to false provenance.
fn bare_goal_if_inventory_safe(view: &mut View, words: &str) {
    let has_inventory =
        view.memory.as_ref().is_some_and(|m| !m.curated.is_empty() || m.relation_quotes.is_some_and(|n| n > 0));
    if !has_inventory {
        bare_goal_set(&mut view.messages, words);
    }
}

#[cfg(test)]
mod provenance_regressions {
    use super::*;
    use crate::context::Memory;
    fn memory() -> Memory {
        Memory { zones: vec![], cells: vec![], curated: vec![], relation_quotes: Some(1), meter: None }
    }
    #[test]
    fn repair_invalidates_memory() {
        let result = Message::tool_results(vec![Part::ToolResult {
            call_id: "orphan".into(),
            name: None,
            content: vec![Part::text("x")],
            is_error: false,
        }]);
        let mut view =
            View { messages: vec![result], tokens: 0, note: None, memory: Some(memory()), trailing_ephemeral: 0 };
        assert!(!mend_view(&mut view).is_empty());
        assert!(view.memory.is_none());
    }
    #[test]
    fn goal_does_not_invalidate_inventory() {
        let mut view = View {
            messages: vec![Message::user("[goal set] hello")],
            tokens: 0,
            note: None,
            memory: Some(memory()),
            trailing_ephemeral: 0,
        };
        let original = view.messages.clone();
        bare_goal_if_inventory_safe(&mut view, "hello");
        assert_eq!(view.messages, original);
        view.memory = None;
        bare_goal_if_inventory_safe(&mut view, "hello");
        assert_ne!(view.messages, original);
    }
}

/// What the next call will see, announced to the interface: on every call, and
/// when a conversation is loaded, so its numbers are there before the first call.
pub(super) async fn view_now(st: &mut State, extra_tokens: u64) -> View {
    view_with_map(st, extra_tokens, true).await
}

async fn view_with_map(st: &mut State, extra_tokens: u64, announce_map: bool) -> View {
    let specs = offered(st);
    // what is not the history but rides on the request: the system prompt, the tools and `extra_tokens` (the
    // blocks added to this request only)
    let system_tokens = fixed_tokens(&st.system, &specs) + extra_tokens;
    let names: Vec<String> = specs.iter().map(|s| s.name.clone()).collect();
    st.policy.tools(&names);
    let (_, cfg, model) = st.target.get();
    if announce_map {
        // Previewing the view on open/load: keep pin_tails in sync with the protocol without
        // injecting a transient host tail.
        st.policy.pin_tails(
            st.policy.name() == "curator"
                && matches!(cfg.protocol.as_str(), "openai-responses" | "openai-chat" | "copilot"),
        );
        st.policy.host_tail(None);
    }
    let (overhead, has_opaque) = super::window_fit::message_overheads(&st.history, &cfg.protocol, &model, st.tok_ratio);
    st.policy.msg_overhead(overhead);
    let has_images = st.history.iter().any(|m| contains_media(&m.content));
    let view_ratio = if has_opaque || has_images { st.tok_ratio.map(|r| r.max(1.0)) } else { st.tok_ratio };
    // the view never passes the model's window (what it takes less the reply, in estimated tokens through the ratio
    // learned from the provider's counts), nor three quarters of a request refused as too long without a number
    // (0 is no limit: a model switch to one with no ceiling must not keep the last one the policy was given)
    st.policy.window(view_ceiling_with(st, view_ratio).unwrap_or(0));
    if let Some(p) = st.limits.pricing.or_else(|| cfg.pricing_for(&model)) {
        let long_ttl = cfg.extra.get("cache_ttl_1h").and_then(|v| v.as_bool()).unwrap_or(true)
            && super::cache_ttl::wants_long(
                st.pauses.seen(),
                system_tokens.saturating_add(st.history.tokens()),
                st.config.agent.long_cache_over,
                Some(&p),
            );
        let cache_write = if long_ttl { p.write_1h() } else { p.write_5m() };
        let long_above = p.long.map(|t| view_window(t.above, st.tok_ratio));
        st.policy.cache_pricing(p.input, p.cache_read, cache_write, long_above);
    }
    st.policy.history_version(st.history.version());
    let mut failed = None;
    let mut view = match st.policy.view(system_tokens, &st.history).await {
        Ok(v) => {
            // Current-turn images are never silently dropped by policy paging: if tight-window
            // paging evicted a current-turn image, hand the raw history to `window_fit::fit`
            // so admission can recover historical media or fail closed cleanly.
            if current_turn_media_dropped(st, &v.messages) {
                st.view_failed = true;
                View {
                    messages: st.history.to_vec(),
                    tokens: st.history.tokens(),
                    note: None,
                    memory: None,
                    trailing_ephemeral: 0,
                }
            } else {
                st.view_failed = false;
                // what RACE masked or gave back goes to the session record only, after the view is built
                let events = st.policy.race_events();
                if !events.is_empty() {
                    st.session.record_race(events);
                }
                v
            }
        }
        Err(e) => {
            st.view_failed = true;
            failed = Some(format!("{e:#}"));
            notice(&st.events, Level::Warn, format!("context policy failed ({e}); sending what fits the window"));
            View {
                messages: st.history.to_vec(),
                tokens: st.history.tokens(),
                note: None,
                memory: None,
                trailing_ephemeral: 0,
            }
        }
    };
    crate::cpu::run(|| {
        if let Some(n) = &view.note {
            notice(&st.events, Level::Warn, n.clone());
        }
        // a request with a call and no result, or a result and no call, fails on every provider: the view
        // is mended (what it holds stays, as text when it must) and each mend is said once
        let mends = mend_view(&mut view);
        for m in mends {
            if st.mended.insert(m.clone()) {
                notice(&st.events, Level::Warn, format!("history mended before sending: {m}"));
            }
        }
        st.reads.note_view(&view.messages);
        st.outputs.note_view(&view.messages);
        // what repeats the last request is neither copied nor measured again
        let (same, view_bytes) = st.last_sent.compare(&view.messages);
        let history_tokens = st.history.tokens();
        let last = std::mem::replace(&mut st.last_view, (history_tokens, view.tokens));
        st.fit_tokens = None;
        st.est_sent = system_tokens + view.tokens;
        if nexo_providers::wire::on() {
            nexo_providers::wire::note(
                "view",
                serde_json::json!({
                    "policy": st.policy.name(),
                    "history_tokens": history_tokens,
                    "view_tokens": view.tokens,
                    "system_tokens": system_tokens,
                    "ceiling": view_ceiling(st),
                    "ratio": st.tok_ratio,
                    "messages_in_view": view.messages.len(),
                    "messages_total": st.history.len(),
                    "failed": failed,
                    "note": view.note,
                }),
            );
        }
        let (label, detail) =
            crate::context::describe_since(st.policy.as_ref(), history_tokens, view.tokens, Some(last));
        emit(
            &st.events,
            AgentEvent::Context {
                view_tokens: view.tokens,
                history_tokens,
                history_bytes: st.history.bytes(),
                view_bytes,
                messages_in_view: view.messages.len(),
                messages_total: st.history.len(),
                policy: st.policy.name().to_string(),
                note: view.note.clone(),
                label,
                detail: Some(detail),
            },
        );
        if announce_map {
            let (cells, zones) =
                match view.memory.as_ref().and_then(|m| crate::context_map::from_memory(&st.history, m)) {
                    Some(map) => map,
                    None => (crate::context_map::map(&st.history, &view.messages), Vec::new()),
                };
            let calls = crate::context_map::calls(&st.history, &cells, &view.messages, same);
            let call_tokens = crate::context_map::call_tokens(&st.history, &cells);
            emit(&st.events, AgentEvent::ContextMap { cells, zones, calls, call_tokens });
            if let Some(m) = &view.memory {
                let quote_heat = None;
                emit(
                    &st.events,
                    AgentEvent::Curated { items: m.curated.clone(), relation_quotes: m.relation_quotes, quote_heat },
                );
                if let Some(meter) = m.meter.clone() {
                    emit(&st.events, AgentEvent::Meter { meter });
                }
            }
        }
        view
    })
}

fn contains_media(parts: &[Part]) -> bool {
    parts.iter().any(|p| match p {
        Part::Image { .. } => true,
        Part::ToolResult { content, .. } => contains_media(content),
        _ => false,
    })
}

fn collect_media<'a>(parts: &'a [Part], out: &mut Vec<&'a Part>) {
    for p in parts {
        match p {
            Part::Image { .. } => out.push(p),
            Part::ToolResult { content, .. } => collect_media(content, out),
            _ => {}
        }
    }
}

fn current_turn_media_dropped(st: &State, view: &[Message]) -> bool {
    let Some(turn) = st.history.get(st.turn_start..) else { return false };
    let mut want = Vec::new();
    for m in turn {
        collect_media(&m.content, &mut want);
    }
    if want.is_empty() {
        return false;
    }
    // A curator may page text-only messages within a long turn. Its message count is
    // not a source index: comparing an equally long suffix can report lost images
    // even when every current image is still present. Match result images by call ID,
    // and top-level images by their containing message, never by view length.
    // A tool result the model has already answered (a reply of the model follows it) may be
    // paged like any older tool output, behind a recall pointer: that is not a drop. Only the
    // person's images of this turn and results the model has not seen answered yet must stay.
    let answered_before = turn.iter().rposition(|m| m.role == Role::Assistant).unwrap_or(0);
    turn.iter().enumerate().any(|(at, message)| {
        message.content.iter().any(|part| {
            if matches!(part, Part::ToolResult { .. }) && at < answered_before {
                return false;
            }
            let mut expected = Vec::new();
            collect_media(std::slice::from_ref(part), &mut expected);
            if expected.is_empty() {
                return false;
            }
            !view.iter().filter(|m| m.role == message.role).any(|m| match part {
                Part::ToolResult { call_id, .. } => m.content.iter().any(|candidate| {
                    let Part::ToolResult { call_id: id, .. } = candidate else { return false };
                    let mut actual = Vec::new();
                    collect_media(std::slice::from_ref(candidate), &mut actual);
                    id == call_id && actual == expected
                }),
                // Person messages and assistant image blocks retain their original parts;
                // request-only text may be appended, but historical duplicates cannot stand
                // in for a different current message.
                _ => m.content.starts_with(&message.content),
            })
        })
    })
}

/// The words of the project's check command up to its first flag, at most two (`cargo test`); none when there is no
/// check.
fn check_words_of(cwd: &Path) -> Vec<String> {
    match nexo_tools::project::check_command_within(cwd, Some(cwd)) {
        Some(c) => {
            c.command.split_whitespace().take_while(|w| !w.starts_with('-')).take(2).map(str::to_string).collect()
        }
        None => Vec::new(),
    }
}

#[cfg(test)]
mod request_only_tests {
    use super::*;

    #[tokio::test]
    async fn cancelled_directed_item_is_explicitly_rejected_at_incorporation() {
        use nexo_core::agent::{DirectedReply, DirectedResult, ObservationTarget};
        let (tx, rx) = tokio::sync::oneshot::channel();
        let mut item = InboxItem::sent("queued".into(), Vec::new(), true);
        item.directed = Some((
            ObservationTarget { instance_id: "instance".into(), session_id: "session".into(), generation: 0 },
            DirectedReply::new(tx),
        ));
        let cancel = CancellationToken::new();
        assert!(may_incorporate(Some((&item, &cancel))));
        cancel.cancel();
        assert!(!may_incorporate(Some((&item, &cancel))));
        assert_eq!(rx.await.unwrap(), DirectedResult::Rejected("turn cancelled"));
    }

    #[test]
    fn what_rides_on_the_request_only_is_counted_with_the_estimator_of_the_budget() {
        let block = nexo_supervise::watch::hidden_block(&["x".repeat(40_000)]);
        let t = request_only_tokens(&[&block]);
        assert!(t >= 10_000, "{t}");
        assert_eq!(t, nexo_core::message::estimate_tokens(&[Message::user(block)]));
        assert_eq!(request_only_tokens(&[]), 0);
    }

    #[test]
    fn the_levels_above_high_become_a_reasoning_setting_not_none() {
        for (s, e) in [("xhigh", Effort::Xhigh), ("max", Effort::Max), (" MAX ", Effort::Max)] {
            assert_eq!(reasoning_of(&Some(s.into())), Some(ReasoningConfig::Effort(e)), "{s}");
        }
    }
}

#[cfg(test)]
mod task_model_context_tests {
    use super::*;

    #[test]
    fn effective_catalogue_explicit_settings_policy_and_secrets() {
        let mut config = Config::default();
        config.providers.clear();
        let mut explicit = ProviderConfig::default();
        explicit.effort.insert("gpt-6.1-terra".into(), "medium".into());
        explicit.api_key_cmd = Some("secret-command".into());
        let mut removed = ProviderConfig::default();
        removed.models.push("removed-model".into());
        config.explicit_providers = Some([("codex".into(), explicit.clone()), ("removed".into(), removed)].into());
        let mut effective = explicit.clone();
        effective.models.push("gpt-6-astra".into());
        effective.efforts.insert("cached-only-model".into(), vec!["low".into(), "high".into()]);
        effective.effort.insert("preset-only-model".into(), "low".into());
        config.providers.insert("codex".into(), effective);
        let text = task_model_context(&config, "codex", &explicit, "active");
        for s in [
            "Current session target: codex/active",
            "gpt-6.1-terra",
            "gpt-6-astra",
            "cached-only-model=low|high",
            "preset-only-model (default low)",
            "gpt-6.1-terra (default medium)",
            "explicit default unset, effort gpt-6.1-terra=medium",
            "not checked",
            "medium",
            "low",
            "high",
            "cheapest adequate",
            "task takes provider/model/effort",
            "honor the person's choice",
        ] {
            assert!(text.contains(s), "missing {s} in {text}");
        }
        for s in ["removed-model", "secret-command", "Some(", "None"] {
            assert!(!text.contains(s), "unexpected {s} in {text}");
        }
        let changed = task_model_context(&config, "other", &ProviderConfig::default(), "new-active");
        assert!(changed.contains("Current session target: other/new-active"), "{changed}");
        assert!(!changed.contains("codex/active") && !changed.contains("\"active\""), "{changed}");
        let mut matched = config.clone();
        let effective = matched.providers.get("codex").unwrap().clone();
        matched.explicit_providers.as_mut().unwrap().get_mut("codex").unwrap().default_model =
            effective.default_model.clone();
        matched.explicit_providers.as_mut().unwrap().get_mut("codex").unwrap().effort = effective.effort.clone();
        let same = task_model_context(&matched, "codex", &explicit, "active");
        assert!(!same.contains("explicit "), "{same}");
    }

    #[test]
    fn checkpoint_policy_is_not_described_as_a_hard_turn_limit() {
        let mut config = Config::default();
        config.agent.on_limit = OnLimit::Checkpoint;
        config.agent.max_checkpoints = Some(2);
        let text = task_model_context(&config, "p", &ProviderConfig::default(), "m");
        assert!(text.contains("checkpoint interval"), "{text}");
        assert!(text.contains("reset the round count"), "{text}");
        config.agent.max_checkpoints = Some(0);
        let text = task_model_context(&config, "p", &ProviderConfig::default(), "m");
        assert!(text.contains("Main turn tool-round limit"), "{text}");
        assert!(!text.contains("checkpoint interval"), "{text}");
    }

    #[test]
    fn oversized_provider_does_not_hide_later_providers() {
        let mut config = Config::default();
        config.providers.clear();
        config
            .providers
            .insert("a-large".into(), ProviderConfig { models: vec!["x".repeat(20_000)], ..Default::default() });
        config
            .providers
            .insert("z-small".into(), ProviderConfig { models: vec!["useful-model".into()], ..Default::default() });
        let text = task_model_context(&config, "p", &ProviderConfig::default(), "m");
        assert!(text.contains("useful-model"), "{text}");
        assert!(text.contains("Catalogue truncated"));
        assert!(text.len() < 13_000);
    }

    #[test]
    fn catalogue_is_bounded_and_reports_truncation() {
        let mut config = Config::default();
        config.providers.clear();
        config
            .providers
            .insert("large".into(), ProviderConfig { models: vec!["x".repeat(20_000)], ..Default::default() });
        let text = task_model_context(&config, "p", &ProviderConfig::default(), "m");
        assert!(text.len() < 13_000);
        assert!(text.contains("Catalogue truncated"));
        assert!(text.contains("not checked"));
    }

    /// The `task` tool's catalogue shows the levels the one resolver gives: a provider with no saved levels (the
    /// Claude login, xAI) lists them too, and a stale saved list does not cap them.
    #[test]
    fn catalogue_levels_come_from_the_resolver() {
        let mut config = Config::default();
        config.providers.clear();
        let mut oauth = ProviderConfig::new("anthropic", "https://api.anthropic.com", None);
        oauth.models = vec!["claude-opus-5-5".into()];
        oauth.effort.insert("claude-opus-5-5".into(), "xhigh".into());
        config.providers.insert("anthropic-oauth-t".into(), oauth);
        let mut stale = ProviderConfig::new("anthropic", "https://api.anthropic.com", None);
        stale.models = vec!["claude-opus-5-5".into()];
        stale.efforts.insert("claude-opus-5-5".into(), vec!["off".into(), "low".into(), "high".into()]);
        config.providers.insert("anthropic-stale-t".into(), stale);
        let mut xai = ProviderConfig::new("openai-chat", "https://api.x.ai/v1", None);
        xai.models = vec!["grok-4.7".into(), "grok-4.5".into()];
        config.providers.insert("xai-t".into(), xai);
        let text = task_model_context(&config, "xai-t", &ProviderConfig::default(), "grok-4.7");
        assert!(text.contains("claude-opus-5-5=low|medium|high|xhigh|max (default xhigh)"), "{text}");
        assert!(
            text.contains(
                "anthropic-stale-t: models claude-opus-5-5; efforts claude-opus-5-5=low|medium|high|xhigh|max"
            ),
            "{text}"
        );
        assert!(text.contains("grok-4.5=low|medium|high, grok-4.7=low|medium|high|xhigh"), "{text}");
    }

    /// Same shape as a wide preset list: 25 providers, 6 models, small effort maps, a key command that must not appear.
    #[test]
    fn wide_catalogue_lists_every_provider_and_no_secrets() {
        let mut config = Config::default();
        config.providers.clear();
        for i in 0..25 {
            let mut p = ProviderConfig {
                api_key_cmd: Some("secret-command".into()),
                default_model: Some("m0".into()),
                models: (0..6).map(|m| format!("m{m}")).collect(),
                ..Default::default()
            };
            p.efforts.insert("m0".into(), vec!["low".into(), "medium".into(), "high".into()]);
            p.efforts.insert("m1".into(), vec!["low".into(), "high".into()]);
            p.effort.insert("m0".into(), "high".into());
            p.effort.insert("m1".into(), "low".into());
            config.providers.insert(format!("p{i:02}"), p);
        }
        let text = task_model_context(&config, "p00", &ProviderConfig::default(), "m0");
        assert!(!text.contains("secret-command"), "{text}");
        assert!(!text.contains("Some(") && !text.contains("None"), "{text}");
        for i in 0..25 {
            assert!(text.contains(&format!("\np{i:02}: ")), "{text}");
        }
        assert!(text.contains("m0=low|medium|high (default high)"), "{text}");
        assert!(text.contains("not checked"), "{text}");
        let mut fixture = Config::default();
        let mut mock = ProviderConfig::new("mock", "http://mock", None);
        mock.models = vec!["m1".into()];
        fixture.providers.insert("mock".into(), mock);
        let fixture_text = task_model_context(&fixture, "mock", &ProviderConfig::default(), "m1");
        eprintln!("catalogue chars fixture {} wide {}", fixture_text.len(), text.len());
    }
}
