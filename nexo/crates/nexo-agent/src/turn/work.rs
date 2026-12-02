//! Part of the agent loop; see the parent module.
//!
//! Work runs (native workflow mode): the commands that start and control one, and the debounce of the board's
//! change events. The board itself is WP1's (`nexo_core::projects`); the `work` tool is registered in `tools.rs`.

use super::*;
use std::time::{Duration, Instant};

/// Settle time: board changes within this window of each other become one note and one `Work` event.
pub(super) const SETTLE: Duration = Duration::from_millis(800);

/// Collapses bursts of board changes: `touch` on each change, `ready` when the quiet time has passed.
#[derive(Default)]
pub(super) struct Settle {
    last: Option<Instant>,
}

impl Settle {
    pub(super) fn touch(&mut self, now: Instant) {
        self.last = Some(now);
    }

    /// True once, when the board has been quiet for `SETTLE`; the pending mark is then cleared.
    pub(super) fn ready(&mut self, now: Instant) -> bool {
        match self.last {
            Some(t) if now.duration_since(t) >= SETTLE => {
                self.last = None;
                true
            }
            _ => false,
        }
    }
}

/// What the loop remembers between ticks about the board it watches.
#[derive(Default)]
pub(super) struct Watch {
    seq: u64,
    settle: Settle,
    started: bool,
    last_reap: Option<Instant>,
}

/// Seconds between two looks for expired leases.
const REAP_EVERY: Duration = Duration::from_secs(15);

fn now_secs() -> u64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0)
}

/// The coordinator's prompt text while a live run is mounted. It depends only on the run's constraints, so the
/// system prompt (and the cached prefix) changes only when they do.
pub(super) fn coordinator_prompt(mounted: &[String]) -> Option<String> {
    if mounted.is_empty() {
        return None;
    }
    let store = nexo_core::projects::ProjectStore::open_default();
    for slug in mounted {
        let Ok(p) = store.load(slug) else { continue };
        if let Some(w) = p.work.as_ref().filter(|w| w.state.is_live()) {
            let constraints: Vec<String> = w.constraints.iter().map(|c| c.text.clone()).collect();
            return Some(crate::work_tool::prompt(&constraints));
        }
    }
    None
}

/// Once per second from the loop: reaps expired leases, offers an unfinished run at the start, and turns board
/// changes into one `Work` event per quiet window.
pub(super) async fn tick(rt: &mut Runtime, w: &mut Watch) {
    let now = Instant::now();
    let (mounted, session) = {
        let st = rt.state.lock().await;
        (st.mounted_projects.clone(), st.session.id().to_string())
    };
    let store = nexo_core::projects::ProjectStore::open_default();
    if !w.started {
        w.started = true;
        w.seq = store.latest_seq();
        let events = rt.events.clone();
        let sess = session.clone();
        let m = mounted.clone();
        let _ = tokio::task::spawn_blocking(move || {
            let store = nexo_core::projects::ProjectStore::open_default();
            for p in store.list_projects(false) {
                let Some(meta) = p.work.as_ref().filter(|w| w.state.is_live()) else { continue };
                if meta.session != sess && !m.contains(&p.slug) {
                    continue;
                }
                let total = p.nodes.len().min(u16::MAX as usize) as u16;
                let done = p.nodes.iter().filter(|n| n.status.is_resolved()).count().min(u16::MAX as usize) as u16;
                emit(&events, AgentEvent::WorkResumable { slug: p.slug.clone(), title: p.title.clone(), done, total });
            }
        })
        .await;
    }
    if mounted.is_empty() {
        return;
    }
    if w.last_reap.is_none_or(|t| now.duration_since(t) >= REAP_EVERY) {
        w.last_reap = Some(now);
        let reaped = tokio::task::spawn_blocking(|| {
            nexo_core::projects::work::reap(&nexo_core::projects::ProjectStore::open_default(), now_secs())
        })
        .await
        .unwrap_or_default();
        if !reaped.is_empty() {
            notice(
                &rt.events,
                Level::Info,
                format!("work: {} node(s) lost their worker and are ready again", reaped.len()),
            );
        }
    }
    let seq = store.latest_seq();
    if seq != w.seq {
        w.seq = seq;
        w.settle.touch(now);
    }
    if w.settle.ready(now) {
        for slug in mounted {
            emit(&rt.events, AgentEvent::Work { slug, seq: w.seq });
        }
    }
}

/// `AgentCommand::WorkStart`: the objective becomes a message that asks the coordinator to plan with `work`.
pub(super) async fn start(rt: &mut Runtime, objective: String) {
    let objective = objective.trim().to_string();
    if objective.is_empty() {
        notice(&rt.events, Level::Warn, "work: give an objective");
        return;
    }
    notice(&rt.events, Level::Info, format!("work: planning \"{objective}\""));
    rt.state.lock().await.goal = Some(objective.clone());
    let request = format!(
        "Plan this objective as a work run: call the `work` tool with action `propose`, splitting it into nodes with clear dependencies, then wait for approval before running it.\n\nObjective: {objective}"
    );
    super::dispatch::on_submit(rt, request, Vec::new()).await;
}

/// `AgentCommand::WorkControl`: resume, pause or stop the run of `slug` (the run itself is WP1's store).
pub(super) async fn control(rt: &mut Runtime, slug: String, action: String) {
    match action.as_str() {
        "resume" | "pause" | "stop" => {
            use nexo_core::projects::WorkState;
            let to = match action.as_str() {
                "resume" => WorkState::Running,
                "pause" => WorkState::Paused,
                _ => WorkState::Stopped,
            };
            let s = slug.clone();
            let res = tokio::task::spawn_blocking(move || {
                nexo_core::projects::work::set_state(&nexo_core::projects::ProjectStore::open_default(), &s, to)
            })
            .await
            .unwrap_or_else(|e| Err(e.to_string()));
            match res {
                Ok(()) => notice(&rt.events, Level::Info, format!("work {action}: {slug}")),
                Err(e) => notice(&rt.events, Level::Warn, format!("work {action}: {e}")),
            }
            let seq = nexo_core::projects::ProjectStore::open_default().latest_seq();
            emit(&rt.events, AgentEvent::Work { slug, seq });
        }
        other => notice(&rt.events, Level::Warn, format!("work: unknown action \"{other}\"")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn settle_debounces_a_burst() {
        let mut s = Settle::default();
        let t = Instant::now();
        assert!(!s.ready(t));
        s.touch(t);
        s.touch(t + Duration::from_millis(500));
        assert!(!s.ready(t + Duration::from_millis(1000)));
        assert!(s.ready(t + Duration::from_millis(1300)));
        assert!(!s.ready(t + Duration::from_millis(2000)));
    }
}
