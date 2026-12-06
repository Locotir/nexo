//! Creating, archiving, deleting and listing projects across the store.

use super::*;

impl ProjectStore {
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
