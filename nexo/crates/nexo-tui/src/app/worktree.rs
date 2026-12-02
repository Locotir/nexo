//! `/worktree`: opens the window and runs its git jobs on a thread, so the screen never waits on git.

use super::*;
use crate::views::worktree::{Job, WorktreeView};
use nexo_core::worktree::TreeInfo;

/// What a git job brought back.
pub enum Done {
    Rows(Result<Vec<TreeInfo>, String>),
    Diff(Result<String, String>),
    /// A change was made; the list is read again after it.
    Changed(Result<String, String>, Result<Vec<TreeInfo>, String>),
}

impl App {
    pub(crate) fn open_worktrees(&mut self) {
        self.modal = Some(Modal::Worktree(Box::new(WorktreeView::open())));
        self.dirty = true;
    }

    /// Starts the job the window asked for, when none runs; shows the answer of the one that ended.
    pub fn poll_worktree(&mut self) {
        use std::sync::mpsc::TryRecvError;
        if let Some(rx) = &self.worktree_job {
            let done = match rx.try_recv() {
                Ok(d) => d,
                Err(TryRecvError::Empty) => return,
                Err(TryRecvError::Disconnected) => {
                    self.worktree_job = None;
                    return self.notice(Level::Warn, "/worktree: git gave no answer");
                }
            };
            self.worktree_job = None;
            self.dirty = true;
            let mut say = None;
            if let Some(Modal::Worktree(v)) = &mut self.modal {
                match done {
                    Done::Rows(Ok(rows)) => v.set_rows(rows),
                    Done::Diff(Ok(text)) => v.set_diff(text),
                    Done::Changed(res, rows) => {
                        if let Ok(rows) = rows {
                            v.set_rows(rows);
                        }
                        match res {
                            Ok(text) => v.set_note(text),
                            Err(e) => v.set_note(e),
                        }
                    }
                    Done::Rows(Err(e)) | Done::Diff(Err(e)) => {
                        v.set_note(e.clone());
                        say = Some(e);
                    }
                }
            }
            if let Some(e) = say {
                self.notice(Level::Warn, format!("/worktree: {e}"));
            }
            return;
        }
        let job = match &mut self.modal {
            Some(Modal::Worktree(v)) => v.take_job(),
            _ => None,
        };
        let Some(job) = job else { return };
        let cwd = self.cwd.clone();
        let (tx, rx) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            use nexo_core::worktree as wt;
            let done = match job {
                Job::List => Done::Rows(wt::trees(&cwd)),
                Job::Diff(path) => Done::Diff(wt::diff_summary(&path)),
                Job::Merge(branch) => Done::Changed(wt::merge_into_current(&cwd, &branch), wt::trees(&cwd)),
                Job::Remove(path) => Done::Changed(
                    wt::remove_clean(&cwd, &path).map(|_| format!("removed {}", path.display())),
                    wt::trees(&cwd),
                ),
                Job::Prune => Done::Changed(wt::prune_stale(&cwd), wt::trees(&cwd)),
            };
            let _ = tx.send(done);
        });
        self.worktree_job = Some(rx);
    }
}
