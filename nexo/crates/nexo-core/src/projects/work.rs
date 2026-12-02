//! Work mode state machine: every transition of a work run goes through here, under the store lock.
//!
//! The board (`Project.nodes`) is the truth; the ledger (`ledger.rs`) is the history. A worker holds a
//! [`Lease`]; only the holder of its token may heartbeat or settle the node (fencing).

use std::collections::{HashMap, HashSet};
use std::fmt;

use serde_json::Value;

use super::ledger::{Ledger, LedgerEntry};
use super::{
    clamp_line, clamp_text, normalize_id, now_unix_secs, BoardNode, Constraint, ConstraintKind, Evidence, EvidenceKind,
    Lease, NodeKind, NodeReport, NodeStatus, Project, ProjectStore, WorkBudget, WorkMeta, WorkState,
};

/// Seconds a lease lives without a heartbeat.
pub const LEASE_SECS: u64 = 90;
pub const MAX_NODES: usize = 40;
pub const MAX_DEPTH: usize = 3;
pub const MAX_WORKERS: u8 = 8;
pub const MAX_ATTEMPTS: u8 = 3;
pub const MAX_EVIDENCE: usize = 8;
pub const EVIDENCE_MAX_CHARS: usize = 300;
pub const SPEC_MAX_CHARS: usize = 600;
pub const CHECK_MAX_CHARS: usize = 300;
pub const NODE_TITLE_MAX_CHARS: usize = 120;

/// One node as the coordinator proposes it.
#[derive(Debug, Clone, Default, PartialEq, Eq, serde::Deserialize, serde::Serialize)]
pub struct NodePlan {
    pub id: String,
    pub title: String,
    #[serde(default)]
    pub spec: String,
    #[serde(default)]
    pub check: Option<String>,
    #[serde(default)]
    pub kind: NodeKind,
    #[serde(default)]
    pub depends_on: Vec<String>,
    #[serde(default)]
    pub parent_id: Option<String>,
    #[serde(default)]
    pub agent: Option<String>,
    #[serde(default)]
    pub model: Option<String>,
}

/// One reason a plan was rejected.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Problem {
    /// Node id, or empty for a problem of the whole plan.
    pub node: String,
    pub msg: String,
}

impl Problem {
    fn new(node: &str, msg: impl Into<String>) -> Self {
        Self { node: node.to_string(), msg: msg.into() }
    }
}

impl fmt::Display for Problem {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if self.node.is_empty() {
            write!(f, "{}", self.msg)
        } else {
            write!(f, "{}: {}", self.node, self.msg)
        }
    }
}

/// Why a claim was refused.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ClaimError {
    /// Another live worker holds the node.
    Taken(String),
    /// Not `todo`, a dependency is open, or the run is not running.
    NotReady(String),
    /// Worker or cost limit reached.
    Budget(String),
    /// Already done (or skipped): the text carries what was delivered, so nothing is repeated.
    Done(String),
}

impl fmt::Display for ClaimError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            ClaimError::Taken(m) => write!(f, "already taken: {m}"),
            ClaimError::NotReady(m) => write!(f, "not ready: {m}"),
            ClaimError::Budget(m) => write!(f, "budget: {m}"),
            ClaimError::Done(m) => write!(f, "already done: {m}"),
        }
    }
}

impl std::error::Error for ClaimError {}

fn normalize(s: &str) -> String {
    let lowered: String = s.to_lowercase().chars().map(|c| if c.is_alphanumeric() { c } else { ' ' }).collect();
    lowered.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// First 12 hex of sha256(normalized title | normalized spec | sorted deps).
pub fn fingerprint_parts(title: &str, spec: &str, deps: &[String]) -> String {
    let mut d: Vec<&str> = deps.iter().map(String::as_str).collect();
    d.sort_unstable();
    let text = format!("{}|{}|{}", normalize(title), normalize(spec), d.join(","));
    crate::hash::sha256_hex(text.as_bytes()).chars().take(12).collect()
}

pub fn fingerprint(node: &BoardNode) -> String {
    fingerprint_parts(&node.title, &node.spec, &node.depends_on)
}

/// Nodes a worker may start now: `todo`, not a group, every dependency done or skipped.
pub fn frontier(p: &Project) -> Vec<&BoardNode> {
    p.nodes
        .iter()
        .filter(|n| {
            n.status == NodeStatus::Todo
                && n.kind != NodeKind::Group
                && n.depends_on.iter().all(|d| p.node(d).is_none_or(|x| x.status.is_resolved()))
        })
        .collect()
}

/// Check a plan: sizes, ids, references, cycles, depth.
pub fn validate_plan(nodes: &[NodePlan]) -> Result<(), Vec<Problem>> {
    let mut out = Vec::new();
    if nodes.is_empty() {
        out.push(Problem::new("", "the plan has no nodes"));
    }
    if nodes.len() > MAX_NODES {
        out.push(Problem::new("", format!("{} nodes; the limit is {MAX_NODES}", nodes.len())));
    }
    let mut ids: HashSet<&str> = HashSet::new();
    for n in nodes {
        if let Err(e) = normalize_id(&n.id) {
            out.push(Problem::new(&n.id, e));
        } else if !ids.insert(n.id.as_str()) {
            out.push(Problem::new(&n.id, "duplicate id"));
        }
        if clamp_line(&n.title, NODE_TITLE_MAX_CHARS).is_empty() {
            out.push(Problem::new(&n.id, "empty title"));
        }
        if n.spec.chars().count() > SPEC_MAX_CHARS {
            out.push(Problem::new(&n.id, format!("spec longer than {SPEC_MAX_CHARS} chars")));
        }
        if n.check.as_deref().is_some_and(|c| c.chars().count() > CHECK_MAX_CHARS) {
            out.push(Problem::new(&n.id, format!("check longer than {CHECK_MAX_CHARS} chars")));
        }
        if n.kind == NodeKind::Goal {
            out.push(Problem::new(&n.id, "kind goal is reserved"));
        }
        if n.kind == NodeKind::Check && n.check.as_deref().is_none_or(|c| c.trim().is_empty()) {
            out.push(Problem::new(&n.id, "a check node needs `check`"));
        }
    }
    for n in nodes {
        for d in &n.depends_on {
            if d == &n.id {
                out.push(Problem::new(&n.id, "depends on itself"));
            } else if !ids.contains(d.as_str()) {
                out.push(Problem::new(&n.id, format!("unknown dependency {d:?}")));
            }
        }
        if let Some(p) = n.parent_id.as_deref().filter(|p| !p.is_empty()) {
            if !ids.contains(p) {
                out.push(Problem::new(&n.id, format!("unknown parent {p:?}")));
            }
        }
    }
    let by_id: HashMap<&str, &NodePlan> = nodes.iter().map(|n| (n.id.as_str(), n)).collect();
    // Cycles over depends_on and parent_id; depth over parent_id.
    for n in nodes {
        let mut seen: HashSet<&str> = HashSet::new();
        let mut stack: Vec<&str> = vec![n.id.as_str()];
        let mut cyclic = false;
        while let Some(cur) = stack.pop() {
            let Some(c) = by_id.get(cur) else { continue };
            for next in c.depends_on.iter().map(String::as_str).chain(c.parent_id.as_deref().filter(|p| !p.is_empty()))
            {
                if next == n.id {
                    cyclic = true;
                } else if seen.insert(next) {
                    stack.push(next);
                }
            }
            if cyclic {
                break;
            }
        }
        if cyclic {
            out.push(Problem::new(&n.id, "cycle in dependencies"));
        }
        let mut depth = 1;
        let mut cur = n;
        while let Some(par) = cur.parent_id.as_deref().filter(|p| !p.is_empty()).and_then(|p| by_id.get(p).copied()) {
            depth += 1;
            if depth > MAX_DEPTH + 1 {
                break;
            }
            cur = par;
        }
        if depth > MAX_DEPTH {
            out.push(Problem::new(&n.id, format!("nested deeper than {MAX_DEPTH} levels")));
        }
    }
    out.dedup();
    if out.is_empty() {
        Ok(())
    } else {
        Err(out)
    }
}

/// Load, mutate, save, bump the sequence: the one write path of this module.
fn mutate<T>(
    store: &ProjectStore,
    raw_slug: &str,
    event: &str,
    node: Option<&str>,
    f: impl FnOnce(&mut Project, u64) -> Result<T, String>,
) -> Result<T, String> {
    let slug = super::normalize_slug(raw_slug)?;
    store.with_lock(|| {
        let mut p = store.load_unlocked(&slug)?;
        let now = now_unix_secs();
        let out = f(&mut p, now)?;
        p.updated_at = now;
        p.rev = p.rev.saturating_add(1);
        store.save_unlocked(&p)?;
        store.bump_seq_and_log(&slug, event, node.map(str::to_string), None)?;
        Ok(out)
    })
}

fn log(store: &ProjectStore, slug: &str, e: LedgerEntry) {
    let _ = Ledger::open(store, slug).append(e);
}

fn max_attempts(p: &Project) -> u8 {
    p.work.as_ref().map_or(2, |w| w.budget.max_attempts.clamp(1, MAX_ATTEMPTS))
}

fn lease_live(n: &BoardNode, now: u64) -> bool {
    n.lease.as_ref().is_some_and(|l| l.until >= now)
}

fn new_token() -> String {
    uuid::Uuid::new_v4().simple().to_string().chars().take(16).collect()
}

fn delivered(n: &BoardNode) -> String {
    let mut s = n.summary.clone();
    for e in n.evidence_items.iter().take(3) {
        s.push_str(&format!(" [{}: {}]", e.kind.as_str(), clamp_line(&e.text, 80)));
    }
    if s.is_empty() {
        n.title.clone()
    } else {
        s
    }
}

/// Take a node for a worker. Atomic under the store lock.
pub fn claim(store: &ProjectStore, raw_slug: &str, node_id: &str, owner: &str) -> Result<Lease, ClaimError> {
    let slug = super::normalize_slug(raw_slug).map_err(ClaimError::NotReady)?;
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
    let slug = super::normalize_slug(raw_slug)?;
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
    let slug = super::normalize_slug(raw_slug)?;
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
    let slug = super::normalize_slug(raw_slug)?;
    mutate(store, &slug, "node_verified", Some(node_id), |p, now| {
        let max = max_attempts(p);
        let n = p.node_mut(node_id).ok_or_else(|| format!("node {node_id:?} not found"))?;
        let allowed = n.status == NodeStatus::Review || (n.kind == NodeKind::Check && n.status != NodeStatus::Done);
        if !allowed {
            return Err(format!("node is {}; only a reported (review) node can be verified", n.status.as_str()));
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

fn slugify(s: &str) -> String {
    let mut out = String::new();
    for c in s.to_lowercase().chars() {
        if c.is_ascii_alphanumeric() {
            out.push(c);
        } else if !out.ends_with('-') && !out.is_empty() {
            out.push('-');
        }
    }
    let t: String = out.trim_matches('-').chars().take(40).collect();
    if t.is_empty() {
        "work".into()
    } else {
        t.trim_end_matches('-').to_string()
    }
}

fn board_node(n: &NodePlan, now: u64) -> BoardNode {
    let mut b = BoardNode {
        id: n.id.clone(),
        parent_id: n.parent_id.clone().filter(|s| !s.is_empty()),
        depends_on: n.depends_on.clone(),
        title: clamp_line(&n.title, NODE_TITLE_MAX_CHARS),
        status: NodeStatus::Todo,
        kind: n.kind,
        spec: clamp_text(&n.spec, SPEC_MAX_CHARS),
        check: n.check.as_deref().map(|c| clamp_line(c, CHECK_MAX_CHARS)).filter(|c| !c.is_empty()),
        agent: n.agent.clone().filter(|s| !s.trim().is_empty()),
        model: n.model.clone().filter(|s| !s.trim().is_empty()),
        updated_at: now,
        rev: 1,
        ..Default::default()
    };
    b.fingerprint = fingerprint(&b);
    b
}

fn plan_of(n: &BoardNode) -> NodePlan {
    NodePlan {
        id: n.id.clone(),
        title: n.title.clone(),
        spec: n.spec.clone(),
        check: n.check.clone(),
        kind: n.kind,
        depends_on: n.depends_on.clone(),
        parent_id: n.parent_id.clone(),
        agent: n.agent.clone(),
        model: n.model.clone(),
    }
}

fn parse_budget(v: &Value) -> WorkBudget {
    let d = WorkBudget::default();
    let u = |k: &str| v.get(k).and_then(Value::as_u64);
    WorkBudget {
        max_cost_micros: u("max_cost_micros").unwrap_or(d.max_cost_micros),
        max_tokens: u("max_tokens").unwrap_or(d.max_tokens),
        max_workers: u("max_workers").map_or(d.max_workers, |n| n.clamp(1, u64::from(MAX_WORKERS)) as u8),
        max_attempts: u("max_attempts").map_or(d.max_attempts, |n| n.clamp(1, u64::from(MAX_ATTEMPTS)) as u8),
    }
}

fn problems_text(p: Vec<Problem>) -> String {
    p.iter().map(|x| x.to_string()).collect::<Vec<_>>().join("; ")
}

/// Reject nodes whose fingerprint matches closed work, unless new evidence is given for failed/skipped.
fn reject_repeats(p: &Project, add: &[NodePlan], new_evidence: &str) -> Result<(), String> {
    for n in add {
        let fp = fingerprint_parts(&n.title, &n.spec, &n.depends_on);
        if let Some(old) = p.nodes.iter().find(|o| o.id != n.id && fingerprint(o) == fp) {
            let reuse = matches!(old.status, NodeStatus::Done | NodeStatus::Review);
            let retry =
                matches!(old.status, NodeStatus::Failed | NodeStatus::Skipped) && new_evidence.trim().is_empty();
            if reuse {
                return Err(format!(
                    "{}: same work as {} which is {}; reuse {}",
                    n.id,
                    old.id,
                    old.status.as_str(),
                    old.id
                ));
            }
            if retry {
                return Err(format!(
                    "{}: same work as {} which was {}; pass `new_evidence` to retry",
                    n.id,
                    old.id,
                    old.status.as_str()
                ));
            }
        }
    }
    Ok(())
}

/// Create the run (a project with `work` set) and its board. Returns the slug.
pub fn start_run(
    store: &ProjectStore,
    objective: &str,
    session: &str,
    nodes: &[NodePlan],
    constraints: &[String],
    budget: &Value,
    new_evidence: &str,
) -> Result<String, String> {
    validate_plan(nodes).map_err(problems_text)?;
    let _ = new_evidence;
    let suffix: String = uuid::Uuid::new_v4().simple().to_string().chars().take(4).collect();
    let slug = format!("{}-{suffix}", slugify(objective));
    let title = clamp_line(objective, super::TITLE_MAX_CHARS);
    store.create_project(&slug, &title, &clamp_line(objective, super::GOAL_MAX_CHARS))?;
    mutate(store, &slug, "work_started", None, |p, now| {
        p.work = Some(WorkMeta {
            objective: clamp_line(objective, super::GOAL_MAX_CHARS),
            state: WorkState::Running,
            session: session.to_string(),
            created_at: now,
            ended_at: None,
            constraints: constraints
                .iter()
                .map(|c| match c.strip_prefix("deny:") {
                    Some(t) => Constraint { kind: ConstraintKind::Deny, text: t.trim().to_string() },
                    None => Constraint {
                        kind: ConstraintKind::Allow,
                        text: c.strip_prefix("allow:").unwrap_or(c).trim().to_string(),
                    },
                })
                .collect(),
            budget: parse_budget(budget),
            plan_rev: 1,
            ..Default::default()
        });
        p.nodes = nodes.iter().map(|n| board_node(n, now)).collect();
        for n in &p.nodes {
            log(store, &slug, LedgerEntry::new(&n.id, 0, "coordinator", "propose", &n.fingerprint, &n.title));
        }
        Ok(())
    })?;
    Ok(slug)
}

/// Change the plan of a live run. Returns the new `plan_rev`.
pub fn replan(
    store: &ProjectStore,
    raw_slug: &str,
    add: &[NodePlan],
    update: &[NodePlan],
    remove: &[String],
    reason: &str,
    new_evidence: &str,
) -> Result<u32, String> {
    let slug = super::normalize_slug(raw_slug)?;
    mutate(store, &slug, "work_replanned", None, |p, now| {
        if !p.work.as_ref().is_some_and(|w| w.state.is_live()) {
            return Err("the run is not live".into());
        }
        if let Err(e) = reject_repeats(p, add, new_evidence) {
            log(store, &slug, LedgerEntry::new("", 0, "coordinator", "reject", "", &e));
            return Err(e);
        }
        for id in remove {
            let n = p.node(id).ok_or_else(|| format!("remove: node {id:?} not found"))?;
            if matches!(n.status, NodeStatus::Working | NodeStatus::Review | NodeStatus::Done) {
                return Err(format!("remove: {id} is {}", n.status.as_str()));
            }
        }
        p.nodes.retain(|n| !remove.contains(&n.id));
        for u in update {
            let n = p.node_mut(&u.id).ok_or_else(|| format!("update: node {:?} not found", u.id))?;
            if matches!(n.status, NodeStatus::Working | NodeStatus::Review | NodeStatus::Done) {
                return Err(format!("update: {} is {}", u.id, n.status.as_str()));
            }
            if !u.title.trim().is_empty() {
                n.title = clamp_line(&u.title, NODE_TITLE_MAX_CHARS);
            }
            if !u.spec.is_empty() {
                n.spec = clamp_text(&u.spec, SPEC_MAX_CHARS);
            }
            if u.check.is_some() {
                n.check = u.check.as_deref().map(|c| clamp_line(c, CHECK_MAX_CHARS)).filter(|c| !c.is_empty());
            }
            if !u.depends_on.is_empty() {
                n.depends_on = u.depends_on.clone();
            }
            if u.agent.is_some() {
                n.agent = u.agent.clone();
            }
            if u.model.is_some() {
                n.model = u.model.clone();
            }
            n.fingerprint = fingerprint(n);
            n.updated_at = now;
            n.rev = n.rev.saturating_add(1);
        }
        for n in add {
            if p.node(&n.id).is_some() {
                return Err(format!("add: node {:?} already exists", n.id));
            }
            p.nodes.push(board_node(n, now));
        }
        let all: Vec<NodePlan> = p.nodes.iter().map(plan_of).collect();
        if !p.nodes.is_empty() {
            validate_plan(&all).map_err(problems_text)?;
        }
        let w = p.work.as_mut().ok_or("not a work run")?;
        w.plan_rev = w.plan_rev.saturating_add(1);
        let rev = w.plan_rev;
        log(store, &slug, LedgerEntry::new("", 0, "coordinator", "replan", "", reason));
        Ok(rev)
    })
}

/// Drop a node that will not be done, with a reason.
pub fn skip(store: &ProjectStore, raw_slug: &str, node_id: &str, reason: &str) -> Result<(), String> {
    let slug = super::normalize_slug(raw_slug)?;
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
    let slug = super::normalize_slug(raw_slug)?;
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
    let slug = super::normalize_slug(raw_slug)?;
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
    let slug = super::normalize_slug(raw_slug)?;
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
