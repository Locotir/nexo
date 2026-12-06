//! Writes the session file off the caller's thread. A host whose thread draws the screen hands each rewrite
//! here and returns at once; one thread writes them in order. A rewrite of a file that still waits replaces the
//! waiting one (the latest heartbeat wins), so the queue never holds more than one write and one removal per file.

use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard};
use std::time::Duration;

use super::fsx::write_atomic;

/// One change to a file, as it reaches the disk.
#[derive(Debug)]
pub(super) enum Op {
    Write(PathBuf, Vec<u8>),
    Remove(PathBuf),
}

impl Op {
    fn path(&self) -> &PathBuf {
        match self {
            Op::Write(p, _) | Op::Remove(p) => p,
        }
    }

    /// Does the change now, on this thread.
    pub(super) fn run(self) {
        match self {
            Op::Write(p, b) => {
                let _ = write_atomic(&p, &b);
            }
            Op::Remove(p) => {
                let _ = std::fs::remove_file(p);
            }
        }
    }
}

#[derive(Default)]
struct Queue {
    ops: Vec<Op>,
    /// The thread has taken ops and not finished them.
    busy: bool,
    closed: bool,
}

#[derive(Default)]
struct Shared {
    q: Mutex<Queue>,
    cv: Condvar,
    /// Writes and removals done so far.
    done: AtomicUsize,
    /// A pause before each change (ms), for tests that need a slow disk.
    delay_ms: AtomicU64,
}

impl Shared {
    fn lock(&self) -> MutexGuard<'_, Queue> {
        self.q.lock().unwrap_or_else(|e| e.into_inner())
    }
}

/// The writing thread and its queue; dropping it lets the thread finish what waits and end.
pub(super) struct Writer {
    shared: Arc<Shared>,
}

impl Writer {
    pub(super) fn start() -> std::io::Result<Writer> {
        let shared = Arc::new(Shared::default());
        let s = shared.clone();
        std::thread::Builder::new().name("nexo-mail-writer".into()).spawn(move || run(&s))?;
        Ok(Writer { shared })
    }

    /// Queues `op`. A waiting write of the same file is dropped: this one (or a removal) supersedes it.
    pub(super) fn put(&self, op: Op) {
        let mut q = self.shared.lock();
        q.ops.retain(|o| !(matches!(o, Op::Write(..)) && o.path() == op.path()));
        q.ops.push(op);
        drop(q);
        self.shared.cv.notify_all();
    }

    /// Waits until every queued change is on disk.
    pub(super) fn flush(&self) {
        let mut q = self.shared.lock();
        while !q.ops.is_empty() || q.busy {
            q = self.shared.cv.wait(q).unwrap_or_else(|e| e.into_inner());
        }
    }

    pub(super) fn done(&self) -> usize {
        self.shared.done.load(Ordering::SeqCst)
    }

    pub(super) fn set_delay(&self, d: Duration) {
        self.shared.delay_ms.store(d.as_millis() as u64, Ordering::SeqCst);
    }
}

impl Drop for Writer {
    fn drop(&mut self) {
        self.shared.lock().closed = true;
        self.shared.cv.notify_all();
    }
}

fn run(s: &Shared) {
    loop {
        let ops = {
            let mut q = s.lock();
            while q.ops.is_empty() && !q.closed {
                q = s.cv.wait(q).unwrap_or_else(|e| e.into_inner());
            }
            if q.ops.is_empty() {
                return;
            }
            q.busy = true;
            std::mem::take(&mut q.ops)
        };
        for op in ops {
            let delay = s.delay_ms.load(Ordering::SeqCst);
            if delay > 0 {
                std::thread::sleep(Duration::from_millis(delay));
            }
            op.run();
            s.done.fetch_add(1, Ordering::SeqCst);
        }
        s.lock().busy = false;
        s.cv.notify_all();
    }
}
