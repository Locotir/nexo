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

mod control;
mod lease;
mod plan;

pub use control::{add_cost, ask, close, set_job, set_state, skip};
pub use lease::{claim, heartbeat, reap, settle, touch_and_heartbeat, verify};
pub use plan::{replan, start_run, validate_plan};

/// Load, mutate, save, bump the sequence: the one write path of this module.
fn mutate<T>(
    store: &ProjectStore,
    raw_slug: &str,
    event: &str,
    node: Option<&str>,
    f: impl FnOnce(&mut Project, u64) -> Result<T, String>,
) -> Result<T, String> {
    let slug = crate::projects::normalize_slug(raw_slug)?;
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
