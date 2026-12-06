//! The mailbox of one session: a folder of files other sessions write into and this one reads, so mail
//! survives a restart on either side and needs no daemon. Layout under `<data_dir>/mail/<session id>/`:
//! `session.json` (who this is and when it last beat), `inbox/`, `done/`, `bad/`, `receipts/` and
//! `sent.jsonl`. A mail is one file written whole and renamed into place, so a reader never sees half of it.
//!
//! Sending checks the limits (size, rate, repeats, reply chains, a full inbox); receiving applies the
//! inbound policy and parks accepted mail until the host says the session is idle. Nothing here reaches
//! the model by itself: [`Mailbox::tick`] hands the host the mails to deliver, and only when it said idle.

use std::collections::{HashMap, HashSet, VecDeque};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use serde::{Deserialize, Serialize};

use crate::agent::AgentEvent;
use crate::mail::*;
use crate::redact::redact;

/// The session file is rewritten this often (ms), and a session counts as live below `LIVE_MS` since the last beat.
pub const BEAT_MS: i64 = 5_000;
pub const LIVE_MS: i64 = 20_000;
/// Files read from the inbox per poll.
pub const POLL_MAX: usize = 8;
/// A held mail nobody decided on expires after this long.
pub const HOLD_MS: i64 = 5 * 60_000;
/// Delivered files and the mail of dead sessions are purged after this long.
pub const KEEP_MS: i64 = 24 * 3_600_000;
/// Sends per hour for one session, and the bucket per (sender, recipient): burst and refill per minute.
pub const HOURLY_MAX: usize = 20;
pub const BURST: f64 = 3.0;
pub const PER_MIN: f64 = 6.0;
/// The same text to the same session within this long is dropped.
pub const REPEAT_MS: i64 = 60_000;
/// Reply chains: the longest answered back and forth within `CHAIN_MS`.
pub const CHAIN_MAX: usize = 4;
pub const CHAIN_MS: i64 = 10 * 60_000;
const EVENTS_MAX: usize = 256;

mod facts;
mod fsx;
mod inbox;
mod ledger;
mod live;
mod outbox;
mod peers;
mod writer;

pub use facts::LiveFacts;
use fsx::{age_ms, make_dir, pid_alive, text_hash, write_atomic};
pub use fsx::{mail_root, now_ms};
pub use ledger::{read_ledgers, read_receipts, session_ids, SentRec};
pub use live::{live_sessions, LiveJob, LiveScan, LiveSession};
use peers::clean_name;
pub use peers::describe;

#[derive(Clone, Debug, Serialize, Deserialize)]
struct SessionFile {
    v: u8,
    id: String,
    name: String,
    cwd: String,
    pid: u32,
    started: i64,
    beat: i64,
    bypass: bool,
    /// Whether a turn is running (absent in the heartbeat of an older nexo).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    busy: Option<bool>,
    /// The jobs running now, for `nexo sessions live`.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    jobs: Vec<LiveJob>,
    /// What the host said of the session beyond who it is (model, step, cost, goal, lane).
    #[serde(flatten)]
    facts: LiveFacts,
}

#[derive(Default)]
struct Bucket {
    tokens: f64,
    at: i64,
    started: bool,
}

#[derive(Default)]
struct State {
    /// The session id this mailbox answers to (empty: not bound to a session yet).
    id: String,
    name: String,
    bypass: bool,
    inbound: Option<Inbound>,
    last_beat: i64,
    last_purge: i64,
    idle: bool,
    jobs: Vec<LiveJob>,
    live: facts::Folded,
    /// File names already read from the inbox.
    seen: HashSet<String>,
    ready: VecDeque<(Mail, PathBuf)>,
    held: Vec<(Mail, PathBuf, i64)>,
    /// Mails this process sent and the stage they last reached: id to (recipient, stage).
    sent: HashMap<String, (String, Stage)>,
    buckets: HashMap<String, Bucket>,
    hourly: VecDeque<i64>,
    repeats: HashMap<(String, u64), i64>,
    /// Mails seen in this process, sent or received: id to (reply_to, moment). For the reply chains.
    chain: HashMap<String, (Option<String>, i64)>,
    /// The last mail received from a session: id of that session to (mail id, moment).
    last_from: HashMap<String, (String, i64)>,
    events: Vec<AgentEvent>,
}

/// What one [`Mailbox::tick`] found for the host.
#[derive(Debug, Default)]
pub struct Tick {
    /// For the interface and the supervisor, as if the agent had sent them.
    pub events: Vec<AgentEvent>,
    /// Mails to hand over now (the session is idle).
    pub deliver: Vec<Mail>,
}

type Externals = Arc<dyn Fn() -> Vec<PeerInfo> + Send + Sync>;

pub struct Mailbox {
    root: PathBuf,
    cwd: String,
    started: i64,
    clock: Arc<dyn Fn() -> i64 + Send + Sync>,
    externals: Mutex<Option<Externals>>,
    st: Mutex<State>,
    /// Set by [`Mailbox::write_behind`]: the session file is written by a thread of its own.
    writer: std::sync::OnceLock<writer::Writer>,
}

impl Mailbox {
    /// Opens (creating its folders) the mailbox of session `id` under `root`, and announces it.
    pub fn open(
        root: &Path,
        id: &str,
        name: &str,
        cwd: &str,
        bypass: bool,
        inbound: Inbound,
    ) -> std::io::Result<Arc<Mailbox>> {
        Mailbox::open_with_clock(root, id, name, cwd, bypass, inbound, Arc::new(now_ms))
    }

    /// As [`Mailbox::open`], with a clock of its own (tests move time by hand).
    pub fn open_with_clock(
        root: &Path,
        id: &str,
        name: &str,
        cwd: &str,
        bypass: bool,
        inbound: Inbound,
        clock: Arc<dyn Fn() -> i64 + Send + Sync>,
    ) -> std::io::Result<Arc<Mailbox>> {
        if !safe_id(id) {
            return Err(std::io::Error::new(std::io::ErrorKind::InvalidInput, "unusable session id"));
        }
        for d in ["inbox", "done", "bad", "receipts"] {
            make_dir(&root.join(id).join(d))?;
        }
        let now = clock();
        let mb = Mailbox {
            root: root.to_path_buf(),
            cwd: cwd.to_string(),
            started: now,
            clock,
            externals: Mutex::new(None),
            writer: Default::default(),
            st: Mutex::new(State {
                id: id.to_string(),
                name: clean_name(name),
                bypass,
                inbound: Some(inbound),
                idle: false,
                ..Default::default()
            }),
        };
        mb.write_session(now);
        Ok(Arc::new(mb))
    }

    /// The id of the session this mailbox belongs to (empty until it is bound to one).
    pub fn id(&self) -> String {
        self.lock().id.clone()
    }

    /// A mailbox for a session that does not exist yet: nothing is written until [`Mailbox::rebind`] gives it one.
    pub fn unbound(root: &Path, cwd: &str, bypass: bool, inbound: Inbound) -> Arc<Mailbox> {
        Arc::new(Mailbox {
            root: root.to_path_buf(),
            cwd: cwd.to_string(),
            started: now_ms(),
            clock: Arc::new(now_ms),
            externals: Mutex::new(None),
            writer: Default::default(),
            st: Mutex::new(State { bypass, inbound: Some(inbound), ..Default::default() }),
        })
    }

    /// The session changed (started, resumed, forked, cleared): from now on this is the mailbox of `id`.
    /// What waited for the old one stays in its folder, for when it is resumed.
    pub fn rebind(&self, id: &str, name: &str) {
        if !safe_id(id) {
            return;
        }
        let old = self.id();
        if old != id {
            if !old.is_empty() {
                self.put(writer::Op::Remove(self.root.join(&old).join("session.json")));
            }
            for d in ["inbox", "done", "bad", "receipts"] {
                let _ = make_dir(&self.root.join(id).join(d));
            }
            let mut s = self.lock();
            s.id = id.to_string();
            s.seen.clear();
            s.ready.clear();
            s.held.clear();
            s.sent.clear();
            s.last_from.clear();
        }
        self.lock().name = clean_name(name);
        self.write_session(self.now());
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    fn now(&self) -> i64 {
        (self.clock)()
    }

    fn dir(&self) -> PathBuf {
        self.root.join(self.id())
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, State> {
        self.st.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// This session as the others see it.
    pub fn me(&self) -> PeerInfo {
        let s = self.lock();
        PeerInfo {
            id: s.id.clone(),
            name: s.name.clone(),
            cwd: self.cwd.clone(),
            pid: std::process::id(),
            external: false,
            bypass: s.bypass,
            sendable: true,
            me: true,
        }
    }

    pub fn set_name(&self, name: &str) {
        self.lock().name = clean_name(name);
        self.write_session(self.now());
    }

    pub fn set_bypass(&self, bypass: bool) {
        self.lock().bypass = bypass;
        self.write_session(self.now());
    }

    /// The sessions of other programs the host can see (shown by `list_sessions`, never written to).
    pub fn set_externals(&self, f: Externals) {
        if let Ok(mut g) = self.externals.lock() {
            *g = Some(f);
        }
    }

    /// The host says whether the session can take a delivery now: true after `Idle`, false when a turn starts.
    pub fn set_idle(&self, idle: bool) {
        let changed = std::mem::replace(&mut self.lock().idle, idle) != idle;
        // a change of state shows in the session file now, not at the next beat
        if changed {
            self.write_session(self.now());
        }
    }

    /// Rewrites the session file now (a session that is busy elsewhere keeps showing as live).
    pub fn beat(&self) {
        self.write_session(self.now());
    }

    fn write_session(&self, now: i64) {
        // the bytes are queued under the state's lock, so of two threads that rewrite at once the later state lands last
        let op = {
            let mut s = self.lock();
            s.last_beat = now;
            if s.id.is_empty() {
                return;
            }
            let f = SessionFile {
                v: MAIL_VERSION,
                id: s.id.clone(),
                name: s.name.clone(),
                cwd: self.cwd.clone(),
                pid: std::process::id(),
                started: self.started,
                beat: now,
                bypass: s.bypass,
                busy: Some(!s.idle),
                jobs: s.jobs.clone(),
                facts: s.live.facts.clone(),
            };
            let Ok(b) = serde_json::to_vec(&f) else { return };
            let op = writer::Op::Write(self.root.join(&s.id).join("session.json"), b);
            match self.writer.get() {
                Some(w) => return w.put(op),
                None => op,
            }
        };
        op.run();
    }

    /// From now on the session file is written by a thread of its own, in order, the latest rewrite replacing one
    /// that still waits: a host that calls in from the thread that draws never waits on the disk.
    pub fn write_behind(&self) -> std::io::Result<()> {
        if self.writer.get().is_none() {
            let _ = self.writer.set(writer::Writer::start()?);
        }
        Ok(())
    }

    /// The session file as it will be once every queued write is done (now, when writes are not behind).
    pub fn flush(&self) {
        if let Some(w) = self.writer.get() {
            w.flush();
        }
    }

    /// As `flush`, waiting at most `bound`: false when a change still waits on a stuck disk.
    pub fn flush_within(&self, bound: std::time::Duration) -> bool {
        self.writer.get().is_none_or(|w| w.flush_within(bound))
    }

    /// Session-file writes and removals the writing thread has done (0 when writes are not behind).
    #[doc(hidden)]
    pub fn writes_done(&self) -> usize {
        self.writer.get().map_or(0, writer::Writer::done)
    }

    /// Tests only: the writing thread pauses this long before each write, as a slow disk would.
    #[doc(hidden)]
    pub fn slow_writes(&self, d: std::time::Duration) {
        if let Some(w) = self.writer.get() {
            w.set_delay(d);
        }
    }

    /// A change of the session file: queued when writes are behind, else done now.
    fn put(&self, op: writer::Op) {
        match self.writer.get() {
            Some(w) => w.put(op),
            None => op.run(),
        }
    }

    /// Leaves: the session file goes, so the others stop seeing it.
    pub fn close(&self) {
        self.put(writer::Op::Remove(self.dir().join("session.json")));
        self.flush();
    }

    fn push_event(s: &mut State, ev: AgentEvent) {
        if s.events.len() >= EVENTS_MAX {
            s.events.remove(0);
        }
        s.events.push(ev);
    }

    /// The model gave `text` to this session's own running sub-agent, background job `job`: it is shown
    /// as a sent message to `job N`. Nothing is written: the message went in process, not through a mailbox.
    pub fn sent_to_job(&self, job: u32, text: &str, summary: Option<&str>) {
        let to = format!("job {job}");
        let ev = AgentEvent::MailSent {
            id: crate::mail::new_id(now_ms()),
            to: to.clone(),
            to_name: to,
            summary: crate::mail::summary_of(text, summary),
            bytes: text.len(),
        };
        Mailbox::push_event(&mut self.lock(), ev);
    }

    /// The events queued since the last call (sends and arrivals).
    pub fn drain_events(&self) -> Vec<AgentEvent> {
        std::mem::take(&mut self.lock().events)
    }
}

#[cfg(test)]
mod tests;

#[cfg(test)]
mod bind_tests;
