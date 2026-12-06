//! Writes the session file off the caller's thread. A host whose thread draws the screen hands each rewrite
//! here and returns at once; one thread writes them in order. A rewrite of a file that still waits replaces the
//! waiting one (the latest heartbeat wins), so the queue never holds more than one write and one removal per file.

use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard};
use std::time::{Duration, Instant};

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
    /// The thread ended by a panic: changes are done on the caller's thread from then on, so the file stays
    /// right (a dropped heartbeat would leave a stale one, and a dropped removal a session that seems live).
    dead: bool,
}

#[derive(Default)]
struct Shared {
    q: Mutex<Queue>,
    cv: Condvar,
    /// Writes and removals done so far.
    done: AtomicUsize,
    /// A pause before each change (ms), for tests that need a slow disk.
    delay_ms: AtomicU64,
    /// Tests only: the next change panics, as a bug in the writing code would.
    #[cfg(test)]
    panic_next: std::sync::atomic::AtomicBool,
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
        if q.dead {
            drop(q);
            return op.run();
        }
        q.ops.retain(|o| !(matches!(o, Op::Write(..)) && o.path() == op.path()));
        q.ops.push(op);
        drop(q);
        self.shared.cv.notify_all();
    }

    /// Waits until every queued change is on disk.
    pub(super) fn flush(&self) {
        self.wait(None);
    }

    /// Waits at most `bound` for every queued change to be on disk; false when some still waits (a stuck disk).
    pub(super) fn flush_within(&self, bound: Duration) -> bool {
        self.wait(Some(Instant::now() + bound))
    }

    fn wait(&self, deadline: Option<Instant>) -> bool {
        let mut q = self.shared.lock();
        loop {
            if q.dead {
                // what the thread left behind is done here
                let left = std::mem::take(&mut q.ops);
                drop(q);
                left.into_iter().for_each(Op::run);
                return true;
            }
            if q.ops.is_empty() && !q.busy {
                return true;
            }
            q = match deadline {
                None => self.shared.cv.wait(q).unwrap_or_else(|e| e.into_inner()),
                Some(d) => {
                    let Some(left) = d.checked_duration_since(Instant::now()).filter(|l| !l.is_zero()) else {
                        return false;
                    };
                    self.shared.cv.wait_timeout(q, left).unwrap_or_else(|e| e.into_inner()).0
                }
            };
        }
    }

    pub(super) fn done(&self) -> usize {
        self.shared.done.load(Ordering::SeqCst)
    }

    pub(super) fn set_delay(&self, d: Duration) {
        self.shared.delay_ms.store(d.as_millis() as u64, Ordering::SeqCst);
    }

    #[cfg(test)]
    pub(super) fn panic_next(&self) {
        self.shared.panic_next.store(true, Ordering::SeqCst);
    }
}

impl Drop for Writer {
    fn drop(&mut self) {
        self.shared.lock().closed = true;
        self.shared.cv.notify_all();
    }
}

/// Marks the writer dead and wakes the waiters when the thread unwinds, so no flush waits on it for ever.
struct Mourner<'a>(&'a Shared);

impl Drop for Mourner<'_> {
    fn drop(&mut self) {
        if std::thread::panicking() {
            let mut q = self.0.lock();
            q.busy = false;
            q.dead = true;
            drop(q);
            self.0.cv.notify_all();
        }
    }
}

fn run(s: &Shared) {
    let _mourner = Mourner(s);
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
            #[cfg(test)]
            if s.panic_next.swap(false, Ordering::SeqCst) {
                panic!("test: the session-file write panics");
            }
            op.run();
            s.done.fetch_add(1, Ordering::SeqCst);
        }
        s.lock().busy = false;
        s.cv.notify_all();
    }
}
