use super::*;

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
    pub(super) by_key: HashMap<String, EntityId>,
    pub edges: Vec<EntityEdge>,
}

impl EntityGraph {
    pub(super) fn upsert(
        &mut self,
        kind: EntityKind,
        key: String,
        label: String,
        state: CoverageState,
        step: usize,
    ) -> EntityId {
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

    pub(super) fn get(&self, id: EntityId) -> &Entity {
        &self.entities[id.0]
    }

    pub(super) fn get_mut(&mut self, id: EntityId) -> &mut Entity {
        &mut self.entities[id.0]
    }

    pub(super) fn add_edge(&mut self, from: EntityId, rel: EntityRel, to: EntityId) {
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
    pub(super) fn add_node(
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

    pub(super) fn add_edge(&mut self, from: usize, rel: EdgeRel, to: usize) {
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
