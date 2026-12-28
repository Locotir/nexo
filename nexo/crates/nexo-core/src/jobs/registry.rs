//! The registry of jobs, a job's handle and what one read of its output gives.

use std::collections::{BTreeMap, VecDeque};
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use tokio::sync::{broadcast, Notify};
use tokio_util::sync::CancellationToken;

use super::*;

struct Out {
    lines: VecDeque<String>,
    chars: usize,
    /// Lines dropped from the front to keep within `KEEP_CHARS`.
    dropped: usize,
    /// The absolute line the model has read up to.
    read: usize,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Completion {
    Available,
    Monitor(u64),
    Delivered,
}

static NEXT_MONITOR_CLAIM: AtomicU64 = AtomicU64::new(1);

/// Exclusive ownership of one job's terminal notification.
#[derive(Debug, PartialEq, Eq)]
pub struct MonitorClaim {
    id: u32,
    token: u64,
}

struct State {
    visible: JobStatus,
    // An agent still owns its files until the runner unwinds.
    requested: Option<JobStatus>,
}

struct Entry {
    id: u32,
    kind: JobKind,
    label: String,
    /// Left running by a foreground command (`Jobs::start_held`) or found to be a server (`Jobs::hold`): no review
    /// judges it by its silence, and nothing waits for its end.
    held: AtomicBool,
    /// The process group of a shell job, once it runs (0: none).
    group: AtomicU32,
    started: Instant,
    ended: Mutex<Option<Instant>>,
    out: Mutex<Out>,
    status: Mutex<State>,
    /// Ownership of the terminal notification, shared by ordinary and monitor delivery.
    completion: Mutex<Completion>,
    /// Changes on every monitor registration, invalidating in-flight reviews.
    monitor_generation: AtomicU64,
    monitor_active: AtomicBool,
    stale_stop: AtomicBool,
    /// What a sub-agent reported when it ended (the end note carries it).
    report: Mutex<Option<String>>,
    cancel: CancellationToken,
    done: Notify,
    /// Masks its lines, with the hidden values its command was started with.
    masks: Mutex<crate::secrets::Lines>,
}

impl Entry {
    fn request_stop(&self, outcome: JobStatus) -> bool {
        let mut state = self.status.lock().unwrap_or_else(|e| e.into_inner());
        if !state.visible.running() || state.requested.is_some() {
            return false;
        }
        if self.kind == JobKind::Agent {
            state.requested = Some(outcome);
        } else {
            state.visible = outcome;
        }
        true
    }

    pub(super) fn info(&self) -> JobInfo {
        let end = self.ended.lock().unwrap_or_else(|e| e.into_inner()).unwrap_or_else(Instant::now);
        let out = self.out.lock().unwrap_or_else(|e| e.into_inner());
        JobInfo {
            id: self.id,
            kind: self.kind,
            label: self.label.clone(),
            status: self.status.lock().unwrap_or_else(|e| e.into_inner()).visible.clone(),
            elapsed_ms: end.duration_since(self.started).as_millis() as u64,
            lines: out.dropped + out.lines.len(),
            held: self.held.load(Ordering::Relaxed),
        }
    }
}

struct Inner {
    next: AtomicU32,
    jobs: Mutex<BTreeMap<u32, Arc<Entry>>>,
    root: CancellationToken,
    changes: broadcast::Sender<JobChange>,
    lines: broadcast::Sender<(u32, usize, String)>,
    subs: crate::subs::Subs,
}

impl Drop for Inner {
    fn drop(&mut self) {
        self.root.cancel();
    }
}

/// The jobs of a session. Cloning shares them.
#[derive(Clone)]
pub struct Jobs(Arc<Inner>);

/// The jobs of a session, for a job's own runner: it does not keep them. The last [`Jobs`] to go ends every job, and a
/// runner that held one would never be told.
#[derive(Clone)]
pub struct WeakJobs(std::sync::Weak<Inner>);

impl WeakJobs {
    /// None once the session is over.
    pub fn upgrade(&self) -> Option<Jobs> {
        self.0.upgrade().map(Jobs)
    }
}

impl Default for Jobs {
    fn default() -> Jobs {
        Jobs::new()
    }
}

impl std::fmt::Debug for Jobs {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_list().entries(self.list()).finish()
    }
}

/// The side a job's runner writes to.
pub struct JobHandle {
    entry: Arc<Entry>,
    changes: broadcast::Sender<JobChange>,
    lines: broadcast::Sender<(u32, usize, String)>,
}

impl JobHandle {
    pub fn id(&self) -> u32 {
        self.entry.id
    }

    /// Cancelled when the job is killed or the session ends.
    pub fn cancel(&self) -> CancellationToken {
        self.entry.cancel.clone()
    }

    /// The process group the job's command runs in; 0 once its shell is over.
    pub fn set_group(&self, pgid: u32) {
        self.entry.group.store(pgid, Ordering::Relaxed);
    }

    pub fn line(&self, line: &str) {
        // before the cut, and once: every read of the job takes these lines
        let line = &*self.entry.masks.lock().unwrap_or_else(|e| e.into_inner()).hide(line);
        let n = line.chars().count();
        let line = if n > LINE_CHARS {
            let head: String = line.chars().take(LINE_CHARS).collect();
            format!("{head} … [{} characters of this line cut]", n - LINE_CHARS)
        } else {
            line.to_string()
        };
        let mut o = self.entry.out.lock().unwrap_or_else(|e| e.into_inner());
        o.chars += line.chars().count() + 1;
        let sequence = o.dropped + o.lines.len();
        if self.lines.receiver_count() > 0 {
            o.lines.push_back(line.clone());
            // The sequence and snapshot are protected by the same lock.
            let _ = self.lines.send((self.entry.id, sequence, line));
        } else {
            o.lines.push_back(line);
        }
        while o.chars > KEEP_CHARS && o.lines.len() > 1 {
            let Some(l) = o.lines.pop_front() else { break };
            o.chars -= l.chars().count() + 1;
            o.dropped += 1;
        }
    }

    /// Several lines at once (a report).
    pub fn text(&self, text: &str) {
        for l in text.lines() {
            self.line(l);
        }
    }

    /// What a sub-agent reported: the ended note carries it, so the model needs no `jobs output` call.
    pub fn set_report(&self, text: &str) {
        *self.entry.report.lock().unwrap_or_else(|e| e.into_inner()) = Some(text.to_string());
    }

    /// The job ended by itself. A job killed or stopped stays so.
    pub fn finish(self, ok: bool, how: impl Into<String>) {
        self.end(JobStatus::Done { ok, how: how.into() });
    }

    fn end(&self, outcome: JobStatus) {
        {
            let mut state = self.entry.status.lock().unwrap_or_else(|e| e.into_inner());
            if state.visible.running() {
                state.visible = state.requested.take().unwrap_or(outcome);
            }
        }
        let mut e = self.entry.ended.lock().unwrap_or_else(|e| e.into_inner());
        if e.is_none() {
            *e = Some(Instant::now());
            drop(e);
            self.entry.done.notify_waiters();
            let _ = self.changes.send(JobChange(self.entry.info()));
        }
    }
}

impl Drop for JobHandle {
    /// A runner that stops without saying how (a panic, a dropped task) ends the job as killed.
    fn drop(&mut self) {
        self.end(JobStatus::Killed);
    }
}

/// What a read of a job gives.
#[derive(Debug, Clone, PartialEq)]
pub struct JobRead {
    pub info: JobInfo,
    /// The output not read before: whole lines up to `READ_CHARS`, and when more remain, a note of how many.
    pub new: String,
}

impl Jobs {
    pub fn new() -> Jobs {
        let (changes, _) = broadcast::channel(64);
        let (lines, _) = broadcast::channel(128);
        Jobs(Arc::new(Inner {
            next: AtomicU32::new(1),
            jobs: Mutex::new(BTreeMap::new()),
            root: CancellationToken::new(),
            changes,
            lines,
            subs: crate::subs::Subs::new(),
        }))
    }

    /// Subscribe before starting jobs to observe their bounded, truncated output lines as they arrive.
    /// Slow receivers get `Lagged`; this stream is not a durable log and does not mark output read.
    pub fn lines(&self) -> broadcast::Receiver<(u32, usize, String)> {
        self.0.lines.subscribe()
    }

    /// Retained output and the first sequence not included, without marking it read.
    /// Subscribe to `lines` before taking this snapshot, then ignore older sequences.
    /// The first element counts lines already evicted from the bounded job buffer.
    pub fn output_snapshot(&self, id: u32) -> Option<(usize, usize, Vec<String>)> {
        let e = self.entry(id)?;
        let o = e.out.lock().unwrap_or_else(|e| e.into_inner());
        Some((o.dropped, o.dropped + o.lines.len(), o.lines.iter().cloned().collect()))
    }

    /// A new job; the caller runs it (in a spawned task) and writes to the handle.
    pub fn start(&self, kind: JobKind, label: impl Into<String>) -> JobHandle {
        self.start_as(kind, label.into(), false)
    }

    /// A new job for what a foreground command left running (a server, a watcher): it is silent by nature, so
    /// the periodic review, which judges a job by its output, does not look at it (`held` tells it so).
    pub fn start_held(&self, kind: JobKind, label: impl Into<String>) -> JobHandle {
        self.start_as(kind, label.into(), true)
    }

    /// Whether a monitor currently owns the job's terminal notification.
    pub fn monitored(&self, id: u32) -> bool {
        self.entry(id).is_some_and(|e| {
            let _guard = e.completion.lock().unwrap_or_else(|e| e.into_inner());
            e.monitor_active.load(Ordering::Relaxed)
        })
    }

    /// Whether job `id` was made by `start_held`.
    pub fn held(&self, id: u32) -> bool {
        self.entry(id).is_some_and(|e| e.held.load(Ordering::Relaxed))
    }

    fn start_as(&self, kind: JobKind, label: String, held: bool) -> JobHandle {
        let id = self.0.next.fetch_add(1, Ordering::Relaxed);
        // a command as it runs, with the values of its masks
        let carried = crate::secrets::Carried::now();
        let label = carried.hide(&label).into_owned();
        let entry = Arc::new(Entry {
            id,
            kind,
            label,
            held: AtomicBool::new(held),
            group: AtomicU32::new(0),
            started: Instant::now(),
            ended: Mutex::new(None),
            out: Mutex::new(Out { lines: VecDeque::new(), chars: 0, dropped: 0, read: 0 }),
            status: Mutex::new(State { visible: JobStatus::Running, requested: None }),
            completion: Mutex::new(Completion::Available),
            monitor_generation: AtomicU64::new(0),
            monitor_active: AtomicBool::new(false),
            stale_stop: AtomicBool::new(false),
            report: Mutex::new(None),
            cancel: self.0.root.child_token(),
            done: Notify::new(),
            masks: Mutex::new(crate::secrets::Lines::new(carried)),
        });
        self.0.jobs.lock().unwrap_or_else(|e| e.into_inner()).insert(id, entry.clone());
        let _ = self.0.changes.send(JobChange(entry.info()));
        JobHandle { entry, changes: self.0.changes.clone(), lines: self.0.lines.clone() }
    }

    /// The running shell jobs that are waited for, each with its process group and its lines so far.
    pub fn groups(&self) -> Vec<(u32, u32, usize)> {
        let jobs = self.0.jobs.lock().unwrap_or_else(|e| e.into_inner());
        let group = |e: &Arc<Entry>| {
            let pgid = Some(e.group.load(Ordering::Relaxed)).filter(|g| *g != 0)?;
            Some(e.info()).filter(|j| j.status.running() && !j.held).map(|j| (j.id, pgid, j.lines))
        };
        jobs.values().filter_map(group).collect()
    }

    /// The running job `id` is a server: it may never end, so nothing waits for it any more. It still ends with the
    /// session.
    pub fn hold(&self, id: u32) {
        if let Some(e) = self.entry(id) {
            let _completion = e.completion.lock().unwrap_or_else(|e| e.into_inner());
            e.stale_stop.store(false, Ordering::Relaxed);
            e.held.store(true, Ordering::Relaxed);
        }
    }

    pub fn downgrade(&self) -> WeakJobs {
        WeakJobs(Arc::downgrade(&self.0))
    }

    pub fn list(&self) -> Vec<JobInfo> {
        self.0.jobs.lock().unwrap_or_else(|e| e.into_inner()).values().map(|e| e.info()).collect()
    }

    pub fn get(&self, id: u32) -> Option<JobInfo> {
        self.entry(id).map(|e| e.info())
    }

    /// True only after the runner has finished writing its final output.
    pub fn runner_finished(&self, id: u32) -> bool {
        self.entry(id).is_some_and(|e| e.ended.lock().unwrap_or_else(|e| e.into_inner()).is_some())
    }

    pub fn running(&self) -> usize {
        self.0
            .jobs
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .values()
            .filter(|e| e.status.lock().unwrap_or_else(|e| e.into_inner()).visible.running())
            .count()
    }

    /// The running jobs whose end is awaited: all but those a foreground command left running (`start_held`).
    pub fn awaited(&self) -> usize {
        self.0
            .jobs
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .values()
            .filter(|e| {
                !e.held.load(Ordering::Relaxed) && e.status.lock().unwrap_or_else(|e| e.into_inner()).visible.running()
            })
            .count()
    }

    fn entry(&self, id: u32) -> Option<Arc<Entry>> {
        self.0.jobs.lock().unwrap_or_else(|e| e.into_inner()).get(&id).cloned()
    }

    /// The output of job `id` the model has not read yet, after waiting up to
    /// `wait` for it to end (returns at once when it already has, or when
    /// `cancel` fires). Reading it marks it read; an ended job read whole is
    /// one the model needs no notice of.
    pub async fn read(&self, id: u32, wait: Duration, cancel: &CancellationToken) -> Option<JobRead> {
        let e = self.entry(id)?;
        if !wait.is_zero() {
            let done = e.done.notified();
            tokio::pin!(done);
            done.as_mut().enable();
            if e.ended.lock().unwrap_or_else(|e| e.into_inner()).is_none() {
                tokio::select! {
                    _ = done => {}
                    _ = tokio::time::sleep(wait) => {}
                    _ = cancel.cancelled() => {}
                }
            }
        }
        let info = e.info();
        let (new, unread) = {
            let mut o = e.out.lock().unwrap_or_else(|e| e.into_inner());
            let from = o.read.max(o.dropped);
            let skipped = from - o.read;
            let start = from - o.dropped;
            let mut text = String::new();
            if skipped > 0 {
                text.push_str(&format!("[{skipped} earlier lines no longer kept]\n"));
            }
            // whole lines while they fit one read (always at least one: a line is at most `LINE_CHARS`), so
            // nothing is skipped: the next read goes on where this one stopped
            let mut used = text.chars().count();
            let mut taken = 0;
            for l in o.lines.iter().skip(start) {
                let n = l.chars().count() + 1;
                if taken > 0 && used + n > READ_CHARS {
                    break;
                }
                text.push_str(l);
                text.push('\n');
                used += n;
                taken += 1;
            }
            let left = o.lines.len() - start - taken;
            if left > 0 {
                let chars: usize = o.lines.iter().skip(start + taken).map(|l| l.chars().count() + 1).sum();
                let last = o
                    .lines
                    .iter()
                    .rev()
                    .find(|l| !l.trim().is_empty())
                    .map(|l| {
                        let l = l.trim();
                        match l.char_indices().nth(300) {
                            Some((i, _)) => format!("{} …", &l[..i]),
                            None => l.to_string(),
                        }
                    })
                    .unwrap_or_default();
                text.push_str(&format!(
                    "[{left} more lines ({chars} chars) unread, the last of them: {last}; `jobs` with action \
                     `output` and this id shows the next {READ_CHARS} chars]"
                ));
            }
            o.read = from + taken;
            (text, left > 0)
        };
        // told only when the model has all of the output: a long job read in part stays to be noted
        if !info.status.running() && !unread {
            let mut completion = e.completion.lock().unwrap_or_else(|e| e.into_inner());
            if *completion == Completion::Available {
                *completion = Completion::Delivered;
            }
        }
        Some(JobRead { info, new })
    }

    /// The newest non-empty line of job `id`'s output, without marking anything read.
    pub fn last_line(&self, id: u32) -> Option<String> {
        let e = self.entry(id)?;
        let o = e.out.lock().unwrap_or_else(|e| e.into_inner());
        o.lines.iter().rev().find(|l| !l.trim().is_empty()).map(|l| l.trim().to_string())
    }

    /// The end of the output of every job, without marking anything read.
    pub fn tails(&self) -> Vec<JobTail> {
        let jobs = self.0.jobs.lock().unwrap_or_else(|e| e.into_inner());
        jobs.values()
            .map(|e| {
                let ended_ago_ms =
                    e.ended.lock().unwrap_or_else(|e| e.into_inner()).map(|t| t.elapsed().as_millis() as u64);
                let o = e.out.lock().unwrap_or_else(|e| e.into_inner());
                let from = o.lines.len().saturating_sub(TAIL_LINES);
                let text = o.lines.iter().skip(from).map(String::as_str).collect::<Vec<_>>().join("\n");
                JobTail { id: e.id, ended_ago_ms, text }
            })
            .collect()
    }

    /// Requests a stop. An agent stays visibly running until its runner releases its files.
    /// False for an unknown, already stopping or ended job.
    pub fn kill(&self, id: u32) -> bool {
        let Some(e) = self.entry(id) else { return false };
        let mut completion = e.completion.lock().unwrap_or_else(|e| e.into_inner());
        if !e.request_stop(JobStatus::Killed) {
            return false;
        }
        // the model asked for it: no notice
        if *completion == Completion::Available {
            *completion = Completion::Delivered;
        }
        drop(completion);
        e.cancel.cancel();
        true
    }

    /// Like `kill`, but the model is told why when the job ends.
    pub fn stop(&self, id: u32, why: &str) -> bool {
        let Some(e) = self.entry(id) else { return false };
        if !e.request_stop(JobStatus::Done { ok: false, how: format!("stopped: {why}") }) {
            return false;
        }
        e.cancel.cancel();
        true
    }

    /// Snapshot monitor state for a review; registration invalidates the snapshot even
    /// if the monitor is subsequently released before the review returns.
    pub fn review_generation(&self, id: u32) -> Option<u64> {
        let e = self.entry(id)?;
        let _completion = e.completion.lock().unwrap_or_else(|e| e.into_inner());
        if e.held.load(Ordering::Relaxed) || e.monitor_active.load(Ordering::Relaxed) {
            return None;
        }
        Some(e.monitor_generation.load(Ordering::Relaxed))
    }

    /// A continue verdict or a user pause breaks a run of STOP verdicts.
    pub fn reset_review(&self, id: u32) {
        if let Some(e) = self.entry(id) {
            let _completion = e.completion.lock().unwrap_or_else(|e| e.into_inner());
            e.stale_stop.store(false, Ordering::Relaxed);
            e.monitor_generation.fetch_add(1, Ordering::Relaxed);
        }
    }

    /// New lines defer the first STOP, but cannot keep a noisy job alive forever.
    pub fn stop_for_review(&self, id: u32, generation: u64, lines: usize, why: &str) -> bool {
        let Some(e) = self.entry(id) else { return false };
        let completion = e.completion.lock().unwrap_or_else(|e| e.into_inner());
        if e.held.load(Ordering::Relaxed)
            || e.monitor_active.load(Ordering::Relaxed)
            || e.monitor_generation.load(Ordering::Relaxed) != generation
        {
            return false;
        }
        // Keep writers out until the decision based on this output takes effect.
        let out = e.out.lock().unwrap_or_else(|e| e.into_inner());
        if out.dropped + out.lines.len() != lines && !e.stale_stop.swap(true, Ordering::Relaxed) {
            return false;
        }
        if !e.request_stop(JobStatus::Done { ok: false, how: format!("stopped: {why}") }) {
            return false;
        }
        drop(out);
        drop(completion);
        e.cancel.cancel();
        true
    }

    /// Requests a stop for every job still running.
    pub fn kill_all(&self) -> usize {
        let ids: Vec<u32> = self.list().iter().filter(|j| j.status.running()).map(|j| j.id).collect();
        ids.into_iter().filter(|id| self.kill(*id)).count()
    }

    /// Jobs that ended and the model has not been told of (they stay untold).
    pub fn untold(&self) -> Vec<JobInfo> {
        let jobs = self.0.jobs.lock().unwrap_or_else(|e| e.into_inner());
        jobs.values()
            .filter(|e| {
                e.ended.lock().unwrap_or_else(|e| e.into_inner()).is_some()
                    && *e.completion.lock().unwrap_or_else(|e| e.into_inner()) == Completion::Available
            })
            .map(|e| e.info())
            .collect()
    }

    /// Jobs that ended since the model was last told, now marked told.
    pub fn take_ended(&self) -> Vec<JobInfo> {
        let jobs = self.0.jobs.lock().unwrap_or_else(|e| e.into_inner());
        jobs.values()
            .filter(|e| e.ended.lock().unwrap_or_else(|e| e.into_inner()).is_some())
            .filter(|e| {
                let mut completion = e.completion.lock().unwrap_or_else(|e| e.into_inner());
                if *completion == Completion::Available {
                    *completion = Completion::Delivered;
                    true
                } else {
                    false
                }
            })
            .map(|e| e.info())
            .collect()
    }

    /// Claim exclusive terminal delivery before attaching a monitor. Fails if another monitor
    /// owns it, or an ordinary consumer has already reserved or consumed the notification.
    /// Register before taking an output snapshot; a failed registration must not replay output.
    pub fn register_monitor(&self, id: u32) -> Option<MonitorClaim> {
        let e = self.entry(id)?;
        let mut completion = e.completion.lock().unwrap_or_else(|e| e.into_inner());
        if *completion != Completion::Available {
            return None;
        }
        let token = NEXT_MONITOR_CLAIM.fetch_add(1, Ordering::Relaxed);
        *completion = Completion::Monitor(token);
        e.stale_stop.store(false, Ordering::Relaxed);
        e.monitor_generation.fetch_add(1, Ordering::Relaxed);
        e.monitor_active.store(true, Ordering::Relaxed);
        Some(MonitorClaim { id, token })
    }

    /// End listening independently of terminal notification ownership.
    pub fn end_monitor(&self, id: u32) {
        if let Some(e) = self.entry(id) {
            let _guard = e.completion.lock().unwrap_or_else(|e| e.into_inner());
            e.monitor_active.store(false, Ordering::Relaxed);
        }
    }

    /// Release a monitor that has not taken the terminal event. Ordinary delivery can resume.
    pub fn release_monitor(&self, claim: MonitorClaim) -> bool {
        let Some(e) = self.entry(claim.id) else { return false };
        let mut completion = e.completion.lock().unwrap_or_else(|e| e.into_inner());
        if *completion != Completion::Monitor(claim.token) {
            return false;
        }
        *completion = Completion::Available;
        e.monitor_active.store(false, Ordering::Relaxed);
        drop(completion);
        // The original end event may already have been observed while reserved.
        // If completion races this check, the runner itself emits the wakeup.
        let ended = e.ended.lock().unwrap_or_else(|e| e.into_inner()).is_some();
        if ended {
            let _ = self.0.changes.send(JobChange(e.info()));
        }
        true
    }

    /// Abandon an uncertain monitor delivery without allowing a replay, even if
    /// the runner has not yet finished. Only the claim owner may consume it.
    pub fn consume_monitor(&self, claim: MonitorClaim) -> bool {
        let Some(e) = self.entry(claim.id) else { return false };
        let mut completion = e.completion.lock().unwrap_or_else(|e| e.into_inner());
        if *completion != Completion::Monitor(claim.token) {
            return false;
        }
        *completion = Completion::Delivered;
        true
    }

    /// Take the terminal event exactly once, after the runner has finished writing output.
    /// The returned status includes the runner's success and exit description. Retain the
    /// returned event on delivery failure: this operation does not automatically replay it.
    pub fn take_monitor_ended(&self, claim: &MonitorClaim) -> Option<JobInfo> {
        let e = self.entry(claim.id)?;
        if e.ended.lock().unwrap_or_else(|e| e.into_inner()).is_none() {
            return None;
        }
        {
            let mut completion = e.completion.lock().unwrap_or_else(|e| e.into_inner());
            if *completion != Completion::Monitor(claim.token) {
                return None;
            }
            *completion = Completion::Delivered;
        }
        Some(e.info())
    }

    /// The model got the outcome of job `id` some other way (a tool result): no ended note for it.
    pub fn tell(&self, id: u32) {
        if let Some(e) = self.entry(id) {
            let mut completion = e.completion.lock().unwrap_or_else(|e| e.into_inner());
            if *completion == Completion::Available {
                *completion = Completion::Delivered;
            }
        }
    }

    /// What the sub-agent of job `id` reported, if it did.
    pub fn report_of(&self, id: u32) -> Option<String> {
        self.entry(id).and_then(|e| e.report.lock().unwrap_or_else(|e| e.into_inner()).clone())
    }

    /// The note for jobs that ended (see [`ended_note`]), with the report of each sub-agent inline.
    pub fn note_ended(&self, ended: &[JobInfo]) -> String {
        self.note_ended_within(ended, None)
    }

    /// [`Jobs::note_ended`] with each report held to its part of `room`, the room one result may take of the model's window.
    pub fn note_ended_within(&self, ended: &[JobInfo], room: Option<crate::tool::ResultRoom>) -> String {
        let reports: Vec<Option<String>> =
            ended.iter().map(|j| if j.kind == JobKind::Agent { self.report_of(j.id) } else { None }).collect();
        note(ended, &reports, room)
    }

    /// Every start and end, as they happen.
    pub fn changes(&self) -> broadcast::Receiver<JobChange> {
        self.0.changes.subscribe()
    }

    /// The conversations of the session's sub-agent runs.
    pub fn subs(&self) -> crate::subs::Subs {
        self.0.subs.clone()
    }
}
