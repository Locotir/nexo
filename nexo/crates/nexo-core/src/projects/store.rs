//! Cross-process persistent store for detached projects under `<data_dir>/projects/`.
//!
//! Each project lives in `<root>/<slug>.json` (written atomically via temp file + rename under a
//! short-lived advisory lock file). Every mutation increments `<root>/seq` and appends one line to
//! `<root>/events.jsonl` so `/panel` and external watchers detect changes in microseconds without
//! re-reading unchanged project files.

use std::collections::HashMap;
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

/// Per-store-root in-process mutexes so concurrent threads/sub-agents inside the same `nexo` PID
/// serialize cleanly on an OS futex instead of racing on `.lock` with 8 ms spin-sleeps.
fn process_lock(root: &Path) -> Arc<Mutex<()>> {
    static LOCKS: OnceLock<Mutex<HashMap<PathBuf, Arc<Mutex<()>>>>> = OnceLock::new();
    let key = fs::canonicalize(root).unwrap_or_else(|_| root.to_path_buf());
    let mut map = LOCKS.get_or_init(|| Mutex::new(HashMap::new())).lock().unwrap_or_else(|e| e.into_inner());
    Arc::clone(map.entry(key).or_insert_with(|| Arc::new(Mutex::new(()))))
}

use super::{
    clamp_line, clamp_text, knowledge_dedupe_key, normalize_id, normalize_slug, now_unix_secs, BoardNode, InboxEntry,
    KnowledgeEntry, KnowledgeKind, KnowledgeProposal, KnowledgeStatus, NodeReport, NodeStatus, Project, ProjectEvent,
    ProjectSummary, GOAL_MAX_CHARS, KNOWLEDGE_BODY_MAX_CHARS, KNOWLEDGE_TITLE_MAX_CHARS, SUMMARY_MAX_CHARS,
    TITLE_MAX_CHARS,
};

/// Result of running Scribe consolidation on a batch of knowledge proposals.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ScribeOutcome {
    pub added_active: Vec<String>,
    pub added_proposed: Vec<String>,
    pub skipped_duplicates: usize,
    pub superseded: Vec<String>,
}

/// Parameters for creating or updating a node on a project's board.
#[derive(Debug, Clone, Default)]
pub struct NodeUpsert {
    pub id: Option<String>,
    pub parent_id: Option<String>,
    pub depends_on: Option<Vec<String>>,
    pub title: Option<String>,
    pub status: Option<NodeStatus>,
    pub progress: Option<u8>,
    pub summary: Option<String>,
    pub evidence: Option<String>,
    pub waiting_ask: Option<String>,
}

/// Handle to the local projects directory (`~/.nexo/projects/` by default).
#[derive(Debug, Clone)]
pub struct ProjectStore {
    root: PathBuf,
}

impl ProjectStore {
    pub fn open_default() -> Self {
        Self::open(crate::paths::data_dir().join("projects"))
    }

    pub fn open(root: impl Into<PathBuf>) -> Self {
        Self { root: root.into() }
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    fn ensure_root(&self) -> Result<(), String> {
        fs::create_dir_all(&self.root).map_err(|e| format!("could not create projects dir: {e}"))
    }

    pub(crate) fn project_path(&self, slug: &str) -> PathBuf {
        self.root.join(format!("{slug}.json"))
    }

    fn seq_path(&self) -> PathBuf {
        self.root.join("seq")
    }

    fn events_path(&self) -> PathBuf {
        self.root.join("events.jsonl")
    }

    fn lock_path(&self) -> PathBuf {
        self.root.join(".lock")
    }

    /// Cheap lock-free read of the monotonic global mutation sequence number (`0` if empty).
    pub fn latest_seq(&self) -> u64 {
        fs::read_to_string(self.seq_path()).ok().and_then(|s| s.trim().parse::<u64>().ok()).unwrap_or(0)
    }

    /// Read incremental events strictly after `after_seq` (capped at `limit`).
    pub fn events_after(&self, after_seq: u64, limit: usize) -> Vec<ProjectEvent> {
        let Ok(raw) = fs::read_to_string(self.events_path()) else {
            return Vec::new();
        };
        raw.lines()
            .filter_map(|line| serde_json::from_str::<ProjectEvent>(line).ok())
            .filter(|ev| ev.seq > after_seq)
            .take(limit)
            .collect()
    }

    pub(crate) fn with_lock<T>(&self, f: impl FnOnce() -> Result<T, String>) -> Result<T, String> {
        self.ensure_root()?;
        let in_proc = process_lock(&self.root);
        let _in_proc_guard = in_proc.lock().unwrap_or_else(|e| e.into_inner());
        let lock = self.lock_path();
        let deadline = Instant::now() + Duration::from_secs(3);
        loop {
            match OpenOptions::new().write(true).create_new(true).open(&lock) {
                Ok(mut file) => {
                    let _ = writeln!(file, "{}", std::process::id());
                    break;
                }
                Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {
                    // Break stale lock files older than 15 seconds (e.g. after a hard process kill).
                    if let Ok(meta) = fs::metadata(&lock) {
                        if let Ok(modified) = meta.modified() {
                            if modified.elapsed().is_ok_and(|d| d > Duration::from_secs(15)) {
                                let _ = fs::remove_file(&lock);
                                continue;
                            }
                        }
                    }
                    if Instant::now() >= deadline {
                        return Err("projects store is busy (lock timeout)".into());
                    }
                    std::thread::sleep(Duration::from_millis(8));
                }
                Err(e) => return Err(format!("could not lock projects store: {e}")),
            }
        }
        let res = f();
        let _ = fs::remove_file(&lock);
        res
    }

    fn write_atomic_inner(&self, path: &Path, bytes: &[u8], sync: bool) -> Result<(), String> {
        let tmp = path.with_extension(format!("tmp.{}.{}", std::process::id(), uuid::Uuid::new_v4().simple()));
        let mut f = fs::File::create(&tmp).map_err(|e| format!("write temp {}: {e}", tmp.display()))?;
        f.write_all(bytes).map_err(|e| format!("write {}: {e}", tmp.display()))?;
        if sync {
            let _ = f.sync_all();
        }
        drop(f);
        if let Err(e) = fs::rename(&tmp, path) {
            // Windows rename fails if destination already exists; fall back to replace.
            let _ = fs::remove_file(path);
            fs::rename(&tmp, path).map_err(|_| {
                let _ = fs::remove_file(&tmp);
                format!("rename to {}: {e}", path.display())
            })?;
        }
        Ok(())
    }

    fn write_atomic(&self, path: &Path, bytes: &[u8]) -> Result<(), String> {
        self.write_atomic_inner(path, bytes, true)
    }

    pub(crate) fn bump_seq_and_log(
        &self,
        project: &str,
        kind: &str,
        target_id: Option<String>,
        detail: Option<String>,
    ) -> Result<u64, String> {
        let next = self.latest_seq().saturating_add(1);
        // Advisory cache-busting counter: atomic rename avoids torn reads without a redundant second fsync.
        self.write_atomic_inner(&self.seq_path(), format!("{next}\n").as_bytes(), false)?;
        let ev = ProjectEvent {
            seq: next,
            ts: now_unix_secs(),
            project: project.to_string(),
            kind: kind.to_string(),
            target_id,
            detail,
        };
        if let Ok(line) = serde_json::to_string(&ev) {
            if let Ok(mut f) = OpenOptions::new().create(true).append(true).open(self.events_path()) {
                let _ = writeln!(f, "{line}");
            }
        }
        Ok(next)
    }

    pub(crate) fn load_unlocked(&self, slug: &str) -> Result<Project, String> {
        let path = self.project_path(slug);
        let raw = fs::read_to_string(&path).map_err(|e| format!("project {slug:?} not found ({e})"))?;
        serde_json::from_str(&raw).map_err(|e| format!("corrupt project {slug:?}: {e}"))
    }

    pub(crate) fn save_unlocked(&self, project: &Project) -> Result<(), String> {
        let bytes = serde_json::to_vec_pretty(project).map_err(|e| format!("serialize project: {e}"))?;
        self.write_atomic(&self.project_path(&project.slug), &bytes)
    }

    /// Load one project by slug.
    pub fn load(&self, slug: &str) -> Result<Project, String> {
        let slug = normalize_slug(slug)?;
        self.load_unlocked(&slug)
    }

    /// List all stored projects (sorted by `updated_at` desc, then slug asc).
    pub fn list_projects(&self, include_archived: bool) -> Vec<Project> {
        let Ok(entries) = fs::read_dir(&self.root) else {
            return Vec::new();
        };
        let mut projects = Vec::new();
        for entry in entries.flatten() {
            let path = entry.path();
            if path.extension().and_then(|e| e.to_str()) != Some("json") {
                continue;
            }
            let Ok(raw) = fs::read_to_string(&path) else {
                continue;
            };
            let Ok(p) = serde_json::from_str::<Project>(&raw) else {
                continue;
            };
            if include_archived || !p.archived {
                projects.push(p);
            }
        }
        projects.sort_by(|a, b| b.updated_at.cmp(&a.updated_at).then_with(|| a.slug.cmp(&b.slug)));
        projects
    }

    /// Compact summary list for `/project` picker and headers.
    pub fn list_summaries(&self, include_archived: bool) -> Vec<ProjectSummary> {
        self.list_projects(include_archived).iter().map(Project::summary).collect()
    }

    /// Create a brand-new detached project.
    pub fn create_project(&self, raw_slug: &str, title: &str, goal: &str) -> Result<Project, String> {
        let slug = normalize_slug(raw_slug)?;
        let title_clean = {
            let t = clamp_line(title, TITLE_MAX_CHARS);
            if t.is_empty() {
                slug.clone()
            } else {
                t
            }
        };
        let goal_clean = clamp_text(goal, GOAL_MAX_CHARS);
        self.with_lock(|| {
            if self.project_path(&slug).exists() {
                return Err(format!("project {slug:?} already exists"));
            }
            let now = now_unix_secs();
            let project = Project {
                slug: slug.clone(),
                title: title_clean,
                goal: goal_clean,
                archived: false,
                created_at: now,
                updated_at: now,
                rev: 1,
                nodes: Vec::new(),
                knowledge: Vec::new(),
                work: None,
            };
            self.save_unlocked(&project)?;
            self.bump_seq_and_log(&slug, "project_created", None, Some(project.title.clone()))?;
            Ok(project)
        })
    }

    /// Archive or unarchive a project.
    pub fn set_archived(&self, raw_slug: &str, archived: bool) -> Result<Project, String> {
        let slug = normalize_slug(raw_slug)?;
        self.with_lock(|| {
            let mut p = self.load_unlocked(&slug)?;
            p.archived = archived;
            p.updated_at = now_unix_secs();
            p.rev = p.rev.saturating_add(1);
            self.save_unlocked(&p)?;
            self.bump_seq_and_log(&slug, if archived { "project_archived" } else { "project_unarchived" }, None, None)?;
            Ok(p)
        })
    }

    /// Permanently delete a project file.
    pub fn delete_project(&self, raw_slug: &str) -> Result<(), String> {
        let slug = normalize_slug(raw_slug)?;
        self.with_lock(|| {
            let path = self.project_path(&slug);
            if !path.exists() {
                return Err(format!("project {slug:?} not found"));
            }
            fs::remove_file(&path).map_err(|e| format!("delete project {slug:?}: {e}"))?;
            self.bump_seq_and_log(&slug, "project_deleted", None, None)?;
            Ok(())
        })
    }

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

            let scribe = consolidate_in_project(&mut p, Some(node_id), author, &report.knowledge_proposals, now);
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

    /// Run Scribe knowledge consolidation outside of `node_report` (e.g. coordinator `project_knowledge` tool).
    pub fn consolidate_proposals(
        &self,
        raw_slug: &str,
        source_node: Option<&str>,
        author: &str,
        proposals: &[KnowledgeProposal],
    ) -> Result<ScribeOutcome, String> {
        let slug = normalize_slug(raw_slug)?;
        self.with_lock(|| {
            let mut p = self.load_unlocked(&slug)?;
            let now = now_unix_secs();
            let outcome = consolidate_in_project(&mut p, source_node, author, proposals, now);
            if !outcome.added_active.is_empty() || !outcome.added_proposed.is_empty() {
                p.updated_at = now;
                p.rev = p.rev.saturating_add(1);
                self.save_unlocked(&p)?;
                self.bump_seq_and_log(&slug, "knowledge_consolidated", source_node.map(str::to_string), None)?;
            }
            Ok(outcome)
        })
    }

    /// Human-authored knowledge entry (immediately `Active`; atomically supersedes target if named).
    pub fn add_human_knowledge(
        &self,
        raw_slug: &str,
        kind: KnowledgeKind,
        title: &str,
        body: &str,
        tags: Vec<String>,
        supersedes: Option<String>,
    ) -> Result<KnowledgeEntry, String> {
        let slug = normalize_slug(raw_slug)?;
        let title = clamp_line(title, KNOWLEDGE_TITLE_MAX_CHARS);
        let body = clamp_text(body, KNOWLEDGE_BODY_MAX_CHARS);
        if title.is_empty() || body.is_empty() {
            return Err("knowledge entry requires non-empty title and body".into());
        }
        self.with_lock(|| {
            let mut p = self.load_unlocked(&slug)?;
            let now = now_unix_secs();
            if let Some(ref target) = supersedes {
                if let Some(old) = p.knowledge.iter_mut().find(|k| &k.id == target) {
                    old.status = KnowledgeStatus::Superseded;
                    old.updated_at = now;
                }
            }
            let id = next_id("k", p.knowledge.iter().map(|k| k.id.as_str()));
            let dedupe_key = knowledge_dedupe_key(kind, &title, &body);
            let entry = KnowledgeEntry {
                id: id.clone(),
                kind,
                title,
                body,
                tags: clean_tags(tags),
                status: KnowledgeStatus::Active,
                supersedes,
                source_node: None,
                author: "human".into(),
                dedupe_key,
                created_at: now,
                updated_at: now,
            };
            p.knowledge.push(entry.clone());
            p.updated_at = now;
            p.rev = p.rev.saturating_add(1);
            self.save_unlocked(&p)?;
            self.bump_seq_and_log(&slug, "knowledge_added", Some(id), Some(kind.as_str().into()))?;
            Ok(entry)
        })
    }

    /// Approve a `Proposed` knowledge entry (`Proposed -> Active`) and atomically mark any `supersedes` target `Superseded`.
    pub fn approve_knowledge(&self, raw_slug: &str, entry_id: &str) -> Result<KnowledgeEntry, String> {
        let slug = normalize_slug(raw_slug)?;
        self.with_lock(|| {
            let mut p = self.load_unlocked(&slug)?;
            let now = now_unix_secs();
            let target_sup = p
                .knowledge
                .iter()
                .find(|k| k.id == entry_id)
                .ok_or_else(|| format!("knowledge entry {entry_id:?} not found in {slug:?}"))?
                .supersedes
                .clone();
            if let Some(ref old_id) = target_sup {
                if let Some(old) = p.knowledge.iter_mut().find(|k| &k.id == old_id) {
                    old.status = KnowledgeStatus::Superseded;
                    old.updated_at = now;
                }
            }
            let entry = p.knowledge.iter_mut().find(|k| k.id == entry_id).expect("checked");
            entry.status = KnowledgeStatus::Active;
            entry.updated_at = now;
            let out = entry.clone();
            p.updated_at = now;
            p.rev = p.rev.saturating_add(1);
            self.save_unlocked(&p)?;
            self.bump_seq_and_log(&slug, "knowledge_approved", Some(entry_id.to_string()), None)?;
            Ok(out)
        })
    }

    /// Mark a knowledge entry `Superseded` (rejects a proposal or deprecates an active card).
    pub fn deprecate_knowledge(&self, raw_slug: &str, entry_id: &str) -> Result<KnowledgeEntry, String> {
        let slug = normalize_slug(raw_slug)?;
        self.with_lock(|| {
            let mut p = self.load_unlocked(&slug)?;
            let now = now_unix_secs();
            let entry = p
                .knowledge
                .iter_mut()
                .find(|k| k.id == entry_id)
                .ok_or_else(|| format!("knowledge entry {entry_id:?} not found in {slug:?}"))?;
            entry.status = KnowledgeStatus::Superseded;
            entry.updated_at = now;
            let out = entry.clone();
            p.updated_at = now;
            p.rev = p.rev.saturating_add(1);
            self.save_unlocked(&p)?;
            self.bump_seq_and_log(&slug, "knowledge_superseded", Some(entry_id.to_string()), None)?;
            Ok(out)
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

    /// Cross-project Inbox: all `Waiting` & `Blocked` nodes plus all `Proposed` knowledge entries
    /// across all active (non-archived) projects, newest first with `Waiting` prioritized first.
    pub fn inbox_items(&self) -> Vec<InboxEntry> {
        let mut out = Vec::new();
        for p in self.list_projects(false) {
            for n in &p.nodes {
                if n.status.needs_attention() {
                    out.push(InboxEntry::Node {
                        project_slug: p.slug.clone(),
                        project_title: p.title.clone(),
                        node: Box::new(n.clone()),
                    });
                }
            }
            for k in &p.knowledge {
                if k.status == KnowledgeStatus::Proposed {
                    out.push(InboxEntry::Knowledge {
                        project_slug: p.slug.clone(),
                        project_title: p.title.clone(),
                        entry: Box::new(k.clone()),
                    });
                }
            }
        }
        out.sort_by(|a, b| {
            let rank = |it: &InboxEntry| match it {
                InboxEntry::Node { node, .. } if node.status == NodeStatus::Waiting => 0u8,
                InboxEntry::Knowledge { .. } => 1u8,
                InboxEntry::Node { .. } => 2u8,
            };
            rank(a).cmp(&rank(b)).then_with(|| b.updated_at().cmp(&a.updated_at()))
        });
        out
    }
}

/// Layer C Scribe consolidation inside an already-locked `Project`.
///
/// - Deduplicates against existing `Active`/`Proposed` cards via SHA-256 `dedupe_key`.
/// - Detects same-kind/same-title active cards to populate `supersedes` automatically when omitted.
/// - Enforces trust tiers: agent-authored `Rule` and `Decision` cards (and any `Ref` that
///   supersedes an existing card) land as `Proposed` for 1-key human approval in Inbox; low-risk
///   new `Ref` cards land directly as `Active`.
fn consolidate_in_project(
    p: &mut Project,
    source_node: Option<&str>,
    author: &str,
    proposals: &[KnowledgeProposal],
    now: u64,
) -> ScribeOutcome {
    let mut outcome = ScribeOutcome::default();
    let is_human = author == "human";
    for prop in proposals {
        let title = clamp_line(&prop.title, KNOWLEDGE_TITLE_MAX_CHARS);
        let body = clamp_text(&prop.body, KNOWLEDGE_BODY_MAX_CHARS);
        if title.is_empty() || body.is_empty() {
            continue;
        }
        let dedupe_key = knowledge_dedupe_key(prop.kind, &title, &body);
        if p.knowledge.iter().any(|k| k.status != KnowledgeStatus::Superseded && k.dedupe_key == dedupe_key) {
            outcome.skipped_duplicates += 1;
            continue;
        }
        // Auto-detect an active card of the same kind + normalized title to mark as superseded.
        let norm_title = title.to_ascii_lowercase();
        let supersedes = prop.supersedes.clone().or_else(|| {
            p.knowledge
                .iter()
                .rev()
                .find(|k| {
                    k.status == KnowledgeStatus::Active
                        && k.kind == prop.kind
                        && k.title.to_ascii_lowercase() == norm_title
                })
                .map(|k| k.id.clone())
        });
        let auto_active = is_human || (prop.kind == KnowledgeKind::Ref && supersedes.is_none());
        let status = if auto_active { KnowledgeStatus::Active } else { KnowledgeStatus::Proposed };
        if auto_active {
            if let Some(ref old_id) = supersedes {
                if let Some(old) = p.knowledge.iter_mut().find(|k| &k.id == old_id) {
                    old.status = KnowledgeStatus::Superseded;
                    old.updated_at = now;
                    outcome.superseded.push(old_id.clone());
                }
            }
        }
        let id = next_id("k", p.knowledge.iter().map(|k| k.id.as_str()));
        p.knowledge.push(KnowledgeEntry {
            id: id.clone(),
            kind: prop.kind,
            title,
            body,
            tags: clean_tags(prop.tags.clone()),
            status,
            supersedes,
            source_node: source_node.map(str::to_string),
            author: author.to_string(),
            dedupe_key,
            created_at: now,
            updated_at: now,
        });
        if auto_active {
            outcome.added_active.push(id);
        } else {
            outcome.added_proposed.push(id);
        }
    }
    outcome
}

fn next_id<'a>(prefix: &str, existing: impl Iterator<Item = &'a str>) -> String {
    let max_n = existing.filter_map(|id| id.strip_prefix(prefix)?.parse::<u64>().ok()).max().unwrap_or(0);
    format!("{prefix}{}", max_n + 1)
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

fn clean_tags(tags: Vec<String>) -> Vec<String> {
    let mut out = Vec::new();
    for t in tags {
        let s = clamp_line(&t, 48).to_ascii_lowercase();
        if !s.is_empty() && !out.contains(&s) && out.len() < 16 {
            out.push(s);
        }
    }
    out
}
