//! Plans: validate a board, start a run and replan it.

use super::*;

/// Check a plan: sizes, ids, references, cycles, depth.
pub fn validate_plan(nodes: &[NodePlan]) -> Result<(), Vec<Problem>> {
    let mut out = Vec::new();
    if nodes.is_empty() {
        out.push(Problem::new("", "the plan has no nodes"));
    }
    if nodes.len() > MAX_NODES {
        out.push(Problem::new("", format!("{} nodes; the limit is {MAX_NODES}", nodes.len())));
    }
    let mut ids: HashSet<&str> = HashSet::new();
    for n in nodes {
        if let Err(e) = normalize_id(&n.id) {
            out.push(Problem::new(&n.id, e));
        } else if !ids.insert(n.id.as_str()) {
            out.push(Problem::new(&n.id, "duplicate id"));
        }
        if clamp_line(&n.title, NODE_TITLE_MAX_CHARS).is_empty() {
            out.push(Problem::new(&n.id, "empty title"));
        }
        if n.spec.chars().count() > SPEC_MAX_CHARS {
            out.push(Problem::new(&n.id, format!("spec longer than {SPEC_MAX_CHARS} chars")));
        }
        if n.check.as_deref().is_some_and(|c| c.chars().count() > CHECK_MAX_CHARS) {
            out.push(Problem::new(&n.id, format!("check longer than {CHECK_MAX_CHARS} chars")));
        }
        if n.kind == NodeKind::Goal {
            out.push(Problem::new(&n.id, "kind goal is reserved"));
        }
        if n.kind == NodeKind::Check && n.check.as_deref().is_none_or(|c| c.trim().is_empty()) {
            out.push(Problem::new(&n.id, "a check node needs `check`"));
        }
    }
    for n in nodes {
        for d in &n.depends_on {
            if d == &n.id {
                out.push(Problem::new(&n.id, "depends on itself"));
            } else if !ids.contains(d.as_str()) {
                out.push(Problem::new(&n.id, format!("unknown dependency {d:?}")));
            }
        }
        if let Some(p) = n.parent_id.as_deref().filter(|p| !p.is_empty()) {
            if !ids.contains(p) {
                out.push(Problem::new(&n.id, format!("unknown parent {p:?}")));
            }
        }
    }
    let by_id: HashMap<&str, &NodePlan> = nodes.iter().map(|n| (n.id.as_str(), n)).collect();
    // Cycles over depends_on and parent_id; depth over parent_id.
    for n in nodes {
        let mut seen: HashSet<&str> = HashSet::new();
        let mut stack: Vec<&str> = vec![n.id.as_str()];
        let mut cyclic = false;
        while let Some(cur) = stack.pop() {
            let Some(c) = by_id.get(cur) else { continue };
            for next in c.depends_on.iter().map(String::as_str).chain(c.parent_id.as_deref().filter(|p| !p.is_empty()))
            {
                if next == n.id {
                    cyclic = true;
                } else if seen.insert(next) {
                    stack.push(next);
                }
            }
            if cyclic {
                break;
            }
        }
        if cyclic {
            out.push(Problem::new(&n.id, "cycle in dependencies"));
        }
        let mut depth = 1;
        let mut cur = n;
        while let Some(par) = cur.parent_id.as_deref().filter(|p| !p.is_empty()).and_then(|p| by_id.get(p).copied()) {
            depth += 1;
            if depth > MAX_DEPTH + 1 {
                break;
            }
            cur = par;
        }
        if depth > MAX_DEPTH {
            out.push(Problem::new(&n.id, format!("nested deeper than {MAX_DEPTH} levels")));
        }
    }
    out.dedup();
    if out.is_empty() {
        Ok(())
    } else {
        Err(out)
    }
}

fn slugify(s: &str) -> String {
    let mut out = String::new();
    for c in s.to_lowercase().chars() {
        if c.is_ascii_alphanumeric() {
            out.push(c);
        } else if !out.ends_with('-') && !out.is_empty() {
            out.push('-');
        }
    }
    let t: String = out.trim_matches('-').chars().take(40).collect();
    if t.is_empty() {
        "work".into()
    } else {
        t.trim_end_matches('-').to_string()
    }
}

fn board_node(n: &NodePlan, now: u64) -> BoardNode {
    let mut b = BoardNode {
        id: n.id.clone(),
        parent_id: n.parent_id.clone().filter(|s| !s.is_empty()),
        depends_on: n.depends_on.clone(),
        title: clamp_line(&n.title, NODE_TITLE_MAX_CHARS),
        status: NodeStatus::Todo,
        kind: n.kind,
        spec: clamp_text(&n.spec, SPEC_MAX_CHARS),
        check: n.check.as_deref().map(|c| clamp_line(c, CHECK_MAX_CHARS)).filter(|c| !c.is_empty()),
        agent: n.agent.clone().filter(|s| !s.trim().is_empty()),
        model: n.model.clone().filter(|s| !s.trim().is_empty()),
        updated_at: now,
        rev: 1,
        ..Default::default()
    };
    b.fingerprint = fingerprint(&b);
    b
}

fn plan_of(n: &BoardNode) -> NodePlan {
    NodePlan {
        id: n.id.clone(),
        title: n.title.clone(),
        spec: n.spec.clone(),
        check: n.check.clone(),
        kind: n.kind,
        depends_on: n.depends_on.clone(),
        parent_id: n.parent_id.clone(),
        agent: n.agent.clone(),
        model: n.model.clone(),
    }
}

fn parse_budget(v: &Value) -> WorkBudget {
    let d = WorkBudget::default();
    let u = |k: &str| v.get(k).and_then(Value::as_u64);
    WorkBudget {
        max_cost_micros: u("max_cost_micros").unwrap_or(d.max_cost_micros),
        max_tokens: u("max_tokens").unwrap_or(d.max_tokens),
        max_workers: u("max_workers").map_or(d.max_workers, |n| n.clamp(1, u64::from(MAX_WORKERS)) as u8),
        max_attempts: u("max_attempts").map_or(d.max_attempts, |n| n.clamp(1, u64::from(MAX_ATTEMPTS)) as u8),
    }
}

fn problems_text(p: Vec<Problem>) -> String {
    p.iter().map(|x| x.to_string()).collect::<Vec<_>>().join("; ")
}

/// Reject nodes whose fingerprint matches closed work, unless new evidence is given for failed/skipped.
fn reject_repeats(p: &Project, add: &[NodePlan], new_evidence: &str) -> Result<(), String> {
    for n in add {
        let fp = fingerprint_parts(&n.title, &n.spec, &n.depends_on);
        if let Some(old) = p.nodes.iter().find(|o| o.id != n.id && fingerprint(o) == fp) {
            let reuse = matches!(old.status, NodeStatus::Done | NodeStatus::Review);
            let retry =
                matches!(old.status, NodeStatus::Failed | NodeStatus::Skipped) && new_evidence.trim().is_empty();
            if reuse {
                return Err(format!(
                    "{}: same work as {} which is {}; reuse {}",
                    n.id,
                    old.id,
                    old.status.as_str(),
                    old.id
                ));
            }
            if retry {
                return Err(format!(
                    "{}: same work as {} which was {}; pass `new_evidence` to retry",
                    n.id,
                    old.id,
                    old.status.as_str()
                ));
            }
        }
    }
    Ok(())
}

/// Create the run (a project with `work` set) and its board. Returns the slug.
pub fn start_run(
    store: &ProjectStore,
    objective: &str,
    session: &str,
    nodes: &[NodePlan],
    constraints: &[String],
    budget: &Value,
    new_evidence: &str,
) -> Result<String, String> {
    validate_plan(nodes).map_err(problems_text)?;
    let _ = new_evidence;
    let suffix: String = uuid::Uuid::new_v4().simple().to_string().chars().take(4).collect();
    let slug = format!("{}-{suffix}", slugify(objective));
    let title = clamp_line(objective, crate::projects::TITLE_MAX_CHARS);
    store.create_project(&slug, &title, &clamp_line(objective, crate::projects::GOAL_MAX_CHARS))?;
    mutate(store, &slug, "work_started", None, |p, now| {
        p.work = Some(WorkMeta {
            objective: clamp_line(objective, crate::projects::GOAL_MAX_CHARS),
            state: WorkState::Running,
            session: session.to_string(),
            created_at: now,
            ended_at: None,
            constraints: constraints
                .iter()
                .map(|c| match c.strip_prefix("deny:") {
                    Some(t) => Constraint { kind: ConstraintKind::Deny, text: t.trim().to_string() },
                    None => Constraint {
                        kind: ConstraintKind::Allow,
                        text: c.strip_prefix("allow:").unwrap_or(c).trim().to_string(),
                    },
                })
                .collect(),
            budget: parse_budget(budget),
            plan_rev: 1,
            ..Default::default()
        });
        p.nodes = nodes.iter().map(|n| board_node(n, now)).collect();
        for n in &p.nodes {
            log(store, &slug, LedgerEntry::new(&n.id, 0, "coordinator", "propose", &n.fingerprint, &n.title));
        }
        Ok(())
    })?;
    Ok(slug)
}

/// Change the plan of a live run. Returns the new `plan_rev`.
pub fn replan(
    store: &ProjectStore,
    raw_slug: &str,
    add: &[NodePlan],
    update: &[NodePlan],
    remove: &[String],
    reason: &str,
    new_evidence: &str,
) -> Result<u32, String> {
    let slug = crate::projects::normalize_slug(raw_slug)?;
    mutate(store, &slug, "work_replanned", None, |p, now| {
        if !p.work.as_ref().is_some_and(|w| w.state.is_live()) {
            return Err("the run is not live".into());
        }
        if let Err(e) = reject_repeats(p, add, new_evidence) {
            log(store, &slug, LedgerEntry::new("", 0, "coordinator", "reject", "", &e));
            return Err(e);
        }
        for id in remove {
            let n = p.node(id).ok_or_else(|| format!("remove: node {id:?} not found"))?;
            if matches!(n.status, NodeStatus::Working | NodeStatus::Review | NodeStatus::Done) {
                return Err(format!("remove: {id} is {}", n.status.as_str()));
            }
        }
        p.nodes.retain(|n| !remove.contains(&n.id));
        for u in update {
            let n = p.node_mut(&u.id).ok_or_else(|| format!("update: node {:?} not found", u.id))?;
            if matches!(n.status, NodeStatus::Working | NodeStatus::Review | NodeStatus::Done) {
                return Err(format!("update: {} is {}", u.id, n.status.as_str()));
            }
            if !u.title.trim().is_empty() {
                n.title = clamp_line(&u.title, NODE_TITLE_MAX_CHARS);
            }
            if !u.spec.is_empty() {
                n.spec = clamp_text(&u.spec, SPEC_MAX_CHARS);
            }
            if u.check.is_some() {
                n.check = u.check.as_deref().map(|c| clamp_line(c, CHECK_MAX_CHARS)).filter(|c| !c.is_empty());
            }
            if !u.depends_on.is_empty() {
                n.depends_on = u.depends_on.clone();
            }
            if u.agent.is_some() {
                n.agent = u.agent.clone();
            }
            if u.model.is_some() {
                n.model = u.model.clone();
            }
            n.fingerprint = fingerprint(n);
            n.updated_at = now;
            n.rev = n.rev.saturating_add(1);
        }
        for n in add {
            if p.node(&n.id).is_some() {
                return Err(format!("add: node {:?} already exists", n.id));
            }
            p.nodes.push(board_node(n, now));
        }
        let all: Vec<NodePlan> = p.nodes.iter().map(plan_of).collect();
        if !p.nodes.is_empty() {
            validate_plan(&all).map_err(problems_text)?;
        }
        let w = p.work.as_mut().ok_or("not a work run")?;
        w.plan_rev = w.plan_rev.saturating_add(1);
        let rev = w.plan_rev;
        log(store, &slug, LedgerEntry::new("", 0, "coordinator", "replan", "", reason));
        Ok(rev)
    })
}
