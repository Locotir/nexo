//! The `/project` picker follows the store while it is open, the way the board does: a background check of
//! the store's fingerprint (see [`crate::project_read::stamp`]) on the board's cadence, a list read only when
//! it moved, and rows swapped in place with the filter kept and the cursor on the same project.

use nexo_core::projects::{ProjectStore, ProjectSummary};

use super::{PickItem, Picker};
use crate::project_read::{stamp, Cadence, ProjectRead};

/// The rows of the `/project` picker: title and slug, and how far each board is.
pub(crate) fn project_items(summaries: &[ProjectSummary]) -> Vec<PickItem> {
    summaries
        .iter()
        .map(|s| {
            let mut hint = format!("{}/{} done", s.done_nodes, s.total_nodes);
            for (n, what) in [
                (s.working_nodes, "working"),
                (s.waiting_nodes, "WAITING"),
                (s.blocked_nodes, "blocked"),
                (s.proposed_knowledge, "proposed"),
            ] {
                if n > 0 {
                    hint.push_str(&format!(" · {n} {what}"));
                }
            }
            PickItem { label: format!("{} ({})", s.title, s.slug), value: s.slug.clone(), hint }
        })
        .collect()
}

/// The store a picker follows, and the check in flight.
#[derive(Debug, Clone)]
pub(super) struct ProjectFeed {
    store: ProjectStore,
    /// Fingerprint of the store the rows came from; `None` until the first check lands.
    stamp: Option<u64>,
    read: ProjectRead<(u64, Option<Vec<PickItem>>)>,
    pub(super) cadence: Cadence,
}

impl Picker {
    /// Keeps the rows in step with `store` while the picker is open.
    pub fn following(mut self, store: ProjectStore) -> Picker {
        self.feed =
            Some(Box::new(ProjectFeed { store, stamp: None, read: Default::default(), cadence: Default::default() }));
        self
    }

    /// Whether a check is in flight (`None`: this picker follows no store).
    pub(crate) fn feed_pending(&self) -> Option<bool> {
        self.feed.as_ref().map(|f| f.read.pending)
    }

    /// Takes a finished check and starts the next one when due. Runs on the interface thread: no file is
    /// touched here. True when the rows changed, so the screen needs drawing.
    pub(crate) fn poll_feed(&mut self) -> bool {
        let Some(feed) = self.feed.as_mut() else { return false };
        let mut changed = false;
        let now = std::time::Instant::now();
        if let Some((stamp, items)) = feed.read.poll() {
            feed.stamp = Some(stamp);
            if let Some(items) = items.filter(|items| *items != self.items) {
                feed.cadence.changed(now);
                self.take_rows(items);
                changed = true;
            }
        }
        let Some(feed) = self.feed.as_mut() else { return changed };
        if !feed.read.pending && feed.cadence.due(now) {
            feed.cadence.checked(now);
            let (store, previous) = (feed.store.clone(), feed.stamp);
            feed.read.request(move || {
                let now = stamp(&store);
                Some((now, (Some(now) != previous).then(|| project_items(&store.list_summaries(false)))))
            });
        }
        changed
    }

    /// Swaps in rows read from the store: the filter stays, the cursor stays on its project, or on the row
    /// nearest to where it was when that project went; each added, removed or changed row counts in the hint.
    fn take_rows(&mut self, items: Vec<PickItem>) {
        let gone = self.items.iter().filter(|o| !items.iter().any(|n| n.value == o.value)).count();
        let moved = items.iter().filter(|n| !self.items.contains(n)).count();
        self.fresh += gone + moved;
        let at = self.selected;
        let kept = self.current().is_some_and(|it| items.iter().any(|n| n.value == it.value));
        self.replace_items(items);
        if !kept {
            self.selected = at.min(self.ranked.len().saturating_sub(1));
        }
    }
}

#[cfg(test)]
mod tests;
