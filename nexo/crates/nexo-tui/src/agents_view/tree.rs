//! A forest built only from unique, acyclic parent keys reported by the supervisor.
use super::view::{needs_you, Group, Kind};
use super::*;
use std::borrow::Cow;
use std::collections::{HashMap, HashSet};
use std::sync::Arc;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Issue {
    None,
    Orphan,
    Cycle,
}

/// Invalid and cyclic edges are detached, but their rows remain visible and labelled.
pub(super) fn relations(rows: &[AgentRow]) -> (Vec<Option<usize>>, Vec<Issue>) {
    let mut keys = HashMap::with_capacity(rows.len());
    for (i, row) in rows.iter().enumerate() {
        keys.entry(row.key.as_str()).and_modify(|v| *v = None).or_insert(Some(i));
    }
    let mut issue = vec![Issue::None; rows.len()];
    let mut parents: Vec<Option<usize>> = rows
        .iter()
        .enumerate()
        .map(|(i, r)| {
            r.parent.as_deref().and_then(|p| match keys.get(p).copied().flatten() {
                Some(j) => Some(j),
                None => {
                    issue[i] = Issue::Orphan;
                    None
                }
            })
        })
        .collect();
    // 0 = unvisited, 1 = on current path, 2 = finished (O(R) cycle detection).
    let mut state = vec![0u8; rows.len()];
    let mut pos_in_path = vec![0usize; rows.len()];
    let mut path = Vec::new();
    for start in 0..rows.len() {
        if state[start] != 0 {
            continue;
        }
        path.clear();
        let mut cursor = Some(start);
        while let Some(i) = cursor {
            match state[i] {
                0 => {
                    state[i] = 1;
                    pos_in_path[i] = path.len();
                    path.push(i);
                    cursor = parents[i];
                }
                1 => {
                    for &j in &path[pos_in_path[i]..] {
                        issue[j] = Issue::Cycle;
                    }
                    break;
                }
                _ => break,
            }
        }
        for &j in &path {
            state[j] = 2;
        }
    }
    for i in 0..rows.len() {
        if issue[i] == Issue::Cycle {
            parents[i] = None;
        }
    }
    (parents, issue)
}

pub(super) fn ordered(rows: Vec<AgentRow>) -> Vec<AgentRow> {
    let (parents, _) = relations(&rows);
    let mut children = vec![Vec::new(); rows.len()];
    let mut roots = Vec::new();
    for (i, p) in parents.iter().enumerate() {
        if let Some(p) = p {
            children[*p].push(i);
        } else {
            roots.push(i);
        }
    }
    let mut out = Vec::with_capacity(rows.len());
    let mut stack: Vec<_> = roots.into_iter().rev().collect();
    while let Some(i) = stack.pop() {
        out.push(rows[i].clone());
        stack.extend(children[i].iter().rev().copied());
    }
    out
}

pub(super) fn visible(rows: Vec<AgentRow>, collapsed: &HashSet<String>) -> Vec<AgentRow> {
    let (parents, _) = relations(&rows);
    let mut hidden = vec![false; rows.len()];
    for i in 0..rows.len() {
        if let Some(p) = parents[i] {
            hidden[i] = hidden[p] || collapsed.contains(&rows[p].key);
        }
    }
    rows.into_iter().enumerate().filter_map(|(i, r)| (!hidden[i]).then_some(r)).collect()
}

/// Prefixes use the actual forest, including continuation bars for later siblings.
pub(super) fn prefixes(rows: &[AgentRow], ascii: bool) -> Vec<String> {
    let (parents, _) = relations(rows);
    let mut last_child: Vec<Option<usize>> = vec![None; rows.len()];
    for (j, &p) in parents.iter().enumerate() {
        if let Some(p) = p {
            last_child[p] = Some(j);
        }
    }
    let mut chain = Vec::new();
    (0..rows.len())
        .map(|i| {
            chain.clear();
            let mut cursor = i;
            while let Some(p) = parents[cursor] {
                let later = last_child[p].is_some_and(|last| last > cursor);
                chain.push(later);
                cursor = p;
            }
            chain.reverse();
            let mut s = String::with_capacity(chain.len() * 4);
            for (n, later) in chain.iter().enumerate() {
                let last = n + 1 == chain.len();
                s.push_str(if ascii {
                    if last {
                        if *later {
                            "+-"
                        } else {
                            "`-"
                        }
                    } else if *later {
                        "| "
                    } else {
                        "  "
                    }
                } else if last {
                    if *later {
                        "├ "
                    } else {
                        "└ "
                    }
                } else if *later {
                    "│ "
                } else {
                    "  "
                });
            }
            s
        })
        .collect()
}

/// One line of the tree: a group's header or a row.
#[derive(Debug, Clone)]
pub(super) enum Item {
    Head {
        group: Group,
        count: usize,
        folded: bool,
    },
    Row {
        group: Group,
        row: Box<AgentRow>,
        kind: Kind,
        /// The tree lines in front of the glyph.
        prefix: String,
        /// Rows hang from it, folded away when `folded`.
        kids: usize,
        folded: bool,
    },
}

impl Item {
    /// What the selection holds on to while rows come and go.
    pub(super) fn id(&self) -> String {
        match self {
            Item::Head { group, .. } => format!("h:{}", group.id()),
            Item::Row { group, row, .. } => format!("r:{}:{}", group.id(), row.key),
        }
    }

    pub(super) fn row(&self) -> Option<&AgentRow> {
        match self {
            Item::Row { row, .. } => Some(row),
            Item::Head { .. } => None,
        }
    }

    pub(super) fn kind(&self) -> Option<Kind> {
        match self {
            Item::Row { kind, .. } => Some(*kind),
            Item::Head { .. } => None,
        }
    }

    pub(super) fn group(&self) -> &Group {
        match self {
            Item::Head { group, .. } | Item::Row { group, .. } => group,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct TreeKey {
    rows_rev: u64,
    filter: Filter,
    show: Show,
    find: Option<String>,
    ascii: bool,
    lanes_first: bool,
    collapsed: HashSet<String>,
    flipped: HashSet<String>,
}

/// Cached filtered/ordered rows and tree items so `draw()` does not rebuild the forest a dozen times per frame.
#[derive(Debug, Clone)]
pub(super) struct TreeCache {
    pub(super) key: TreeKey,
    pub(super) listed: Vec<AgentRow>,
    pub(super) ordered: Vec<AgentRow>,
    pub(super) items: Vec<Item>,
    pub(super) shown_idx: HashMap<String, usize>,
}

impl AgentsView {
    fn tree_key_matches(&self, k: &TreeKey) -> bool {
        k.rows_rev == self.rows_rev
            && k.filter == self.filter
            && k.show == self.show
            && k.ascii == self.ascii
            && k.lanes_first == self.lanes_first
            && k.find == self.find
            && k.collapsed == self.collapsed
            && k.flipped == self.flipped
    }

    fn tree_key(&self) -> TreeKey {
        TreeKey {
            rows_rev: self.rows_rev,
            filter: self.filter,
            show: self.show,
            find: self.find.clone(),
            ascii: self.ascii,
            lanes_first: self.lanes_first,
            collapsed: self.collapsed.clone(),
            flipped: self.flipped.clone(),
        }
    }

    /// Ensures the cached forest matches the current rows and view state, and returns a cheap `Arc` handle.
    pub(super) fn ensure_tree(&mut self) -> Arc<TreeCache> {
        if let Some(c) = &self.tree_cache {
            if self.tree_key_matches(&c.key) {
                return Arc::clone(c);
            }
        }
        let listed = self.compute_listed();
        let ordered_rows = ordered(listed.clone());
        let items = self.compute_items_from(&ordered_rows);
        let mut shown_idx = HashMap::new();
        let mut idx = 0usize;
        for it in &items {
            if it.group() != &Group::Needs {
                if let Some(r) = it.row() {
                    shown_idx.entry(r.key.clone()).or_insert(idx);
                    idx += 1;
                }
            }
        }
        let cache = Arc::new(TreeCache { key: self.tree_key(), listed, ordered: ordered_rows, items, shown_idx });
        self.tree_cache = Some(Arc::clone(&cache));
        cache
    }

    /// Whether a group is folded now: other programs start folded, the rest open; a fold key flips it.
    pub(super) fn group_folded(&self, g: &Group) -> bool {
        g.folded_at_first() != self.flipped.contains(&g.id())
    }

    fn compute_listed(&self) -> Vec<AgentRow> {
        let needle = self.find.as_deref().map(str::to_lowercase).filter(|s| !s.is_empty());
        let mut v: Vec<AgentRow> = self
            .rows
            .iter()
            .filter(|r| self.filter.keeps(r) && self.show.keeps(r))
            .filter(|r| {
                needle.as_ref().is_none_or(|n| {
                    [Some(&r.name), Some(&r.program), r.last_step.as_ref(), r.cwd.as_ref(), r.goal.as_ref()]
                        .into_iter()
                        .flatten()
                        .any(|s| s.to_lowercase().contains(n.as_str()))
                })
            })
            .cloned()
            .map(tidy)
            .collect();
        v.sort_by_key(|r| (r.source, r.program.to_lowercase()));
        v
    }

    /// Borrowed view of the filtered rows when the tree cache is current, else computed on demand.
    pub(super) fn listed_ref(&self) -> Cow<'_, [AgentRow]> {
        if let Some(c) = &self.tree_cache {
            if self.tree_key_matches(&c.key) {
                return Cow::Borrowed(&c.listed);
            }
        }
        Cow::Owned(self.compute_listed())
    }

    /// The rows both filters and the typed text keep, each made safe to lay out.
    pub(super) fn listed(&self) -> Vec<AgentRow> {
        self.listed_ref().into_owned()
    }

    fn compute_items_from(&self, rows: &[AgentRow]) -> Vec<Item> {
        let (parents, _) = relations(rows);
        let kinds: Vec<Kind> = rows.iter().map(Kind::of).collect();
        let root = |mut i: usize| {
            while let Some(p) = parents[i] {
                i = p;
            }
            i
        };
        let groups: Vec<Group> = (0..rows.len()).map(|i| Group::of(kinds[root(i)], &rows[root(i)])).collect();
        let mut out = Vec::new();
        let needs: Vec<usize> = (0..rows.len()).filter(|&i| needs_you(&rows[i])).collect();
        if !needs.is_empty() {
            let folded = self.group_folded(&Group::Needs);
            out.push(Item::Head { group: Group::Needs, count: needs.len(), folded });
            if !folded {
                for i in needs {
                    out.push(Item::Row {
                        group: Group::Needs,
                        row: Box::new(rows[i].clone()),
                        kind: kinds[i],
                        prefix: String::new(),
                        kids: 0,
                        folded: false,
                    });
                }
            }
        }
        let mut order: Vec<Group> = vec![Group::This, Group::Lanes, Group::Nexo];
        let mut programs: Vec<Group> =
            groups.iter().filter(|g| matches!(g, Group::Program(_))).cloned().collect::<Vec<_>>();
        programs.sort_by_key(|g| g.title());
        programs.dedup();
        order.extend(programs);
        for g in order {
            let members: Vec<AgentRow> = (0..rows.len()).filter(|&i| groups[i] == g).map(|i| rows[i].clone()).collect();
            if members.is_empty() && !(g == Group::Lanes && self.lanes_first) {
                continue;
            }
            let folded = self.group_folded(&g);
            out.push(Item::Head { group: g.clone(), count: members.len(), folded });
            if folded {
                continue;
            }
            let (all_parents, _) = relations(&members);
            let mut kid_counts = vec![0usize; members.len()];
            for p in all_parents.iter().flatten() {
                kid_counts[*p] += 1;
            }
            let mut kids_by_key: HashMap<String, usize> = HashMap::with_capacity(members.len());
            for (m, count) in members.iter().zip(kid_counts) {
                kids_by_key.entry(m.key.clone()).or_insert(count);
            }
            let shown = visible(members, &self.collapsed);
            let marks = prefixes(&shown, self.ascii);
            for (row, prefix) in shown.into_iter().zip(marks) {
                let kids = kids_by_key.get(&row.key).copied().unwrap_or(0);
                let prefix = if self.ascii { prefix } else { prefix.replace('└', "╰") };
                out.push(Item::Row {
                    group: g.clone(),
                    kind: Kind::of(&row),
                    folded: kids > 0 && self.collapsed.contains(&row.key),
                    row: Box::new(row),
                    prefix,
                    kids,
                });
            }
        }
        out
    }

    /// Borrowed view of the tree items when the tree cache is current, else computed on demand.
    pub(super) fn items_ref(&self) -> Cow<'_, [Item]> {
        if let Some(c) = &self.tree_cache {
            if self.tree_key_matches(&c.key) {
                return Cow::Borrowed(&c.items);
            }
        }
        let rows = ordered(self.compute_listed());
        Cow::Owned(self.compute_items_from(&rows))
    }

    /// The lines of the tree: NEEDS YOU, THIS SESSION, LANES, NEXO SESSIONS, then one group per other program.
    pub(super) fn items(&self) -> Vec<Item> {
        self.items_ref().into_owned()
    }
}

impl AgentsView {
    /// The tree line a letter for `key` lands on: its row, else the nearest ancestor drawn (a folded parent),
    /// else the header of its folded group. A row that needs the person counts in its own group, as the totals do.
    pub(super) fn landing(&self, key: &str) -> Option<usize> {
        self.landings().find(key)
    }

    /// The lookup behind `landing`, built once: a frame with many letters in flight asks for dozens of keys, and
    /// building the tree lines for each one cost about ten times the rest of the frame.
    pub(super) fn landings(&self) -> Landings {
        let items = self.items_ref();
        let rows: Cow<'_, [AgentRow]> = match &self.tree_cache {
            Some(c) if self.tree_key_matches(&c.key) => Cow::Borrowed(&c.ordered),
            _ => Cow::Owned(ordered(self.listed())),
        };
        let (parents, _) = relations(&rows);
        let mut drawn: HashMap<String, usize> = HashMap::new();
        let mut heads: Vec<(Group, usize)> = Vec::new();
        for (n, it) in items.iter().enumerate() {
            match it {
                Item::Row { group, row, .. } if *group != Group::Needs => {
                    drawn.entry(row.key.clone()).or_insert(n);
                }
                Item::Head { group, .. } => heads.push((group.clone(), n)),
                _ => {}
            }
        }
        let mut at: HashMap<String, usize> = HashMap::with_capacity(rows.len());
        for (i, r) in rows.iter().enumerate() {
            at.entry(r.key.clone()).or_insert(i);
        }
        let groups = rows.iter().map(|r| Group::of(Kind::of(r), r)).collect();
        let keys = rows.iter().map(|r| r.key.clone()).collect();
        Landings { drawn, heads, at, parents, keys, groups }
    }
}

/// Where each key's letter lands, see `AgentsView::landing`.
pub(super) struct Landings {
    drawn: HashMap<String, usize>,
    heads: Vec<(Group, usize)>,
    at: HashMap<String, usize>,
    parents: Vec<Option<usize>>,
    keys: Vec<String>,
    /// The group of each ordered row, as `Group::of` says of the row itself.
    groups: Vec<Group>,
}

impl Landings {
    pub(super) fn find(&self, key: &str) -> Option<usize> {
        let mut i = *self.at.get(key)?;
        loop {
            if let Some(n) = self.drawn.get(&self.keys[i]) {
                return Some(*n);
            }
            match self.parents[i] {
                Some(p) => i = p,
                None => break,
            }
        }
        self.heads.iter().find(|(g, _)| *g == self.groups[i]).map(|(_, n)| *n)
    }
}
