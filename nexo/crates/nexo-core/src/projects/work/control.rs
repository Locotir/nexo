//! Run control: skip, ask, close, state, cost and job bookkeeping.

use super::*;

/// Drop a node that will not be done, with a reason.
pub fn skip(store: &ProjectStore, raw_slug: &str, node_id: &str, reason: &str) -> Result<(), String> {
    let slug = crate::projects::normalize_slug(raw_slug)?;
    mutate(store, &slug, "node_skipped", Some(node_id), |p, now| {
        let n = p.node_mut(node_id).ok_or_else(|| format!("node {node_id:?} not found"))?;
        if !matches!(n.status, NodeStatus::Todo | NodeStatus::Blocked | NodeStatus::Waiting | NodeStatus::Failed) {
            return Err(format!(
                "node is {}; only todo, blocked, waiting or failed nodes can be skipped",
                n.status.as_str()
            ));
        }
        n.status = NodeStatus::Skipped;
        n.summary = clamp_line(reason, 140);
        n.waiting_ask = None;
        n.lease = None;
        n.ended_at = Some(now);
        n.updated_at = now;
        n.rev = n.rev.saturating_add(1);
        log(store, &slug, LedgerEntry::new(&n.id, n.attempt, "coordinator", "skip", &n.fingerprint, reason));
        Ok(())
    })
}

/// Put a question to the person: the node waits until `approve_node` / an answer.
pub fn ask(store: &ProjectStore, raw_slug: &str, node_id: &str, question: &str) -> Result<(), String> {
    let slug = crate::projects::normalize_slug(raw_slug)?;
    let q = clamp_line(question, 240);
    if q.is_empty() {
        return Err("the question is empty".into());
    }
    mutate(store, &slug, "node_asked", Some(node_id), |p, now| {
        let n = p.node_mut(node_id).ok_or_else(|| format!("node {node_id:?} not found"))?;
        if matches!(n.status, NodeStatus::Done | NodeStatus::Skipped) {
            return Err(format!("node is {}", n.status.as_str()));
        }
        n.status = NodeStatus::Waiting;
        n.waiting_ask = Some(q.clone());
        n.lease = None;
        n.updated_at = now;
        n.rev = n.rev.saturating_add(1);
        log(store, &slug, LedgerEntry::new(&n.id, n.attempt, "coordinator", "ask", &n.fingerprint, &q));
        Ok(())
    })
}

/// End the run: `done` when every node is done or skipped, else `failed`.
pub fn close(store: &ProjectStore, raw_slug: &str, summary: &str) -> Result<(), String> {
    let slug = crate::projects::normalize_slug(raw_slug)?;
    mutate(store, &slug, "work_closed", None, |p, now| {
        let all_resolved = p.nodes.iter().all(|n| n.status.is_resolved());
        let w = p.work.as_mut().ok_or("not a work run")?;
        w.state = if all_resolved { WorkState::Done } else { WorkState::Failed };
        w.ended_at = Some(now);
        log(store, &slug, LedgerEntry::new("", 0, "coordinator", "close", "", summary));
        Ok(())
    })
}

/// Move the run between states: running <-> paused, running or paused -> stopped, planning -> running.
/// `done` and `failed` are reached only through `close`. Same state again is a no-op.
pub fn set_state(store: &ProjectStore, raw_slug: &str, to: WorkState) -> Result<(), String> {
    let slug = crate::projects::normalize_slug(raw_slug)?;
    mutate(store, &slug, "work_state", None, |p, now| {
        let w = p.work.as_mut().ok_or("not a work run")?;
        if w.state == to {
            return Ok(());
        }
        let ok = matches!(
            (w.state, to),
            (WorkState::Planning, WorkState::Running)
                | (WorkState::Running, WorkState::Paused)
                | (WorkState::Paused, WorkState::Running)
                | (WorkState::Planning | WorkState::Running | WorkState::Paused, WorkState::Stopped)
        );
        if !ok {
            return Err(format!("run is {}; it cannot become {}", w.state.as_str(), to.as_str()));
        }
        w.state = to;
        if to == WorkState::Stopped {
            w.ended_at = Some(now);
        }
        log(store, &slug, LedgerEntry::new("", 0, "coordinator", "state", "", to.as_str()));
        Ok(())
    })
}

/// Add a worker's spend (dollars) to its node and to the run total.
pub fn add_cost(store: &ProjectStore, raw_slug: &str, node_id: &str, usd: f64) -> Result<(), String> {
    let micros = if usd.is_finite() && usd > 0.0 { (usd * 1_000_000.0).round() as u64 } else { 0 };
    if micros == 0 {
        return Ok(());
    }
    mutate(store, raw_slug, "node_cost", Some(node_id), |p, _| {
        let n = p.node_mut(node_id).ok_or_else(|| format!("node {node_id:?} not found"))?;
        n.cost_micros = n.cost_micros.saturating_add(micros);
        if let Some(w) = p.work.as_mut() {
            w.spent.cost_micros = w.spent.cost_micros.saturating_add(micros);
        }
        Ok(())
    })
}

/// Record the job number of the live worker on its node (`None` clears it).
pub fn set_job(store: &ProjectStore, raw_slug: &str, node_id: &str, job: Option<u32>) -> Result<(), String> {
    mutate(store, raw_slug, "node_job", Some(node_id), |p, _| {
        let n = p.node_mut(node_id).ok_or_else(|| format!("node {node_id:?} not found"))?;
        n.job = job;
        Ok(())
    })
}
