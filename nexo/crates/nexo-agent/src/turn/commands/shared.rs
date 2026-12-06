//! `/shared-memory`: what other sessions know, readied for the next request.

use super::*;

/// Readies what session `id` knows (bearing on `focus`, or on its goal or title) to go with the next request.
pub(in crate::turn) async fn share_memory(state: &Shared, id: Option<String>, focus: Option<String>) {
    let (events, id, room) = {
        let mut st = state.lock().await;
        let Some(id) = id else {
            st.shared.clear();
            emit(&st.events, AgentEvent::MemoryShared { pending: Vec::new() });
            return;
        };
        if st.session.id() == id {
            notice(&st.events, Level::Warn, "that is this session: its memory is already here");
            return;
        }
        // what already waits (other than this session, which is read again) uses part of the one share's room
        let room = room_left(&st, std::slice::from_ref(&id));
        if room < MIN_SHARE_TOKENS {
            notice(&st.events, Level::Warn, ROOM_USED_UP);
            return;
        }
        (st.events.clone(), id, room)
    };
    // the other session's file is read with the state unlocked
    let read = recall_sessions(vec![id.clone()], focus, room).await.pop().map(|(_, r)| r);
    match read {
        Some(Ok(Some((title, block)))) => {
            let mut st = state.lock().await;
            st.shared.retain(|(i, _, _)| *i != id);
            st.shared.push((id, title, block));
            emit_pending(&st);
        }
        Some(Ok(None)) => notice(&events, Level::Info, format!("session {id} holds nothing to share")),
        Some(Err(e)) => notice(&events, Level::Error, e),
        None => {}
    }
}

/// Readies what each of several sessions knows to go with the next request, next to what already waits from other
/// sessions (as `share_memory` does). One share's room ([`SHARE_TOKENS`]) is divided among them and what waits, so
/// all of it together is no larger than one share was, however the shares were asked for.
pub(in crate::turn) async fn share_memories(state: &Shared, ids: Vec<String>) {
    let (events, ids, each) = {
        let st = state.lock().await;
        let here = st.session.id().to_string();
        let mut ids: Vec<String> = ids.into_iter().fold(Vec::new(), |mut all, id| {
            if id != here && !all.contains(&id) {
                all.push(id);
            }
            all
        });
        if ids.is_empty() {
            notice(&st.events, Level::Warn, "no other session to take memory from");
            return;
        }
        let room = room_left(&st, &ids);
        let most = MAX_SHARED_SESSIONS.min(room / MIN_SHARE_TOKENS);
        if most == 0 {
            notice(&st.events, Level::Warn, ROOM_USED_UP);
            return;
        }
        if ids.len() > most {
            notice(
                &st.events,
                Level::Warn,
                format!("taking the first {most} sessions: the room does not stretch further"),
            );
            ids.truncate(most);
        }
        let each = room / ids.len();
        (st.events.clone(), ids, each)
    };
    // the sessions' files are read with the state unlocked
    let mut taken = Vec::new();
    for (id, read) in recall_sessions(ids, None, each).await {
        match read {
            Ok(Some((title, block))) => taken.push((id, title, block)),
            Ok(None) => notice(&events, Level::Info, format!("session {id} holds nothing to share")),
            Err(e) => notice(&events, Level::Error, e),
        }
    }
    if taken.is_empty() {
        return;
    }
    let mut st = state.lock().await;
    st.shared.retain(|(i, _, _)| !taken.iter().any(|(t, _, _)| t == i));
    st.shared.extend(taken);
    emit_pending(&st);
}

/// What is left of one share's room once the blocks waiting for sessions other than `replacing` are counted.
pub(in crate::turn) fn room_left(st: &State, replacing: &[String]) -> usize {
    let used: usize =
        st.shared.iter().filter(|(i, _, _)| !replacing.contains(i)).map(|(_, _, b)| crate::brief::tokens(b)).sum();
    SHARE_TOKENS.saturating_sub(used)
}

pub(in crate::turn) const ROOM_USED_UP: &str =
    "the room for shared memory is used up: `/shared-memory off` clears what waits";

/// The interface is told which sessions' memory waits and how large each block is.
pub(in crate::turn) fn emit_pending(st: &State) {
    let pending = st.shared.iter().map(|(i, t, b)| (i.clone(), t.clone(), crate::brief::tokens(b))).collect();
    emit(&st.events, AgentEvent::MemoryShared { pending });
}

/// [`recall_session`] for each of `ids`, read on a blocking thread so the state lock is not held while the files
/// are. A read that did not finish is told as that session's error.
pub(in crate::turn) async fn recall_sessions(
    ids: Vec<String>,
    focus: Option<String>,
    budget: usize,
) -> Vec<(String, Result<Option<(String, String)>, String>)> {
    let read = ids.clone();
    let done = tokio::task::spawn_blocking(move || {
        read.into_iter()
            .map(|id| {
                let got = recall_session(&id, focus.clone(), budget);
                (id, got)
            })
            .collect::<Vec<_>>()
    })
    .await;
    done.unwrap_or_else(|e| {
        ids.into_iter()
            .map(|id| (id.clone(), Err(format!("cannot read session {id}: the read did not finish: {e}"))))
            .collect()
    })
}

/// What session `id` knows, bearing on `focus` (else its goal or title), within about `budget` tokens: its
/// title and the block that names it. Ok(None) when it holds nothing; Err is the words for the person.
pub(in crate::turn) fn recall_session(
    id: &str,
    focus: Option<String>,
    budget: usize,
) -> Result<Option<(String, String)>, String> {
    let other = crate::session::Session::open(id).map_err(|e| format!("cannot read session {id}: {e}"))?;
    let title = other.meta().title.clone();
    let focus = focus
        .or_else(|| other.goal_original().map(str::to_string))
        .or_else(|| {
            other.goal().and_then(|g| {
                if g.starts_with(GOAL_BRIEF_HEAD) {
                    goal_set_words(other.messages()).or_else(|| Some(g.to_string()))
                } else {
                    Some(g.to_string())
                }
            })
        })
        .unwrap_or_default();
    let cwd = other.meta().cwd.clone();
    Ok(crate::brief::recall(id, &title, &focus, other.messages(), &cwd, budget).map(|(block, _)| (title, block)))
}

/// User-facing operations on the same locked coordination store used by the tools.
pub(in crate::turn) async fn read_shared_memory(state: &Shared, since: u64) {
    let st = state.lock().await;
    match crate::share::read_since(since) {
        Ok(entries) if entries.is_empty() => {
            notice(&st.events, Level::Info, "No shared memory entries after this epoch.")
        }
        Ok(entries) => notice(
            &st.events,
            Level::Info,
            format!("Shared memory (continue after the last epoch):\n{}", crate::share::block(&entries)),
        ),
        Err(e) => notice(&st.events, Level::Error, format!("cannot read shared memory: {e}")),
    }
}

pub(in crate::turn) async fn append_shared_memory(state: &Shared, text: &str) {
    let st = state.lock().await;
    match crate::share::append(st.session.id(), text) {
        Ok(entry) => notice(&st.events, Level::Info, format!("Shared: {}", crate::share::block(&[entry]))),
        Err(e) => notice(&st.events, Level::Error, format!("cannot write shared memory: {e}")),
    }
}

/// How much of another session one share brings, at most (tokens).
pub(in crate::turn) const SHARE_TOKENS: usize = 4000;

/// Most sessions one share takes: each keeps at least this many tokens' worth of room (`recall` gives up under 200).
pub(in crate::turn) const MAX_SHARED_SESSIONS: usize = 8;

/// The least room a share is worth reading with: `recall` gives up under this many tokens.
pub(in crate::turn) const MIN_SHARE_TOKENS: usize = 200;
