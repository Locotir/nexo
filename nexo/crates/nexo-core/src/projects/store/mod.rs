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

mod knowledge;
mod lifecycle;
mod nodes;

use knowledge::consolidate_in_project;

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
}

fn next_id<'a>(prefix: &str, existing: impl Iterator<Item = &'a str>) -> String {
    let max_n = existing.filter_map(|id| id.strip_prefix(prefix)?.parse::<u64>().ok()).max().unwrap_or(0);
    format!("{prefix}{}", max_n + 1)
}
