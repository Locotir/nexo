//! Dual-graph coordination engine, adapted from ARTEX's two-graph model for general development,
//! research and multi-step work.
//!
//! Maintains two linked graphs derived deterministically from session history (zero extra model
//! calls, zero prompt-cache invalidation when rendered into the request-only ephemeral tail):
//!
//! 1. **Entity / Surface graph (`EntityGraph`)** — *what exists and its live coverage state*:
//!    deduplicated files, checks (tests/builds/linters), external resources (URLs/queries/MCP),
//!    and durable facts/constraints extracted automatically from tool calls and results. Tracks
//!    edit-to-check invalidation (`edited_unverified` vs `verified`, `stale` checks).
//! 2. **Execution / Exploration graph (`ExecGraph`)** — *what we are trying to achieve, what was
//!    tried, what it yielded, and what is next*: `Goal -> Intent -> Fact / DeadEnd` nodes joined
//!    by causal edges (`spawns`, `yields`, `derived_from`, `proves`), with hot/cold subgraph
//!    compression (live frontier + upstream causal ancestors + direct fresh children stay hot;
//!    settled branches fold via connected-component and shared-parent union-find grouping) and
//!    closed-hypothesis (`DeadEnd`) detection so repeated failures trigger a pivot instead of loops.
//!
//! **Anchors** link execution nodes to canonical entity IDs (`node_id <-> entity_id`), letting
//! both the main coordinator and delegated sub-agents see coverage gaps, active frontier steps,
//! and ruled-out approaches within a strict token budget.

use std::borrow::Cow;
use std::collections::{BTreeMap, BTreeSet, HashMap};

use nexo_core::message::{latest_person, Message, Part, Role};
use nexo_core::tool::{TodoItem, TodoStatus};
use serde_json::Value;

use crate::repeat::one_line;

/// Default token budget for the coordinator's ephemeral `<coordination-graph>` tail.
pub const COORDINATOR_BUDGET_TOKENS: usize = 280;
/// Tighter token budget for small context windows (`< 8_000` tokens).
pub const SMALL_WINDOW_BUDGET_TOKENS: usize = 120;
/// Default token budget for the worker's anchored dual-graph slice inside a sub-agent briefing.
pub const WORKER_BUDGET_TOKENS: usize = 180;
/// Minimum inactive step age before a settled, non-hot node becomes eligible for cold folding.
const COLD_AGE_STEPS: usize = 4;
/// Minimum component size for cold folding (leaves lone singletons readable unless grouped under a shared parent).
const COLD_MIN_GROUP: usize = 2;

/// Unique ID of a deduplicated entity in Graph 1.
mod graphs;
pub use graphs::*;

/// Both linked graphs built from a session's history and active coordination state.
#[derive(Debug, Default, Clone)]
pub struct DualGraph {
    pub entities: EntityGraph,
    pub exec: ExecGraph,
    /// Anchor index: entity ID -> execution node IDs that touched it.
    pub entity_to_exec: BTreeMap<EntityId, Vec<usize>>,
    /// Total observed tool steps in the session.
    pub total_steps: usize,
    /// Total assistant tool rounds (messages with at least one tool call) in the session.
    pub total_rounds: usize,
    /// Objective anchor (the person's active goal or latest request).
    pub objective: Option<String>,
}

impl DualGraph {
    /// Builds both linked graphs deterministically from `history`, optional active `goal`, and live `todos`.
    pub fn build(history: &[Message], goal: Option<&str>, todos: Option<&[TodoItem]>) -> Self {
        let mut g = DualGraph::default();
        let objective = goal.map(str::trim).filter(|s| !s.is_empty()).map(|s| one_line(s, 180)).or_else(|| {
            latest_person(history)
                .map(|i| nexo_core::agent::person_words(&history[i].text()).to_string())
                .map(|s| one_line(s.trim(), 180))
                .filter(|s| !s.is_empty())
        });
        g.objective = objective.clone();
        let root_goal = objective.map(|obj| g.exec.add_node(ExecKind::Goal, ExecState::Active, obj, 0, Vec::new()));

        // Map tool_use_id -> (tool_name, args, step_index, round_index, call_exec_node)
        let mut pending_calls: HashMap<&str, (&str, &Value, usize, usize, Option<usize>)> = HashMap::new();
        // Track repeated failure signatures per anchored entity to detect closed hypotheses (dead ends).
        let mut fail_counts: BTreeMap<(Option<EntityId>, String), (usize, usize, String)> = BTreeMap::new();
        let mut last_intent_node: Option<usize> = root_goal;
        let mut step = 0usize;
        let mut round = 0usize;

        for msg in history {
            match msg.role {
                Role::Assistant => {
                    let mut saw_call = false;
                    for part in &msg.content {
                        if let Part::ToolCall { id, name, args } = part {
                            if !saw_call {
                                round += 1;
                                saw_call = true;
                            }
                            step += 1;
                            let exec_node = g.ingest_call(name, args, step, root_goal, last_intent_node);
                            if let Some(nid) = exec_node {
                                if g.exec.nodes[nid].kind == ExecKind::Intent {
                                    last_intent_node = Some(nid);
                                }
                            }
                            pending_calls.insert(id.as_str(), (name.as_str(), args, step, round, exec_node));
                        }
                    }
                }
                Role::User => {
                    for part in &msg.content {
                        if let Part::ToolResult { call_id, content, is_error, .. } = part {
                            let Some((name, args, call_step, call_round, call_node)) =
                                pending_calls.remove(call_id.as_str())
                            else {
                                continue;
                            };
                            if call_node.is_none() && !matches!(name, "edit" | "write" | "bash" | "task") {
                                continue;
                            }
                            let text = result_text_cow(content);
                            g.ingest_result(
                                name,
                                args,
                                &text,
                                *is_error,
                                call_step,
                                call_round,
                                call_node,
                                root_goal,
                                &mut fail_counts,
                            );
                        }
                    }
                }
            }
        }
        g.total_steps = step;
        g.total_rounds = round;

        // Reflect closed hypotheses (repeated identical failures on the same anchor) into Graph 2.
        for ((anchor, _sig), (count, last_step, label)) in fail_counts {
            if count >= 2 {
                let anchors = anchor.into_iter().collect::<Vec<_>>();
                let dead = g.exec.add_node(
                    ExecKind::DeadEnd,
                    ExecState::RuledOut,
                    format!("{label} (failed {count}x)"),
                    last_step,
                    anchors.clone(),
                );
                if let Some(root) = root_goal {
                    g.exec.add_edge(root, EdgeRel::Yields, dead);
                }
                g.index_anchors(dead, &anchors);
            }
        }

        // Reflect active todo items as explicit execution intents chained in order.
        if let Some(items) = todos {
            let mut prev = root_goal;
            for item in items {
                let state = match item.status {
                    TodoStatus::Pending => ExecState::Open,
                    TodoStatus::InProgress => ExecState::Active,
                    TodoStatus::Done => ExecState::Done,
                };
                let anchors = g.match_entity_anchors(&item.text);
                let nid = g.exec.add_node(ExecKind::Intent, state, one_line(&item.text, 100), step, anchors.clone());
                if let Some(p) = prev {
                    let rel = if Some(p) == root_goal { EdgeRel::Spawns } else { EdgeRel::DerivedFrom };
                    g.exec.add_edge(p, rel, nid);
                }
                g.index_anchors(nid, &anchors);
                prev = Some(nid);
            }
        }

        g
    }

    fn index_anchors(&mut self, exec_id: usize, anchors: &[EntityId]) {
        for &eid in anchors {
            let list = self.entity_to_exec.entry(eid).or_default();
            if !list.contains(&exec_id) {
                list.push(exec_id);
            }
        }
    }

    fn match_entity_anchors(&self, text: &str) -> Vec<EntityId> {
        let low = text.to_ascii_lowercase();
        let mut out = Vec::new();
        for e in &self.entities.entities {
            if e.label.len() >= 3 && low.contains(&e.label.to_ascii_lowercase()) {
                out.push(e.id);
                if out.len() >= 3 {
                    break;
                }
            }
        }
        out
    }

    fn ingest_call(
        &mut self,
        name: &str,
        args: &Value,
        step: usize,
        root_goal: Option<usize>,
        last_intent: Option<usize>,
    ) -> Option<usize> {
        let mut anchors = Vec::new();
        let mut label = String::new();
        let mut is_significant = false;

        match name {
            "read" => {
                for p in paths_from_args(args) {
                    let eid = self.entities.upsert(
                        EntityKind::File,
                        format!("file:{p}"),
                        p.clone(),
                        CoverageState::Read,
                        step,
                    );
                    anchors.push(eid);
                }
                if let Some(first) = anchors.first() {
                    label = format!("read {}", self.entities.get(*first).label);
                }
            }
            "edit" | "write" => {
                is_significant = true;
                for p in paths_from_args(args) {
                    let eid = self.entities.upsert(
                        EntityKind::File,
                        format!("file:{p}"),
                        p.clone(),
                        CoverageState::EditedUnverified,
                        step,
                    );
                    anchors.push(eid);
                }
                if let Some(first) = anchors.first() {
                    label = format!("{name} {}", self.entities.get(*first).label);
                }
            }
            "bash" => {
                if let Some(cmd) = args.get("command").and_then(Value::as_str).map(str::trim).filter(|s| !s.is_empty())
                {
                    let norm = normalize_command(cmd);
                    if nexo_tools::project::is_check_command(cmd) {
                        is_significant = true;
                        let eid = self.entities.upsert(
                            EntityKind::Check,
                            format!("check:{norm}"),
                            one_line(cmd, 72),
                            CoverageState::Observed,
                            step,
                        );
                        anchors.push(eid);
                        label = format!("check {}", one_line(cmd, 64));
                    } else {
                        label = format!("run {}", one_line(cmd, 64));
                    }
                }
            }
            "web_fetch" | "web_search" => {
                let target = args
                    .get("url")
                    .or_else(|| args.get("query"))
                    .and_then(Value::as_str)
                    .map(|s| one_line(s.trim(), 72))
                    .unwrap_or_default();
                if !target.is_empty() {
                    let eid = self.entities.upsert(
                        EntityKind::Resource,
                        format!("res:{target}"),
                        target.clone(),
                        CoverageState::Observed,
                        step,
                    );
                    anchors.push(eid);
                    label = format!("{name} {target}");
                }
            }
            "task" => {
                is_significant = true;
                let prompt = args
                    .get("prompt")
                    .or_else(|| args.get("description"))
                    .and_then(Value::as_str)
                    .map(|s| one_line(s.trim(), 72))
                    .unwrap_or_else(|| "sub-agent".into());
                anchors = self.match_entity_anchors(&prompt);
                label = format!("delegate: {prompt}");
            }
            "note" => {
                if let Some(text) = args.get("text").and_then(Value::as_str) {
                    for line in text.lines().map(str::trim).filter(|l| !l.is_empty()).take(3) {
                        let short = one_line(line, 96);
                        let eid = self.entities.upsert(
                            EntityKind::Fact,
                            format!("fact:{}", short.to_ascii_lowercase()),
                            short,
                            CoverageState::Observed,
                            step,
                        );
                        anchors.push(eid);
                    }
                    if !anchors.is_empty() {
                        label = "record note".into();
                    }
                }
            }
            "grep" | "glob" => {
                if let Some(pat) = args.get("pattern").and_then(Value::as_str) {
                    label = format!("{name} {}", one_line(pat, 48));
                }
            }
            _ => {}
        }

        if label.is_empty() && !is_significant {
            return None;
        }
        let nid = self.exec.add_node(ExecKind::Intent, ExecState::Active, label, step, anchors.clone());
        let parent = root_goal.or(last_intent);
        if let Some(p) = parent {
            let rel = if Some(p) == root_goal { EdgeRel::Spawns } else { EdgeRel::DerivedFrom };
            self.exec.add_edge(p, rel, nid);
        }
        self.index_anchors(nid, &anchors);
        Some(nid)
    }

    #[allow(clippy::too_many_arguments)]
    fn ingest_result(
        &mut self,
        name: &str,
        args: &Value,
        text: &str,
        is_error: bool,
        step: usize,
        round: usize,
        call_node: Option<usize>,
        root_goal: Option<usize>,
        fail_counts: &mut BTreeMap<(Option<EntityId>, String), (usize, usize, String)>,
    ) {
        let failed = is_error || exit_nonzero(text);

        match name {
            "edit" | "write" => {
                let paths = paths_from_args(args);
                let mut touched_ids = Vec::new();
                for p in &paths {
                    let eid = self.entities.upsert(
                        EntityKind::File,
                        format!("file:{p}"),
                        p.clone(),
                        if failed { CoverageState::Read } else { CoverageState::EditedUnverified },
                        step,
                    );
                    if !failed {
                        let e = self.entities.get_mut(eid);
                        e.state = CoverageState::EditedUnverified;
                        e.edits += 1;
                        e.last_edit_step = Some(step);
                        e.last_edit_round = Some(round);
                        e.last_step = step;
                        touched_ids.push(eid);
                    }
                }
                if !failed && !touched_ids.is_empty() {
                    // Editing a file invalidates previously passing checks.
                    let passing_checks: Vec<EntityId> = self
                        .entities
                        .entities
                        .iter()
                        .filter(|e| e.kind == EntityKind::Check && e.state == CoverageState::Passing)
                        .map(|e| e.id)
                        .collect();
                    for chk in passing_checks {
                        self.entities.get_mut(chk).state = CoverageState::Stale;
                        for &file_id in &touched_ids {
                            self.entities.add_edge(file_id, EntityRel::Invalidates, chk);
                        }
                    }
                }
                if let Some(nid) = call_node {
                    self.exec.nodes[nid].state = if failed { ExecState::Blocked } else { ExecState::Done };
                }
                if failed {
                    let sig = error_signature(text);
                    let anchor = paths.first().and_then(|p| self.entities.by_key.get(&format!("file:{p}")).copied());
                    let entry = fail_counts.entry((anchor, format!("{name}:{sig}"))).or_insert_with(|| {
                        (0, step, format!("{name} on {}: {sig}", paths.first().map(String::as_str).unwrap_or("file")))
                    });
                    entry.0 += 1;
                    entry.1 = step;
                }
            }
            "bash" => {
                let cmd = args.get("command").and_then(Value::as_str).map(str::trim).unwrap_or("");
                let is_check = !cmd.is_empty() && nexo_tools::project::is_check_command(cmd);
                let check_id = if is_check {
                    let norm = normalize_command(cmd);
                    let id = self.entities.upsert(
                        EntityKind::Check,
                        format!("check:{norm}"),
                        one_line(cmd, 72),
                        if failed { CoverageState::Failing } else { CoverageState::Passing },
                        step,
                    );
                    let e = self.entities.get_mut(id);
                    e.runs += 1;
                    e.last_step = step;
                    if failed {
                        e.failures += 1;
                        e.state = CoverageState::Failing;
                        e.detail = Some(error_signature(text));
                    } else {
                        e.state = CoverageState::Passing;
                        e.detail = None;
                    }
                    Some(id)
                } else {
                    None
                };

                if let Some(cid) = check_id {
                    if !failed {
                        // A passing check verifies files edited prior to this step.
                        let edited: Vec<EntityId> = self
                            .entities
                            .entities
                            .iter()
                            .filter(|e| {
                                e.kind == EntityKind::File
                                    && e.state == CoverageState::EditedUnverified
                                    && e.last_edit_step.is_some_and(|es| es <= step)
                            })
                            .map(|e| e.id)
                            .collect();
                        for fid in &edited {
                            self.entities.get_mut(*fid).state = CoverageState::Verified;
                            self.entities.add_edge(cid, EntityRel::Verifies, *fid);
                        }
                        let mut anchors = vec![cid];
                        anchors.extend(edited);
                        let fact = self.exec.add_node(
                            ExecKind::Fact,
                            ExecState::Done,
                            format!("verified: {}", self.entities.get(cid).label),
                            step,
                            anchors.clone(),
                        );
                        if let Some(nid) = call_node {
                            self.exec.nodes[nid].state = ExecState::Done;
                            self.exec.add_edge(nid, EdgeRel::Yields, fact);
                        }
                        if let Some(root) = root_goal {
                            self.exec.add_edge(fact, EdgeRel::Proves, root);
                        }
                        self.index_anchors(fact, &anchors);
                    } else {
                        if let Some(nid) = call_node {
                            self.exec.nodes[nid].state = ExecState::Blocked;
                        }
                        let sig = error_signature(text);
                        let label = format!("check `{}`: {sig}", one_line(cmd, 44));
                        let entry = fail_counts.entry((Some(cid), sig)).or_insert_with(|| (0, step, label));
                        entry.0 += 1;
                        entry.1 = step;
                    }
                } else {
                    if let Some(nid) = call_node {
                        self.exec.nodes[nid].state = if failed { ExecState::Blocked } else { ExecState::Done };
                    }
                    if failed && !cmd.is_empty() {
                        let sig = error_signature(text);
                        let norm = normalize_command(cmd);
                        let entry = fail_counts
                            .entry((None, format!("bash:{norm}:{sig}")))
                            .or_insert_with(|| (0, step, format!("`{}`: {sig}", one_line(cmd, 44))));
                        entry.0 += 1;
                        entry.1 = step;
                    }
                }
            }
            "task" => {
                if let Some(nid) = call_node {
                    self.exec.nodes[nid].state = if failed { ExecState::Blocked } else { ExecState::Done };
                    let summary = first_meaningful_line(text, 100);
                    if !summary.is_empty() {
                        let anchors = self.match_entity_anchors(&summary);
                        let fact = self.exec.add_node(
                            ExecKind::Fact,
                            ExecState::Done,
                            format!("worker: {summary}"),
                            step,
                            anchors.clone(),
                        );
                        self.exec.add_edge(nid, EdgeRel::Yields, fact);
                        self.index_anchors(fact, &anchors);
                    }
                }
            }
            _ => {
                if let Some(nid) = call_node {
                    self.exec.nodes[nid].state = if failed { ExecState::Blocked } else { ExecState::Done };
                }
            }
        }
    }
}

fn paths_from_args(args: &Value) -> Vec<String> {
    let mut out = Vec::new();
    if let Some(p) = args.get("path").and_then(Value::as_str).map(clean_path).filter(|s| !s.is_empty()) {
        out.push(p);
    }
    if let Some(arr) = args.get("paths").and_then(Value::as_array) {
        for v in arr {
            if let Some(p) = v.as_str().map(clean_path).filter(|s| !s.is_empty()) {
                out.push(p);
            }
        }
    }
    if let Some(arr) = args.get("files").and_then(Value::as_array) {
        for v in arr {
            if let Some(p) = v.get("path").and_then(Value::as_str).map(clean_path).filter(|s| !s.is_empty()) {
                out.push(p);
            }
        }
    }
    out.sort();
    out.dedup();
    out
}

fn clean_path(p: &str) -> String {
    let s = p.trim().replace('\\', "/");
    s.strip_prefix("./").unwrap_or(&s).to_string()
}

fn normalize_command(cmd: &str) -> String {
    cmd.split_whitespace().take(4).collect::<Vec<_>>().join(" ").to_ascii_lowercase()
}

fn result_text_cow(parts: &[Part]) -> Cow<'_, str> {
    let mut first: Option<&str> = None;
    let mut owned: Option<String> = None;
    for p in parts {
        if let Part::Text { text } = p {
            if let Some(out) = owned.as_mut() {
                out.push('\n');
                out.push_str(text);
            } else if let Some(prev) = first {
                let mut out = String::with_capacity(prev.len() + 1 + text.len());
                out.push_str(prev);
                out.push('\n');
                out.push_str(text);
                owned = Some(out);
            } else {
                first = Some(text.as_str());
            }
        }
    }
    match owned {
        Some(out) => Cow::Owned(out),
        None => Cow::Borrowed(first.unwrap_or("")),
    }
}

fn exit_nonzero(text: &str) -> bool {
    text.lines().any(|l| {
        let l = l.trim();
        l.starts_with("[exit code ") && l != "[exit code 0]"
    })
}

fn error_signature(text: &str) -> String {
    for line in text.lines().map(str::trim) {
        let low = line.to_ascii_lowercase();
        if line.is_empty() || line.starts_with("[exit code") || line.starts_with("[filtered ") {
            continue;
        }
        if low.contains("error")
            || low.contains("failed")
            || low.contains("panic")
            || low.contains("cannot ")
            || low.contains("assertion")
            || low.contains("no such file")
        {
            return one_line(line, 90);
        }
    }
    first_meaningful_line(text, 90)
}

fn first_meaningful_line(text: &str, max: usize) -> String {
    text.lines()
        .map(str::trim)
        .find(|l| !l.is_empty() && !l.starts_with("[exit code"))
        .map(|l| one_line(l, max))
        .unwrap_or_default()
}

mod render;

#[cfg(test)]
mod tests;
