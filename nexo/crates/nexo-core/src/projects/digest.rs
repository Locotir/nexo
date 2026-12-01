//! RACE-aware bounded context hydration for mounted projects (Coordinator digest) and
//! node-bound sub-agents (Worker surgical package).
//!
//! Both builders operate strictly within a token budget and are injected as request-only
//! ephemeral tail blocks so they NEVER mutate or invalidate the cached prompt prefix.

use std::collections::HashSet;

use super::{KnowledgeEntry, KnowledgeKind, KnowledgeStatus, NodeStatus, Project, ProjectStore};

/// Default token budget for the Coordinator's ephemeral mounted-projects digest.
pub const COORDINATOR_DIGEST_TOKENS: usize = 550;
/// Default token budget for a Worker's surgical node context package.
pub const WORKER_PACKAGE_TOKENS: usize = 700;

/// Build a compact, token-bounded `<mounted-projects>` digest for the main Coordinator session.
///
/// Includes for each mounted project: root goal, completion counters, active `working`/`waiting`/`blocked`
/// nodes (plus ready `todo` nodes while room remains), and the top 3–5 `Active` knowledge cards
/// scored by keyword/entity overlap against `query_text` (always prioritizing `Rule` entries).
pub fn coordinator_digest(
    store: &ProjectStore,
    mounted_slugs: &[String],
    query_text: &str,
    budget_tokens: usize,
) -> Option<String> {
    if mounted_slugs.is_empty() || budget_tokens < 40 {
        return None;
    }
    let mut projects = Vec::new();
    for slug in mounted_slugs {
        if let Ok(p) = store.load(slug) {
            if !p.archived {
                projects.push(p);
            }
        }
    }
    if projects.is_empty() {
        return None;
    }
    let query_terms = extract_terms(query_text);
    let max_chars = budget_tokens.saturating_mul(4);
    let mut out = String::from("<mounted-projects>\n");
    out.push_str(
        "Mounted projects live outside this session. Use `project_board` / `project_knowledge` to update the DAG \
         and bind delegated workers via `task` (`project`, `node_id`).\n",
    );

    let per_project_budget = (max_chars.saturating_sub(out.len() + 32)) / projects.len().max(1);
    for p in &projects {
        let mut sec = String::new();
        let sum = p.summary();
        sec.push_str(&format!("\n## {} ({}) · {}/{} done", p.title, p.slug, sum.done_nodes, sum.total_nodes));
        if sum.working_nodes > 0 {
            sec.push_str(&format!(" · {} working", sum.working_nodes));
        }
        if sum.waiting_nodes > 0 {
            sec.push_str(&format!(" · {} WAITING", sum.waiting_nodes));
        }
        if sum.blocked_nodes > 0 {
            sec.push_str(&format!(" · {} blocked", sum.blocked_nodes));
        }
        if sum.proposed_knowledge > 0 {
            sec.push_str(&format!(" · {} proposed rules/cards", sum.proposed_knowledge));
        }
        sec.push('\n');
        if !p.goal.is_empty() {
            sec.push_str(&format!("Goal: {}\n", super::clamp_line(&p.goal, 140)));
        }

        // Prioritize nodes by operational urgency: Waiting -> Blocked -> Working -> ready Todo.
        let mut interesting: Vec<(u8, usize)> = p
            .nodes
            .iter()
            .enumerate()
            .filter(|(_, n)| !n.status.is_resolved())
            .map(|(i, n)| {
                let prio = match n.status {
                    NodeStatus::Waiting => 0,
                    NodeStatus::Blocked | NodeStatus::Failed => 1,
                    NodeStatus::Working | NodeStatus::Review => 2,
                    NodeStatus::Todo => {
                        if p.unresolved_deps(n).is_empty() {
                            3
                        } else {
                            4
                        }
                    }
                    NodeStatus::Done | NodeStatus::Skipped => 5,
                };
                (prio, i)
            })
            .collect();
        interesting.sort_by_key(|&(prio, i)| (prio, i));

        for &(_, idx) in interesting.iter().take(8) {
            let n = &p.nodes[idx];
            let mut line = format!("- {} [{}] {}", n.status.glyph(), n.id, n.title);
            if let Some(act) = &n.live_activity {
                if n.status == NodeStatus::Working {
                    line.push_str(&format!(" (live: {act})"));
                }
            }
            if let Some(ask) = &n.waiting_ask {
                if n.status.needs_attention() {
                    line.push_str(&format!(" — {ask}"));
                }
            } else if !n.summary.is_empty() {
                line.push_str(&format!(" — {}", n.summary));
            }
            let deps = p.unresolved_deps(n);
            if !deps.is_empty() {
                line.push_str(&format!(" [waits: {}]", deps.join(", ")));
            }
            line.push('\n');
            if sec.len() + line.len() > per_project_budget.saturating_sub(140) {
                break;
            }
            sec.push_str(&line);
        }

        // Top relevant Active knowledge entries (Rules always prioritized, then entity/keyword matches).
        let selected_k = select_knowledge(p, &query_terms, 5);
        if !selected_k.is_empty() {
            let header = "Anchored knowledge:\n";
            if sec.len() + header.len() < per_project_budget {
                sec.push_str(header);
                for k in selected_k {
                    let line =
                        format!("- [{} {}] {}: {}\n", k.kind.as_str(), k.id, k.title, super::clamp_line(&k.body, 140));
                    if sec.len() + line.len() > per_project_budget {
                        break;
                    }
                    sec.push_str(&line);
                }
            }
        }

        if out.len() + sec.len() + 24 <= max_chars {
            out.push_str(&sec);
        } else {
            let avail = max_chars.saturating_sub(out.len() + 24);
            if avail > 40 {
                out.push_str(&super::clamp_text(&sec, avail));
                out.push('\n');
            }
            break;
        }
    }
    out.push_str("</mounted-projects>");
    Some(out)
}

/// Build a surgical, strictly scoped context package for a sub-agent worker bound to `(slug, node_id)`.
///
/// Includes ONLY: root project goal, target node details, direct `depends_on` summaries/evidence,
/// active sibling nodes currently `Working`, relevant `Active` knowledge cards (always including
/// project `Rule`s), and the mandatory `node_report` completion contract.
pub fn worker_node_package(store: &ProjectStore, slug: &str, node_id: &str, budget_tokens: usize) -> Option<String> {
    let p = store.load(slug).ok()?;
    let node = p.node(node_id)?;
    let max_chars = budget_tokens.max(120).saturating_mul(4);

    let mut query_src = format!("{} {} {}", p.title, node.title, node.summary);
    if let Some(pid) = &node.parent_id {
        if let Some(parent) = p.node(pid) {
            query_src.push(' ');
            query_src.push_str(&parent.title);
        }
    }
    let query_terms = extract_terms(&query_src);

    let mut out = String::from("<project-node-context>\n");
    out.push_str(&format!("Project: {} ({})\n", p.title, p.slug));
    if !p.goal.is_empty() {
        out.push_str(&format!("Project goal: {}\n", super::clamp_line(&p.goal, 200)));
    }
    out.push_str(&format!("Assigned node: [{}] {} (status: {})\n", node.id, node.title, node.status.as_str()));
    if let Some(pid) = &node.parent_id {
        if let Some(parent) = p.node(pid) {
            out.push_str(&format!("Parent node: [{}] {}\n", parent.id, parent.title));
        }
    }
    if !node.summary.is_empty() {
        out.push_str(&format!("Current note: {}\n", node.summary));
    }

    // Direct dependencies and their verified summaries/evidence.
    if !node.depends_on.is_empty() {
        out.push_str("Dependencies:\n");
        for dep_id in &node.depends_on {
            if let Some(dep) = p.node(dep_id) {
                let mut line = format!("- {} [{}] {}", dep.status.glyph(), dep.id, dep.title);
                if !dep.summary.is_empty() {
                    line.push_str(&format!(" — {}", dep.summary));
                }
                if let Some(ev) = &dep.evidence {
                    line.push_str(&format!(" (evidence: {ev})"));
                }
                line.push('\n');
                if out.len() + line.len() < max_chars.saturating_sub(360) {
                    out.push_str(&line);
                }
            }
        }
    }

    // Siblings currently executing in parallel (avoid duplicate work / conflicts).
    let active_siblings: Vec<_> = p
        .nodes
        .iter()
        .filter(|n| n.id != node.id && n.parent_id == node.parent_id && n.status == NodeStatus::Working)
        .collect();
    if !active_siblings.is_empty() {
        out.push_str("Active sibling nodes in progress:\n");
        for sib in active_siblings.into_iter().take(5) {
            let act = sib.live_activity.as_deref().unwrap_or("working");
            let line = format!("- [{}] {} ({act})\n", sib.id, sib.title);
            if out.len() + line.len() < max_chars.saturating_sub(320) {
                out.push_str(&line);
            }
        }
    }

    // Anchored knowledge (active rules + top relevant decisions/refs).
    let cards = select_knowledge(&p, &query_terms, 6);
    if !cards.is_empty() {
        out.push_str("Anchored project knowledge:\n");
        for k in cards {
            let line = format!("- [{} {}] {}: {}\n", k.kind.as_str(), k.id, k.title, super::clamp_line(&k.body, 160));
            if out.len() + line.len() < max_chars.saturating_sub(240) {
                out.push_str(&line);
            }
        }
    }

    out.push_str(
        "Completion contract: Before finishing, you MUST call `node_report` with `status` (done|blocked|waiting), \
         a verifiable `summary` (<=140 chars), `evidence` (commit, test, path, or draft id), and optional \
         `knowledge_proposals` for durable rules/decisions/refs discovered.\n</project-node-context>",
    );
    Some(out)
}

fn select_knowledge<'a>(project: &'a Project, query_terms: &HashSet<String>, limit: usize) -> Vec<&'a KnowledgeEntry> {
    let mut scored: Vec<(i32, u64, &KnowledgeEntry)> = project
        .knowledge
        .iter()
        .filter(|k| k.status == KnowledgeStatus::Active)
        .map(|k| {
            let mut score = match k.kind {
                KnowledgeKind::Rule => 100, // Owner rules always rank first.
                KnowledgeKind::Decision => 20,
                KnowledgeKind::Ref => 10,
            };
            if !query_terms.is_empty() {
                let hay = format!("{} {} {}", k.title, k.body, k.tags.join(" "));
                let terms = extract_terms(&hay);
                let overlap = terms.intersection(query_terms).count() as i32;
                score += overlap * 25;
            }
            (score, k.updated_at, k)
        })
        .collect();
    scored.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| b.1.cmp(&a.1)));
    scored.into_iter().take(limit).map(|(_, _, k)| k).collect()
}

fn extract_terms(text: &str) -> HashSet<String> {
    text.split(|c: char| !c.is_alphanumeric() && c != '_' && c != '-')
        .map(str::to_ascii_lowercase)
        .filter(|w| w.len() >= 3)
        .collect()
}

/// Lines for the coordinator: closed work with what it delivered, so it is not planned again.
/// Empty when nothing is closed. Each line is `id title: summary`.
pub fn done_before(p: &Project, max_lines: usize) -> Vec<String> {
    p.nodes
        .iter()
        .filter(|n| n.status.is_resolved() && n.kind != super::NodeKind::Group)
        .take(max_lines)
        .map(|n| {
            let what = if n.summary.is_empty() { n.status.as_str().to_string() } else { n.summary.clone() };
            format!("{} {}: {}", n.id, super::clamp_line(&n.title, 60), super::clamp_line(&what, 100))
        })
        .collect()
}
