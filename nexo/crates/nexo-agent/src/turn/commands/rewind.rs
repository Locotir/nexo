//! `/rewind`: the history and the files back to an earlier point.

use super::*;

/// Where a rewind to `index` really cuts: never between an assistant's
/// calls and their results, so the kept history stays well-formed.
pub(in crate::turn) fn cut_point(history: &[Message], index: usize) -> usize {
    let mut i = index.min(history.len());
    while i > 0
        && history[i - 1].role == Role::Assistant
        && history[i - 1].has_tool_calls()
        && history.get(i).map(Message::is_tool_results).unwrap_or(true)
    {
        i -= 1;
    }
    i
}

pub(in crate::turn) async fn rewind(state: &Shared, index: usize) {
    let mut st = state.lock().await;
    let keep = cut_point(&st.history, index);
    if let Err(e) = st.session.rewind(keep) {
        if !e.is::<crate::session::NotReopened>() {
            notice(&st.events, Level::Error, format!("cannot rewind the session: {e}"));
            return;
        }
        // The rename committed the rewind; only reopening for subsequent writes failed.
        notice(&st.events, Level::Warn, format!("session rewound, but could not reopen it for saving: {e}"));
        saving(&mut st);
    }
    let dropped = st.history.len().saturating_sub(keep);
    st.history.truncate(keep);
    let restored = restore_files(&mut st, keep);
    // the task list is the one the kept messages left: one set by what was dropped no longer holds
    session_opened(&st);
    st.policy.reset();
    st.view_failed = false;
    st.fit_tokens = None;
    st.last_prompt = None;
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
    st.turn_start = 0;
    st.person_at = 0;
    emit(&st.events, AgentEvent::HistoryCleared);
    emit(
        &st.events,
        AgentEvent::SessionChanged { session_id: st.session.id().to_string(), title: st.session.meta().title.clone() },
    );
    // the view dropped its runs with the history: it is told where each one stands
    for e in sub_resync(&st.jobs.subs()) {
        emit(&st.events, e);
    }
    mail_sync(&st);
    replay_history(&st.events, &st.session, &st.tools, st.history.tokens());
    if !st.history.is_empty() {
        view_now(&mut st, 0).await;
        // a view shown, not sent: the next request finds no cache of it
        st.last_sent.clear();
    }
    let files = match restored.len() {
        0 => String::new(),
        n => {
            let names: Vec<String> =
                restored.iter().take(4).map(|p| p.strip_prefix(&st.cwd).unwrap_or(p).display().to_string()).collect();
            let more = if n > 4 { format!(" and {} more", n - 4) } else { String::new() };
            format!("; {n} file{} put back as they were: {}{more}", if n == 1 { "" } else { "s" }, names.join(", "))
        }
    };
    notice(&st.events, Level::Info, rewound_text(dropped, keep, &files));
}

/// The notice after a rewind; "kept" is said only when something was kept.
pub(in crate::turn) fn rewound_text(dropped: usize, keep: usize, files: &str) -> String {
    let kept = if keep == 0 { String::new() } else { format!(", {keep} kept") };
    format!("rewound: {} dropped{kept}{files}", nexo_core::count(dropped, "message"))
}

/// A file as it is before a write, for a rewind: `Some(None)` when it did not exist, `Some(Some(bytes))`
/// when it was read, and `None` when it could not be read (no checkpoint then: a rewind would delete it).
pub(in crate::turn) fn pre_image(path: &Path) -> Option<Option<Vec<u8>>> {
    match std::fs::read(path) {
        Ok(b) => Some(Some(b)),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Some(None),
        Err(_) => None,
    }
}

/// Puts back every file the agent wrote after `keep` messages as it was before the first
/// such write (a file that did not exist is removed); the checkpoints after `keep` go.
/// Changes made by shell commands are not known and stay.
pub(in crate::turn) fn restore_files(st: &mut State, keep: usize) -> Vec<PathBuf> {
    let mut seen: Vec<PathBuf> = Vec::new();
    for (at, path, before) in &st.checkpoints {
        if *at <= keep || seen.contains(path) {
            continue;
        }
        let done = match before {
            Some(bytes) => std::fs::write(path, bytes),
            None => std::fs::remove_file(path).or_else(|e| {
                if e.kind() == std::io::ErrorKind::NotFound {
                    Ok(())
                } else {
                    Err(e)
                }
            }),
        };
        match done {
            Ok(()) => seen.push(path.clone()),
            Err(e) => notice(&st.events, Level::Warn, format!("could not put back {}: {e}", path.display())),
        }
    }
    st.checkpoints.retain(|(at, _, _)| *at <= keep);
    seen
}
