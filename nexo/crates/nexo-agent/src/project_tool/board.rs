//! The `project_board` tool: inspect and change DAG nodes of mounted projects.

use async_trait::async_trait;
use nexo_core::projects::store::NodeUpsert;
use nexo_core::projects::{NodeStatus, ProjectStore};
use nexo_core::provider::ToolSpec;
use nexo_core::tool::{Compact, Tool, ToolContext, ToolKind, ToolOutput};
use serde_json::{json, Value};

use super::*;

/// Coordinator tool for managing progress DAG nodes on mounted detached projects.
pub struct ProjectBoardTool {
    mounted: MountedProjects,
}

impl ProjectBoardTool {
    pub fn new(mounted: MountedProjects) -> Self {
        Self { mounted }
    }
}

#[async_trait]
impl Tool for ProjectBoardTool {
    fn name(&self) -> &str {
        "project_board"
    }

    fn spec(&self) -> ToolSpec {
        ToolSpec {
            name: "project_board".into(),
            description: "Inspect and update the progress DAG of mounted projects. Actions: `list` (show tree), \
                          `add_node` (create a node with optional parent_id & depends_on), `update_node` \
                          (update title/status/progress/summary/evidence/waiting_ask/depends_on), `remove_node`, \
                          `approve_node`, `reject_node`."
                .into(),
            parameters: json!({
                "type": "object",
                "properties": {
                    "action": {
                        "type": "string",
                        "enum": ["list", "add_node", "update_node", "remove_node", "approve_node", "reject_node"],
                        "description": "Board operation."
                    },
                    "project": {"type": "string", "description": "Project slug (optional when exactly one project is mounted)."},
                    "node_id": {"type": "string", "description": "Node ID (optional on add_node to auto-assign n1, n2, ...)."},
                    "parent_id": {"type": "string", "description": "Parent node ID for tree grouping."},
                    "depends_on": {"type": "array", "items": {"type": "string"}, "description": "Prerequisite node IDs."},
                    "title": {"type": "string", "description": "Short node title (<=80 chars)."},
                    "status": {"type": "string", "enum": ["todo", "working", "waiting", "blocked", "done"]},
                    "progress": {"type": "integer", "minimum": 0, "maximum": 100},
                    "summary": {"type": "string", "description": "Concise verifiable summary (<=140 chars)."},
                    "evidence": {"type": "string", "description": "Commit SHA, test result, path, or draft ID."},
                    "waiting_ask": {"type": "string", "description": "Question, approval ask, or blocker reason."},
                    "mark_done": {"type": "boolean", "description": "For approve_node: mark done instead of returning to todo."}
                },
                "required": ["action"]
            }),
        }
    }

    fn compact(&self) -> Option<Compact<'_>> {
        Some(Compact {
            description: "Manage mounted project progress DAG nodes",
            params: &[("action", "list|add_node|update_node|remove_node|approve_node|reject_node")],
        })
    }

    fn kind(&self) -> ToolKind {
        ToolKind::Other
    }

    fn call_kind(&self, args: &Value) -> ToolKind {
        if args.get("action").and_then(Value::as_str) == Some("list") {
            ToolKind::Read
        } else {
            ToolKind::Other
        }
    }

    fn summary(&self, args: &Value) -> String {
        let act = args.get("action").and_then(Value::as_str).unwrap_or("list");
        let slug = args.get("project").and_then(Value::as_str).unwrap_or("");
        let title = args.get("title").or_else(|| args.get("node_id")).and_then(Value::as_str).unwrap_or("");
        match (slug.is_empty(), title.is_empty()) {
            (false, false) => format!("project_board {act} {slug}/{title}"),
            (false, true) => format!("project_board {act} {slug}"),
            (true, false) => format!("project_board {act} {title}"),
            (true, true) => format!("project_board {act}"),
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
            "list" => match store.load(&slug) {
                Ok(p) => {
                    let sum = p.summary();
                    let mut out = format!(
                        "{} ({}) · {}/{} done · {} working · {} waiting · {} blocked\n",
                        p.title,
                        p.slug,
                        sum.done_nodes,
                        sum.total_nodes,
                        sum.working_nodes,
                        sum.waiting_nodes,
                        sum.blocked_nodes
                    );
                    if !p.goal.is_empty() {
                        out.push_str(&format!("Goal: {}\n", p.goal));
                    }
                    if p.nodes.is_empty() {
                        out.push_str("(no nodes yet)\n");
                    } else {
                        for row in p.tree_rows() {
                            let n = &p.nodes[row.index];
                            let indent = "  ".repeat(row.depth);
                            let pct = row.computed_progress.map(|v| format!(" {v}%")).unwrap_or_default();
                            out.push_str(&format!("{indent}{} [{}] {}{pct}", n.status.glyph(), n.id, n.title));
                            if let Some(act) = &n.live_activity {
                                if n.status == NodeStatus::Working {
                                    out.push_str(&format!(" · live: {act}"));
                                }
                            }
                            if !row.unresolved_deps.is_empty() {
                                out.push_str(&format!(" (waits: {})", row.unresolved_deps.join(", ")));
                            }
                            if let Some(ask) = &n.waiting_ask {
                                if n.status.needs_attention() {
                                    out.push_str(&format!(" — {ask}"));
                                }
                            } else if !n.summary.is_empty() {
                                out.push_str(&format!(" — {}", n.summary));
                            }
                            out.push('\n');
                        }
                    }
                    ToolOutput::ok(out)
                }
                Err(e) => ToolOutput::error(e),
            },
            "add_node" | "update_node" => {
                let status = match args.get("status").and_then(Value::as_str) {
                    Some(s) => match NodeStatus::parse(s) {
                        Some(st) => Some(st),
                        None => return ToolOutput::error(format!("invalid status {s:?}")),
                    },
                    None => None,
                };
                let depends_on = args
                    .get("depends_on")
                    .and_then(Value::as_array)
                    .map(|a| a.iter().filter_map(|v| v.as_str().map(str::to_string)).collect::<Vec<_>>());
                let id = args
                    .get("node_id")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(str::to_string);
                if action == "update_node" && id.is_none() {
                    return ToolOutput::error("`update_node` requires `node_id`");
                }
                let patch = NodeUpsert {
                    id,
                    parent_id: args.get("parent_id").and_then(Value::as_str).map(str::to_string),
                    depends_on,
                    title: args.get("title").and_then(Value::as_str).map(str::to_string),
                    status,
                    progress: args.get("progress").and_then(Value::as_u64).map(|n| n.min(100) as u8),
                    summary: args.get("summary").and_then(Value::as_str).map(str::to_string),
                    evidence: args.get("evidence").and_then(Value::as_str).map(str::to_string),
                    waiting_ask: args.get("waiting_ask").and_then(Value::as_str).map(str::to_string),
                };
                match store.upsert_node(&slug, patch) {
                    Ok(n) => ToolOutput::ok(format!(
                        "{} [{}/{}] {} ({})",
                        n.status.glyph(),
                        slug,
                        n.id,
                        n.title,
                        n.status.as_str()
                    )),
                    Err(e) => ToolOutput::error(e),
                }
            }
            "remove_node" => {
                let Some(id) = args.get("node_id").and_then(Value::as_str).filter(|s| !s.is_empty()) else {
                    return ToolOutput::error("`remove_node` requires `node_id`");
                };
                match store.remove_node(&slug, id) {
                    Ok(()) => ToolOutput::ok(format!("removed node {slug}/{id}")),
                    Err(e) => ToolOutput::error(e),
                }
            }
            "approve_node" => {
                let Some(id) = args.get("node_id").and_then(Value::as_str).filter(|s| !s.is_empty()) else {
                    return ToolOutput::error("`approve_node` requires `node_id`");
                };
                let note = args.get("summary").or_else(|| args.get("waiting_ask")).and_then(Value::as_str);
                let mark_done = args.get("mark_done").and_then(Value::as_bool).unwrap_or(false);
                match store.approve_node(&slug, id, note, mark_done) {
                    Ok(n) => ToolOutput::ok(format!("approved {slug}/{} -> {}", n.id, n.status.as_str())),
                    Err(e) => ToolOutput::error(e),
                }
            }
            "reject_node" => {
                let Some(id) = args.get("node_id").and_then(Value::as_str).filter(|s| !s.is_empty()) else {
                    return ToolOutput::error("`reject_node` requires `node_id`");
                };
                let reason =
                    args.get("summary").or_else(|| args.get("waiting_ask")).and_then(Value::as_str).unwrap_or("");
                match store.reject_node(&slug, id, reason) {
                    Ok(n) => ToolOutput::ok(format!("rejected {slug}/{} -> blocked ({})", n.id, n.summary)),
                    Err(e) => ToolOutput::error(e),
                }
            }
            _ => ToolOutput::error(
                "`action` must be list, add_node, update_node, remove_node, approve_node, or reject_node",
            ),
        }
    }
}
