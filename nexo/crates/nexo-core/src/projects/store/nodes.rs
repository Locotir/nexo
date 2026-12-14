//! Board node writes: upserts, claims, reports and human approval.

use super::*;

impl ProjectStore {
    /// Create or update a node in a project's progress DAG.
    pub fn upsert_node(&self, raw_slug: &str, patch: NodeUpsert) -> Result<BoardNode, String> {
        self.upsert_node_inner(raw_slug, patch, false)
    }

    /// Reserve a fresh goal id and create its node under the same cross-process lock.
    pub fn create_goal_node(&self, raw_slug: &str, patch: NodeUpsert) -> Result<BoardNode, String> {
        self.upsert_node_inner(raw_slug, patch, true)
    }

    fn upsert_node_inner(&self, raw_slug: &str, patch: NodeUpsert, fresh_goal: bool) -> Result<BoardNode, String> {
        let slug = normalize_slug(raw_slug)?;
        self.with_lock(|| {
            let mut p = self.load_unlocked(&slug)?;
            let now = now_unix_secs();
            let id = if fresh_goal {
                next_id("goal-", p.nodes.iter().map(|n| n.id.as_str()))
            } else {
                match patch.id {
                    Some(ref raw) => normalize_id(raw)?,
                    None => next_id("n", p.nodes.iter().map(|n| n.id.as_str())),
                }
            };
            if let Some(ref parent) = patch.parent_id {
                if parent == &id {
                    return Err("node cannot be its own parent".into());
                }
                if !p.nodes.iter().any(|n| &n.id == parent) {
                    return Err(format!("parent node {parent:?} does not exist in {slug:?}"));
                }
            }
            if let Some(ref deps) = patch.depends_on {
                for dep in deps {
                    if dep == &id {
                        return Err("node cannot depend on itself".into());
                    }
                    if !p.nodes.iter().any(|n| &n.id == dep) {
                        return Err(format!("dependency node {dep:?} does not exist in {slug:?}"));
                    }
                }
            }
            let updated = if let Some(existing) = p.node_mut(&id) {
                if let Some(parent) = patch.parent_id {
                    existing.parent_id = if parent.is_empty() { None } else { Some(parent) };
                }
                if let Some(deps) = patch.depends_on {
                    existing.depends_on = dedup_vec(deps);
                }
                if let Some(title) = patch.title {
                    let t = clamp_line(&title, TITLE_MAX_CHARS);
                    if !t.is_empty() {
                        existing.title = t;
                    }
                }
                if let Some(status) = patch.status {
                    existing.status = status;
                    if status == NodeStatus::Done {
                        existing.progress = Some(100);
                        existing.live_activity = None;
                        existing.waiting_ask = None;
                    }
                }
                if let Some(prog) = patch.progress {
                    existing.progress = Some(prog.min(100));
                }
                if let Some(summary) = patch.summary {
                    existing.summary = clamp_line(&summary, SUMMARY_MAX_CHARS);
                }
                if let Some(evidence) = patch.evidence {
                    existing.evidence = (!evidence.trim().is_empty()).then(|| clamp_line(&evidence, 200));
                }
                if let Some(ask) = patch.waiting_ask {
                    existing.waiting_ask = (!ask.trim().is_empty()).then(|| clamp_line(&ask, 240));
                }
                existing.updated_at = now;
                existing.rev = existing.rev.saturating_add(1);
                existing.clone()
            } else {
                let title = patch
                    .title
                    .as_deref()
                    .map(|t| clamp_line(t, TITLE_MAX_CHARS))
                    .filter(|t| !t.is_empty())
                    .ok_or_else(|| "new node requires a non-empty title".to_string())?;
                let status = patch.status.unwrap_or(NodeStatus::Todo);
                let node = BoardNode {
                    id: id.clone(),
                    parent_id: patch.parent_id.filter(|s| !s.is_empty()),
                    depends_on: dedup_vec(patch.depends_on.unwrap_or_default()),
                    title,
                    status,
                    progress: patch.progress.map(|v| v.min(100)).or((status == NodeStatus::Done).then_some(100)),
                    owner_session: None,
                    owner_label: None,
                    summary: patch.summary.as_deref().map(|s| clamp_line(s, SUMMARY_MAX_CHARS)).unwrap_or_default(),
                    evidence: patch.evidence.filter(|s| !s.trim().is_empty()).map(|s| clamp_line(&s, 200)),
                    live_activity: None,
                    heartbeat_at: None,
                    waiting_ask: patch.waiting_ask.filter(|s| !s.trim().is_empty()).map(|s| clamp_line(&s, 240)),
                    updated_at: now,
                    rev: 1,
                    ..Default::default()
                };
                p.nodes.push(node.clone());
                node
            };
            p.updated_at = now;
            p.rev = p.rev.saturating_add(1);
            self.save_unlocked(&p)?;
            self.bump_seq_and_log(&slug, "node_upsert", Some(id), Some(updated.status.as_str().into()))?;
            Ok(updated)
        })
    }

    /// Remove a node (and clean up any `depends_on` or `parent_id` pointers to it).
    pub fn remove_node(&self, raw_slug: &str, node_id: &str) -> Result<(), String> {
        let slug = normalize_slug(raw_slug)?;
        self.with_lock(|| {
            let mut p = self.load_unlocked(&slug)?;
            let before = p.nodes.len();
            p.nodes.retain(|n| n.id != node_id);
            if p.nodes.len() == before {
                return Err(format!("node {node_id:?} not found in {slug:?}"));
            }
            for n in &mut p.nodes {
                if n.parent_id.as_deref() == Some(node_id) {
                    n.parent_id = None;
                }
                n.depends_on.retain(|d| d != node_id);
            }
            p.updated_at = now_unix_secs();
            p.rev = p.rev.saturating_add(1);
            self.save_unlocked(&p)?;
            self.bump_seq_and_log(&slug, "node_removed", Some(node_id.to_string()), None)?;
            Ok(())
        })
    }

    /// Layer A (automatic runtime start): claim a node as `Working` before the worker's first token.
    pub fn claim_node_working(
        &self,
        raw_slug: &str,
        node_id: &str,
        owner_session: &str,
        owner_label: &str,
    ) -> Result<BoardNode, String> {
        let slug = normalize_slug(raw_slug)?;
        self.with_lock(|| {
            let mut p = self.load_unlocked(&slug)?;
            let now = now_unix_secs();
            let node = p.node_mut(node_id).ok_or_else(|| format!("node {node_id:?} not found in project {slug:?}"))?;
            node.status = NodeStatus::Working;
            node.owner_session = Some(owner_session.to_string());
            node.owner_label = Some(clamp_line(owner_label, 48));
            node.live_activity = Some("starting…".into());
            node.heartbeat_at = Some(now);
            node.waiting_ask = None;
            node.updated_at = now;
            node.rev = node.rev.saturating_add(1);
            let out = node.clone();
            p.updated_at = now;
            p.rev = p.rev.saturating_add(1);
            self.save_unlocked(&p)?;
            self.bump_seq_and_log(&slug, "node_working", Some(node_id.to_string()), out.owner_label.clone())?;
            Ok(out)
        })
    }

    /// Layer A (automatic runtime heartbeat): update live tool activity with zero LLM tokens.
    pub fn touch_node_activity(&self, raw_slug: &str, node_id: &str, activity: &str) -> Result<(), String> {
        let slug = normalize_slug(raw_slug)?;
        let act = clamp_line(activity, 96);
        self.with_lock(|| {
            let mut p = self.load_unlocked(&slug)?;
            let now = now_unix_secs();
            let Some(node) = p.node_mut(node_id) else {
                return Ok(());
            };
            node.live_activity = Some(act.clone());
            node.heartbeat_at = Some(now);
            node.updated_at = now;
            p.updated_at = now;
            self.save_unlocked(&p)?;
            self.bump_seq_and_log(&slug, "node_activity", Some(node_id.to_string()), Some(act))?;
            Ok(())
        })
    }

    /// Layer A (automatic failure / permission hold fallback): never leave a crashed worker as `Working`.
    pub fn fail_or_wait_node(
        &self,
        raw_slug: &str,
        node_id: &str,
        status: NodeStatus,
        reason: &str,
    ) -> Result<(), String> {
        let slug = normalize_slug(raw_slug)?;
        let why = clamp_line(reason, SUMMARY_MAX_CHARS);
        self.with_lock(|| {
            let mut p = self.load_unlocked(&slug)?;
            let now = now_unix_secs();
            let Some(node) = p.node_mut(node_id) else {
                return Ok(());
            };
            node.status = status;
            node.live_activity = None;
            node.heartbeat_at = Some(now);
            if node.summary.is_empty() || status == NodeStatus::Blocked {
                node.summary = why.clone();
            }
            node.waiting_ask = Some(why.clone());
            node.updated_at = now;
            node.rev = node.rev.saturating_add(1);
            p.updated_at = now;
            p.rev = p.rev.saturating_add(1);
            self.save_unlocked(&p)?;
            self.bump_seq_and_log(&slug, "node_fallback", Some(node_id.to_string()), Some(status.as_str().into()))?;
            Ok(())
        })
    }

    /// Layer B + Layer C: record a worker's structured `node_report` AND run Scribe consolidation on
    /// any attached `knowledge_proposals` atomically in one lock acquisition.
    pub fn complete_node_report(
        &self,
        raw_slug: &str,
        node_id: &str,
        author: &str,
        report: &NodeReport,
    ) -> Result<(BoardNode, ScribeOutcome), String> {
        let slug = normalize_slug(raw_slug)?;
        if !matches!(report.status, NodeStatus::Done | NodeStatus::Blocked | NodeStatus::Waiting) {
            return Err("node_report status must be done, blocked, or waiting".into());
        }
        let summary = clamp_line(&report.summary, SUMMARY_MAX_CHARS);
        if summary.is_empty() {
            return Err("node_report requires a non-empty summary (<=140 chars)".into());
        }
        self.with_lock(|| {
            let mut p = self.load_unlocked(&slug)?;
            let now = now_unix_secs();
            let node = p.node_mut(node_id).ok_or_else(|| format!("node {node_id:?} not found in project {slug:?}"))?;
            node.status = report.status;
            node.summary = summary;
            node.evidence = report.evidence.as_deref().map(|e| clamp_line(e, 200)).filter(|e| !e.is_empty());
            node.waiting_ask = match report.status {
                NodeStatus::Waiting | NodeStatus::Blocked => report
                    .waiting_ask
                    .as_deref()
                    .map(|w| clamp_line(w, 240))
                    .filter(|w| !w.is_empty())
                    .or_else(|| Some(node.summary.clone())),
                _ => None,
            };
            if report.status == NodeStatus::Done {
                node.progress = Some(100);
            }
            node.live_activity = None;
            node.heartbeat_at = Some(now);
            node.updated_at = now;
            node.rev = node.rev.saturating_add(1);
            let out_node = node.clone();

            let scribe = consolidate_in_project(&mut p, Some(node_id), author, &report.knowledge_proposals, now)?;
            p.updated_at = now;
            p.rev = p.rev.saturating_add(1);
            self.save_unlocked(&p)?;
            self.bump_seq_and_log(
                &slug,
                "node_reported",
                Some(node_id.to_string()),
                Some(report.status.as_str().into()),
            )?;
            Ok((out_node, scribe))
        })
    }

    /// Approve a `Waiting` or `Blocked` node from `/panel` or Inbox, unblocking it back to `Todo`
    /// (or directly `Done` when `mark_done` is true) with an optional human note.
    pub fn approve_node(
        &self,
        raw_slug: &str,
        node_id: &str,
        note: Option<&str>,
        mark_done: bool,
    ) -> Result<BoardNode, String> {
        let slug = normalize_slug(raw_slug)?;
        self.with_lock(|| {
            let mut p = self.load_unlocked(&slug)?;
            let now = now_unix_secs();
            let node = p.node_mut(node_id).ok_or_else(|| format!("node {node_id:?} not found in {slug:?}"))?;
            node.status = if mark_done { NodeStatus::Done } else { NodeStatus::Todo };
            if mark_done {
                node.progress = Some(100);
            }
            node.waiting_ask = None;
            node.live_activity = None;
            if let Some(n) = note.map(str::trim).filter(|s| !s.is_empty()) {
                node.summary = clamp_line(&format!("Approved: {n}"), SUMMARY_MAX_CHARS);
            } else if node.summary.is_empty() {
                node.summary = "Approved by owner".into();
            }
            node.updated_at = now;
            node.rev = node.rev.saturating_add(1);
            let out = node.clone();
            p.updated_at = now;
            p.rev = p.rev.saturating_add(1);
            self.save_unlocked(&p)?;
            self.bump_seq_and_log(&slug, "node_approved", Some(node_id.to_string()), None)?;
            Ok(out)
        })
    }

    /// Reject / send back a `Waiting` or `Blocked` node with a 1-line human note.
    pub fn reject_node(&self, raw_slug: &str, node_id: &str, reason: &str) -> Result<BoardNode, String> {
        let slug = normalize_slug(raw_slug)?;
        let note = clamp_line(reason, SUMMARY_MAX_CHARS);
        self.with_lock(|| {
            let mut p = self.load_unlocked(&slug)?;
            let now = now_unix_secs();
            let node = p.node_mut(node_id).ok_or_else(|| format!("node {node_id:?} not found in {slug:?}"))?;
            node.status = NodeStatus::Blocked;
            node.live_activity = None;
            let msg = if note.is_empty() { "Rejected by owner".to_string() } else { format!("Rejected: {note}") };
            node.summary = clamp_line(&msg, SUMMARY_MAX_CHARS);
            node.waiting_ask = Some(node.summary.clone());
            node.updated_at = now;
            node.rev = node.rev.saturating_add(1);
            let out = node.clone();
            p.updated_at = now;
            p.rev = p.rev.saturating_add(1);
            self.save_unlocked(&p)?;
            self.bump_seq_and_log(&slug, "node_rejected", Some(node_id.to_string()), None)?;
            Ok(out)
        })
    }
}

fn dedup_vec(items: Vec<String>) -> Vec<String> {
    let mut out = Vec::new();
    for it in items {
        let s = it.trim();
        if !s.is_empty() && !out.iter().any(|x| x == s) {
            out.push(s.to_string());
        }
    }
    out
}
