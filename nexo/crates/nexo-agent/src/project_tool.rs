//! Tools for detached projects:
//! - `project_board`: coordinator tool to inspect/add/update/approve/reject DAG nodes on mounted projects.
//! - `project_knowledge`: coordinator tool to list/search/propose anchored knowledge cards (`rule`, `decision`, `ref`).
//! - `node_report`: mandatory completion-gate tool given ONLY to sub-agent workers bound to a `(project, node_id)`.

use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use nexo_core::projects::store::NodeUpsert;
use nexo_core::projects::{KnowledgeKind, KnowledgeProposal, KnowledgeStatus, NodeReport, NodeStatus, ProjectStore};
use nexo_core::provider::ToolSpec;
use nexo_core::tool::{Compact, Tool, ToolContext, ToolKind, ToolOutput};
use serde_json::{json, Value};

/// Shared mirror of the session's currently mounted project slugs.
pub type MountedProjects = Arc<Mutex<Vec<String>>>;

fn resolve_project(args: &Value, mounted: &MountedProjects) -> Result<String, String> {
    if let Some(slug) = args.get("project").and_then(Value::as_str).map(str::trim).filter(|s| !s.is_empty()) {
        return nexo_core::projects::normalize_slug(slug);
    }
    let list = mounted.lock().unwrap_or_else(|e| e.into_inner()).clone();
    match list.as_slice() {
        [only] => Ok(only.clone()),
        [] => Err("no project mounted; mount one with `/project` or pass `project`".into()),
        many => Err(format!("multiple projects mounted ({}); specify `project`", many.join(", "))),
    }
}

fn parse_proposals(args: &Value) -> Result<Vec<KnowledgeProposal>, String> {
    let Some(val) = args.get("knowledge_proposals") else {
        return Ok(Vec::new());
    };
    let Some(arr) = val.as_array() else {
        return Err("`knowledge_proposals` must be an array".into());
    };
    let mut out = Vec::with_capacity(arr.len());
    for item in arr {
        let kind_str = item.get("kind").and_then(Value::as_str).unwrap_or("ref");
        let kind = KnowledgeKind::parse(kind_str)
            .ok_or_else(|| format!("invalid knowledge kind {kind_str:?}: expected rule, decision, or ref"))?;
        let title = item.get("title").and_then(Value::as_str).unwrap_or("").trim().to_string();
        let body = item.get("body").and_then(Value::as_str).unwrap_or("").trim().to_string();
        if title.is_empty() || body.is_empty() {
            return Err("each knowledge proposal requires non-empty `title` and `body`".into());
        }
        let tags = item
            .get("tags")
            .and_then(Value::as_array)
            .map(|a| a.iter().filter_map(|v| v.as_str().map(str::to_string)).collect())
            .unwrap_or_default();
        let supersedes =
            item.get("supersedes").and_then(Value::as_str).map(str::trim).filter(|s| !s.is_empty()).map(str::to_string);
        out.push(KnowledgeProposal { kind, title, body, tags, supersedes });
    }
    Ok(out)
}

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
fn parse_evidence_items(args: &Value, author: &str) -> Vec<nexo_core::projects::Evidence> {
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

#[cfg(test)]
mod tests {
    #[test]
    fn evidence_items_are_capped_and_cut() {
        let long = "x".repeat(400);
        let mut items =
            vec![json!({"kind": "bogus", "text": "dropped"}), json!({"kind": "test", "text": long, "exit": 0})];
        for _ in 0..10 {
            items.push(json!({"kind": "note", "text": "n"}));
        }
        let got = parse_evidence_items(&json!({"evidence_items": items}), "agent:r");
        assert_eq!(got.len(), 8);
        assert_eq!(got[0].text.chars().count(), 300);
        assert_eq!(got[0].exit, Some(0));
        assert!(parse_evidence_items(&json!({}), "a").is_empty());
    }

    use super::*;
    use nexo_core::message::Message;
    use nexo_core::stream::StreamEvent;

    #[tokio::test]
    #[allow(clippy::await_holding_lock)]
    async fn project_tools_and_node_report_completion_gate_work_end_to_end() {
        let _g = crate::DATA_DIR_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let d = tempfile::tempdir().unwrap();
        std::env::set_var("NEXO_DATA_DIR", d.path());
        let store = ProjectStore::open_default();
        store.create_project("nexo-race", "Nexo & RACE", "Build mission control").unwrap();
        let mounted: MountedProjects = Arc::new(Mutex::new(vec!["nexo-race".into()]));

        let board = ProjectBoardTool::new(mounted.clone());
        let ctx = ToolContext::new(d.path().to_path_buf());
        let out = board.run(json!({"action": "add_node", "title": "Implement completion gate"}), &ctx).await;
        assert!(!out.is_error, "{}", out.content);
        let list = board.run(json!({"action": "list"}), &ctx).await;
        assert!(list.content.contains("[n1] Implement completion gate"), "{}", list.content);

        // Bind a worker to n1 via SubAgent with a scripted client that first tries to end without
        // calling `node_report` (must be caught by the Completion Gate!), then calls `node_report`.
        use crate::client::{ModelClient, Target};
        use nexo_core::config::ProviderConfig;
        use nexo_core::provider::{EventStream, ModelRequest};
        use std::sync::atomic::{AtomicUsize, Ordering};

        struct GateClient {
            calls: AtomicUsize,
            seen_prompts: Mutex<Vec<Vec<Message>>>,
        }
        #[async_trait]
        impl ModelClient for GateClient {
            async fn stream(
                &self,
                _cfg: &ProviderConfig,
                req: &ModelRequest,
                _retries: u32,
            ) -> Result<EventStream, nexo_core::ProviderError> {
                self.seen_prompts.lock().unwrap().push(req.messages.clone());
                let n = self.calls.fetch_add(1, Ordering::SeqCst);
                let evs = if n == 0 {
                    // Attempt to stop silently without calling `node_report`.
                    vec![
                        StreamEvent::TextDelta("All done!".into()),
                        StreamEvent::Finish(nexo_core::stream::FinishReason::Stop),
                        StreamEvent::Done,
                    ]
                } else if n == 1 {
                    // Forced by Completion Gate: call `node_report` with a Rule proposal.
                    let args = json!({
                        "status": "waiting",
                        "summary": "Gate verified and ready for owner sign-off.",
                        "evidence": "test-pass",
                        "waiting_ask": "Approve merging Mission Control?",
                        "knowledge_proposals": [{
                            "kind": "rule",
                            "title": "Always gate worker completion",
                            "body": "Node-bound workers must call node_report before exiting."
                        }]
                    });
                    vec![
                        StreamEvent::ToolCallStart { id: "c_rep".into(), name: "node_report".into() },
                        StreamEvent::ToolCallDelta { id: "c_rep".into(), partial_json: args.to_string() },
                        StreamEvent::ToolCallEnd { id: "c_rep".into(), name: "node_report".into(), args },
                        StreamEvent::Finish(nexo_core::stream::FinishReason::ToolUse),
                        StreamEvent::Done,
                    ]
                } else {
                    vec![
                        StreamEvent::TextDelta("Reported node n1.".into()),
                        StreamEvent::Finish(nexo_core::stream::FinishReason::Stop),
                        StreamEvent::Done,
                    ]
                };
                Ok(Box::pin(futures::stream::iter(evs)))
            }
        }

        let client = Arc::new(GateClient { calls: AtomicUsize::new(0), seen_prompts: Mutex::new(Vec::new()) });
        let cfg = ProviderConfig::new("mock", "http://offline.invalid", None);
        let target = Target::new("mock", cfg, "m1");
        let host: crate::subagent::HostCell = Arc::new(std::sync::OnceLock::new());
        let sub = crate::subagent::SubAgent::new(client.clone(), target, &nexo_core::ToolSet::new(), Vec::new(), host)
            .with_mounted_projects(mounted);

        let res = sub.run(json!({"prompt": "Finish node n1", "node_id": "n1", "agent": "general"}), &ctx).await;
        assert!(!res.is_error, "worker failed: {}", res.content);
        assert_eq!(
            client.calls.load(Ordering::SeqCst),
            3,
            "Completion Gate must reject silent stop and force node_report"
        );

        let prompts = client.seen_prompts.lock().unwrap();
        assert!(
            prompts[0][0].text().contains("<project-node-context>"),
            "worker must receive surgical node context package"
        );
        assert!(
            prompts[1].last().unwrap().text().contains("[node completion gate]"),
            "second round must inject completion gate rejection"
        );

        let proj = store.load("nexo-race").unwrap();
        let node = proj.node("n1").unwrap();
        assert_eq!(node.status, NodeStatus::Waiting);
        assert_eq!(node.summary, "Gate verified and ready for owner sign-off.");
        assert_eq!(node.evidence.as_deref(), Some("test-pass"));
        assert_eq!(proj.knowledge.len(), 1);
        assert_eq!(proj.knowledge[0].status, KnowledgeStatus::Proposed);

        std::env::remove_var("NEXO_DATA_DIR");
    }
}
