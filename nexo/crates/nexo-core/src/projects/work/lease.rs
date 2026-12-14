//! Leases: claim, heartbeat, settle, verify and reap a worker's node.

use super::*;

/// Take a node for a worker. Atomic under the store lock.
pub fn claim(store: &ProjectStore, raw_slug: &str, node_id: &str, owner: &str) -> Result<Lease, ClaimError> {
    let slug = crate::projects::normalize_slug(raw_slug).map_err(ClaimError::NotReady)?;
    let r = mutate(store, &slug, "node_claimed", Some(node_id), |p, now| {
        let Some(n) = p.node(node_id) else {
            return Ok(Err(ClaimError::NotReady(format!("node {node_id:?} not found"))));
        };
        match n.status {
            NodeStatus::Done | NodeStatus::Skipped | NodeStatus::Review => {
                return Ok(Err(ClaimError::Done(delivered(n))));
            }
            NodeStatus::Working if lease_live(n, now) => {
                return Ok(Err(ClaimError::Taken(n.owner_label.clone().unwrap_or_else(|| "another worker".into()))));
            }
            NodeStatus::Todo | NodeStatus::Working => {}
            other => return Ok(Err(ClaimError::NotReady(format!("node is {}", other.as_str())))),
        }
        if let Some(open) = n.depends_on.iter().find(|d| p.node(d).is_some_and(|x| !x.status.is_resolved())) {
            return Ok(Err(ClaimError::NotReady(format!("dependency {open} is not done"))));
        }
        if let Some(w) = &p.work {
            if !matches!(w.state, WorkState::Running) {
                return Ok(Err(ClaimError::NotReady(format!("run is {}", w.state.as_str()))));
            }
            let live = p.nodes.iter().filter(|x| x.status == NodeStatus::Working && lease_live(x, now)).count();
            if live >= usize::from(w.budget.max_workers.clamp(1, MAX_WORKERS)) {
                return Ok(Err(ClaimError::Budget(format!("{live} workers already running"))));
            }
            if w.budget.max_cost_micros > 0 && w.spent.cost_micros >= w.budget.max_cost_micros {
                return Ok(Err(ClaimError::Budget("cost limit reached".into())));
            }
            if w.budget.max_tokens > 0 && w.spent.tokens >= w.budget.max_tokens {
                return Ok(Err(ClaimError::Budget("token limit reached".into())));
            }
        }
        let lease = Lease { token: new_token(), owner: owner.to_string(), until: now + LEASE_SECS };
        let Some(n) = p.node_mut(node_id) else {
            return Ok(Err(ClaimError::NotReady("node vanished".into())));
        };
        n.status = NodeStatus::Working;
        n.attempt = n.attempt.saturating_add(1);
        n.lease = Some(lease.clone());
        n.owner_session = Some(owner.to_string());
        n.live_activity = Some("starting".into());
        n.heartbeat_at = Some(now);
        n.started_at.get_or_insert(now);
        n.ended_at = None;
        n.waiting_ask = None;
        n.updated_at = now;
        n.rev = n.rev.saturating_add(1);
        if n.fingerprint.is_empty() {
            n.fingerprint = fingerprint(n);
        }
        let e = LedgerEntry::new(&n.id, n.attempt, &format!("agent:{owner}"), "claim", &n.fingerprint, "");
        log(store, &slug, e);
        Ok(Ok(lease))
    })
    .map_err(ClaimError::NotReady)?;
    r
}

/// Extend the lease. A wrong or stale token is refused and nothing is written.
pub fn heartbeat(store: &ProjectStore, raw_slug: &str, node_id: &str, token: &str) -> Result<(), String> {
    mutate(store, raw_slug, "node_heartbeat", Some(node_id), |p, now| {
        let n = p.node_mut(node_id).ok_or_else(|| format!("node {node_id:?} not found"))?;
        match &mut n.lease {
            Some(l) if l.token == token => {
                l.until = now + LEASE_SECS;
                n.heartbeat_at = Some(now);
                Ok(())
            }
            _ => Err("stale lease token".into()),
        }
    })
}

/// Atomically updates `live_activity` and (if a matching lease `token` is provided) extends the lease
/// in a single lock/save cycle instead of two separate locked disk writes.
pub fn touch_and_heartbeat(
    store: &ProjectStore,
    raw_slug: &str,
    node_id: &str,
    activity: &str,
    token: Option<&str>,
) -> Result<(), String> {
    let slug = crate::projects::normalize_slug(raw_slug)?;
    let act = clamp_line(activity, 96);
    store.with_lock(|| {
        let mut p = store.load_unlocked(&slug)?;
        let now = now_unix_secs();
        let Some(node) = p.node_mut(node_id) else {
            return Ok(());
        };
        node.live_activity = Some(act.clone());
        node.heartbeat_at = Some(now);
        node.updated_at = now;
        if let Some(tok) = token {
            if let Some(l) = &mut node.lease {
                if l.token == tok {
                    l.until = now + LEASE_SECS;
                }
            }
        }
        p.updated_at = now;
        p.rev = p.rev.saturating_add(1);
        store.save_unlocked(&p)?;
        store.bump_seq_and_log(&slug, "node_activity", Some(node_id.to_string()), Some(act))?;
        Ok(())
    })
}

/// A worker's report. `done` becomes `review`; a stale token writes nothing.
pub fn settle(
    store: &ProjectStore,
    raw_slug: &str,
    node_id: &str,
    token: &str,
    report: &NodeReport,
    items: Vec<Evidence>,
) -> Result<BoardNode, String> {
    if !matches!(report.status, NodeStatus::Done | NodeStatus::Blocked | NodeStatus::Waiting) {
        return Err("node_report status must be done, blocked, or waiting".into());
    }
    let summary = clamp_line(&report.summary, 140);
    if summary.is_empty() {
        return Err("node_report requires a non-empty summary (<=140 chars)".into());
    }
    let slug = crate::projects::normalize_slug(raw_slug)?;
    let stale = mutate(store, &slug, "node_reported", Some(node_id), |p, now| {
        let n = p.node_mut(node_id).ok_or_else(|| format!("node {node_id:?} not found"))?;
        if !n.lease.as_ref().is_some_and(|l| l.token == token) {
            let e =
                LedgerEntry::new(&n.id, n.attempt, "system", "heartbeat_lost", &n.fingerprint, "stale token refused");
            log(store, &slug, e);
            return Ok(Err("stale lease token: this node is no longer yours".to_string()));
        }
        n.status = match report.status {
            NodeStatus::Done => NodeStatus::Review,
            other => other,
        };
        n.summary = summary.clone();
        n.evidence = report.evidence.as_deref().map(|e| clamp_line(e, 200)).filter(|e| !e.is_empty());
        n.waiting_ask = match report.status {
            NodeStatus::Waiting | NodeStatus::Blocked => Some(
                report
                    .waiting_ask
                    .as_deref()
                    .map(|w| clamp_line(w, 240))
                    .filter(|w| !w.is_empty())
                    .unwrap_or_else(|| summary.clone()),
            ),
            _ => None,
        };
        for mut it in items.into_iter().take(MAX_EVIDENCE) {
            it.text = clamp_text(&it.text, EVIDENCE_MAX_CHARS);
            if it.text.is_empty() {
                continue;
            }
            if it.at == 0 {
                it.at = now;
            }
            n.evidence_items.push(it);
        }
        n.lease = None;
        n.job = None;
        n.live_activity = None;
        n.heartbeat_at = Some(now);
        n.updated_at = now;
        n.rev = n.rev.saturating_add(1);
        let e = LedgerEntry::new(
            &n.id,
            n.attempt,
            &format!("agent:{}", n.owner_session.clone().unwrap_or_default()),
            "report",
            &n.fingerprint,
            &summary,
        );
        log(store, &slug, e);
        Ok(Ok(n.clone()))
    })?;
    stale
}

/// The coordinator's verdict on a `review` node (or a `check` node).
pub fn verify(
    store: &ProjectStore,
    raw_slug: &str,
    node_id: &str,
    ok: bool,
    mut ev: Evidence,
) -> Result<BoardNode, String> {
    let slug = crate::projects::normalize_slug(raw_slug)?;
    mutate(store, &slug, "node_verified", Some(node_id), |p, now| {
        let max = max_attempts(p);
        let n = p.node_mut(node_id).ok_or_else(|| format!("node {node_id:?} not found"))?;
        let allowed = n.status == NodeStatus::Review || (n.kind == NodeKind::Check && n.status != NodeStatus::Done);
        if !allowed {
            return Err(format!("node is {}; only a reported (review) node can be verified", n.status.as_str()));
        }
        if let Some(code) = ev.exit.filter(|&c| ok && c != 0) {
            return Err(format!("evidence exit {code} is not 0; a failed check must be verified with ok=false"));
        }
        ev.text = clamp_text(&ev.text, EVIDENCE_MAX_CHARS);
        ev.verified = Some(ok);
        if ev.at == 0 {
            ev.at = now;
        }
        if ev.by.is_empty() {
            ev.by = "coordinator".into();
        }
        let detail = clamp_line(&ev.text, 200);
        n.evidence_items.push(ev);
        n.lease = None;
        n.updated_at = now;
        n.rev = n.rev.saturating_add(1);
        n.live_activity = None;
        let act = if ok {
            n.status = NodeStatus::Done;
            n.progress = Some(100);
            n.ended_at = Some(now);
            "verify_ok"
        } else if n.attempt < max {
            n.status = NodeStatus::Todo;
            "verify_fail"
        } else {
            n.status = NodeStatus::Failed;
            n.ended_at = Some(now);
            "verify_fail"
        };
        let e = LedgerEntry::new(&n.id, n.attempt, "coordinator", act, &n.fingerprint, &detail);
        log(store, &slug, e);
        Ok(n.clone())
    })
}

/// Expired leases go back to `todo`; the last activity is kept as `partial` evidence.
pub fn reap(store: &ProjectStore, now: u64) -> Vec<(String, String)> {
    let mut out = Vec::new();
    for p in store.list_projects(false) {
        if !p.work.as_ref().is_some_and(|w| w.state.is_live()) {
            continue;
        }
        if !p.nodes.iter().any(|n| n.status == NodeStatus::Working && n.lease.as_ref().is_some_and(|l| l.until < now)) {
            continue;
        }
        let slug = p.slug.clone();
        let done = mutate(store, &slug, "node_reaped", None, |p, now2| {
            let mut ids = Vec::new();
            for n in p.nodes.iter_mut() {
                if n.status == NodeStatus::Working && n.lease.as_ref().is_some_and(|l| l.until < now) {
                    let last = n.live_activity.clone().filter(|s| !s.is_empty()).unwrap_or_else(|| n.summary.clone());
                    if !last.is_empty() {
                        n.evidence_items.push(Evidence {
                            kind: EvidenceKind::Partial,
                            text: clamp_text(&last, EVIDENCE_MAX_CHARS),
                            by: "system".into(),
                            at: now2,
                            ..Default::default()
                        });
                    }
                    n.status = NodeStatus::Todo;
                    n.lease = None;
                    n.job = None;
                    n.live_activity = None;
                    n.updated_at = now2;
                    n.rev = n.rev.saturating_add(1);
                    log(
                        store,
                        &slug,
                        LedgerEntry::new(&n.id, n.attempt, "system", "heartbeat_lost", &n.fingerprint, "lease expired"),
                    );
                    ids.push(n.id.clone());
                }
            }
            Ok(ids)
        });
        if let Ok(ids) = done {
            out.extend(ids.into_iter().map(|id| (slug.clone(), id)));
        }
    }
    out
}
