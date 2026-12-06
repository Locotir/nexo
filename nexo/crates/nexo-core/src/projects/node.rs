use serde::{Deserialize, Serialize};

use super::*;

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
    /// Worker reported done; the coordinator has not verified it yet (work mode).
    Review,
    /// Verification failed on the last allowed attempt (work mode).
    Failed,
    /// Dropped by the coordinator with a reason (work mode).
    Skipped,
}

impl NodeStatus {
    pub fn as_str(self) -> &'static str {
        match self {
            NodeStatus::Todo => "todo",
            NodeStatus::Working => "working",
            NodeStatus::Waiting => "waiting",
            NodeStatus::Blocked => "blocked",
            NodeStatus::Done => "done",
            NodeStatus::Review => "review",
            NodeStatus::Failed => "failed",
            NodeStatus::Skipped => "skipped",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        match s.trim().to_ascii_lowercase().as_str() {
            "todo" | "pending" | "open" => Some(NodeStatus::Todo),
            "working" | "in_progress" | "running" | "active" => Some(NodeStatus::Working),
            "waiting" | "approval" | "needs_approval" => Some(NodeStatus::Waiting),
            // `failed` stays a worker-facing alias of `blocked`; `NodeStatus::Failed` is set only by `work::verify`.
            "blocked" | "failed" | "error" => Some(NodeStatus::Blocked),
            "done" | "completed" | "closed" => Some(NodeStatus::Done),
            "review" => Some(NodeStatus::Review),
            "skipped" => Some(NodeStatus::Skipped),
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
            NodeStatus::Review => "◑",
            NodeStatus::Failed => "✖",
            NodeStatus::Skipped => "⊘",
        }
    }

    pub fn needs_attention(self) -> bool {
        matches!(self, NodeStatus::Waiting | NodeStatus::Blocked | NodeStatus::Failed)
    }

    /// `Done` or `Skipped`: a dependency in this state no longer holds its dependents back.
    pub fn is_resolved(self) -> bool {
        matches!(self, NodeStatus::Done | NodeStatus::Skipped)
    }

    /// No further work happens on the node unless the coordinator replans it.
    pub fn is_terminal(self) -> bool {
        matches!(self, NodeStatus::Done | NodeStatus::Skipped | NodeStatus::Failed)
    }
}

/// What a node is, in work mode. Plain projects only use `Task`.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum NodeKind {
    /// Normal worker node.
    #[default]
    Task,
    /// Folds its children (`parent_id`); its status is derived from them.
    Group,
    /// Runs `check` only, no model: the coordinator runs it and calls `verify`.
    Check,
    /// Waits for the person (post a tweet, give an env var name).
    Human,
    /// Root of a run (reserved; the board itself does not store one).
    Goal,
}

impl NodeKind {
    pub fn as_str(self) -> &'static str {
        match self {
            NodeKind::Task => "task",
            NodeKind::Group => "group",
            NodeKind::Check => "check",
            NodeKind::Human => "human",
            NodeKind::Goal => "goal",
        }
    }
}

/// Claim fencing: only the holder of `token` may write a report or heartbeat for the node.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Lease {
    /// 16 hex characters.
    pub token: String,
    pub owner: String,
    /// Unix seconds; the lease is expired when `until < now`.
    pub until: u64,
}

/// What a piece of evidence is.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EvidenceKind {
    Command,
    Test,
    File,
    Url,
    Diff,
    #[default]
    Note,
    /// What a cancelled or crashed worker left behind.
    Partial,
}

impl EvidenceKind {
    pub fn as_str(self) -> &'static str {
        match self {
            EvidenceKind::Command => "command",
            EvidenceKind::Test => "test",
            EvidenceKind::File => "file",
            EvidenceKind::Url => "url",
            EvidenceKind::Diff => "diff",
            EvidenceKind::Note => "note",
            EvidenceKind::Partial => "partial",
        }
    }
}

/// One shown-not-told proof attached to a node.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Evidence {
    #[serde(default)]
    pub kind: EvidenceKind,
    pub text: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub path: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub exit: Option<i32>,
    /// Who produced it: `coordinator`, `agent:<run>`, `person`, `system`.
    #[serde(default)]
    pub by: String,
    /// `None` until the coordinator re-ran the check.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub verified: Option<bool>,
    #[serde(default)]
    pub at: u64,
}

fn is_zero_u8(v: &u8) -> bool {
    *v == 0
}

fn is_zero_u64(v: &u64) -> bool {
    *v == 0
}

fn is_task(k: &NodeKind) -> bool {
    *k == NodeKind::Task
}

/// One node in a project's progress DAG.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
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
    // Work mode fields. All optional on disk so older project files load unchanged.
    #[serde(default, skip_serializing_if = "is_task")]
    pub kind: NodeKind,
    /// What done means for this node (<= 600 chars), shown to the worker.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub spec: String,
    /// The command, test, file or URL the coordinator re-runs to verify (<= 300 chars).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub check: Option<String>,
    /// Profile name; `None` means the coordinator chooses at launch.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    /// 0 before the first claim.
    #[serde(default, skip_serializing_if = "is_zero_u8")]
    pub attempt: u8,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lease: Option<Lease>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub evidence_items: Vec<Evidence>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub started_at: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ended_at: Option<u64>,
    #[serde(default, skip_serializing_if = "is_zero_u64")]
    pub tokens: u64,
    #[serde(default, skip_serializing_if = "is_zero_u64")]
    pub cost_micros: u64,
    /// First 12 hex of sha256(title | spec | deps); see `work::fingerprint`.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub fingerprint: String,
    /// Job number of the live worker, for the view and kill.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub job: Option<u32>,
}

/// Mandatory structured completion report submitted by a worker via `node_report`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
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
