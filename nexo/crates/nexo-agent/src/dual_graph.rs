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
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct EntityId(pub usize);

/// Kind of entity tracked in Graph 1 (the workspace/surface graph).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum EntityKind {
    File,
    Check,
    Resource,
    Fact,
}

/// Live coverage state of an entity in Graph 1.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CoverageState {
    Read,
    EditedUnverified,
    Verified,
    Passing,
    Failing,
    Stale,
    Observed,
}

impl CoverageState {
    pub fn as_str(self) -> &'static str {
        match self {
            CoverageState::Read => "read",
            CoverageState::EditedUnverified => "edited, unverified",
            CoverageState::Verified => "verified",
            CoverageState::Passing => "passing",
            CoverageState::Failing => "failing",
            CoverageState::Stale => "stale after edit",
            CoverageState::Observed => "observed",
        }
    }
}

/// One canonical entity in Graph 1.
#[derive(Debug, Clone)]
pub struct Entity {
    pub id: EntityId,
    pub kind: EntityKind,
    /// Canonical deduplication key (e.g. `file:src/main.rs`, `check:cargo test`).
    pub key: String,
    /// Short human-readable label.
    pub label: String,
    pub state: CoverageState,
    pub last_step: usize,
    pub last_edit_step: Option<usize>,
    pub last_edit_round: Option<usize>,
    pub edits: usize,
    pub runs: usize,
    pub failures: usize,
    pub detail: Option<String>,
}

/// Relation between two entities in Graph 1.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EntityRel {
    /// A file edit invalidated a previously passing check.
    Invalidates,
    /// A passing check verified an edited file.
    Verifies,
}

/// Directed edge inside Graph 1.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct EntityEdge {
    pub from: EntityId,
    pub rel: EntityRel,
    pub to: EntityId,
}

/// Graph 1: deduplicated workspace/target entities and their live coverage state.
#[derive(Debug, Default, Clone)]
pub struct EntityGraph {
    pub entities: Vec<Entity>,
    by_key: HashMap<String, EntityId>,
    pub edges: Vec<EntityEdge>,
}

impl EntityGraph {
    fn upsert(&mut self, kind: EntityKind, key: String, label: String, state: CoverageState, step: usize) -> EntityId {
        if let Some(&id) = self.by_key.get(&key) {
            let e = &mut self.entities[id.0];
            e.last_step = e.last_step.max(step);
            if !label.is_empty() && e.label.is_empty() {
                e.label = label;
            }
            return id;
        }
        let id = EntityId(self.entities.len());
        self.by_key.insert(key.clone(), id);
        self.entities.push(Entity {
            id,
            kind,
            key,
            label,
            state,
            last_step: step,
            last_edit_step: None,
            last_edit_round: None,
            edits: 0,
            runs: 0,
            failures: 0,
            detail: None,
        });
        id
    }

    fn get(&self, id: EntityId) -> &Entity {
        &self.entities[id.0]
    }

    fn get_mut(&mut self, id: EntityId) -> &mut Entity {
        &mut self.entities[id.0]
    }

    fn add_edge(&mut self, from: EntityId, rel: EntityRel, to: EntityId) {
        let edge = EntityEdge { from, rel, to };
        if !self.edges.contains(&edge) {
            self.edges.push(edge);
        }
    }

    /// Files modified after the latest passing check.
    pub fn unverified_edits(&self) -> Vec<&Entity> {
        let mut out: Vec<&Entity> = self
            .entities
            .iter()
            .filter(|e| e.kind == EntityKind::File && e.state == CoverageState::EditedUnverified)
            .collect();
        out.sort_by(|a, b| b.last_step.cmp(&a.last_step).then(a.label.cmp(&b.label)));
        out
    }

    /// Checks whose most recent run failed.
    pub fn failing_checks(&self) -> Vec<&Entity> {
        let mut out: Vec<&Entity> =
            self.entities.iter().filter(|e| e.kind == EntityKind::Check && e.state == CoverageState::Failing).collect();
        out.sort_by(|a, b| b.last_step.cmp(&a.last_step).then(a.label.cmp(&b.label)));
        out
    }

    /// Previously passing checks invalidated by a subsequent file edit.
    pub fn stale_checks(&self) -> Vec<&Entity> {
        let mut out: Vec<&Entity> =
            self.entities.iter().filter(|e| e.kind == EntityKind::Check && e.state == CoverageState::Stale).collect();
        out.sort_by(|a, b| b.last_step.cmp(&a.last_step).then(a.label.cmp(&b.label)));
        out
    }
}

/// Kind of node in Graph 2 (the execution/exploration graph).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ExecKind {
    Goal,
    Intent,
    Fact,
    DeadEnd,
}

/// Lifecycle state of a node in Graph 2.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ExecState {
    Open,
    Active,
    Done,
    Blocked,
    RuledOut,
}

/// Causal edge relation in Graph 2 (From = upstream/parent, To = downstream/child).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EdgeRel {
    Spawns,
    Yields,
    DerivedFrom,
    Proves,
}

/// One node in Graph 2, linked to Graph 1 via `anchors`.
#[derive(Debug, Clone)]
pub struct ExecNode {
    pub id: usize,
    pub kind: ExecKind,
    pub state: ExecState,
    pub label: String,
    pub step: usize,
    pub anchors: Vec<EntityId>,
}

/// One causal edge in Graph 2.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ExecEdge {
    pub from: usize,
    pub rel: EdgeRel,
    pub to: usize,
}

/// A folded block of cold settled nodes (ARTEX cold-digest grouping).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ColdBlock {
    pub members: Vec<usize>,
    pub anchors: Vec<usize>,
}

/// Graph 2: causal execution lineage and hot/cold frontier.
#[derive(Debug, Default, Clone)]
pub struct ExecGraph {
    pub nodes: Vec<ExecNode>,
    pub edges: Vec<ExecEdge>,
}

impl ExecGraph {
    fn add_node(
        &mut self,
        kind: ExecKind,
        state: ExecState,
        label: String,
        step: usize,
        anchors: Vec<EntityId>,
    ) -> usize {
        let id = self.nodes.len();
        self.nodes.push(ExecNode { id, kind, state, label, step, anchors });
        id
    }

    fn add_edge(&mut self, from: usize, rel: EdgeRel, to: usize) {
        if from < self.nodes.len() && to < self.nodes.len() && from != to {
            let e = ExecEdge { from, rel, to };
            if !self.edges.contains(&e) {
                self.edges.push(e);
            }
        }
    }

    fn is_live_intent(n: &ExecNode) -> bool {
        n.kind == ExecKind::Intent && matches!(n.state, ExecState::Open | ExecState::Active | ExecState::Blocked)
    }

    fn foldable(n: &ExecNode) -> bool {
        matches!(n.kind, ExecKind::Intent | ExecKind::Fact)
    }

    /// ARTEX hot-set rule: a node is hot iff it is a live intent, an upstream causal ancestor of
    /// a live intent, a direct child of a live intent (fresh facts), or a non-foldable root
    /// (`Goal` / `DeadEnd`). Iterative so deep chains never overflow the stack.
    pub fn hot_set(&self) -> BTreeSet<usize> {
        let mut parents: HashMap<usize, Vec<usize>> = HashMap::new();
        let mut children: HashMap<usize, Vec<usize>> = HashMap::new();
        for e in &self.edges {
            children.entry(e.from).or_default().push(e.to);
            parents.entry(e.to).or_default().push(e.from);
        }
        let mut hot = BTreeSet::new();
        let mut stack: Vec<usize> = Vec::new();
        for n in &self.nodes {
            if Self::is_live_intent(n) || matches!(n.kind, ExecKind::Goal | ExecKind::DeadEnd) {
                stack.push(n.id);
            }
        }
        while let Some(id) = stack.pop() {
            if !hot.insert(id) {
                continue;
            }
            if let Some(ps) = parents.get(&id) {
                stack.extend(ps.iter().copied());
            }
        }
        // Direct children of live intents stay hot.
        for n in &self.nodes {
            if Self::is_live_intent(n) {
                if let Some(cs) = children.get(&n.id) {
                    hot.extend(cs.iter().copied());
                }
            }
        }
        hot
    }

    /// Cold-eligible settled nodes (not hot and continuously settled for at least `COLD_AGE_STEPS`),
    /// partitioned into folded components using two-pass Union-Find:
    /// 1. Connect cold nodes linked by real causal edges.
    /// 2. Rescue leftover singletons that share a common direct parent ("hot hub + flat leaves").
    pub fn cold_blocks(&self, current_step: usize) -> Vec<ColdBlock> {
        let hot = self.hot_set();
        let eligible: BTreeSet<usize> = self
            .nodes
            .iter()
            .filter(|n| {
                Self::foldable(n) && !hot.contains(&n.id) && current_step.saturating_sub(n.step) >= COLD_AGE_STEPS
            })
            .map(|n| n.id)
            .collect();
        if eligible.len() < COLD_MIN_GROUP {
            return Vec::new();
        }
        let mut uf = UnionFind::new(&eligible);
        let mut parents: HashMap<usize, Vec<usize>> = HashMap::new();
        for e in &self.edges {
            parents.entry(e.to).or_default().push(e.from);
            if eligible.contains(&e.from) && eligible.contains(&e.to) {
                uf.union(e.from, e.to);
            }
        }
        // Pass 2: group leftover singletons sharing a direct parent.
        let mut by_parent: BTreeMap<usize, Vec<usize>> = BTreeMap::new();
        for comp in uf.components() {
            if comp.len() != 1 {
                continue;
            }
            let s = comp[0];
            if let Some(ps) = parents.get(&s) {
                for &par in ps {
                    by_parent.entry(par).or_default().push(s);
                }
            }
        }
        for sibs in by_parent.values() {
            if sibs.len() < 2 {
                continue;
            }
            for &other in &sibs[1..] {
                uf.union(sibs[0], other);
            }
        }
        let mut blocks = Vec::new();
        for mut members in uf.components() {
            if members.len() < COLD_MIN_GROUP {
                continue;
            }
            members.sort_unstable();
            let member_set: BTreeSet<usize> = members.iter().copied().collect();
            let mut anchors = BTreeSet::new();
            for &m in &members {
                if let Some(ps) = parents.get(&m) {
                    for &p in ps {
                        if !member_set.contains(&p) {
                            anchors.insert(p);
                        }
                    }
                }
            }
            blocks.push(ColdBlock { members, anchors: anchors.into_iter().collect() });
        }
        blocks.sort_by_key(|b| b.members[0]);
        blocks
    }
}

/// Compact union-find over a finite set of node IDs.
struct UnionFind {
    parent: BTreeMap<usize, usize>,
}

impl UnionFind {
    fn new(ids: &BTreeSet<usize>) -> Self {
        Self { parent: ids.iter().map(|&id| (id, id)).collect() }
    }

    fn find(&mut self, x: usize) -> usize {
        let mut root = x;
        while let Some(&p) = self.parent.get(&root) {
            if p == root {
                break;
            }
            root = p;
        }
        let mut cur = x;
        while let Some(&p) = self.parent.get(&cur) {
            if p == root {
                break;
            }
            self.parent.insert(cur, root);
            cur = p;
        }
        root
    }

    fn union(&mut self, a: usize, b: usize) {
        let (ra, rb) = (self.find(a), self.find(b));
        if ra != rb {
            let (lo, hi) = if ra < rb { (ra, rb) } else { (rb, ra) };
            self.parent.insert(hi, lo);
        }
    }

    fn components(&mut self) -> Vec<Vec<usize>> {
        let keys: Vec<usize> = self.parent.keys().copied().collect();
        let mut groups: BTreeMap<usize, Vec<usize>> = BTreeMap::new();
        for k in keys {
            let r = self.find(k);
            groups.entry(r).or_default().push(k);
        }
        groups.into_values().collect()
    }
}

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
        let mut pending_calls: HashMap<String, (String, Value, usize, usize, Option<usize>)> = HashMap::new();
        // Track repeated failure signatures per anchored entity to detect closed hypotheses (dead ends).
        let mut fail_counts: HashMap<(Option<EntityId>, String), (usize, usize, String)> = HashMap::new();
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
                            pending_calls.insert(id.clone(), (name.clone(), args.clone(), step, round, exec_node));
                        }
                    }
                }
                Role::User => {
                    for part in &msg.content {
                        if let Part::ToolResult { call_id, content, is_error, .. } = part {
                            let Some((name, args, call_step, call_round, call_node)) = pending_calls.remove(call_id)
                            else {
                                continue;
                            };
                            let text = result_text(content);
                            g.ingest_result(
                                &name,
                                &args,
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
        fail_counts: &mut HashMap<(Option<EntityId>, String), (usize, usize, String)>,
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

    /// True when the session has enough multi-step depth or an active coordination gap that the
    /// dual-graph digest adds signal. Never fires on trivial 1-round exchanges or plain 2-read
    /// lookups where every fact is already in the immediately preceding message.
    pub fn should_render(&self) -> bool {
        let unverified = self.entities.unverified_edits();
        let has_aged_unverified = unverified.len() >= 2
            || unverified.iter().any(|e| e.last_edit_round.is_some_and(|r| self.total_rounds > r));
        let has_failing = !self.entities.failing_checks().is_empty();
        let has_stale = !self.entities.stale_checks().is_empty();
        let has_dead_end = self.exec.nodes.iter().any(|n| n.kind == ExecKind::DeadEnd);
        let has_worker = self.exec.nodes.iter().any(|n| n.kind == ExecKind::Intent && n.label.starts_with("delegate:"));
        let has_cold = !self.exec.cold_blocks(self.total_steps).is_empty();
        self.total_rounds >= 3
            || has_aged_unverified
            || has_failing
            || has_stale
            || has_dead_end
            || has_worker
            || has_cold
    }

    /// Compact 1-line summary for `/status`.
    pub fn status_line(&self) -> Option<String> {
        if self.entities.entities.is_empty() && self.exec.nodes.is_empty() {
            return None;
        }
        let unverified = self.entities.unverified_edits().len();
        let failing = self.entities.failing_checks().len();
        let dead_ends = self.exec.nodes.iter().filter(|n| n.kind == ExecKind::DeadEnd).count();
        let hot = self.exec.hot_set().len();
        let folded: usize = self.exec.cold_blocks(self.total_steps).iter().map(|b| b.members.len()).sum();
        let mut gaps = Vec::new();
        if unverified > 0 {
            gaps.push(format!("{unverified} unverified edit{}", if unverified == 1 { "" } else { "s" }));
        }
        if failing > 0 {
            gaps.push(format!("{failing} failing check{}", if failing == 1 { "" } else { "s" }));
        }
        if dead_ends > 0 {
            gaps.push(format!("{dead_ends} ruled out"));
        }
        let gap_str = if gaps.is_empty() { "no open gaps".into() } else { gaps.join(", ") };
        Some(format!("{} entities · {hot} hot / {folded} folded nodes · {gap_str}", self.entities.entities.len()))
    }

    /// Renders a token-bounded `<coordination-graph>` ephemeral tail for the coordinator.
    /// Returns `None` when the session is still trivial or budget is too small.
    pub fn render_coordinator(&self, budget_tokens: usize, has_goal_note: bool) -> Option<String> {
        if !self.should_render() || budget_tokens < 40 {
            return None;
        }
        let max_chars = budget_tokens.saturating_mul(4);
        let mut out = String::from("<coordination-graph>\n");
        let mut has_graph_body = false;

        // 1. Objective anchor (immutable by tool output)
        if !has_goal_note {
            if let Some(obj) = &self.objective {
                push_bounded(&mut out, &format!("Objective anchor: {obj}\n"), max_chars);
            }
        }

        // 2. Graph 1 — Entity & Coverage summary (unverified edits, failing/stale checks, key facts)
        let unverified = self.entities.unverified_edits();
        let failing = self.entities.failing_checks();
        let stale = self.entities.stale_checks();
        let verified_files: Vec<&Entity> = self
            .entities
            .entities
            .iter()
            .filter(|e| e.kind == EntityKind::File && e.state == CoverageState::Verified)
            .collect();
        let facts: Vec<&Entity> =
            self.entities.entities.iter().filter(|e| e.kind == EntityKind::Fact).rev().take(3).collect();

        let mut surface_lines = Vec::new();
        if !unverified.is_empty() {
            let names: Vec<String> = unverified.iter().take(5).map(|e| format!("{} [e{}]", e.label, e.id.0)).collect();
            let more = unverified.len().saturating_sub(5);
            let extra = if more > 0 { format!(" (+{more})") } else { String::new() };
            surface_lines.push(format!("- Edited, unverified: {}{extra}", names.join(", ")));
        }
        if !verified_files.is_empty() {
            let names: Vec<String> = verified_files.iter().take(4).map(|e| e.label.clone()).collect();
            let more = verified_files.len().saturating_sub(4);
            let extra = if more > 0 { format!(" (+{more})") } else { String::new() };
            surface_lines.push(format!("- Edited, verified: {}{extra}", names.join(", ")));
        }
        for chk in failing.iter().take(2) {
            let det = chk.detail.as_deref().map(|d| format!(" — {d}")).unwrap_or_default();
            surface_lines.push(format!("- Failing check [e{}]: {}{det}", chk.id.0, chk.label));
        }
        if !stale.is_empty() && failing.is_empty() {
            let names: Vec<&str> = stale.iter().take(2).map(|e| e.label.as_str()).collect();
            surface_lines.push(format!("- Stale checks (re-run after edits): {}", names.join(", ")));
        }
        for f in facts {
            surface_lines.push(format!("- Fact: {}", f.label));
        }
        if !surface_lines.is_empty() && push_bounded(&mut out, "Surface & coverage (Graph 1):\n", max_chars) {
            for line in surface_lines {
                if !push_bounded(&mut out, &format!("{line}\n"), max_chars) {
                    break;
                }
                has_graph_body = true;
            }
        }

        // 3. Graph 2 — Execution frontier, ruled-out hypotheses, and folded cold history
        let hot = self.exec.hot_set();
        let cold_blocks = self.exec.cold_blocks(self.total_steps);
        let dead_ends: Vec<&ExecNode> = self.exec.nodes.iter().filter(|n| n.kind == ExecKind::DeadEnd).collect();
        let hot_frontier: Vec<&ExecNode> = self
            .exec
            .nodes
            .iter()
            .filter(|n| {
                hot.contains(&n.id)
                    && n.kind == ExecKind::Intent
                    && matches!(n.state, ExecState::Open | ExecState::Active | ExecState::Blocked)
            })
            .rev()
            .take(4)
            .collect();
        let folded_count: usize = cold_blocks.iter().map(|b| b.members.len()).sum();

        if (!hot_frontier.is_empty() || !dead_ends.is_empty() || folded_count > 0)
            && push_bounded(&mut out, "Execution frontier (Graph 2):\n", max_chars)
        {
            for n in hot_frontier.iter().rev() {
                let mark = match n.state {
                    ExecState::Active => "active",
                    ExecState::Blocked => "blocked",
                    ExecState::Open => "open",
                    _ => "done",
                };
                let anchor_str = format_anchors(&n.anchors);
                if !push_bounded(&mut out, &format!("- [{mark}] {}{anchor_str}\n", n.label), max_chars) {
                    break;
                }
                has_graph_body = true;
            }
            for d in dead_ends.iter().rev().take(3) {
                let anchor_str = format_anchors(&d.anchors);
                if !push_bounded(
                    &mut out,
                    &format!("- [ruled out] {}{anchor_str} — do not retry unchanged; switch approach\n", d.label),
                    max_chars,
                ) {
                    break;
                }
                has_graph_body = true;
            }
            if folded_count > 0
                && push_bounded(
                    &mut out,
                    &format!("- Folded {folded_count} settled step(s) across {} cold branch(es)\n", cold_blocks.len()),
                    max_chars,
                )
            {
                has_graph_body = true;
            }
        }

        // 4. Next-step signal derived strictly from graph coverage gaps & dead ends
        let next = self.next_signal(&unverified, &failing, &dead_ends);
        if let Some(hint) = next {
            if push_bounded(&mut out, &format!("Next: {hint}\n"), max_chars) {
                has_graph_body = true;
            }
        }

        if !has_graph_body {
            return None;
        }
        out.push_str("</coordination-graph>");
        Some(out)
    }

    fn next_signal(&self, unverified: &[&Entity], failing: &[&Entity], dead_ends: &[&ExecNode]) -> Option<String> {
        if !dead_ends.is_empty() {
            return Some(format!(
                "{} repeated failure(s) ruled out; pivot strategy instead of retrying the same step.",
                dead_ends.len()
            ));
        }
        if let Some(chk) = failing.first() {
            return Some(format!("fix failing check `{}` before concluding.", chk.label));
        }
        if !unverified.is_empty() {
            let list: Vec<&str> = unverified.iter().take(3).map(|e| e.label.as_str()).collect();
            return Some(format!("verify edited file(s) ({}) with a check.", list.join(", ")));
        }
        None
    }

    /// Renders a focused anchored slice for a delegated sub-agent briefing (matching ARTEX's
    /// intent context + shared worker memory), keeping only entities relevant to `task` plus
    /// any closed hypotheses the worker must not waste steps repeating.
    pub fn render_for_worker(&self, task: &str, budget_tokens: usize) -> Option<String> {
        if budget_tokens < 40 || (self.entities.entities.is_empty() && self.exec.nodes.is_empty()) {
            return None;
        }
        let max_chars = budget_tokens.saturating_mul(4);
        let dead_ends: Vec<&ExecNode> = self.exec.nodes.iter().filter(|n| n.kind == ExecKind::DeadEnd).collect();
        let unverified = self.entities.unverified_edits();
        let failing = self.entities.failing_checks();
        let relevant_anchors = self.match_entity_anchors(task);
        if dead_ends.is_empty() && unverified.is_empty() && failing.is_empty() && relevant_anchors.is_empty() {
            return None;
        }
        let mut out = String::from("Coordination state (parent dual graph):\n");
        for eid in relevant_anchors.iter().take(4) {
            let e = self.entities.get(*eid);
            let _ = push_bounded(
                &mut out,
                &format!("- Anchor [e{}] {}: {}\n", e.id.0, e.label, e.state.as_str()),
                max_chars,
            );
        }
        for e in unverified.iter().take(3) {
            if !relevant_anchors.contains(&e.id) {
                let _ = push_bounded(&mut out, &format!("- Edited, unverified: {}\n", e.label), max_chars);
            }
        }
        for chk in failing.iter().take(2) {
            let det = chk.detail.as_deref().map(|d| format!(" — {d}")).unwrap_or_default();
            let _ = push_bounded(&mut out, &format!("- Failing check: {}{det}\n", chk.label), max_chars);
        }
        for d in dead_ends.iter().rev().take(3) {
            let _ = push_bounded(
                &mut out,
                &format!("- Already ruled out: {} (do not repeat unchanged)\n", d.label),
                max_chars,
            );
        }
        if out.lines().count() <= 1 {
            return None;
        }
        Some(out.trim_end().to_string())
    }
}

fn push_bounded(out: &mut String, line: &str, max_chars: usize) -> bool {
    let reserve = "</coordination-graph>".len() + 2;
    if out.len() + line.len() + reserve > max_chars {
        return false;
    }
    out.push_str(line);
    true
}

fn format_anchors(anchors: &[EntityId]) -> String {
    if anchors.is_empty() {
        return String::new();
    }
    let ids: Vec<String> = anchors.iter().take(3).map(|a| format!("e{}", a.0)).collect();
    format!(" [{}]", ids.join(","))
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

fn result_text(parts: &[Part]) -> String {
    parts
        .iter()
        .filter_map(|p| match p {
            Part::Text { text } => Some(text.as_str()),
            _ => None,
        })
        .collect::<Vec<_>>()
        .join("\n")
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

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn call_msg(id: &str, name: &str, args: Value) -> Message {
        Message { role: Role::Assistant, content: vec![Part::ToolCall { id: id.into(), name: name.into(), args }] }
    }

    fn res_msg(id: &str, text: &str, is_error: bool) -> Message {
        Message {
            role: Role::User,
            content: vec![Part::ToolResult {
                call_id: id.into(),
                name: None,
                content: vec![Part::text(text)],
                is_error,
            }],
        }
    }

    #[test]
    fn trivial_single_turn_and_single_round_emit_nothing() {
        let h = vec![Message::user("What does main.rs do?")];
        let g = DualGraph::build(&h, None, None);
        assert!(!g.should_render());
        assert!(g.render_coordinator(COORDINATOR_BUDGET_TOKENS, false).is_none());

        // One round with two parallel reads still sits in the immediately preceding message.
        let h_reads = vec![
            Message::user("Inspect a and b"),
            Message {
                role: Role::Assistant,
                content: vec![
                    Part::ToolCall { id: "r1".into(), name: "read".into(), args: json!({"path": "a.rs"}) },
                    Part::ToolCall { id: "r2".into(), name: "grep".into(), args: json!({"pattern": "foo"}) },
                ],
            },
            res_msg("r1", "ok", false),
            res_msg("r2", "ok", false),
        ];
        assert!(!DualGraph::build(&h_reads, None, None).should_render());

        // One fresh edit followed by another round without verification triggers the coverage reminder.
        let mut h_edit = vec![
            Message::user("[07:50:45, under a minute after your previous message]\n\n[the person's message]\nFix a.rs"),
            call_msg("e1", "edit", json!({"path": "a.rs"})),
            res_msg("e1", "ok", false),
        ];
        let g_fresh = DualGraph::build(&h_edit, None, None);
        assert_eq!(g_fresh.objective.as_deref(), Some("Fix a.rs"));
        assert!(!g_fresh.should_render());

        h_edit.push(call_msg("r1", "read", json!({"path": "b.rs"})));
        h_edit.push(res_msg("r1", "contents", false));
        let g_aged = DualGraph::build(&h_edit, None, None);
        assert!(g_aged.should_render());
        let out = g_aged.render_coordinator(COORDINATOR_BUDGET_TOKENS, false).unwrap();
        assert!(out.contains("Objective anchor: Fix a.rs"), "{out}");
        assert!(out.contains("Edited, unverified: a.rs"), "{out}");
    }

    #[test]
    fn edit_invalidates_prior_check_and_new_passing_check_verifies_edit() {
        let h = vec![
            Message::user("Fix the parser bug in src/parser.rs"),
            call_msg("c1", "bash", json!({"command": "cargo test"})),
            res_msg("c1", "test result: ok. 5 passed", false),
            call_msg("c2", "edit", json!({"path": "src/parser.rs"})),
            res_msg("c2", "edited", false),
        ];
        let g = DualGraph::build(&h, None, None);
        assert_eq!(g.entities.unverified_edits().len(), 1);
        assert_eq!(g.entities.unverified_edits()[0].label, "src/parser.rs");
        assert_eq!(g.entities.stale_checks().len(), 1);
        let rendered = g.render_coordinator(COORDINATOR_BUDGET_TOKENS, false).unwrap();
        assert!(rendered.contains("Edited, unverified: src/parser.rs"), "{rendered}");
        assert!(rendered.contains("Stale checks"), "{rendered}");
        assert!(rendered.contains("Next: verify edited file(s) (src/parser.rs)"), "{rendered}");

        let mut h2 = h;
        h2.push(call_msg("c3", "bash", json!({"command": "cargo test"})));
        h2.push(res_msg("c3", "test result: ok. 6 passed", false));
        let g2 = DualGraph::build(&h2, None, None);
        assert!(g2.entities.unverified_edits().is_empty());
        assert!(g2.entities.stale_checks().is_empty());
        let r2 = g2.render_coordinator(COORDINATOR_BUDGET_TOKENS, false).unwrap();
        assert!(r2.contains("Edited, verified: src/parser.rs"), "{r2}");
    }

    #[test]
    fn repeated_failure_becomes_ruled_out_dead_end_and_surfaces_to_workers() {
        let h = vec![
            Message::user("Make tests pass"),
            call_msg("c1", "bash", json!({"command": "cargo test"})),
            res_msg("c1", "error[E0308]: mismatched types\n[exit code 101]", false),
            call_msg("c2", "bash", json!({"command": "cargo test"})),
            res_msg("c2", "error[E0308]: mismatched types\n[exit code 101]", false),
        ];
        let g = DualGraph::build(&h, None, None);
        let dead: Vec<_> = g.exec.nodes.iter().filter(|n| n.kind == ExecKind::DeadEnd).collect();
        assert_eq!(dead.len(), 1);
        assert!(dead[0].label.contains("failed 2x"), "{}", dead[0].label);

        let coord = g.render_coordinator(COORDINATOR_BUDGET_TOKENS, false).unwrap();
        assert!(coord.contains("[ruled out]"), "{coord}");
        assert!(coord.contains("pivot strategy"), "{coord}");

        let worker = g.render_for_worker("fix cargo test type error", WORKER_BUDGET_TOKENS).unwrap();
        assert!(worker.contains("Already ruled out"), "{worker}");
    }

    #[test]
    fn hot_cold_folding_keeps_live_chain_hot_and_folds_settled_siblings() {
        let mut h = vec![Message::user("Refactor module")];
        // Six settled reads early on under the root goal.
        for i in 0..6 {
            let id = format!("r{i}");
            h.push(call_msg(&id, "read", json!({"path": format!("src/f{i}.rs")})));
            h.push(res_msg(&id, "contents", false));
        }
        // Later active todo frontier.
        let todos = vec![
            TodoItem { text: "inspect files".into(), status: TodoStatus::Done },
            TodoItem { text: "update src/f5.rs".into(), status: TodoStatus::InProgress },
        ];
        let g = DualGraph::build(&h, Some("Refactor module cleanly"), Some(&todos));
        let hot = g.exec.hot_set();
        // Root goal and active todo remain hot.
        assert!(hot.contains(&0), "root goal must stay hot");
        let active_todo = g.exec.nodes.iter().find(|n| n.label == "update src/f5.rs").unwrap();
        assert!(hot.contains(&active_todo.id), "active intent must stay hot");
        // Early settled reads sharing the root goal parent fold into a cold block.
        let blocks = g.exec.cold_blocks(g.total_steps);
        assert!(!blocks.is_empty(), "settled siblings under root goal should fold");
        let folded_members: usize = blocks.iter().map(|b| b.members.len()).sum();
        assert!(folded_members >= 2, "expected >=2 folded nodes, got {folded_members}");

        let rendered = g.render_coordinator(COORDINATOR_BUDGET_TOKENS, false).unwrap();
        assert!(rendered.contains("Folded "), "{rendered}");
    }

    #[test]
    fn coordinator_render_obeys_token_budget() {
        let mut h = vec![Message::user("Large multi-file migration")];
        for i in 0..20 {
            let id = format!("e{i}");
            h.push(call_msg(&id, "edit", json!({"path": format!("src/very_long_module_name_{i}.rs")})));
            h.push(res_msg(&id, "ok", false));
        }
        let g = DualGraph::build(&h, None, None);
        let budget = 80;
        let out = g.render_coordinator(budget, false).unwrap();
        assert!(out.len() <= budget * 4 + 32, "len {} exceeded budget {}", out.len(), budget * 4);
        assert!(out.starts_with("<coordination-graph>") && out.ends_with("</coordination-graph>"));
    }
}
