//! The `project_knowledge` tool: list, search and propose anchored knowledge cards.

use async_trait::async_trait;
use nexo_core::projects::{KnowledgeKind, KnowledgeProposal, KnowledgeStatus, ProjectStore};
use nexo_core::provider::ToolSpec;
use nexo_core::tool::{Compact, Tool, ToolContext, ToolKind, ToolOutput};
use serde_json::{json, Value};

use super::*;

/// Coordinator tool for querying or proposing anchored knowledge (`rule`, `decision`, `ref`).
pub struct ProjectKnowledgeTool {
    mounted: MountedProjects,
}

impl ProjectKnowledgeTool {
    pub fn new(mounted: MountedProjects) -> Self {
        Self { mounted }
    }
}

#[async_trait]
impl Tool for ProjectKnowledgeTool {
    fn name(&self) -> &str {
        "project_knowledge"
    }

    fn spec(&self) -> ToolSpec {
        ToolSpec {
            name: "project_knowledge".into(),
            description: "Inspect or propose anchored project knowledge (`rule`, `decision`, `ref`). Agent-proposed \
                          rules and decisions enter `/panel` Inbox as `proposed` for owner approval; low-risk refs \
                          activate immediately with Scribe deduplication."
                .into(),
            parameters: json!({
                "type": "object",
                "properties": {
                    "action": {"type": "string", "enum": ["list", "search", "propose"]},
                    "project": {"type": "string", "description": "Project slug (optional when exactly one project is mounted)."},
                    "kind": {"type": "string", "enum": ["rule", "decision", "ref"]},
                    "query": {"type": "string", "description": "Search text for `search`."},
                    "title": {"type": "string", "description": "Card title (<=120 chars) for `propose`."},
                    "body": {"type": "string", "description": "Concise card body (<=400 chars) for `propose`."},
                    "tags": {"type": "array", "items": {"type": "string"}},
                    "supersedes": {"type": "string", "description": "Optional ID (e.g. k3) of an older card this replaces."},
                    "source_node": {"type": "string", "description": "Optional node ID where this was learned."}
                },
                "required": ["action"]
            }),
        }
    }

    fn compact(&self) -> Option<Compact<'_>> {
        Some(Compact {
            description: "Inspect or propose anchored project knowledge",
            params: &[("action", "list|search|propose")],
        })
    }

    fn kind(&self) -> ToolKind {
        ToolKind::Read
    }

    fn call_kind(&self, args: &Value) -> ToolKind {
        if args.get("action").and_then(Value::as_str) == Some("propose") {
            ToolKind::Write
        } else {
            ToolKind::Read
        }
    }

    fn summary(&self, args: &Value) -> String {
        let act = args.get("action").and_then(Value::as_str).unwrap_or("list");
        let detail = args.get("title").or_else(|| args.get("query")).and_then(Value::as_str).unwrap_or("");
        if detail.is_empty() {
            format!("project_knowledge {act}")
        } else {
            format!("project_knowledge {act}: {detail}")
        }
    }

    async fn run(&self, args: Value, _ctx: &ToolContext) -> ToolOutput {
        let action = args.get("action").and_then(Value::as_str).unwrap_or("");
        let slug = match resolve_project(&args, &self.mounted) {
            Ok(s) => s,
            Err(e) => return ToolOutput::error(e),
        };
        let store = ProjectStore::open_default();
        match action {
            "list" | "search" => {
                let p = match store.load(&slug) {
                    Ok(p) => p,
                    Err(e) => return ToolOutput::error(e),
                };
                let kind_filter = args.get("kind").and_then(Value::as_str).and_then(KnowledgeKind::parse);
                let q = args.get("query").and_then(Value::as_str).unwrap_or("").trim().to_ascii_lowercase();
                let mut rows = Vec::new();
                for k in &p.knowledge {
                    if k.status == KnowledgeStatus::Superseded {
                        continue;
                    }
                    if kind_filter.is_some_and(|kf| k.kind != kf) {
                        continue;
                    }
                    if !q.is_empty() {
                        let hay = format!("{} {} {}", k.title, k.body, k.tags.join(" ")).to_ascii_lowercase();
                        if !hay.contains(&q) {
                            continue;
                        }
                    }
                    rows.push(format!(
                        "- [{} {} · {}] {}: {}",
                        k.kind.as_str(),
                        k.id,
                        k.status.as_str(),
                        k.title,
                        k.body
                    ));
                }
                if rows.is_empty() {
                    ToolOutput::ok(format!("no matching knowledge cards in {slug}"))
                } else {
                    ToolOutput::ok(rows.join("\n"))
                }
            }
            "propose" => {
                let kind_str = args.get("kind").and_then(Value::as_str).unwrap_or("ref");
                let Some(kind) = KnowledgeKind::parse(kind_str) else {
                    return ToolOutput::error(format!("invalid kind {kind_str:?}: expected rule, decision, or ref"));
                };
                let title = args.get("title").and_then(Value::as_str).unwrap_or("").trim();
                let body = args.get("body").and_then(Value::as_str).unwrap_or("").trim();
                if title.is_empty() || body.is_empty() {
                    return ToolOutput::error("`propose` requires non-empty `title` and `body`");
                }
                let tags = args
                    .get("tags")
                    .and_then(Value::as_array)
                    .map(|a| a.iter().filter_map(|v| v.as_str().map(str::to_string)).collect())
                    .unwrap_or_default();
                let supersedes = args
                    .get("supersedes")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(str::to_string);
                let source_node = args.get("source_node").and_then(Value::as_str).filter(|s| !s.is_empty());
                let prop = KnowledgeProposal { kind, title: title.into(), body: body.into(), tags, supersedes };
                match store.consolidate_proposals(&slug, source_node, "agent:coordinator", &[prop]) {
                    Ok(out) => {
                        if out.skipped_duplicates > 0 {
                            ToolOutput::ok("already recorded (duplicate skipped by Scribe)")
                        } else if !out.added_proposed.is_empty() {
                            ToolOutput::ok(format!(
                                "proposed {} in {slug} (waiting for owner approval in /panel Inbox)",
                                out.added_proposed.join(", ")
                            ))
                        } else {
                            ToolOutput::ok(format!("recorded {} active in {slug}", out.added_active.join(", ")))
                        }
                    }
                    Err(e) => ToolOutput::error(e),
                }
            }
            _ => ToolOutput::error("`action` must be list, search, or propose"),
        }
    }
}
