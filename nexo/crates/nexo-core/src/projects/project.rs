use serde::{Deserialize, Serialize};

use super::*;

/// One detached, long-lived project persisted in `~/.nexo/projects/<slug>.json`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Project {
    pub slug: String,
    pub title: String,
    #[serde(default)]
    pub goal: String,
    #[serde(default)]
    pub archived: bool,
    #[serde(default)]
    pub created_at: u64,
    #[serde(default)]
    pub updated_at: u64,
    #[serde(default)]
    pub rev: u64,
    #[serde(default)]
    pub nodes: Vec<BoardNode>,
    #[serde(default)]
    pub knowledge: Vec<KnowledgeEntry>,
    /// Present when the project is a work run.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub work: Option<WorkMeta>,
}

/// Compact summary row for `/project` picker and `/panel` headers.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProjectSummary {
    pub slug: String,
    pub title: String,
    pub goal: String,
    pub archived: bool,
    pub total_nodes: usize,
    pub done_nodes: usize,
    pub working_nodes: usize,
    pub waiting_nodes: usize,
    pub blocked_nodes: usize,
    pub proposed_knowledge: usize,
    pub active_knowledge: usize,
    pub updated_at: u64,
}

/// One cross-project action item shown in `/panel`'s `Inbox` tab.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum InboxEntry {
    Node { project_slug: String, project_title: String, node: Box<BoardNode> },
    Knowledge { project_slug: String, project_title: String, entry: Box<KnowledgeEntry> },
}

impl InboxEntry {
    pub fn project_slug(&self) -> &str {
        match self {
            InboxEntry::Node { project_slug, .. } | InboxEntry::Knowledge { project_slug, .. } => project_slug,
        }
    }

    pub fn updated_at(&self) -> u64 {
        match self {
            InboxEntry::Node { node, .. } => node.updated_at,
            InboxEntry::Knowledge { entry, .. } => entry.updated_at,
        }
    }
}

/// One incremental mutation written to `events.jsonl` with a monotonic `seq`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProjectEvent {
    pub seq: u64,
    pub ts: u64,
    pub project: String,
    pub kind: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub detail: Option<String>,
}

/// Flattened row of a project's DAG tree for display in `/panel` or digests.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TreeRow {
    pub index: usize,
    pub depth: usize,
    pub is_last_sibling: bool,
    pub computed_progress: Option<u8>,
    pub unresolved_deps: Vec<String>,
}

impl Project {
    pub fn summary(&self) -> ProjectSummary {
        let mut done_nodes = 0;
        let mut working_nodes = 0;
        let mut waiting_nodes = 0;
        let mut blocked_nodes = 0;
        for n in &self.nodes {
            match n.status {
                NodeStatus::Done | NodeStatus::Skipped => done_nodes += 1,
                NodeStatus::Working | NodeStatus::Review => working_nodes += 1,
                NodeStatus::Waiting => waiting_nodes += 1,
                NodeStatus::Blocked | NodeStatus::Failed => blocked_nodes += 1,
                NodeStatus::Todo => {}
            }
        }
        let proposed_knowledge = self.knowledge.iter().filter(|k| k.status == KnowledgeStatus::Proposed).count();
        let active_knowledge = self.knowledge.iter().filter(|k| k.status == KnowledgeStatus::Active).count();
        ProjectSummary {
            slug: self.slug.clone(),
            title: self.title.clone(),
            goal: self.goal.clone(),
            archived: self.archived,
            total_nodes: self.nodes.len(),
            done_nodes,
            working_nodes,
            waiting_nodes,
            blocked_nodes,
            proposed_knowledge,
            active_knowledge,
            updated_at: self.updated_at,
        }
    }

    pub fn node(&self, id: &str) -> Option<&BoardNode> {
        self.nodes.iter().find(|n| n.id == id)
    }

    pub fn node_mut(&mut self, id: &str) -> Option<&mut BoardNode> {
        self.nodes.iter_mut().find(|n| n.id == id)
    }

    pub fn knowledge_entry(&self, id: &str) -> Option<&KnowledgeEntry> {
        self.knowledge.iter().find(|k| k.id == id)
    }

    /// Unresolved `depends_on` node IDs (dependencies that are not `Done`).
    pub fn unresolved_deps(&self, node: &BoardNode) -> Vec<String> {
        node.depends_on.iter().filter(|dep| self.node(dep).is_none_or(|d| !d.status.is_resolved())).cloned().collect()
    }

    /// Computed completion percentage for a node: explicit `progress` if set, otherwise percentage of
    /// direct+nested children marked `Done` (or `None` for leaf nodes without explicit progress).
    pub fn effective_progress(&self, node_id: &str) -> Option<u8> {
        let node = self.node(node_id)?;
        if let Some(p) = node.progress {
            return Some(p.min(100));
        }
        let mut total = 0usize;
        let mut done = 0usize;
        let mut stack = vec![node_id];
        let mut seen = std::collections::HashSet::new();
        seen.insert(node_id);
        while let Some(cur) = stack.pop() {
            for child in &self.nodes {
                if child.parent_id.as_deref() == Some(cur) && seen.insert(child.id.as_str()) {
                    total += 1;
                    if child.status.is_resolved() {
                        done += 1;
                    }
                    stack.push(child.id.as_str());
                }
            }
        }
        (done * 100).checked_div(total).map(|p| p as u8).or_else(|| (node.status == NodeStatus::Done).then_some(100))
    }

    /// Depth-first tree ordering of all nodes, safe against cycles or missing parent IDs.
    pub fn tree_rows(&self) -> Vec<TreeRow> {
        let id_set: std::collections::HashSet<&str> = self.nodes.iter().map(|n| n.id.as_str()).collect();
        let mut roots = Vec::new();
        for (i, n) in self.nodes.iter().enumerate() {
            let orphan_parent = n.parent_id.as_deref().is_none_or(|p| p == n.id || !id_set.contains(p));
            if orphan_parent {
                roots.push(i);
            }
        }
        let mut out = Vec::with_capacity(self.nodes.len());
        let mut visited = vec![false; self.nodes.len()];
        let root_len = roots.len();
        for (pos, idx) in roots.into_iter().enumerate() {
            self.visit_tree(idx, 0, pos + 1 == root_len, &mut visited, &mut out);
        }
        // Append any disconnected cycle members deterministically so nothing vanishes.
        for i in 0..self.nodes.len() {
            if !visited[i] {
                self.visit_tree(i, 0, true, &mut visited, &mut out);
            }
        }
        out
    }

    fn visit_tree(&self, idx: usize, depth: usize, is_last: bool, visited: &mut [bool], out: &mut Vec<TreeRow>) {
        if visited[idx] {
            return;
        }
        visited[idx] = true;
        let node = &self.nodes[idx];
        out.push(TreeRow {
            index: idx,
            depth,
            is_last_sibling: is_last,
            computed_progress: self.effective_progress(&node.id),
            unresolved_deps: self.unresolved_deps(node),
        });
        let parent_id = node.id.as_str();
        let children: Vec<usize> = self
            .nodes
            .iter()
            .enumerate()
            .filter(|&(ci, c)| !visited[ci] && c.parent_id.as_deref() == Some(parent_id))
            .map(|(ci, _)| ci)
            .collect();
        let clen = children.len();
        for (pos, ci) in children.into_iter().enumerate() {
            self.visit_tree(ci, depth + 1, pos + 1 == clen, visited, out);
        }
    }
}
