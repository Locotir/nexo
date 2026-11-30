//! Detached persistent projects: one live progress DAG (`BoardNode`) plus a lightweight
//! anchored knowledge vault (`KnowledgeEntry`: `rule`, `decision`, `ref`), completely
//! decoupled from ephemeral `nexo` sessions.
//!
//! Sessions mount 0, 1, or N projects via `/project`; sub-agent workers bind to a single
//! `(project, node_id)` with automatic lifecycle transitions, a mandatory completion gate
//! (`node_report`), asynchronous Scribe knowledge consolidation, and RACE-aware bounded
//! context hydration.

pub mod digest;
pub mod store;
#[cfg(test)]
mod tests;

use serde::{Deserialize, Serialize};

pub use digest::{coordinator_digest, worker_node_package};
pub use store::ProjectStore;

/// Maximum length of a node summary (mirrors LVRA's compact card contract).
pub const SUMMARY_MAX_CHARS: usize = 140;
/// Maximum length of a node or project title.
pub const TITLE_MAX_CHARS: usize = 80;
/// Maximum length of a knowledge entry title.
pub const KNOWLEDGE_TITLE_MAX_CHARS: usize = 120;
/// Maximum length of a knowledge entry body.
pub const KNOWLEDGE_BODY_MAX_CHARS: usize = 400;
/// Maximum length of a project goal.
pub const GOAL_MAX_CHARS: usize = 400;

/// Lifecycle state of one node in a project's progress DAG.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum NodeStatus {
    #[default]
    Todo,
    Working,
    Waiting,
    Blocked,
    Done,
}

impl NodeStatus {
    pub fn as_str(self) -> &'static str {
        match self {
            NodeStatus::Todo => "todo",
            NodeStatus::Working => "working",
            NodeStatus::Waiting => "waiting",
            NodeStatus::Blocked => "blocked",
            NodeStatus::Done => "done",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        match s.trim().to_ascii_lowercase().as_str() {
            "todo" | "pending" | "open" => Some(NodeStatus::Todo),
            "working" | "in_progress" | "running" | "active" => Some(NodeStatus::Working),
            "waiting" | "approval" | "needs_approval" => Some(NodeStatus::Waiting),
            "blocked" | "failed" | "error" => Some(NodeStatus::Blocked),
            "done" | "completed" | "closed" => Some(NodeStatus::Done),
            _ => None,
        }
    }

    /// Unicode status glyph for TUI rendering.
    pub fn glyph(self) -> &'static str {
        match self {
            NodeStatus::Done => "✓",
            NodeStatus::Working => "◐",
            NodeStatus::Waiting => "◉",
            NodeStatus::Blocked => "✗",
            NodeStatus::Todo => "○",
        }
    }

    pub fn needs_attention(self) -> bool {
        matches!(self, NodeStatus::Waiting | NodeStatus::Blocked)
    }
}

/// One node in a project's progress DAG.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BoardNode {
    pub id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parent_id: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub depends_on: Vec<String>,
    pub title: String,
    #[serde(default)]
    pub status: NodeStatus,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub progress: Option<u8>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub owner_session: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub owner_label: Option<String>,
    #[serde(default)]
    pub summary: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub evidence: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub live_activity: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub heartbeat_at: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub waiting_ask: Option<String>,
    #[serde(default)]
    pub updated_at: u64,
    #[serde(default)]
    pub rev: u64,
}

/// The three persistent knowledge kinds that do not live in Git.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum KnowledgeKind {
    Rule,
    Decision,
    #[default]
    Ref,
}

impl KnowledgeKind {
    pub fn as_str(self) -> &'static str {
        match self {
            KnowledgeKind::Rule => "rule",
            KnowledgeKind::Decision => "decision",
            KnowledgeKind::Ref => "ref",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        match s.trim().to_ascii_lowercase().as_str() {
            "rule" | "rules" => Some(KnowledgeKind::Rule),
            "decision" | "decisions" => Some(KnowledgeKind::Decision),
            "ref" | "reference" | "fact" | "note" => Some(KnowledgeKind::Ref),
            _ => None,
        }
    }
}

/// Authority / lifecycle state of a knowledge entry.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum KnowledgeStatus {
    #[default]
    Active,
    Proposed,
    Superseded,
}

impl KnowledgeStatus {
    pub fn as_str(self) -> &'static str {
        match self {
            KnowledgeStatus::Active => "active",
            KnowledgeStatus::Proposed => "proposed",
            KnowledgeStatus::Superseded => "superseded",
        }
    }
}

/// One persistent knowledge card anchored in a project vault.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct KnowledgeEntry {
    pub id: String,
    pub kind: KnowledgeKind,
    pub title: String,
    pub body: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub tags: Vec<String>,
    #[serde(default)]
    pub status: KnowledgeStatus,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub supersedes: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source_node: Option<String>,
    #[serde(default)]
    pub author: String,
    #[serde(default)]
    pub dedupe_key: String,
    #[serde(default)]
    pub created_at: u64,
    #[serde(default)]
    pub updated_at: u64,
}

/// Structured knowledge proposal attached to a worker's `node_report` or submitted by a coordinator.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct KnowledgeProposal {
    pub kind: KnowledgeKind,
    pub title: String,
    pub body: String,
    #[serde(default)]
    pub tags: Vec<String>,
    #[serde(default)]
    pub supersedes: Option<String>,
}

/// Mandatory structured completion report submitted by a worker via `node_report`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct NodeReport {
    pub status: NodeStatus,
    pub summary: String,
    #[serde(default)]
    pub evidence: Option<String>,
    #[serde(default)]
    pub waiting_ask: Option<String>,
    #[serde(default)]
    pub knowledge_proposals: Vec<KnowledgeProposal>,
}

/// One detached, long-lived project persisted in `~/.nexo/projects/<slug>.json`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Project {
    pub slug: String,
    pub title: String,
    #[serde(default)]
    pub goal: String,
    #[serde(default)]
    pub archived: bool,
    #[serde(default)]
    pub created_at: u64,
    #[serde(default)]
    pub updated_at: u64,
    #[serde(default)]
    pub rev: u64,
    #[serde(default)]
    pub nodes: Vec<BoardNode>,
    #[serde(default)]
    pub knowledge: Vec<KnowledgeEntry>,
}

/// Compact summary row for `/project` picker and `/panel` headers.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProjectSummary {
    pub slug: String,
    pub title: String,
    pub goal: String,
    pub archived: bool,
    pub total_nodes: usize,
    pub done_nodes: usize,
    pub working_nodes: usize,
    pub waiting_nodes: usize,
    pub blocked_nodes: usize,
    pub proposed_knowledge: usize,
    pub active_knowledge: usize,
    pub updated_at: u64,
}

/// One cross-project action item shown in `/panel`'s `Inbox` tab.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum InboxEntry {
    Node { project_slug: String, project_title: String, node: BoardNode },
    Knowledge { project_slug: String, project_title: String, entry: KnowledgeEntry },
}

impl InboxEntry {
    pub fn project_slug(&self) -> &str {
        match self {
            InboxEntry::Node { project_slug, .. } | InboxEntry::Knowledge { project_slug, .. } => project_slug,
        }
    }

    pub fn updated_at(&self) -> u64 {
        match self {
            InboxEntry::Node { node, .. } => node.updated_at,
            InboxEntry::Knowledge { entry, .. } => entry.updated_at,
        }
    }
}

/// One incremental mutation written to `events.jsonl` with a monotonic `seq`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProjectEvent {
    pub seq: u64,
    pub ts: u64,
    pub project: String,
    pub kind: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub detail: Option<String>,
}

/// Flattened row of a project's DAG tree for display in `/panel` or digests.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TreeRow {
    pub index: usize,
    pub depth: usize,
    pub is_last_sibling: bool,
    pub computed_progress: Option<u8>,
    pub unresolved_deps: Vec<String>,
}

impl Project {
    pub fn summary(&self) -> ProjectSummary {
        let mut done_nodes = 0;
        let mut working_nodes = 0;
        let mut waiting_nodes = 0;
        let mut blocked_nodes = 0;
        for n in &self.nodes {
            match n.status {
                NodeStatus::Done => done_nodes += 1,
                NodeStatus::Working => working_nodes += 1,
                NodeStatus::Waiting => waiting_nodes += 1,
                NodeStatus::Blocked => blocked_nodes += 1,
                NodeStatus::Todo => {}
            }
        }
        let proposed_knowledge = self.knowledge.iter().filter(|k| k.status == KnowledgeStatus::Proposed).count();
        let active_knowledge = self.knowledge.iter().filter(|k| k.status == KnowledgeStatus::Active).count();
        ProjectSummary {
            slug: self.slug.clone(),
            title: self.title.clone(),
            goal: self.goal.clone(),
            archived: self.archived,
            total_nodes: self.nodes.len(),
            done_nodes,
            working_nodes,
            waiting_nodes,
            blocked_nodes,
            proposed_knowledge,
            active_knowledge,
            updated_at: self.updated_at,
        }
    }

    pub fn node(&self, id: &str) -> Option<&BoardNode> {
        self.nodes.iter().find(|n| n.id == id)
    }

    pub fn node_mut(&mut self, id: &str) -> Option<&mut BoardNode> {
        self.nodes.iter_mut().find(|n| n.id == id)
    }

    pub fn knowledge_entry(&self, id: &str) -> Option<&KnowledgeEntry> {
        self.knowledge.iter().find(|k| k.id == id)
    }

    /// Unresolved `depends_on` node IDs (dependencies that are not `Done`).
    pub fn unresolved_deps(&self, node: &BoardNode) -> Vec<String> {
        node.depends_on
            .iter()
            .filter(|dep| self.node(dep).is_none_or(|d| d.status != NodeStatus::Done))
            .cloned()
            .collect()
    }

    /// Computed completion percentage for a node: explicit `progress` if set, otherwise percentage of
    /// direct+nested children marked `Done` (or `None` for leaf nodes without explicit progress).
    pub fn effective_progress(&self, node_id: &str) -> Option<u8> {
        let node = self.node(node_id)?;
        if let Some(p) = node.progress {
            return Some(p.min(100));
        }
        let mut total = 0usize;
        let mut done = 0usize;
        let mut stack = vec![node_id];
        let mut seen = std::collections::HashSet::new();
        seen.insert(node_id);
        while let Some(cur) = stack.pop() {
            for child in &self.nodes {
                if child.parent_id.as_deref() == Some(cur) && seen.insert(child.id.as_str()) {
                    total += 1;
                    if child.status == NodeStatus::Done {
                        done += 1;
                    }
                    stack.push(child.id.as_str());
                }
            }
        }
        (done * 100).checked_div(total).map(|p| p as u8).or_else(|| (node.status == NodeStatus::Done).then_some(100))
    }

    /// Depth-first tree ordering of all nodes, safe against cycles or missing parent IDs.
    pub fn tree_rows(&self) -> Vec<TreeRow> {
        let id_set: std::collections::HashSet<&str> = self.nodes.iter().map(|n| n.id.as_str()).collect();
        let mut roots = Vec::new();
        for (i, n) in self.nodes.iter().enumerate() {
            let orphan_parent = n.parent_id.as_deref().is_none_or(|p| p == n.id || !id_set.contains(p));
            if orphan_parent {
                roots.push(i);
            }
        }
        let mut out = Vec::with_capacity(self.nodes.len());
        let mut visited = vec![false; self.nodes.len()];
        let root_len = roots.len();
        for (pos, idx) in roots.into_iter().enumerate() {
            self.visit_tree(idx, 0, pos + 1 == root_len, &mut visited, &mut out);
        }
        // Append any disconnected cycle members deterministically so nothing vanishes.
        for i in 0..self.nodes.len() {
            if !visited[i] {
                self.visit_tree(i, 0, true, &mut visited, &mut out);
            }
        }
        out
    }

    fn visit_tree(&self, idx: usize, depth: usize, is_last: bool, visited: &mut [bool], out: &mut Vec<TreeRow>) {
        if visited[idx] {
            return;
        }
        visited[idx] = true;
        let node = &self.nodes[idx];
        out.push(TreeRow {
            index: idx,
            depth,
            is_last_sibling: is_last,
            computed_progress: self.effective_progress(&node.id),
            unresolved_deps: self.unresolved_deps(node),
        });
        let parent_id = node.id.as_str();
        let children: Vec<usize> = self
            .nodes
            .iter()
            .enumerate()
            .filter(|&(ci, c)| !visited[ci] && c.parent_id.as_deref() == Some(parent_id))
            .map(|(ci, _)| ci)
            .collect();
        let clen = children.len();
        for (pos, ci) in children.into_iter().enumerate() {
            self.visit_tree(ci, depth + 1, pos + 1 == clen, visited, out);
        }
    }
}

/// Validate a project slug or node ID: 1..=64 ASCII `[a-z0-9_-]` (case-folded to lowercase).
pub fn normalize_slug(raw: &str) -> Result<String, String> {
    let s = raw.trim().to_ascii_lowercase();
    if s.is_empty() || s.len() > 64 {
        return Err("project slug must be 1..=64 characters".into());
    }
    if !s.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-' || b == b'_') {
        return Err(format!("invalid slug {raw:?}: use only letters, digits, '-' or '_'"));
    }
    Ok(s)
}

/// Validate a node or knowledge ID: 1..=64 ASCII `[A-Za-z0-9_.:-]`.
pub fn normalize_id(raw: &str) -> Result<String, String> {
    let s = raw.trim();
    if s.is_empty() || s.len() > 64 {
        return Err("id must be 1..=64 characters".into());
    }
    if !s.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b':')) {
        return Err(format!("invalid id {raw:?}: use only ASCII letters, digits, '-', '_', '.', ':'"));
    }
    Ok(s.to_string())
}

/// Clamp single-line text to `max_chars` cleanly without splitting UTF-8 code points.
pub fn clamp_line(raw: &str, max_chars: usize) -> String {
    let single: String = raw.split_whitespace().collect::<Vec<_>>().join(" ");
    if single.chars().count() <= max_chars {
        single
    } else {
        let head: String = single.chars().take(max_chars.saturating_sub(1)).collect();
        format!("{head}…")
    }
}

/// Clamp multi-line text to `max_chars`.
pub fn clamp_text(raw: &str, max_chars: usize) -> String {
    let trimmed = raw.trim();
    if trimmed.chars().count() <= max_chars {
        trimmed.to_string()
    } else {
        let head: String = trimmed.chars().take(max_chars.saturating_sub(1)).collect();
        format!("{head}…")
    }
}

/// Normalized SHA-256 deduplication key for a knowledge entry (`kind | normalized(title) | normalized(body)`).
pub fn knowledge_dedupe_key(kind: KnowledgeKind, title: &str, body: &str) -> String {
    let norm = |s: &str| s.split_whitespace().map(str::to_ascii_lowercase).collect::<Vec<_>>().join(" ");
    let payload = format!("{}|{}|{}", kind.as_str(), norm(title), norm(body));
    crate::hash::sha256_hex(payload.as_bytes())
}

pub(crate) fn now_unix_secs() -> u64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs())
}
