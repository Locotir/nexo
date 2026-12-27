use super::*;

pub(in crate::turn) fn summary_of(tools: &ToolSet, name: &str, args: &Value) -> String {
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
pub(in crate::turn) fn live_summary_of(
    tools: &ToolSet,
    jobs: &nexo_core::jobs::Jobs,
    name: &str,
    args: &Value,
) -> String {
    match tools.get(name) {
        Some(t) => t.summary_live(args, jobs),
        None => summary_of(tools, name, args),
    }
}

/// The name a session goes by in the mailbox: its title, else the folder it works in.
pub(in crate::turn) fn mail_name(title: &str, cwd: &Path) -> String {
    let t = title.trim();
    if !t.is_empty() {
        return t.chars().take(40).collect();
    }
    cwd.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| "nexo".into())
}

/// The mailbox follows the session when it changes (resumed, forked, cleared, renamed).
pub(in crate::turn) fn mail_sync(st: &State) {
    if let Some(m) = &st.mail {
        m.rebind(st.session.id(), &mail_name(&st.session.meta().title, &st.cwd));
    }
}

/// Items done out of the total in a `todo` call's `items`; None for a call that only shows the list.
pub(in crate::turn) fn todo_counts(args: &Value) -> Option<(u16, u16)> {
    let items = args.get("items")?.as_array()?;
    let done = items
        .iter()
        .filter(|i| matches!(i.get("status").and_then(Value::as_str), Some("done") | Some("completed")))
        .count();
    Some((done.min(u16::MAX as usize) as u16, items.len().min(u16::MAX as usize) as u16))
}

/// Outcome of a spawned turn task: either a normal turn end or a `user_prompt_submit` hook block before start.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(in crate::turn) enum TurnResult {
    Ended(TurnEnd),
    Blocked,
}

enum PrepOutcome {
    Ready,
    Cancelled,
    Blocked,
}

/// Hands mails to the model as one message that is not the person's: the host has them as delivered (receipts go
/// out, `MailDelivered`), and the first answer of the turn marks them read.
pub(in crate::turn) async fn deliver_mails(
    state: &Shared,
    mails: Vec<Mail>,
    cancel: CancellationToken,
) -> JoinHandle<TurnResult> {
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

/// Starts a request the person wrote: the UserPromptSubmit hooks run inside the turn task so the command loop
/// keeps taking Esc and new messages while hooks run.
pub(in crate::turn) async fn start_prompt(
    state: &Shared,
    text: String,
    attachments: Vec<Attachment>,
    ultracode: bool,
    cancel: CancellationToken,
) -> JoinHandle<TurnResult> {
    start_prompt_item(state, text, attachments, ultracode, cancel, None).await
}

pub(in crate::turn) async fn start_prompt_item(
    state: &Shared,
    text: String,
    attachments: Vec<Attachment>,
    ultracode: bool,
    cancel: CancellationToken,
    item: Option<InboxItem>,
) -> JoinHandle<TurnResult> {
    start_hooked_prompt(state, text, attachments, ultracode, cancel, item, true).await
}

/// Commit an admitted scheduled prompt after its cancelable hook completes.
pub(in crate::turn) async fn begin_scheduled_turn(
    state: &Shared,
    text: String,
    person: bool,
    looped: u64,
    cancel: CancellationToken,
    hook_context: Vec<String>,
) -> JoinHandle<TurnResult> {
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
            run_prompt_hook: false,
            looped: Some(looped),
        },
        cancel,
    )
    .await
}

pub(in crate::turn) async fn start_hooked_prompt(
    state: &Shared,
    text: String,
    attachments: Vec<Attachment>,
    ultracode: bool,
    cancel: CancellationToken,
    item: Option<InboxItem>,
    person: bool,
) -> JoinHandle<TurnResult> {
    begin_turn(
        state,
        TurnInput {
            text,
            attachments,
            person,
            ultracode,
            item,
            untrusted: false,
            hook_context: Vec::new(),
            run_prompt_hook: true,
            looped: None,
        },
        cancel,
    )
    .await
}

/// Starts a turn on a message that is not the person's own words (mail, the goal loop, a job note, the
/// supervisor's resume): what nexo adds follows the text, as it always did.
pub(in crate::turn) async fn start_turn(
    state: &Shared,
    text: String,
    attachments: Vec<Attachment>,
    cancel: CancellationToken,
) -> JoinHandle<TurnResult> {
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
            run_prompt_hook: false,
            looped: None,
        },
        cancel,
    )
    .await
}

/// Monitor output is external data, never a source of implicit resource or file requests.
pub(in crate::turn) async fn start_monitor_turn(
    state: &Shared,
    text: String,
    cancel: CancellationToken,
) -> JoinHandle<TurnResult> {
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
            run_prompt_hook: false,
            looped: None,
        },
        cancel,
    )
    .await
}

/// Starts a turn on ``text``. When the person wrote it (``person``), everything nexo adds (shared memory, hook
/// context, ended jobs, MCP resources, the start note, the files attached) goes first and their words come last,
/// under `PERSON_MARK`: the request is the last thing the model reads, and nothing a file says comes after it.
///
/// The work before the first model call (hooks, mentions, the project's check, the message) runs in the turn's own
/// task: the loop takes commands meanwhile, so a message sent then is queued (and said to be) and Esc stops it.
pub(in crate::turn) struct TurnInput {
    text: String,
    attachments: Vec<Attachment>,
    person: bool,
    ultracode: bool,
    item: Option<InboxItem>,
    untrusted: bool,
    hook_context: Vec<String>,
    run_prompt_hook: bool,
    /// The `/loop` prompt this run comes from (None: anything else); the session records it with the message.
    looped: Option<u64>,
}

pub(in crate::turn) async fn begin_turn(
    state: &Shared,
    input: TurnInput,
    cancel: CancellationToken,
) -> JoinHandle<TurnResult> {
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
        match prepare_turn(&state, input, &cancel).await {
            PrepOutcome::Ready => {}
            PrepOutcome::Cancelled => return TurnResult::Ended(TurnEnd::Interrupted),
            PrepOutcome::Blocked => return TurnResult::Blocked,
        }
        let end = run_turn(state.clone(), cancel).await;
        sync_session(&state).await;
        orient::worked(&mut state.lock().await.worked, from, SystemTime::now());
        TurnResult::Ended(end)
    })
}

/// Asks again for the reply a failed turn did not get. The turn goes on where it was: its request and the tool results
/// it had are in the history already, so nothing is added but the note of the jobs that ended since.
pub(in crate::turn) async fn ask_again(state: &Shared, cancel: CancellationToken) -> JoinHandle<TurnResult> {
    {
        let mut st = state.lock().await;
        preparing(&st.events, PREP_GOAL_NEXT);
        if let Some(m) = &st.mail {
            m.set_idle(false);
        }
        st.noticed.clear();
        st.turns += 1;
        st.ck_stop = None;
        st.failure = None;
        end_wait(&mut st);
        st.reply_boost = 1;
        // the request is in the history: a stop of the person is recorded against it
        st.request_in = true;
    }
    let state = state.clone();
    tokio::spawn(async move {
        let from = SystemTime::now();
        take_inbox(&state, &cancel).await;
        let end = run_turn(state.clone(), cancel).await;
        sync_session(&state).await;
        orient::worked(&mut state.lock().await.worked, from, SystemTime::now());
        TurnResult::Ended(end)
    })
}

/// Persists buffered session log data to disk off the state mutex.
pub(in crate::turn) async fn sync_session(state: &Shared) {
    let handle = state.lock().await.session.sync_handle();
    if let Some(file) = handle {
        let _ = tokio::task::spawn_blocking(move || {
            let _ = file.sync_data();
        })
        .await;
    }
}

/// Schedules a non-blocking `sync_data()` at a tool-round boundary so durability does not stall the next round.
pub(in crate::turn) async fn sync_session_bg(state: &Shared) {
    let handle = state.lock().await.session.sync_handle();
    if let Some(file) = handle {
        tokio::task::spawn_blocking(move || {
            let _ = file.sync_data();
        });
    }
}

/// Returns a cancelled person message to the front of `st.inbox` so Esc during preparation never loses it.
async fn return_cancelled_to_inbox(
    state: &Shared,
    typed: String,
    attachments: Vec<Attachment>,
    person: bool,
    ultracode: bool,
    mut item: Option<InboxItem>,
) {
    let mut st = state.lock().await;
    if let Some((_, reply)) = item.as_mut().and_then(|i| i.directed.take()) {
        reply.resolve(nexo_core::agent::DirectedResult::Rejected("turn cancelled"));
        return;
    }
    if person && !ultracode {
        let restored = match item {
            Some(mut it) => {
                it.text = typed;
                it.attachments = attachments;
                it
            }
            None => InboxItem::sent(typed, attachments, false),
        };
        st.inbox.push_front(restored);
        emit(&st.events, AgentEvent::Queued { pending: st.inbox.len() });
    }
}

/// What `begin_turn` does before the turn's rounds: the message the model reads, in the history.
async fn prepare_turn(state: &Shared, input: TurnInput, cancel: &CancellationToken) -> PrepOutcome {
    let TurnInput {
        text,
        attachments,
        person,
        ultracode,
        mut item,
        untrusted,
        mut hook_context,
        run_prompt_hook,
        looped,
    } = input;
    let typed = text.clone();
    if run_prompt_hook {
        let o = fire_cancellable(state, "user_prompt_submit", None, serde_json::json!({"prompt": &text}), cancel).await;
        if o.cancelled || cancel.is_cancelled() {
            return_cancelled_to_inbox(state, typed, attachments, person, ultracode, item).await;
            return PrepOutcome::Cancelled;
        }
        if let Some(why) = o.blocked {
            if let Some((_, reply)) = item.as_mut().and_then(|i| i.directed.take()) {
                reply.resolve(nexo_core::agent::DirectedResult::Rejected("blocked by hook"));
            }
            let st = state.lock().await;
            notice(&st.events, Level::Warn, format!("your message was not sent: a hook stopped it ({why})"));
            return PrepOutcome::Blocked;
        }
        hook_context.extend(o.context);
    }
    // the first list of a provider and the window of a local server are known before the first request is made
    tokio::select! {
        _ = async {
            let refresh = state.lock().await.startup_list.take();
            if let Some(refresh) = refresh {
                let _ = tokio::time::timeout(std::time::Duration::from_secs(3), refresh).await;
            }
            crate::turn::background::learn_local_window(state, true).await;
        } => {}
        _ = cancel.cancelled() => {
            return_cancelled_to_inbox(state, typed, attachments, person, ultracode, item).await;
            return PrepOutcome::Cancelled;
        }
    }
    // @server:uri mentions become the resources they name (read before the state is taken)
    let hub = state.lock().await.mcp.clone();
    if let Some(h) = &hub {
        // servers still connecting from the start of the session: their tools come with this request
        tokio::select! {
            _ = h.ready() => {}
            _ = cancel.cancelled() => {
                return_cancelled_to_inbox(state, typed, attachments, person, ultracode, item).await;
                return PrepOutcome::Cancelled;
            }
        }
    }
    let text = match &hub {
        Some(h) if !untrusted => tokio::select! {
            expanded = h.expand_mentions(text) => expanded,
            _ = cancel.cancelled() => {
                return_cancelled_to_inbox(state, typed, attachments, person, ultracode, item).await;
                return PrepOutcome::Cancelled;
            }
        },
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
        let search = tokio::task::spawn_blocking(move || {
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
        });
        tokio::select! {
            res = search => res.unwrap_or_default(),
            _ = cancel.cancelled() => {
                return_cancelled_to_inbox(state, typed, attachments, person, ultracode, item).await;
                return PrepOutcome::Cancelled;
            }
        }
    };
    // the project's check runs once, before the request is built, so its result comes with it
    let check = if untrusted { None } else { orient::start_check(state, cancel, found.code, found.sources).await };
    if cancel.is_cancelled() {
        return_cancelled_to_inbox(state, typed, attachments, person, ultracode, item).await;
        return PrepOutcome::Cancelled;
    }
    // what the machine has for the programs and config the person names (nothing while its index is not built)
    let machine =
        if person && !marked_by_nexo(&typed) { orient::machine_found(state, &typed).await } else { Vec::new() };
    // Capture a shadow Git checkpoint before the person's turn mutates files so `/rewind` can also undo
    // shell edits cleanly without touching `.git/index` or `HEAD`.
    if person {
        let (ckpt_cwd, ckpt_sid, ckpt_idx) = {
            let st = state.lock().await;
            (st.cwd.clone(), st.session.id().to_string(), st.history.len())
        };
        let ckpt = tokio::task::spawn_blocking(move || {
            super::commands::capture_git_checkpoint(&ckpt_cwd, &ckpt_sid, ckpt_idx);
        });
        tokio::select! {
            _ = tokio::time::timeout(Duration::from_secs(2), ckpt) => {}
            _ = cancel.cancelled() => {
                return_cancelled_to_inbox(state, typed, attachments, person, ultracode, item).await;
                return PrepOutcome::Cancelled;
            }
        }
    }
    {
        let mut st = state.lock().await;
        if cancel.is_cancelled() {
            drop(st);
            return_cancelled_to_inbox(state, typed, attachments, person, ultracode, item).await;
            return PrepOutcome::Cancelled;
        }
        if let Some(item) = &item {
            if let Some((target, reply)) = &item.directed {
                if !st.target_matches(target) {
                    reply.resolve(nexo_core::agent::DirectedResult::Rejected("observation changed"));
                    return PrepOutcome::Cancelled;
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
            for w in h.take_warnings() {
                notice(&st.events, Level::Warn, w);
            }
        }
        // the prompt file may have changed since the last request
        // a turn is under way: mail waits for the next idle point
        if let Some(m) = &st.mail {
            m.set_idle(false);
        }
        st.system = full_system(&st);
        st.turn_start = st.history.len();
        st.page_rounds = None;
        st.person_turn_version = person.then(|| st.history.version());
        st.person_at = st.turn_start;
        st.turn_words_tokens = 0;
        st.request_in = false;
        st.goal_idle.changed = false;
        st.noticed.clear();
        st.turns += 1;
        st.ck_stop = None;
        st.failure = None;
        end_wait(&mut st);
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
        st.loop_mark = looped;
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
                drop(st);
                return_cancelled_to_inbox(state, typed, attachments, person, ultracode, item).await;
                return PrepOutcome::Cancelled;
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
                return PrepOutcome::Cancelled;
            }
        }
        st.loop_mark = None;
        st.request_in = true;
        if let Some((_, reply)) = item.as_mut().and_then(|i| i.directed.take()) {
            reply.resolve(nexo_core::agent::DirectedResult::Accepted);
        }
    }
    PrepOutcome::Ready
}
