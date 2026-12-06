//! Versioned hand-off for store reads; no filesystem work runs on the interface thread.
//! Also what every open project view (the board, the `/project` picker) shares to follow the store:
//! the fingerprint of the store ([`stamp`]) and when to look again ([`Cadence`]).
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use nexo_core::projects::ProjectStore;

type Inbox<T> = Arc<Mutex<Vec<(u64, Option<T>)>>>;

#[derive(Debug, Clone)]
pub(crate) struct ProjectRead<T> {
    inbox: Inbox<T>,
    generation: u64,
    pub pending: bool,
    pub loaded: bool,
}

impl<T: Send + 'static> Default for ProjectRead<T> {
    fn default() -> Self {
        Self { inbox: Arc::default(), generation: 0, pending: false, loaded: false }
    }
}

impl<T: Send + 'static> ProjectRead<T> {
    pub fn request(&mut self, read: impl FnOnce() -> Option<T> + Send + 'static) {
        self.generation = self.generation.wrapping_add(1);
        let generation = self.generation;
        self.pending = true;
        let inbox = self.inbox.clone();
        let read = move || {
            let result = read();
            inbox.lock().unwrap_or_else(|e| e.into_inner()).push((generation, result));
        };
        if let Ok(runtime) = tokio::runtime::Handle::try_current() {
            runtime.spawn_blocking(read);
        } else {
            std::thread::spawn(read);
        }
    }

    pub fn poll(&mut self) -> Option<T> {
        let done = std::mem::take(&mut *self.inbox.lock().unwrap_or_else(|e| e.into_inner()));
        let mut result = None;
        for (generation, value) in done {
            if generation == self.generation {
                self.pending = false;
                self.loaded = true;
                result = value;
            }
        }
        result
    }
}

/// What the store looks like from outside: its sequence and each project file's name, size and change time.
/// One directory listing and no file read, so an idle check costs a few stats; it also sees a project file
/// written by hand or by another program, which leaves the sequence alone.
pub(crate) fn stamp(store: &ProjectStore) -> u64 {
    use std::hash::{Hash, Hasher};
    let mut h = std::collections::hash_map::DefaultHasher::new();
    store.latest_seq().hash(&mut h);
    if let Ok(entries) = std::fs::read_dir(store.root()) {
        let mut files: Vec<_> = entries
            .flatten()
            .filter(|e| e.path().extension().is_some_and(|x| x == "json"))
            .map(|e| {
                let meta = e.metadata().ok();
                (e.file_name(), meta.as_ref().map_or(0, |m| m.len()), meta.and_then(|m| m.modified().ok()))
            })
            .collect();
        files.sort();
        files.hash(&mut h);
    }
    h.finish()
}

/// When an open view checks the store again: four times a second, once a second after ten quiet seconds.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Cadence {
    last_check: Option<Instant>,
    last_change: Instant,
}

impl Default for Cadence {
    fn default() -> Self {
        Self { last_check: None, last_change: Instant::now() }
    }
}

impl Cadence {
    const BUSY: Duration = Duration::from_millis(250);
    const QUIET: Duration = Duration::from_secs(1);
    const QUIET_AFTER: Duration = Duration::from_secs(10);

    /// Whether a check is due at `now`.
    pub fn due(&self, now: Instant) -> bool {
        let quiet = now.saturating_duration_since(self.last_change) > Self::QUIET_AFTER;
        let gap = if quiet { Self::QUIET } else { Self::BUSY };
        self.last_check.is_none_or(|t| now.saturating_duration_since(t) >= gap)
    }

    /// A check started at `now`.
    pub fn checked(&mut self, now: Instant) {
        self.last_check = Some(now);
    }

    /// The shown data changed at `now`: checks run at the busy pace again.
    pub fn changed(&mut self, now: Instant) {
        self.last_change = now;
    }

    /// Makes the next check due at once.
    #[cfg(test)]
    pub fn force(&mut self) {
        self.last_check = None;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn applies_only_the_latest_request_even_when_old_results_arrive_last() {
        let mut read = ProjectRead::<u64>::default();
        let (tx, rx) = std::sync::mpsc::channel();
        read.request(move || {
            rx.recv().unwrap();
            Some(1)
        });
        read.request(|| Some(2));
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        let applied = loop {
            if let Some(value) = read.poll() {
                break value;
            }
            assert!(std::time::Instant::now() < deadline);
            std::thread::sleep(std::time::Duration::from_millis(1));
        };
        assert_eq!(applied, 2);
        assert!(read.loaded && !read.pending);
        tx.send(()).unwrap();
        while read.inbox.lock().unwrap().is_empty() {
            assert!(std::time::Instant::now() < deadline);
            std::thread::sleep(std::time::Duration::from_millis(1));
        }
        assert_eq!(read.poll(), None);
        assert!(read.loaded && !read.pending);
    }

    #[test]
    fn checks_four_times_a_second_then_once_a_second_when_quiet() {
        let start = Instant::now();
        let mut c = Cadence { last_check: None, last_change: start };
        assert!(c.due(start));
        c.checked(start);
        assert!(!c.due(start + Duration::from_millis(100)));
        assert!(c.due(start + Duration::from_millis(250)));
        let late = start + Duration::from_secs(11);
        c.checked(late);
        assert!(!c.due(late + Duration::from_millis(500)), "quiet: once a second");
        c.changed(late);
        assert!(c.due(late + Duration::from_millis(250)), "a change brings the fast pace back");
    }
}
