//! Reading live runs from the project store and placing their nodes in dependency order.

use super::*;

pub(super) fn load_runs(store: &ProjectStore, session: &str, mounted: &[String]) -> Vec<WorkRun> {
    // Without a session, mounted slugs are the complete search scope.
    let mut projects = if session.is_empty() {
        mounted.iter().filter_map(|slug| store.load(slug).ok()).filter(|p| !p.archived).collect()
    } else {
        store.list_projects(false)
    };
    projects.sort_by(|a, b| b.updated_at.cmp(&a.updated_at).then_with(|| a.slug.cmp(&b.slug)));
    let mut runs: Vec<WorkRun> =
        projects.into_iter().filter(|p| ours(p, session, mounted)).filter_map(run_of).collect();
    // active (planning, running) before resumable (paused); store order stays inside each group
    runs.sort_by_key(|r| match r.state {
        WorkState::Planning | WorkState::Running => 0,
        WorkState::Paused => 1,
        _ => 2,
    });
    runs
}

pub(super) fn ours(p: &Project, session: &str, mounted: &[String]) -> bool {
    let live = p.work.as_ref().is_some_and(|w| w.state.is_live());
    if !live {
        return false;
    }
    let mine = !session.is_empty() && p.work.as_ref().is_some_and(|w| w.session == session);
    mine || mounted.iter().any(|s| s == &p.slug)
}

pub(super) fn run_of(p: Project) -> Option<WorkRun> {
    let work = p.work?;
    if !work.state.is_live() {
        return None;
    }
    Some(WorkRun {
        slug: p.slug,
        title: if p.title.is_empty() { work.objective.clone() } else { p.title },
        state: work.state,
        nodes: order_nodes(&p.nodes),
    })
}

/// Kahn order on `depends_on`. A cycle keeps the leftover nodes in their original order.
pub(crate) fn order_nodes(nodes: &[BoardNode]) -> Vec<WorkNode> {
    let n = nodes.len();
    let id_at: HashMap<&str, usize> = nodes.iter().enumerate().map(|(i, nd)| (nd.id.as_str(), i)).collect();
    let mut indeg = vec![0usize; n];
    let mut children: Vec<Vec<usize>> = vec![Vec::new(); n];
    for (i, nd) in nodes.iter().enumerate() {
        let mut seen = Vec::new();
        for d in &nd.depends_on {
            let Some(&j) = id_at.get(d.as_str()) else { continue };
            if j == i || seen.contains(&j) {
                continue;
            }
            seen.push(j);
            children[j].push(i);
            indeg[i] += 1;
        }
    }
    let mut ready: Vec<usize> = (0..n).filter(|&i| indeg[i] == 0).collect();
    let mut out = Vec::with_capacity(n);
    let mut depth = vec![0usize; n];
    while !ready.is_empty() {
        let i = ready.remove(0);
        out.push(i);
        let mut born = Vec::new();
        for &c in &children[i] {
            depth[c] = depth[c].max(depth[i] + 1);
            indeg[c] = indeg[c].saturating_sub(1);
            if indeg[c] == 0 {
                born.push(c);
            }
        }
        born.sort_unstable();
        ready.extend(born);
    }
    for i in 0..n {
        if !out.contains(&i) {
            out.push(i);
        }
    }
    out.into_iter().map(|i| node_of(&nodes[i], depth[i])).collect()
}

pub(super) fn node_of(n: &BoardNode, depth: usize) -> WorkNode {
    let (proof, proof_is_error) = proof_of(n);
    WorkNode {
        id: n.id.clone(),
        title: n.title.clone(),
        status: n.status,
        attempt: n.attempt,
        cost_micros: n.cost_micros,
        spec: if n.spec.is_empty() { "-".to_string() } else { n.spec.clone() },
        check: n.check.clone().unwrap_or_else(|| "-".to_string()),
        proof,
        proof_is_error,
        depth,
    }
}

pub(super) fn proof_of(n: &BoardNode) -> (String, bool) {
    if let Some(text) = n.evidence_items.last().map(|e| e.text.trim()).filter(|t| !t.is_empty()) {
        return (text.to_string(), false);
    }
    if let Some(text) = n.evidence.as_deref().map(str::trim).filter(|t| !t.is_empty()) {
        return (text.to_string(), false);
    }
    if matches!(n.status, NodeStatus::Failed | NodeStatus::Blocked) {
        let summary = n.summary.trim();
        if !summary.is_empty() {
            return (summary.to_string(), true);
        }
    }
    ("none".to_string(), false)
}
