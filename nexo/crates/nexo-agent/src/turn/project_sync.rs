//! Serial projection worker: no project store IO runs under the session/UI lock.
use super::*;
use crate::project_sync::{Binding, Event, Request};

pub(super) fn send(st: &State, event: Event) {
    let (Some(tx), Some(goal)) = (&st.project_sync, &st.goal) else { return };
    let _ = tx.send(Request {
        session: st.session.id().to_string(),
        started_ms: st.goal_log.started_ms,
        goal: goal.clone(),
        cwd: st.cwd.clone(),
        mounted: st.mounted_projects.clone(),
        auto_mount_disabled: st.session.auto_mount_disabled(),
        binding: st.session.project_goal().cloned(),
        event,
    });
}

pub(super) fn send_state(st: &State, summary: &str) {
    let event = match &st.goal_state {
        GoalState::Active => Event::Working,
        GoalState::Waiting => Event::Waiting(st.goal_wait.clone().unwrap_or_default()),
        GoalState::Paused(_) => Event::Paused,
        GoalState::Done => Event::Done(summary.to_string()),
    };
    send(st, event);
}

pub(super) async fn start(state: &Shared) {
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel::<Request>();
    state.lock().await.project_sync = Some(tx);
    let weak = Arc::downgrade(state);
    #[cfg(test)]
    let test_dir = tempfile::tempdir().expect("isolated project sync store");
    tokio::spawn(async move {
        #[cfg(test)]
        let store = nexo_core::projects::ProjectStore::open(test_dir.path());
        #[cfg(not(test))]
        let store = nexo_core::projects::ProjectStore::open_default();
        let mut previous: Option<Binding> = None;
        while let Some(req) = rx.recv().await {
            let old = previous.clone();
            let store = store.clone();
            let result = tokio::task::spawn_blocking(move || {
                let result = crate::project_sync::apply(&store, &req, old.as_ref());
                (req, result)
            })
            .await;
            let (req, binding) = match result {
                Ok((req, Ok(Some(binding)))) => (req, binding),
                Ok((_, Ok(None))) => continue,
                Ok((_, Err(error))) => {
                    tracing::warn!(%error, "could not sync project goal");
                    continue;
                }
                Err(error) => {
                    tracing::warn!(%error, "project sync worker failed");
                    continue;
                }
            };
            previous = Some(binding.clone());
            let Some(state) = weak.upgrade() else { break };
            let mut st = state.lock().await;
            if st.session.id() != req.session
                || st.goal.as_deref() != Some(&req.goal)
                || st.goal_log.started_ms != req.started_ms
            {
                continue;
            }
            if req.mounted.is_empty() && st.mounted_projects.is_empty() && !st.session.auto_mount_disabled() {
                st.mounted_projects.push(binding.project.clone());
                let mounted = st.mounted_projects.clone();
                *st.mounted_mirror.lock().unwrap_or_else(|e| e.into_inner()) = mounted.clone();
                if let Err(error) = st.session.record_projects(mounted.clone()) {
                    tracing::warn!(%error, "could not save automatic project mount");
                }
                emit(&st.events, AgentEvent::ProjectsMounted { slugs: mounted });
            }
            if let Err(error) = st.session.record_project_goal(binding) {
                tracing::warn!(%error, "could not save project goal binding");
            }
        }
    });
}
