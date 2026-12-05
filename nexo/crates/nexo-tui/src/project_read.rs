//! Versioned hand-off for store reads; no filesystem work runs on the interface thread.
use std::sync::{Arc, Mutex};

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
}
