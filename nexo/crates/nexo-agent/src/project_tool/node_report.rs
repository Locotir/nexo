//! The `node_report` tool: the completion gate of a worker bound to one node.

use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use nexo_core::projects::{NodeReport, NodeStatus, ProjectStore};
use nexo_core::provider::ToolSpec;
use nexo_core::tool::{Compact, Tool, ToolContext, ToolKind, ToolOutput};
use serde_json::{json, Value};

use super::*;

/// Mandatory completion-gate tool given ONLY to sub-agents bound to `(project, node_id)`.
pub struct NodeReportTool {
    project: String,
    node_id: String,
    author: String,
    recorded: Arc<Mutex<Option<NodeReport>>>,
    /// Lease token of a node claimed through a work run: the report is settled against it.
    lease: Option<String>,
}

impl NodeReportTool {
    pub fn new(project: String, node_id: String, author: String, recorded: Arc<Mutex<Option<NodeReport>>>) -> Self {
        Self { project, node_id, author, recorded, lease: None }
    }

    /// Settle the report under this lease token (work runs): `done` goes to review, a stale token is refused.
    pub fn with_lease(mut self, token: String) -> Self {
        self.lease = Some(token);
        self
    }
}

#[async_trait]
impl Tool for NodeReportTool {
    fn name(&self) -> &str {
        "node_report"
    }

    fn spec(&self) -> ToolSpec {
        ToolSpec {
            name: "node_report".into(),
            description: format!(
                "Mandatory completion gate for project node `{}/{}`. Call this BEFORE ending your turn with \
                 final status (`done`, `blocked`, or `waiting`), a verifiable <=140-char summary, concrete \
                 evidence, and optional durable knowledge proposals (`rule`, `decision`, `ref`).",
                self.project, self.node_id
            ),
            parameters: json!({
                "type": "object",
                "properties": {
                    "status": {
                        "type": "string",
                        "enum": ["done", "blocked", "waiting"],
                        "description": "Final node state."
                    },
                    "summary": {
                        "type": "string",
                        "description": "Verifiable one-line outcome (<=140 chars)."
                    },
                    "evidence": {
                        "type": "string",
                        "description": "Commit SHA, test command result, draft ID, or file path."
                    },
                    "evidence_items": {
                        "type": "array",
                        "description": "Optional proof you can show (max 8): command with exit, test, file, url, diff.",
                        "items": {
                            "type": "object",
                            "properties": {
                                "kind": {"type": "string", "enum": ["command", "test", "file", "url", "diff", "note"]},
                                "text": {"type": "string"},
                                "path": {"type": "string"},
                                "exit": {"type": "integer"}
                            },
                            "required": ["kind", "text"]
                        }
                    },
                    "waiting_ask": {
                        "type": "string",
                        "description": "When status is `waiting` or `blocked`: exact approval ask or blocker shown in /panel Inbox."
                    },
                    "knowledge_proposals": {
                        "type": "array",
                        "description": "Optional durable facts discovered that should outlive this worker.",
                        "items": {
                            "type": "object",
                            "properties": {
                                "kind": {"type": "string", "enum": ["rule", "decision", "ref"]},
                                "title": {"type": "string"},
                                "body": {"type": "string"},
                                "tags": {"type": "array", "items": {"type": "string"}},
                                "supersedes": {"type": "string"}
                            },
                            "required": ["kind", "title", "body"]
                        }
                    }
                },
                "required": ["status", "summary"]
            }),
        }
    }

    fn compact(&self) -> Option<Compact<'_>> {
        Some(Compact {
            description: "Close assigned project node (done|blocked|waiting) with summary, evidence & proposals",
            params: &[("status", "done|blocked|waiting"), ("summary", "<=140 chars")],
        })
    }

    fn kind(&self) -> ToolKind {
        ToolKind::Other
    }

    fn summary(&self, args: &Value) -> String {
        let st = args.get("status").and_then(Value::as_str).unwrap_or("done");
        format!("node_report {}/{} -> {st}", self.project, self.node_id)
    }

    async fn run(&self, args: Value, _ctx: &ToolContext) -> ToolOutput {
        let Some(status_s) = args.get("status").and_then(Value::as_str) else {
            return ToolOutput::error("`status` is required (done, blocked, or waiting)");
        };
        let Some(status) = NodeStatus::parse(status_s) else {
            return ToolOutput::error(format!("invalid status {status_s:?}: expected done, blocked, or waiting"));
        };
        if !matches!(status, NodeStatus::Done | NodeStatus::Blocked | NodeStatus::Waiting) {
            return ToolOutput::error("`status` must be done, blocked, or waiting");
        }
        let summary = args.get("summary").and_then(Value::as_str).unwrap_or("").trim().to_string();
        if summary.is_empty() {
            return ToolOutput::error("`summary` is required (<=140 chars)");
        }
        let knowledge_proposals = match parse_proposals(&args) {
            Ok(p) => p,
            Err(e) => return ToolOutput::error(e),
        };
        let report = NodeReport {
            status,
            summary,
            evidence: args.get("evidence").and_then(Value::as_str).map(str::to_string),
            waiting_ask: args.get("waiting_ask").and_then(Value::as_str).map(str::to_string),
            knowledge_proposals,
        };
        let store = ProjectStore::open_default();
        let settled = match &self.lease {
            Some(token) => {
                let items = parse_evidence_items(&args, &self.author);
                nexo_core::projects::work::settle(&store, &self.project, &self.node_id, token, &report, items)
                    .and_then(|_| store.load(&self.project))
                    .and_then(|p| {
                        let node = p.node(&self.node_id).cloned().ok_or_else(|| "node vanished".to_string())?;
                        let scribe = store.consolidate_proposals(
                            &self.project,
                            Some(&self.node_id),
                            &self.author,
                            &report.knowledge_proposals,
                        )?;
                        Ok((node, scribe))
                    })
            }
            None => store.complete_node_report(&self.project, &self.node_id, &self.author, &report),
        };
        match settled {
            Ok((node, scribe)) => {
                *self.recorded.lock().unwrap_or_else(|e| e.into_inner()) = Some(report);
                let mut msg =
                    format!("Recorded {}/{} as {}: {}", self.project, node.id, node.status.as_str(), node.summary);
                if !scribe.added_active.is_empty() {
                    msg.push_str(&format!(" · knowledge active: {}", scribe.added_active.join(", ")));
                }
                if !scribe.added_proposed.is_empty() {
                    msg.push_str(&format!(" · proposed for Inbox approval: {}", scribe.added_proposed.join(", ")));
                }
                if scribe.skipped_duplicates > 0 {
                    msg.push_str(&format!(" · {} duplicate(s) skipped", scribe.skipped_duplicates));
                }
                ToolOutput::ok(msg)
            }
            Err(e) => ToolOutput::error(e),
        }
    }
}

/// The optional `evidence_items` of a `node_report` call: at most 8, text cut to 300 chars.
pub(super) fn parse_evidence_items(args: &Value, author: &str) -> Vec<nexo_core::projects::Evidence> {
    use nexo_core::projects::{Evidence, EvidenceKind};
    let Some(items) = args.get("evidence_items").and_then(Value::as_array) else {
        return vec![];
    };
    items
        .iter()
        .filter_map(|i| {
            let text = i.get("text").and_then(Value::as_str)?.trim();
            if text.is_empty() {
                return None;
            }
            let kind = match i.get("kind").and_then(Value::as_str)? {
                "command" => EvidenceKind::Command,
                "test" => EvidenceKind::Test,
                "file" => EvidenceKind::File,
                "url" => EvidenceKind::Url,
                "diff" => EvidenceKind::Diff,
                "note" => EvidenceKind::Note,
                _ => return None,
            };
            Some(Evidence {
                kind,
                text: text.chars().take(300).collect(),
                path: i.get("path").and_then(Value::as_str).map(str::to_string),
                exit: i.get("exit").and_then(Value::as_i64).map(|e| e as i32),
                by: author.to_string(),
                verified: None,
                at: std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .map(|d| d.as_secs())
                    .unwrap_or(0),
            })
        })
        .take(8)
        .collect()
}
