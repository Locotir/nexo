//! The `work` tool: the coordinator's single entry to a work run (propose, replan, verify, skip, ask,
//! status, close). Coordinator only; workers never get it. State lives in the project store
//! (`nexo_core::projects::work`); this file validates arguments, asks the person to approve plans and
//! renders short answers.

use std::sync::Arc;

use async_trait::async_trait;
use nexo_core::projects::work::{self, NodePlan};
use nexo_core::projects::{clamp_line, clamp_text, Evidence, EvidenceKind, ProjectStore};
use nexo_core::provider::ToolSpec;
use nexo_core::tool::{Compact, Tool, ToolContext, ToolKind, ToolOutput};
use nexo_core::{PermissionMode, Question, QuestionOption};
use serde_json::{json, Value};

use crate::ask::ChannelAsker;
use crate::project_tool::MountedProjects;

/// Coordinator prompt appended while a run is mounted; `{constraints}` is replaced by [`prompt`].
const PROMPT: &str = include_str!("work_prompt.md");

pub const APPROVE: &str = "Start work";
pub const EDIT: &str = "Edit plan";
pub const CANCEL: &str = "Cancel";

/// The coordinator prompt with the run's constraints appended (one per line).
pub fn prompt(constraints: &[String]) -> String {
    let mut out = PROMPT.trim_end().to_string();
    if constraints.is_empty() {
        out.push_str(" none.");
    } else {
        for c in constraints {
            out.push_str("\n  - ");
            out.push_str(&clamp_line(c, 200));
        }
    }
    out
}

/// Reads the live permission mode of the session.
pub type ModeFn = Arc<dyn Fn() -> PermissionMode + Send + Sync>;

pub struct WorkTool {
    mounted: MountedProjects,
    asker: Option<Arc<ChannelAsker>>,
    mode: ModeFn,
    store: ProjectStore,
    cfg: nexo_core::config::WorkConfig,
}

impl WorkTool {
    pub fn new(mounted: MountedProjects, asker: Option<Arc<ChannelAsker>>, mode: ModeFn) -> Self {
        Self { mounted, asker, mode, store: ProjectStore::open_default(), cfg: Default::default() }
    }

    /// Same, over a given store (tests).
    pub fn with_store(
        mounted: MountedProjects,
        asker: Option<Arc<ChannelAsker>>,
        mode: ModeFn,
        store: ProjectStore,
    ) -> Self {
        Self { mounted, asker, mode, store, cfg: Default::default() }
    }

    /// The `[work]` limits: they fill the budget keys a proposal leaves out.
    pub fn with_config(mut self, cfg: nexo_core::config::WorkConfig) -> Self {
        self.cfg = cfg;
        self
    }

    /// The proposal's budget with the configured limits under it.
    fn budget(&self, args: &Value) -> Value {
        let mut b = match args.get("budget") {
            Some(Value::Object(m)) => m.clone(),
            _ => serde_json::Map::new(),
        };
        b.entry("max_workers").or_insert_with(|| Value::from(self.cfg.workers()));
        b.entry("max_attempts").or_insert_with(|| Value::from(self.cfg.attempts()));
        if let Some(c) = self.cfg.max_cost.filter(|c| c.is_finite() && *c > 0.0) {
            b.entry("max_cost_micros").or_insert_with(|| Value::from((c * 1_000_000.0).round() as u64));
        }
        Value::Object(b)
    }

    fn slug(&self, args: &Value) -> Result<String, String> {
        if let Some(s) = args.get("project").and_then(Value::as_str).map(str::trim).filter(|s| !s.is_empty()) {
            return nexo_core::projects::normalize_slug(s);
        }
        let list = self.mounted.lock().unwrap_or_else(|e| e.into_inner()).clone();
        match list.as_slice() {
            [only] => Ok(only.clone()),
            [] => Err("no work run mounted; call `work {action:\"propose\"}` first".into()),
            many => Err(format!("multiple projects mounted ({}); specify `project`", many.join(", "))),
        }
    }
}

fn str_arg<'a>(args: &'a Value, key: &str) -> &'a str {
    args.get(key).and_then(Value::as_str).map(str::trim).unwrap_or("")
}

fn parse_nodes(args: &Value, key: &str) -> Result<Vec<NodePlan>, String> {
    match args.get(key) {
        None | Some(Value::Null) => Ok(Vec::new()),
        Some(v) => serde_json::from_value(v.clone()).map_err(|e| format!("invalid `{key}`: {e}")),
    }
}

fn parse_constraints(args: &Value) -> Vec<String> {
    args.get("constraints")
        .and_then(Value::as_array)
        .map(|a| a.iter().filter_map(Value::as_str).map(|s| clamp_line(s, 200)).filter(|s| !s.is_empty()).collect())
        .unwrap_or_default()
}

fn parse_evidence(args: &Value) -> Result<Evidence, String> {
    let ev = args.get("evidence").ok_or("`evidence` is required: {kind, text, exit?}")?;
    let kind = match ev.get("kind").and_then(Value::as_str).unwrap_or("note") {
        "command" => EvidenceKind::Command,
        "test" => EvidenceKind::Test,
        "file" => EvidenceKind::File,
        "url" => EvidenceKind::Url,
        "diff" => EvidenceKind::Diff,
        "note" => EvidenceKind::Note,
        other => return Err(format!("invalid evidence kind {other:?}: command, test, file, url, diff or note")),
    };
    let text = clamp_text(ev.get("text").and_then(Value::as_str).unwrap_or("").trim(), 300);
    if text.is_empty() {
        return Err("`evidence.text` must not be empty".into());
    }
    let exit = ev.get("exit").and_then(Value::as_i64).and_then(|n| i32::try_from(n).ok());
    let at = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0);
    Ok(Evidence { kind, text, path: None, exit, by: "coordinator".into(), verified: Some(true), at })
}

/// The plan as markdown for the approval modal.
fn plan_view(objective: &str, nodes: &[NodePlan], constraints: &[String]) -> String {
    let mut s = format!("**{}**\n\n", clamp_line(objective, 160));
    for n in nodes {
        let deps =
            if n.depends_on.is_empty() { String::new() } else { format!(" (after {})", n.depends_on.join(", ")) };
        s.push_str(&format!("- `{}` {}{}\n", n.id, clamp_line(&n.title, 120), deps));
        if let Some(c) = n.check.as_deref().filter(|c| !c.is_empty()) {
            s.push_str(&format!("  check: {}\n", clamp_line(c, 300)));
        }
    }
    if !constraints.is_empty() {
        s.push_str("\nConstraints:\n");
        for c in constraints {
            s.push_str(&format!("- {c}\n"));
        }
    }
    s
}

fn problems(p: Vec<work::Problem>) -> String {
    let lines: Vec<String> = p.iter().map(|x| format!("- {x}")).collect();
    format!("plan rejected:\n{}", lines.join("\n"))
}

#[async_trait]
impl Tool for WorkTool {
    fn name(&self) -> &str {
        "work"
    }

    fn spec(&self) -> ToolSpec {
        ToolSpec {
            name: "work".into(),
            description: "Coordinate a multi-part job. `propose` a plan (nodes with spec and check; the person \
                          approves), `replan`, `verify` a reported node, `skip`, `ask` the person, `status`, `close`."
                .into(),
            parameters: json!({
                "type": "object",
                "properties": {
                    "action": {"type": "string",
                        "enum": ["propose", "replan", "verify", "skip", "ask", "status", "close"]},
                    "objective": {"type": "string"},
                    "nodes": {"type": "array", "description": "propose: the plan.", "items": {"type": "object",
                        "properties": {
                            "id": {"type": "string"}, "title": {"type": "string"}, "spec": {"type": "string"},
                            "check": {"type": "string"},
                            "kind": {"type": "string", "enum": ["task", "group", "check", "human"]},
                            "depends_on": {"type": "array", "items": {"type": "string"}},
                            "parent_id": {"type": "string"}, "agent": {"type": "string"}, "model": {"type": "string"}
                        }, "required": ["id", "title", "spec"]}},
                    "add": {"type": "array", "description": "replan: nodes to add (same shape as nodes).", "items": {"type": "object"}},
                    "update": {"type": "array", "description": "replan: nodes to change, by id.", "items": {"type": "object"}},
                    "remove": {"type": "array", "items": {"type": "string"}},
                    "constraints": {"type": "array", "items": {"type": "string"}},
                    "budget": {"type": "object", "properties": {
                        "max_cost_micros": {"type": "integer"}, "max_tokens": {"type": "integer"},
                        "max_workers": {"type": "integer"}, "max_attempts": {"type": "integer"}}},
                    "node_id": {"type": "string"},
                    "ok": {"type": "boolean", "description": "verify: the check passed."},
                    "evidence": {"type": "object", "properties": {
                        "kind": {"type": "string"}, "text": {"type": "string"}, "exit": {"type": "integer"}}},
                    "new_evidence": {"type": "string", "description": "propose/replan: why a closed node may be redone."},
                    "reason": {"type": "string"}, "question": {"type": "string"}, "summary": {"type": "string"},
                    "project": {"type": "string"}
                },
                "required": ["action"]
            }),
        }
    }

    fn compact(&self) -> Option<Compact<'_>> {
        Some(Compact {
            description: "Coordinate a work run: plan, verify, replan, close",
            params: &[("action", "propose|replan|verify|skip|ask|status|close")],
        })
    }

    fn kind(&self) -> ToolKind {
        ToolKind::Other
    }

    fn call_kind(&self, args: &Value) -> ToolKind {
        if args.get("action").and_then(Value::as_str) == Some("status") {
            ToolKind::Read
        } else {
            ToolKind::Other
        }
    }

    fn handles_cancel(&self) -> bool {
        true
    }

    fn summary(&self, args: &Value) -> String {
        let act = args.get("action").and_then(Value::as_str).unwrap_or("status");
        let node = args.get("node_id").and_then(Value::as_str).unwrap_or("");
        if node.is_empty() {
            format!("work {act}")
        } else {
            format!("work {act} {node}")
        }
    }

    async fn run(&self, args: Value, ctx: &ToolContext) -> ToolOutput {
        let action = str_arg(&args, "action").to_string();
        let mode = (self.mode)();
        if mode == PermissionMode::ReadOnly && action != "status" {
            if action == "propose" {
                let nodes = parse_nodes(&args, "nodes").unwrap_or_default();
                return ToolOutput::error(format!(
                    "read-only mode: work cannot start. Plan as text instead:\n{}",
                    plan_view(str_arg(&args, "objective"), &nodes, &parse_constraints(&args))
                ));
            }
            return ToolOutput::error("read-only mode: only `work {action:\"status\"}` is allowed");
        }
        match action.as_str() {
            "propose" => self.propose(&args, ctx, mode).await,
            "replan" => self.replan(&args),
            "verify" => self.verify(&args),
            "skip" => self.skip(&args),
            "ask" => self.ask(&args),
            "status" => self.status(&args),
            "close" => self.close(&args),
            other => ToolOutput::error(format!(
                "unknown action {other:?}: propose, replan, verify, skip, ask, status or close"
            )),
        }
    }
}

impl WorkTool {
    async fn propose(&self, args: &Value, ctx: &ToolContext, mode: PermissionMode) -> ToolOutput {
        let objective = clamp_line(str_arg(args, "objective"), 200);
        if objective.is_empty() {
            return ToolOutput::error("`objective` is required");
        }
        let nodes = match parse_nodes(args, "nodes") {
            Ok(n) if !n.is_empty() => n,
            Ok(_) => return ToolOutput::error("`nodes` is required: at least one node"),
            Err(e) => return ToolOutput::error(e),
        };
        if let Err(p) = work::validate_plan(&nodes) {
            return ToolOutput::error(problems(p));
        }
        let constraints = parse_constraints(args);
        if mode != PermissionMode::Auto {
            let Some(asker) = &self.asker else {
                return ToolOutput::error("cannot request plan approval without an interface");
            };
            let q = Question {
                id: ctx.call_id.clone(),
                header: "Work plan".into(),
                question: "Start this work run?".into(),
                options: vec![
                    QuestionOption { label: APPROVE.into(), description: "Create the board and begin".into() },
                    QuestionOption { label: EDIT.into(), description: "Send a note back and re-plan".into() },
                    QuestionOption { label: CANCEL.into(), description: "Do not start".into() },
                ],
                multi: false,
                auto_at_ms: None,
                plan: Some(plan_view(&objective, &nodes, &constraints)),
            };
            let answer = tokio::select! {
                a = asker.ask(q) => a,
                _ = ctx.cancel.cancelled() => {
                    asker.resolve(&ctx.call_id, None);
                    return ToolOutput::error("cancelled");
                }
            };
            match answer.as_deref() {
                Some(APPROVE) => {}
                Some(EDIT) => {
                    return ToolOutput::error(
                        "plan not approved: the person wants changes; ask what to change, then propose again",
                    )
                }
                Some(CANCEL) | None => return ToolOutput::error("plan cancelled by the person; do not start the run"),
                Some(note) => {
                    return ToolOutput::error(format!(
                        "plan not approved; note from the person: {}. Revise and propose again",
                        clamp_text(note, 600)
                    ))
                }
            }
        }
        let budget = self.budget(args);
        match work::start_run(
            &self.store,
            &objective,
            &ctx.session_id,
            &nodes,
            &constraints,
            &budget,
            str_arg(args, "new_evidence"),
        ) {
            Ok(slug) => {
                let mut m = self.mounted.lock().unwrap_or_else(|e| e.into_inner());
                if !m.contains(&slug) {
                    m.push(slug.clone());
                }
                drop(m);
                ToolOutput::ok(format!(
                    "run `{slug}` started with {} nodes. Launch ready nodes with `task {{node_id}}`.",
                    nodes.len()
                ))
            }
            Err(e) => ToolOutput::error(e),
        }
    }

    fn replan(&self, args: &Value) -> ToolOutput {
        let slug = match self.slug(args) {
            Ok(s) => s,
            Err(e) => return ToolOutput::error(e),
        };
        let reason = clamp_line(str_arg(args, "reason"), 200);
        if reason.is_empty() {
            return ToolOutput::error("`reason` is required: one line on why the plan changes");
        }
        let (add, update) = match (parse_nodes(args, "add"), parse_nodes(args, "update")) {
            (Ok(a), Ok(u)) => (a, u),
            (Err(e), _) | (_, Err(e)) => return ToolOutput::error(e),
        };
        let remove: Vec<String> = args
            .get("remove")
            .and_then(Value::as_array)
            .map(|a| a.iter().filter_map(Value::as_str).map(str::to_string).collect())
            .unwrap_or_default();
        if add.is_empty() && update.is_empty() && remove.is_empty() {
            return ToolOutput::error("nothing to change: pass `add`, `update` or `remove`");
        }
        match work::replan(&self.store, &slug, &add, &update, &remove, &reason, str_arg(args, "new_evidence")) {
            Ok(rev) => ToolOutput::ok(format!("replanned `{slug}`: plan rev {rev}")),
            Err(e) => ToolOutput::error(e),
        }
    }

    fn verify(&self, args: &Value) -> ToolOutput {
        let slug = match self.slug(args) {
            Ok(s) => s,
            Err(e) => return ToolOutput::error(e),
        };
        let node = str_arg(args, "node_id");
        if node.is_empty() {
            return ToolOutput::error("`node_id` is required");
        }
        let Some(ok) = args.get("ok").and_then(Value::as_bool) else {
            return ToolOutput::error("`ok` is required: true when the check passed");
        };
        let ev = match parse_evidence(args) {
            Ok(e) => e,
            Err(e) => return ToolOutput::error(e),
        };
        match work::verify(&self.store, &slug, node, ok, ev) {
            Ok(n) => ToolOutput::ok(format!("{node}: {}", n.status.as_str())),
            Err(e) => ToolOutput::error(e),
        }
    }

    fn skip(&self, args: &Value) -> ToolOutput {
        let slug = match self.slug(args) {
            Ok(s) => s,
            Err(e) => return ToolOutput::error(e),
        };
        let (node, reason) = (str_arg(args, "node_id"), clamp_line(str_arg(args, "reason"), 200));
        if node.is_empty() || reason.is_empty() {
            return ToolOutput::error("`node_id` and `reason` are required");
        }
        match work::skip(&self.store, &slug, node, &reason) {
            Ok(()) => ToolOutput::ok(format!("{node}: skipped")),
            Err(e) => ToolOutput::error(e),
        }
    }

    fn ask(&self, args: &Value) -> ToolOutput {
        let slug = match self.slug(args) {
            Ok(s) => s,
            Err(e) => return ToolOutput::error(e),
        };
        let (node, q) = (str_arg(args, "node_id"), clamp_text(str_arg(args, "question"), 300));
        if node.is_empty() || q.is_empty() {
            return ToolOutput::error("`node_id` and `question` are required");
        }
        match work::ask(&self.store, &slug, node, &q) {
            Ok(()) => ToolOutput::ok(format!("{node}: waiting on the person")),
            Err(e) => ToolOutput::error(e),
        }
    }

    fn status(&self, args: &Value) -> ToolOutput {
        let slug = match self.slug(args) {
            Ok(s) => s,
            Err(e) => return ToolOutput::error(e),
        };
        match nexo_core::projects::coordinator_digest(&self.store, &[slug], "", 1500) {
            Some(text) => ToolOutput::ok(text),
            None => ToolOutput::error("no board to show"),
        }
    }

    fn close(&self, args: &Value) -> ToolOutput {
        let slug = match self.slug(args) {
            Ok(s) => s,
            Err(e) => return ToolOutput::error(e),
        };
        let summary = clamp_text(str_arg(args, "summary"), 1200);
        if summary.is_empty() {
            return ToolOutput::error("`summary` is required: list each node as verified, failed or skipped");
        }
        match work::close(&self.store, &slug, &summary) {
            Ok(()) => {
                self.mounted.lock().unwrap_or_else(|e| e.into_inner()).retain(|s| s != &slug);
                ToolOutput::ok(format!("run `{slug}` closed"))
            }
            Err(e) => ToolOutput::error(e),
        }
    }
}

#[cfg(test)]
mod tests;
