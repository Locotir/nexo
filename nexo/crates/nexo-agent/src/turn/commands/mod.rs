//! Part of the agent loop; see the parent module.

use super::*;
use nexo_core::message::NO_RESULT;

mod projects;
mod rewind;
mod shared;

pub(super) use projects::*;
pub(super) use rewind::*;
pub(super) use shared::*;

/// The recorded conversation, as the interface would have seen it live:
/// every message, the calls with their outputs, and the session's usage.
pub(super) fn replay_history(events: &EventTx, session: &Session, tools: &ToolSet, history_tokens: u64) {
    emit(events, AgentEvent::HistoryReplay { total: session.messages().len(), history_tokens: Some(history_tokens) });
    let replay = |start: usize, send: &mut dyn FnMut(AgentEvent)| {
        for (index, m) in session.messages().iter().enumerate().skip(start) {
            // a `/loop` prompt's message comes back with its mark, not as the person's
            if let Some(id) = session.looped(index) {
                send(AgentEvent::Loop { id, phase: LoopPhase::Running });
            }
            send(AgentEvent::History { index, message: m.clone() });
            if m.role == Role::Assistant {
                for (id, name, args) in m.tool_calls() {
                    send(AgentEvent::ToolCall {
                        id: id.into(),
                        name: name.into(),
                        args: args.clone(),
                        summary: summary_of(tools, name, args),
                    });
                    if let Some(out) = session.outputs().get(id) {
                        send(AgentEvent::ToolDone { id: id.into(), output: out.clone(), elapsed_ms: 0 });
                    }
                }
            }
        }
    };
    let total = session.messages().len();
    if total >= 2000 && events.observation().wants_preview() {
        let mut tail = Vec::new();
        replay(total - 64, &mut |event| tail.push(event));
        emit(events, AgentEvent::HistoryPreview { events: tail });
    }
    replay(0, &mut |event| emit(events, event));
    emit(
        events,
        AgentEvent::Usage {
            turn: Usage::default(),
            call: session.last_main_usage(),
            session: session.usage(),
            cost_usd: session.cost(),
        },
    );
}

/// Tells the tools the session that is now the conversation, so one that keeps a list for it (`todo`) takes up
/// what its messages and what was saved for it say, and lets go of what it held for the one before.
pub(super) fn session_opened(st: &State) {
    let id = st.session.id();
    for name in st.tools.names() {
        if let Some(t) = st.tools.get(name) {
            t.session_opened(id, st.session.messages());
        }
    }
}

/// Makes `session` the conversation: the interface starts over and gets the replay.
pub(super) fn install_session(st: &mut State, session: Session) {
    // the jobs of the session left behind stop, and none of them is reported to this one
    st.jobs.kill_all();
    st.jobs.take_ended();
    st.jobs.subs().clear();
    // its scratch folder (`$NEXO_TMP`) goes with it
    nexo_tools::bash::wipe_tmp(st.session.id());
    st.session = session;
    session_opened(st);
    crate::context::record(&mut st.session, st.policy.as_ref(), &st.config.context.policy);
    prefix::adopt(st);
    {
        let (p, c, m) = st.target.get();
        st.task_context = super::start::task_model_context(&st.config, &p, &c, &m);
    }
    st.checkpoints.clear();
    st.history.replace_shared(st.session.shared_messages());
    orient::adopt_attached(st);
    st.usage = st.session.usage();
    st.cost = st.session.cost();
    st.policy.reset();
    st.fit_view = None;
    st.view_failed = false;
    st.fit_tokens = None;
    st.last_prompt = None;
    st.tok_ratio = st.session.learned_tok_ratio();
    st.pauses = Default::default();
    st.last_call = None;
    st.last_request = None;
    st.repeats = Default::default();
    st.outputs.clear();
    st.bin_told = crate::bin_hint::told(&st.history);
    st.dbg_told = crate::dbg_hint::told(&st.history);
    st.ask_told = crate::ask_hint::told(&st.history);
    st.ask_again = None;
    st.machine.forget();
    st.hidden.clear();
    st.hidden_told = 0;
    st.noticed.clear();
    st.checked_in = false;
    // `held` stays: only the person's own words lift a stop (a rewind, a /clear or a new session is not a message)
    st.invalidate_directed();
    st.epoch += 1;
    flow::release_slot(st);
    st.turn_start = 0;
    st.page_rounds = None;
    st.person_at = 0;
    st.turns = 0;
    st.goal_log = reopened_goal(&mut st.session, &st.events);
    st.goal = st.session.goal().map(String::from);
    st.goal_state = st.session.goal_state().clone();
    st.goal_wait = st.session.goal_wait().map(String::from);
    st.goal_round = 0;
    st.goal_cost0 = st.cost;
    st.goal_idle = GoalIdle::default();
    st.goal_counts = GoalCounts::new(st.cost);
    st.goal_unread = false;
    st.goal_pending = None;
    st.goal_sleep = None;
    st.goal_tries = GoalTries::default();
    let mounted = st.session.mounted_projects().to_vec();
    let changed = mounted != st.mounted_projects;
    st.mounted_projects = mounted;
    *st.mounted_mirror.lock().unwrap_or_else(|e| e.into_inner()) = st.mounted_projects.clone();
    // told only when the set changes, as at start: an unchanged empty set is no news
    if changed {
        emit(&st.events, AgentEvent::ProjectsMounted { slugs: st.mounted_projects.clone() });
    }
    emit(&st.events, AgentEvent::HistoryCleared);
    emit(
        &st.events,
        AgentEvent::SessionChanged { session_id: st.session.id().to_string(), title: st.session.meta().title.clone() },
    );
    mail_sync(st);
    emit_goal(st);
}

/// A session that stopped between its last calls and their results (closed, killed, cut off): the
/// calls are answered with the output that was saved for them, or with [`NO_RESULT`] (a kill can come after the
/// tool ran), and the answer is saved, so the history goes on as every protocol takes it instead of failing each
/// request after.
pub(super) fn close_open_calls(st: &mut State) {
    let calls: Vec<(String, String, Value)> = match st.history.last() {
        Some(m) if m.role == Role::Assistant => {
            m.tool_calls().map(|(i, n, a)| (i.to_string(), n.to_string(), a.clone())).collect()
        }
        _ => Vec::new(),
    };
    if calls.is_empty() {
        repair_history(st);
        return;
    }
    let mut lost = 0;
    let archive = nexo_core::paths::cache_dir().join("intake");
    let results = calls.iter().map(|(id, name, _)| {
        // an empty one can be a line whose text went with a result that is damaged: that is no answer
        let saved = st.session.outputs().get(id).filter(|o| !o.content.is_empty());
        lost += usize::from(saved.is_none());
        let text = saved.map_or(NO_RESULT, |o| o.content.as_str());
        // a long one is bounded as when a call ends
        let capped = crate::intake::cap_at_intake(name, text, &archive, crate::intake::DEFAULT_CAP_CHARS);
        Part::ToolResult {
            call_id: id.clone(),
            name: Some(name.clone()),
            content: vec![Part::text(capped.unwrap_or_else(|| text.to_string()))],
            is_error: saved.is_none_or(|o| o.is_error),
        }
    });
    let msg = Message::tool_results(results.collect());
    st.history.push(msg.clone());
    let _ = st.session.append(&msg);
    saving(st);
    if lost > 0 {
        notice(
            &st.events,
            Level::Warn,
            format!("the session ended before the result of {lost} tool call(s) was saved: they may have run, so check before repeating them"),
        );
    }
    repair_history(st);
}

/// Repair the source history once, not only the temporary request view.
fn repair_history(st: &mut State) {
    // The usual case needs no owned copy of the conversation.
    if nexo_core::message::is_well_formed(&st.history) {
        return;
    }
    let (messages, fixes) = nexo_core::message::well_formed(st.history.to_vec());
    match st.session.reset_with(&messages) {
        Ok(()) => {
            st.history.replace(messages);
            st.page_rounds = None;
            st.policy.reset();
            for fix in fixes {
                notice(&st.events, Level::Warn, format!("history repaired and saved: {fix}"));
            }
        }
        Err(e) => notice(&st.events, Level::Warn, format!("cannot save repaired history: {e}")),
    }
    saving(st);
}

pub(super) async fn resume_session(state: &Shared, id: &str) {
    {
        let st = state.lock().await;
        if id == st.session.id() && !st.session.is_lost() {
            // a second copy would drop the lock this one holds when it replaced it (a lost session holds none)
            notice(&st.events, Level::Info, format!("session {id} is the one in use"));
            return;
        }
    }
    // The file is read and claimed with the state unlocked: the jobs, mail and sub-agents that need it meanwhile
    // are not held for the read. Commands are handled one at a time, so the session in use is still the one
    // checked above when the lock is taken again.
    // taken before anything is spent: a session another nexo writes is not resumed here
    let wanted = id.to_string();
    let opened = tokio::task::spawn_blocking(move || Session::open(&wanted).and_then(|mut s| s.claim().map(|_| s)))
        .await
        .unwrap_or_else(|e| Err(anyhow::anyhow!("the read did not finish: {e}")));
    let mut st = state.lock().await;
    match opened {
        Ok(s) => {
            skipped_note(&st.events, id, &s);
            install_session(&mut st, s);
            drop(st);
            restore_model(state, false).await;
            let mut st = state.lock().await;
            replay_history(&st.events, &st.session, &st.tools, st.history.tokens());
            close_open_calls(&mut st);
            if !st.history.is_empty() {
                super::saved_state::load(&mut st);
                view_now(&mut st, 0).await;
                // a view shown, not sent: the next request finds no cache of it
                st.last_sent.clear();
            }
        }
        Err(e) => notice_failure(
            &st.events,
            format!("Could not resume session {id}"),
            e,
            &["See your sessions with `/resume`."],
        ),
    }
}

/// `/fork`: a new session from this one up to before message `index` (all of it when None), and
/// the conversation moves to it. The session left behind stays as it was.
pub(super) async fn fork_session(state: &Shared, index: Option<usize>) {
    let mut st = state.lock().await;
    let keep = index.map(|i| cut_point(&st.history, i)).unwrap_or(st.history.len());
    let from = st.session.id().to_string();
    match st.session.fork(keep) {
        Ok(s) => {
            install_session(&mut st, s);
            replay_history(&st.events, &st.session, &st.tools, st.history.tokens());
            close_open_calls(&mut st);
            if !st.history.is_empty() {
                super::saved_state::tell_rebuild(&st, None);
                view_now(&mut st, 0).await;
                // a view shown, not sent: the next request finds no cache of it
                st.last_sent.clear();
            }
            let id = st.session.id().to_string();
            notice(&st.events, Level::Info, format!("forked {from} into {id} (/resume tree to jump back)"));
        }
        Err(e) => notice(&st.events, Level::Error, format!("cannot fork the session: {e}")),
    }
}

/// Moves a recorded session to the trash; the one in use stays (it is still being written).
pub(super) async fn delete_session(state: &Shared, id: &str) {
    let events = {
        let st = state.lock().await;
        if st.session.id() == id {
            notice(&st.events, Level::Warn, "this is the session in use: /clear first, then delete it");
            return;
        }
        st.events.clone()
    };
    // The title is read as the list reads it (not the whole conversation), and the file moves, with the state
    // unlocked: a running turn is not held for either. Commands are handled one at a time, so the session in use
    // is still the one checked above.
    let doomed = id.to_string();
    let done = tokio::task::spawn_blocking(move || {
        let title = crate::session::meta_in(&crate::session::dir(), &doomed).map(|m| m.title).unwrap_or_default();
        crate::session::trash(&doomed).map(|_| title)
    })
    .await;
    match done {
        Ok(Ok(title)) => emit(&events, AgentEvent::SessionDeleted { id: id.to_string(), title }),
        Ok(Err(e)) => notice(&events, Level::Error, format!("cannot delete: {e}")),
        Err(e) => notice(&events, Level::Error, format!("cannot delete: {e}")),
    }
}

pub(super) async fn export(state: &Shared, path: Option<PathBuf>, format: Option<String>) {
    use crate::export::{render, Format};
    let st = state.lock().await;
    let format = match (&format, &path) {
        (Some(f), _) => Format::parse(f).unwrap_or(Format::Markdown),
        (None, Some(p)) => Format::of_path(p),
        (None, None) => Format::Markdown,
    };
    let path = match path {
        Some(p) if p.is_absolute() => p,
        Some(p) => st.cwd.join(p),
        None => st.session.export_path().with_extension(format.extension()),
    };
    // secrets are always taken out of what the interface writes; `nexo export --no-redact` is the opt-out
    let text = render(&st.session, format, true, &|name, args| summary_of(&st.tools, name, args));
    let written =
        path.parent().map(std::fs::create_dir_all).unwrap_or(Ok(())).and_then(|_| std::fs::write(&path, text));
    match written {
        Ok(()) => notice(&st.events, Level::Info, format!("exported to {}", path.display())),
        Err(e) => notice(&st.events, Level::Error, format!("cannot export to {}: {e}", path.display())),
    }
}

pub(super) async fn clear(state: &Shared) {
    let mut st = state.lock().await;
    let (provider, _, model) = st.target.get();
    nexo_tools::bash::wipe_tmp(st.session.id());
    let old_cwd = st.cwd.clone();
    let old_sid = st.session.id().to_string();
    tokio::task::spawn_blocking(move || cleanup_git_checkpoints(&old_cwd, &old_sid));
    st.session = match Session::create(&st.cwd, &provider, &model) {
        Ok(s) => s,
        Err(e) => {
            notice(&st.events, Level::Warn, format!("the session is not being saved: {e}"));
            Session::ephemeral(&st.cwd, &provider, &model)
        }
    };
    {
        let s = &mut *st;
        s.prefix = prefix::fresh(&mut s.session, &s.cwd, &s.config.agent, &s.tools);
    }
    {
        let s = &mut *st;
        crate::context::record(&mut s.session, s.policy.as_ref(), &s.config.context.policy);
    }
    session_opened(&st);
    st.system = full_system(&st);
    st.history.clear();
    st.checkpoints.clear();
    st.policy.reset();
    st.fit_view = None;
    st.view_failed = false;
    st.fit_tokens = None;
    st.last_prompt = None;
    st.tok_ratio = st.session.learned_tok_ratio();
    st.pauses = Default::default();
    st.last_call = None;
    st.last_request = None;
    st.repeats = Default::default();
    st.outputs.clear();
    st.bin_told = crate::bin_hint::told(&st.history);
    st.dbg_told = crate::dbg_hint::told(&st.history);
    st.ask_told = crate::ask_hint::told(&st.history);
    st.ask_again = None;
    st.machine.forget();
    st.hidden.clear();
    st.hidden_told = 0;
    st.noticed.clear();
    st.checked_in = false;
    st.invalidate_directed();
    st.epoch += 1;
    flow::release_slot(&st);
    st.reads.clear();
    st.outputs.clear();
    st.digests.clear();
    st.inbox.clear();
    st.usage = Usage::default();
    st.cost = 0.0;
    st.turn_start = 0;
    st.page_rounds = None;
    st.person_at = 0;
    st.turns = 0;
    let had_goal = st.goal.take().is_some();
    st.goal_round = 0;
    st.goal_log = GoalLog::default();
    st.goal_state = GoalState::Active;
    st.goal_wait = None;
    st.goal_unread = false;
    st.goal_pending = None;
    st.goal_sleep = None;
    st.goal_tries = GoalTries::default();
    let had_projects = !st.mounted_projects.is_empty();
    st.mounted_projects.clear();
    st.mounted_mirror.lock().unwrap_or_else(|e| e.into_inner()).clear();
    if had_projects {
        emit(&st.events, AgentEvent::ProjectsMounted { slugs: Vec::new() });
    }
    if had_goal {
        emit_goal(&st);
    }
    emit(
        &st.events,
        AgentEvent::Ready {
            session_id: st.session.id().to_string(),
            provider,
            model,
            cwd: st.cwd.clone(),
            permission_mode: st.perm.mode,
        },
    );
    emit(&st.events, AgentEvent::HistoryCleared);
    emit(&st.events, AgentEvent::SessionChanged { session_id: st.session.id().to_string(), title: String::new() });
    mail_sync(&st);
}

/// A `!` command: run outside the model's view, its output shown. A mask alone shows the value it stands for, and one
/// in a command is its value there.
pub(super) fn run_shell(cwd: PathBuf, typed: String, events: EventTx) {
    use nexo_core::secrets::Typed;
    let command = match nexo_core::secrets::typed(&typed) {
        Typed::Run(c) => c,
        Typed::Show(output) => {
            return emit(&events, AgentEvent::ShellOutput { command: typed, output, exit_code: Some(0) });
        }
        Typed::No(output) => {
            return emit(&events, AgentEvent::ShellOutput { command: typed, output, exit_code: None });
        }
    };
    tokio::spawn(async move {
        let shell = nexo_core::shell::shell();
        let run =
            tokio::process::Command::new(&shell.program).args(shell.args_for(&command)).current_dir(&cwd).output();
        let (output, exit_code) = match tokio::time::timeout(Duration::from_secs(120), run).await {
            Ok(Ok(o)) => {
                let mut s = String::from_utf8_lossy(&o.stdout).to_string();
                let err = String::from_utf8_lossy(&o.stderr);
                if !err.trim().is_empty() {
                    if !s.is_empty() && !s.ends_with('\n') {
                        s.push('\n');
                    }
                    s.push_str(&err);
                }
                (s, o.status.code())
            }
            Ok(Err(e)) => (format!("cannot run: {e}"), None),
            Err(_) => ("timed out after 120 s".to_string(), None),
        };
        let output = if output.chars().count() > SHELL_CHARS {
            let head: String = output.chars().take(SHELL_CHARS / 2).collect();
            let tail: String =
                output.chars().rev().take(SHELL_CHARS / 2).collect::<Vec<_>>().into_iter().rev().collect();
            format!("{head}\n[... output shortened ...]\n{tail}")
        } else {
            output
        };
        emit(&events, AgentEvent::ShellOutput { command: typed, output, exit_code });
    });
}

#[cfg(test)]
mod rewound_tests;
