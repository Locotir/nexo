//! The supervisor's loop: poll the sources, fold what they saw into one track per session, classify each track
//! and keep the rows the panel draws. Each round then runs `act` (act.rs), which queues nudges in the per-session
//! ledger for the session's own stop hook to pick up (nothing is ever typed into a window), writes the audit log
//! and sends alerts.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use super::audit::Audit;
use super::decide::Ledger;
use super::events::Ev;
use super::policy::Policy;
use super::source::{Source, SourceKind};
use super::source_jsonl::JsonlSource;
use super::source_list::ListSource;
use super::source_live::LiveSource;
use super::source_nexo::{NexoSource, LOCAL_KEY};
use super::{classify, ends_in_question, input_hash, AgentTrack, ObsKind, Secs, State};
use nexo_core::mail::Stage;

#[cfg(test)]
mod lifecycle_tests;
#[cfg(test)]
mod tests;

/// What one source returned in a round: its kind, its program name and the observations.
pub(super) type Polled = (SourceKind, String, Vec<super::Observation>);

/// What the panel shows of one session.
#[derive(Clone, Debug, PartialEq)]
pub struct AgentRow {
    pub key: String,
    pub name: String,
    pub source: SourceKind,
    /// The program the session belongs to (`nexo`, or the name of the other tool), the panel's section.
    pub program: String,
    pub state: State,
    /// Since when the session has been in this state.
    pub since: Secs,
    pub last_step: Option<String>,
    /// Redacted tail of the last completed turn, not necessarily the current task.
    pub last_conclusion: Option<String>,
    /// Seconds without activity.
    pub idle_secs: Option<u64>,
    pub cost_usd: Option<f64>,
    pub model: Option<String>,
    pub cwd: Option<String>,
    pub permission_mode: Option<String>,
    /// The key of the session this one hangs from (a sub-agent).
    pub parent: Option<String>,
    /// The supervisor's last action on it and when.
    pub last_action: Option<(String, Secs)>,
    /// The supervisor leaves it alone (paused for it, for its kind, or for all).
    pub paused: bool,
    /// The latest events, newest last (at most 12).
    pub ribbon: Vec<Ev>,
    /// Tokens per minute over the last 24 minutes, the newest last (events per minute when no usage is known).
    pub spark: Vec<u32>,
    /// Todo items done and in all.
    pub todo: Option<(u16, u16)>,
    /// The last test run: passed and failed.
    pub tests: Option<(u32, u32)>,
    /// Sub-agents: key and state.
    pub subs: Vec<(String, State)>,
    /// Mails that wait for this session's next idle moment.
    pub unread: u16,
    /// Mails that wait for the person's approval.
    pub held: u16,
    /// Seconds until the provider is tried again.
    pub retry_secs: Option<u32>,
    /// How full its context window is, in percent, when the session says.
    pub ctx_pct: Option<u8>,
    /// The goal it works toward (`/goal`), when one runs.
    pub goal: Option<String>,
    /// The team lane this session is, with its clock and spend; none for a session that is not a lane.
    pub lane: Option<LaneInfo>,
}

/// What the panel shows of a team lane (`team.toml` and its state under `<data_dir>/team/`).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct LaneInfo {
    pub name: String,
    /// The word `nexo team status` prints: `running`, `idle`, `paused`, `held`, `stopped` or `failed`.
    pub state: String,
    /// Whether the lane's runner process is alive (its command line checked, never matched by pattern).
    pub runner: bool,
    /// When the next round is due.
    pub next_round: Option<Secs>,
    /// The lane's clock in seconds; none: it runs its routine once at start, then only answers mail.
    pub every_secs: Option<u64>,
    /// The last round: when it ended, its result (`ok`, `failed`, `denied`, `capped`) and what it spent.
    pub last_round: Option<(Secs, String, f64)>,
    pub rounds: u64,
    /// Failed rounds in a row; three stop the runner.
    pub failures: u32,
    /// Dollars spent today and the day's limit, when one is set.
    pub spend_today: f64,
    pub cap_day: Option<f64>,
    /// Why it failed, or the last failed round's error.
    pub why: Option<String>,
    /// The lane's folder, model and permission mode as `team.toml` sets them.
    pub dir: String,
    pub model: Option<String>,
    pub mode: Option<String>,
}

/// One mail between two sessions, one row per mail id.
#[derive(Clone, Debug, PartialEq)]
pub struct MailRow {
    pub id: String,
    /// The sender: a session key when known, else its name.
    pub from: String,
    /// The receiver: a session key when known, else its name.
    pub to: String,
    pub summary: String,
    pub stage: Stage,
    pub at: Secs,
    pub bytes: usize,
    /// Times this row changed (a view that animates new rows looks at it).
    pub n: u16,
}

/// Mails kept for the feed.
const MAIL_KEEP: usize = 200;

/// How long a finished session keeps its card.
const DONE_KEEP: Secs = 10 * 60;
/// How long a session whose process is gone keeps its card.
const DEAD_KEEP: Secs = 30 * 60;
/// How long a session that ended its turn, with nothing asked, stays after its last sign of life.
const FINISHED_KEEP: Secs = 2 * 3600;
/// A card of this program's own, opened before the session said its id, goes once the real one is there.
const GHOST_KEEP: Secs = 60;
/// Sessions remembered as gone, so a list that keeps naming them does not bring them back.
const PRUNED_KEEP: usize = 1024;

pub(super) struct Entry {
    pub(super) track: AgentTrack,
    pub(super) source: SourceKind,
    pub(super) program: String,
    pub(super) state: State,
    pub(super) since: Secs,
    pub(super) action: Option<(String, Secs)>,
}

pub struct Supervisor {
    pub policy: Policy,
    pub(super) sources: Vec<Box<dyn Source>>,
    pub(super) entries: BTreeMap<String, Entry>,
    pub(super) ledgers: BTreeMap<String, Ledger>,
    pub(super) audit: Option<Audit>,
    pub(super) paused_all: bool,
    /// Decisions waiting to see what they led to: when they were taken.
    pub(super) open: BTreeMap<String, Secs>,
    pub(super) last_act: Option<Secs>,
    /// The cheap model, when the policy names one and it could be reached.
    pub(super) advisor: Option<super::model::Advisor>,
    /// The live session of this program, to hand its nudges to.
    pub(super) nexo: Option<NexoSource>,
    /// Every mail seen, by id.
    pub(super) mails: BTreeMap<String, MailRow>,
    /// Sessions that left the panel and when; only a sign of life after that moment brings one back.
    pub(super) pruned: BTreeMap<String, Secs>,
    /// Why the model is not in use, or other news about the policy, for the policy tab.
    pub notes: Vec<String>,
    /// Counts every change of the rows, for a view that repaints on change.
    pub version: u64,
}

impl Supervisor {
    pub fn new(policy: Policy) -> Supervisor {
        Supervisor {
            policy,
            sources: Vec::new(),
            entries: BTreeMap::new(),
            ledgers: BTreeMap::new(),
            audit: None,
            paused_all: false,
            open: BTreeMap::new(),
            last_act: None,
            advisor: None,
            nexo: None,
            mails: BTreeMap::new(),
            pruned: BTreeMap::new(),
            notes: Vec::new(),
            version: 0,
        }
    }

    pub fn add(&mut self, source: Box<dyn Source>) {
        self.sources.push(source);
    }

    /// Give the supervisor a model to ask. Nothing happens unless the policy has a `[model]` section.
    pub fn set_judge(&mut self, judge: std::sync::Arc<dyn super::model::Judge>) {
        if let Some(m) = self.policy.model.clone() {
            self.advisor = Some(super::model::Advisor::new(judge, m));
        }
    }

    /// The model spend of the last hour in dollars and calls, with the caps; none without a model.
    pub fn model_usage(&mut self, now: Secs) -> Option<(f64, usize, f64, u32)> {
        let a = self.advisor.as_mut()?;
        let (usd, calls) = (a.spent(now), a.calls(now));
        Some((usd, calls, a.policy().max_usd_per_hour, a.policy().max_calls_per_hour))
    }

    /// One round: poll, fold, classify. True when anything a row shows changed.
    pub fn tick(&mut self, now: Secs) -> bool {
        let polled = self.sources.iter_mut().map(|s| poll_source(s.as_mut(), now)).collect();
        self.fold(polled, now)
    }

    /// Fold what the sources returned in and classify every session.
    pub(super) fn fold(&mut self, polled: Vec<Polled>, now: Secs) -> bool {
        let mut changed = false;
        for (kind, program, mut obs) in polled {
            obs.sort_by_key(|o| o.at);
            for mut o in obs {
                if o.agent_key.is_empty() {
                    continue;
                }
                // a log from a machine whose clock runs ahead has not happened yet: it happened now
                o.at = o.at.min(now);
                if matches!(o.kind, ObsKind::MsgOut { .. } | ObsKind::MsgIn { .. } | ObsKind::MsgStage { .. }) {
                    // a mail between sessions is a row of the feed; it gives a card to no one
                    changed |= fold_mail(&mut self.mails, &o);
                    // the mail ledgers name a session by its id, the heartbeats key it `nexo:<id>`
                    let alias = format!("nexo:{}", o.agent_key);
                    if !self.entries.contains_key(&o.agent_key) && self.entries.contains_key(&alias) {
                        o.agent_key = alias;
                    }
                    if !self.entries.contains_key(&o.agent_key) {
                        continue;
                    }
                }
                if let Some(left) = self.pruned.get(&o.agent_key).copied() {
                    if !o.kind.is_sign_of_life() || o.at <= left {
                        continue;
                    }
                    self.pruned.remove(&o.agent_key);
                }
                let e = self.entries.entry(o.agent_key.clone()).or_insert_with(|| Entry {
                    track: AgentTrack::new(o.agent_key.clone()),
                    source: kind,
                    program: program.clone(),
                    state: State::Working,
                    since: now,
                    action: None,
                });
                if e.program == super::source::EXTERNAL && program != e.program {
                    e.program = program.clone();
                    changed = true;
                }
                let before = fingerprint(&e.track);
                e.track.apply(&o);
                changed |= before != fingerprint(&e.track);
            }
        }
        for e in self.entries.values_mut() {
            let state = classify(&e.track, now, &self.policy);
            if std::mem::discriminant(&state) != std::mem::discriminant(&e.state) {
                e.since = now;
                e.action = Some((format!("marked {}", state.label()), now));
                changed = true;
            }
            // a quiet session counts its minutes
            if let (State::Idle { min: a }, State::Idle { min: b }) = (state, e.state) {
                changed |= a != b;
            }
            e.state = state;
        }
        changed |= self.prune(now);
        changed |= self.act(now);
        if changed {
            self.version += 1;
        }
        changed
    }

    /// Let go of the sessions that are over: finished ones after a while, ones whose process is gone, ones
    /// that have been quiet longer than anyone looks back. True when a card left.
    fn prune(&mut self, now: Secs) -> bool {
        let window = self.policy.scan_hours.max(1) as Secs * 3600;
        let own_id = self.entries.iter().any(|(k, e)| e.source == SourceKind::Nexo && k != LOCAL_KEY);
        let ask = &self.policy.thresholds.ask_patterns;
        let gone: Vec<String> = self
            .entries
            .iter()
            .filter(|(k, e)| leaves(k, e, now, window, ask, own_id))
            .map(|(k, _)| k.clone())
            .collect();
        for k in &gone {
            self.entries.remove(k);
            if !self.ledgers.get(k).is_some_and(|l| l.paused) {
                self.ledgers.remove(k);
            }
            self.open.remove(k);
            self.pruned.insert(k.clone(), now);
        }
        while self.pruned.len() > PRUNED_KEEP {
            let Some(oldest) = self.pruned.iter().min_by_key(|(_, t)| **t).map(|(k, _)| k.clone()) else { break };
            self.pruned.remove(&oldest);
        }
        !gone.is_empty()
    }

    /// The mails between sessions, newest last, from `since` on (at most the newest 40).
    pub fn mail_feed(&self, since: Secs) -> Vec<MailRow> {
        let mut v: Vec<MailRow> = self.mails.values().filter(|m| m.at >= since).cloned().collect();
        v.sort_by(|a, b| (a.at, &a.id).cmp(&(b.at, &b.id)));
        let cut = v.len().saturating_sub(40);
        v.drain(..cut);
        v
    }

    /// The rows, nexo sessions first, each session's sub-agents under it.
    pub fn rows(&self, now: Secs) -> Vec<AgentRow> {
        let mut children_by_parent: std::collections::HashMap<&str, Vec<(String, State)>> =
            std::collections::HashMap::new();
        for e in self.entries.values() {
            if let Some((p, _)) = e.track.key.rsplit_once('.') {
                children_by_parent.entry(p).or_default().push((e.track.key.clone(), e.state));
            }
        }
        let mut rows: Vec<AgentRow> = self
            .entries
            .values()
            .map(|e| {
                let t = &e.track;
                let parent =
                    t.key.rsplit_once('.').map(|(p, _)| p.to_string()).filter(|p| self.entries.contains_key(p));
                AgentRow {
                    key: t.key.clone(),
                    name: display_name(t),
                    source: e.source,
                    program: e.program.clone(),
                    state: e.state,
                    since: e.since,
                    last_step: t.last_step.clone(),
                    last_conclusion: t
                        .turn_end
                        .as_ref()
                        .map(|(_, text)| super::source::clean_step(text))
                        .filter(|s| !s.is_empty()),
                    idle_secs: t.idle_secs(now),
                    cost_usd: t.cost_usd,
                    model: t.model.clone(),
                    cwd: t.cwd.clone(),
                    permission_mode: t.permission_mode.clone(),
                    parent,
                    last_action: e.action.clone(),
                    paused: self.paused(t),
                    ribbon: t.ribbon.iter().rev().take(12).rev().cloned().collect(),
                    spark: spark(t, now),
                    todo: t.todo,
                    tests: t.tests.map(|(p, f, _)| (p, f)),
                    subs: children_by_parent.get(t.key.as_str()).cloned().unwrap_or_default(),
                    unread: t.inbox.iter().filter(|m| !m.1).count() as u16,
                    held: t.inbox.iter().filter(|m| m.1).count() as u16,
                    retry_secs: t.retry_until.map(|u| (u - now).max(0) as u32).filter(|s| *s > 0),
                    ctx_pct: t.ctx_pct,
                    goal: t.goal.clone(),
                    lane: t.lane.clone(),
                }
            })
            .collect();
        order(&mut rows);
        rows
    }
}

/// Poll one source. A source that panics gives nothing this round and the others carry on.
pub(super) fn poll_source(s: &mut dyn Source, now: Secs) -> Polled {
    let kind = s.kind();
    let (program, obs) = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| (s.program(), s.poll(now))))
        .unwrap_or_else(|_| (super::source::EXTERNAL.to_string(), Vec::new()));
    (kind, program, obs)
}

/// Whether a card has run its course.
fn leaves(key: &str, e: &Entry, now: Secs, window: Secs, ask: &[String], own_id: bool) -> bool {
    let t = &e.track;
    if e.state == State::Done {
        return now - e.since > DONE_KEEP;
    }
    if let Some(dead) = t.dead_since() {
        return now - dead > DEAD_KEEP;
    }
    let quiet = t.idle_secs(now).map_or(now - e.since, |s| s as Secs);
    match e.source {
        SourceKind::Nexo => key == LOCAL_KEY && own_id && quiet > GHOST_KEEP,
        SourceKind::External => {
            let finished = t.turn_end.as_ref().is_some_and(|(_, tail)| !ends_in_question(tail, ask));
            quiet > if finished { window.min(FINISHED_KEEP) } else { window }
        }
    }
}

/// What a change of a row would show, to tell whether anything moved.
type Print = (
    Option<String>,
    Option<String>,
    Option<f64>,
    Option<(Secs, super::EvKind, u32)>,
    usize,
    Option<(u16, u16)>,
    Option<(u32, u32, Secs)>,
    Option<Secs>,
    Option<(Secs, u32)>,
    (Option<u8>, Option<String>, Option<LaneInfo>),
);

fn fingerprint(t: &AgentTrack) -> Print {
    (
        t.last_step.clone(),
        t.name.clone(),
        t.cost_usd,
        t.ribbon.back().map(|e| (e.at, e.kind, e.n)),
        t.inbox.len() * 2 + t.inbox.iter().filter(|m| m.1).count(),
        t.todo,
        t.tests,
        t.retry_until,
        t.tokens.back().copied(),
        (t.ctx_pct, t.goal.clone(), t.lane.clone()),
    )
}

/// Per-minute tokens of the last 24 minutes; events per minute when the session reports no usage.
fn spark(t: &AgentTrack, now: Secs) -> Vec<u32> {
    let minute = now.div_euclid(60);
    let mut v = vec![0u32; 24];
    if !t.tokens.is_empty() {
        for (m, n) in &t.tokens {
            let back = minute - m;
            if (0..24).contains(&back) {
                v[(23 - back) as usize] = *n;
            }
        }
    } else {
        for e in &t.ribbon {
            let back = minute - e.at.div_euclid(60);
            if (0..24).contains(&back) {
                v[(23 - back) as usize] += e.n;
            }
        }
    }
    if v.iter().all(|n| *n == 0) {
        v.clear();
    }
    v
}

/// Fold the mail observations of one source into the mail table; true when a row changed.
fn fold_mail(mails: &mut BTreeMap<String, MailRow>, o: &super::Observation) -> bool {
    let (id, stage, bytes) = match &o.kind {
        ObsKind::MsgOut { mail, summary, bytes, to } => {
            (mail.clone().unwrap_or_else(|| external_id(mails, summary, o.at, to)), Stage::Sent, *bytes)
        }
        ObsKind::MsgIn { mail, summary, held, from } => (
            mail.clone().unwrap_or_else(|| external_id(mails, summary, o.at, from)),
            if mail.is_none() {
                Stage::Delivered
            } else if *held {
                Stage::Held
            } else {
                Stage::Sent
            },
            0,
        ),
        ObsKind::MsgStage { mail, stage } => (mail.clone(), *stage, 0),
        _ => return false,
    };
    let is_stage = matches!(o.kind, ObsKind::MsgStage { .. });
    let row = mails.entry(id.clone()).or_insert_with(|| MailRow {
        id: id.clone(),
        from: String::new(),
        to: String::new(),
        summary: String::new(),
        stage,
        at: o.at,
        bytes: 0,
        n: 0,
    });
    let before = row.clone();
    match &o.kind {
        ObsKind::MsgOut { to, summary, .. } => {
            row.from = o.agent_key.clone();
            if row.to.is_empty() || !row.to.contains(['-', '.']) {
                row.to = to.clone();
            }
            row.summary = summary.clone();
        }
        ObsKind::MsgIn { from, summary, .. } => {
            row.to = o.agent_key.clone();
            if row.from.is_empty() {
                row.from = from.clone();
            }
            if row.summary.is_empty() {
                row.summary = summary.clone();
            }
        }
        _ => {}
    }
    if bytes > 0 {
        row.bytes = bytes;
    }
    if !is_stage || row.at == 0 {
        row.at = row.at.min(o.at);
    }
    if row.stage.advances_to(stage) {
        row.stage = stage;
    }
    let changed = *row != before;
    if changed {
        row.n = row.n.saturating_add(1);
    }
    while mails.len() > MAIL_KEEP {
        let Some(oldest) = mails.values().min_by_key(|m| m.at).map(|m| m.id.clone()) else { break };
        mails.remove(&oldest);
    }
    changed
}

/// An id for a mail another program's log tells of: the out and the in of one message, seen within 30 s with
/// the same summary, get the same id.
fn external_id(mails: &BTreeMap<String, MailRow>, summary: &str, at: Secs, _peer: &str) -> String {
    let h = input_hash(summary);
    if let Some(m) =
        mails.values().find(|m| m.id.starts_with("x-") && input_hash(&m.summary) == h && (m.at - at).abs() <= 30)
    {
        return m.id.clone();
    }
    format!("x-{h:x}-{at}")
}

/// The name a card shows: the session's name, else its folder, else the start of its key.
pub fn display_name(t: &AgentTrack) -> String {
    if let Some(n) = t.name.as_deref().filter(|n| !n.is_empty()) {
        return n.to_string();
    }
    if let Some(f) = t.cwd.as_deref().and_then(|c| Path::new(c).file_name()).and_then(|f| f.to_str()) {
        return f.to_string();
    }
    t.key.chars().take(8).collect()
}

/// Nexo sessions first, then by name; a sub-agent follows its parent.
pub fn order(rows: &mut Vec<AgentRow>) {
    rows.sort_by(|a, b| {
        (a.source, a.program.to_lowercase(), a.name.to_lowercase(), &a.key).cmp(&(
            b.source,
            b.program.to_lowercase(),
            b.name.to_lowercase(),
            &b.key,
        ))
    });
    let mut out: Vec<AgentRow> = Vec::with_capacity(rows.len());
    let mut rest: Vec<AgentRow> = std::mem::take(rows);
    let (kids, tops): (Vec<AgentRow>, Vec<AgentRow>) = rest.drain(..).partition(|r| r.parent.is_some());
    let mut kids = kids;
    for top in tops {
        let key = top.key.clone();
        out.push(top);
        let (mine, other): (Vec<AgentRow>, Vec<AgentRow>) =
            kids.drain(..).partition(|k| k.parent.as_deref() == Some(&key));
        out.extend(mine);
        kids = other;
    }
    out.extend(kids);
    *rows = out;
}

/// Where the sources look.
#[derive(Clone, Debug)]
pub struct Setup {
    pub logs_root: Option<PathBuf>,
    pub scan_hours: u64,
    /// The program that lists the other tool's running sessions, and its arguments.
    pub list_cmd: Option<(String, Vec<String>)>,
    pub list_every: Secs,
    pub poll_every_ms: u64,
}

impl Setup {
    /// The usual places on this machine. Nothing is created; a place that does not exist is skipped.
    pub fn detect(policy: &Policy) -> Setup {
        let home = nexo_core::paths::user_home();
        Setup {
            logs_root: home.map(|h| h.join(".claude").join("projects")),
            scan_hours: policy.scan_hours,
            list_cmd: Some(("claude".to_string(), vec!["agents".to_string(), "--json".to_string()])),
            list_every: 10,
            poll_every_ms: 1000,
        }
    }

    /// No external sources at all (tests, or a person who turned them off).
    pub fn none() -> Setup {
        Setup { logs_root: None, scan_hours: 12, list_cmd: None, list_every: 10, poll_every_ms: 1000 }
    }

    pub fn supervisor(&self, policy: Policy, nexo: NexoSource) -> Supervisor {
        let mut s = Supervisor::new(policy);
        s.nexo = Some(nexo.clone());
        s.add(Box::new(nexo));
        for src in self.other_tool_sources() {
            s.add(src);
        }
        // the other nexo sessions and the team lanes: from their heartbeats and state files under the person's own
        // folders, so only the setup that lists the other tool's sessions too (`detect`, this machine's) reads them; a
        // test setup with fake places never touches the real ones.
        if self.list_cmd.is_some() {
            for src in Self::fleet_sources() {
                s.add(src);
            }
        }
        s
    }

    /// What reads the other tool's sessions: its logs, and the program that lists the running ones.
    pub fn other_tool_sources(&self) -> Vec<Box<dyn super::source::Source>> {
        let mut out: Vec<Box<dyn super::source::Source>> = Vec::new();
        if let Some(root) = &self.logs_root {
            out.push(Box::new(JsonlSource::new(root.clone(), self.scan_hours)));
        }
        if let Some((prog, args)) = &self.list_cmd {
            out.push(Box::new(ListSource::new(prog.clone(), args.clone(), self.list_every)));
        }
        out
    }

    /// The cheap sources of the status bar's fleet chip: the other nexo sessions' heartbeats and the team's
    /// lane files, files only (the mail root is read when it exists).
    pub fn fleet_sources() -> Vec<Box<dyn super::source::Source>> {
        let mut out: Vec<Box<dyn super::source::Source>> = Vec::new();
        let root = nexo_core::mailbox::mail_root();
        if root.is_dir() {
            out.push(Box::new(LiveSource::new(root)));
        }
        out.push(Box::new(super::source_team::TeamSource::new()));
        out
    }
}

/// The wall clock in seconds.
pub fn now_secs() -> Secs {
    nexo_core::auth::now() as Secs
}

/// Where a [`Panel`] keeps its files and listens. The default has neither: nothing is written.
#[derive(Clone, Debug, Default)]
pub struct Options {
    /// The hook socket. If another supervisor already answers there, the panel forwards the person's
    /// actions to it instead of listening itself.
    pub socket: Option<PathBuf>,
    /// The folder of `audit.jsonl` and `state.json`.
    pub dir: Option<PathBuf>,
    /// Fail rather than forward when the socket is taken (the daemon).
    pub must_listen: bool,
}

impl Options {
    /// The usual places under the nexo data folder.
    pub fn detect() -> Options {
        Options {
            socket: Some(super::socket::default_path()),
            dir: Some(super::socket::default_dir()),
            must_listen: false,
        }
    }
}

/// What the polling thread, the socket thread and the panel share.
struct Core {
    sup: Mutex<Supervisor>,
    /// Held while the sources are being read, so a hook can wait for the round in flight.
    polling: Mutex<()>,
    version: AtomicU64,
    state_file: Option<PathBuf>,
}

impl Core {
    /// Poll every source and fold the result in. The sources run outside the lock a drawing frame wants.
    fn round(&self, now: Secs) {
        let _turn = self.polling.lock();
        let mut taken = self.sup.lock().map(|mut g| std::mem::take(&mut g.sources)).unwrap_or_default();
        let polled: Vec<Polled> = taken.iter_mut().map(|s| poll_source(s.as_mut(), now)).collect();
        if let Ok(mut g) = self.sup.lock() {
            // a source added while the round ran stays
            taken.append(&mut g.sources);
            g.sources = taken;
            g.fold(polled, now);
            self.after(&g, now);
        }
    }

    fn after(&self, g: &Supervisor, now: Secs) {
        if self.version.swap(g.version, Ordering::Relaxed) != g.version {
            if let Some(p) = &self.state_file {
                let _ = write_state(p, &g.rows(now), now);
            }
        }
    }

    fn handle(&self, req: super::socket::Request) -> super::socket::Reply {
        let now = now_secs();
        if matches!(&req, super::socket::Request::Hook { kind: super::socket::HookKind::Stop, .. }) {
            // the turn that just ended may not have been read yet
            self.round(now);
        }
        match self.sup.lock() {
            Ok(mut g) => {
                let r = g.handle(req, now);
                self.after(&g, now);
                r
            }
            Err(_) => super::socket::Reply::ok(serde_json::json!({})),
        }
    }
}

/// A supervisor polling in the background for as long as this handle lives.
pub struct Panel {
    core: Arc<Core>,
    /// Dropped with the panel: the polling thread sees the channel close and ends.
    _stop: std::sync::mpsc::Sender<()>,
    remote: Option<PathBuf>,
    _server: Option<super::socket::Server>,
}

impl Panel {
    /// Reads only: no socket, no files.
    pub fn start(setup: &Setup, policy: Policy, nexo: NexoSource) -> Panel {
        Panel::start_with(setup, policy, nexo, &Options::default()).expect("no socket to take")
    }

    pub fn start_with(setup: &Setup, policy: Policy, nexo: NexoSource, opts: &Options) -> std::io::Result<Panel> {
        let mut sup = setup.supervisor(policy, nexo);
        if let Some(d) = &opts.dir {
            sup.audit = Some(Audit::new(d.join("audit.jsonl")));
        }
        let core = Arc::new(Core {
            sup: Mutex::new(sup),
            polling: Mutex::new(()),
            version: AtomicU64::new(0),
            state_file: opts.dir.as_ref().map(|d| d.join("state.json")),
        });
        let (mut server, mut remote) = (None, None);
        if let Some(path) = &opts.socket {
            let c = core.clone();
            match super::socket::serve(path, Arc::new(move |r| c.handle(r))) {
                Ok(s) => server = Some(s),
                Err(e) if e.kind() == std::io::ErrorKind::AddrInUse && !opts.must_listen => remote = Some(path.clone()),
                Err(e) => return Err(e),
            }
        }
        // The thread sleeps once per period inside `recv_timeout`, not in short steps that check a flag, so an
        // idle panel wakes once a period instead of twenty times a second; dropping the panel closes the
        // channel and wakes the thread at once.
        let (stop, gone) = std::sync::mpsc::channel::<()>();
        let (c, every) = (core.clone(), std::time::Duration::from_millis(setup.poll_every_ms.max(100)));
        std::thread::spawn(move || {
            c.round(now_secs());
            while let Err(std::sync::mpsc::RecvTimeoutError::Timeout) = gone.recv_timeout(every) {
                c.round(now_secs());
            }
        });
        Ok(Panel { core, _stop: stop, remote, _server: server })
    }

    pub fn version(&self) -> u64 {
        self.core.version.load(Ordering::Relaxed)
    }

    /// The mails between sessions from `since` on, newest last (at most 40), one row per mail.
    pub fn mail_feed(&self, since: Secs) -> Vec<MailRow> {
        self.core.sup.lock().map(|g| g.mail_feed(since)).unwrap_or_default()
    }

    /// Add a source to a panel that is already polling.
    pub fn add_source(&self, source: Box<dyn Source>) {
        if let Ok(mut g) = self.core.sup.lock() {
            g.add(source);
        }
    }

    pub fn rows(&self, now: Secs) -> Vec<AgentRow> {
        self.core.sup.lock().map(|g| g.rows(now)).unwrap_or_default()
    }

    /// Let the supervisor ask a model (only used if the policy has a `[model]` section).
    pub fn set_judge(&self, judge: std::sync::Arc<dyn super::model::Judge>) {
        if let Ok(mut g) = self.core.sup.lock() {
            g.set_judge(judge);
        }
    }

    /// News for the policy tab: the errors of loading the policy, why a model is not in use.
    pub fn set_notes(&self, notes: Vec<String>) {
        if let Ok(mut g) = self.core.sup.lock() {
            g.notes = notes;
            g.version += 1;
            self.core.version.store(g.version, Ordering::Relaxed);
        }
    }

    /// The effective policy as lines of text, then the notes, then the model's spend of this hour.
    pub fn policy_lines(&self) -> Vec<String> {
        let now = now_secs();
        let Ok(mut g) = self.core.sup.lock() else { return Vec::new() };
        let mut out: Vec<String> = Vec::new();
        for n in &g.notes {
            out.push(format!("! {n}"));
        }
        match g.model_usage(now) {
            Some((usd, calls, cap_usd, cap_calls)) => {
                out.push(format!("model this hour: ${usd:.3} of ${cap_usd:.2} · {calls} of {cap_calls} calls"));
            }
            None if g.policy.model.is_some() => out.push("model: named in the policy but not in use".into()),
            None => out.push("model: none (rules only, no network)".into()),
        }
        out.push(String::new());
        match toml::to_string_pretty(&g.policy) {
            Ok(t) => out.extend(t.lines().map(String::from)),
            Err(e) => out.push(format!("! cannot show the policy: {e}")),
        }
        out
    }

    /// Whether every session is paused.
    pub fn paused_all(&self) -> bool {
        self.core.sup.lock().map(|g| g.paused_all).unwrap_or(false)
    }

    /// The text a nudge to this session starts from.
    pub fn template(&self, key: &str) -> String {
        self.core.sup.lock().map(|g| g.template(key, now_secs())).unwrap_or_default()
    }

    /// Queue the person's nudge for the session's next stop.
    pub fn nudge(&self, key: &str, text: &str) -> Result<(), String> {
        let owns = self
            .core
            .sup
            .lock()
            .map_err(|_| "supervisor unavailable".to_string())?
            .nexo
            .as_ref()
            .is_some_and(|n| n.owns(key));
        if owns || self.remote.is_none() {
            let mut g = self.core.sup.lock().map_err(|_| "supervisor unavailable".to_string())?;
            let res = g.queue_manual(key, text, now_secs());
            self.core.version.store(g.version, Ordering::Relaxed);
            return res;
        }
        let p = self.remote.as_ref().unwrap();
        let req = super::socket::Request::Nudge { key: key.into(), text: text.into() };
        let reply = super::socket::ask(p, &req, super::socket::HOOK_TIMEOUT)
            .ok_or_else(|| "supervisor did not answer; delivery is unknown".to_string())?;
        if reply.ok {
            Ok(())
        } else {
            Err(reply.out.as_str().unwrap_or("supervisor rejected message").to_string())
        }
    }

    /// Pause (or resume) one session, or all of them.
    pub fn pause(&self, key: Option<&str>, on: bool) {
        if let Ok(mut g) = self.core.sup.lock() {
            g.set_pause(key, on, now_secs());
            self.core.version.store(g.version, Ordering::Relaxed);
        }
        if let Some(p) = &self.remote {
            let req = super::socket::Request::Pause { key: key.map(String::from), on };
            let _ = super::socket::ask(p, &req, super::socket::HOOK_TIMEOUT);
        }
    }

    /// True when another process owns the hook socket and this panel forwards to it.
    pub fn is_remote(&self) -> bool {
        self.remote.is_some()
    }
}

/// Write the rows to `path` as JSON, atomically (a reader sees the old file or the new one, never half).
pub fn write_state(path: &Path, rows: &[AgentRow], now: Secs) -> std::io::Result<()> {
    let items: Vec<serde_json::Value> = rows
        .iter()
        .map(|r| {
            serde_json::json!({
                "key": r.key, "name": r.name, "source": r.source.label(), "program": r.program, "state": r.state.label(),
                "since": r.since, "idle_secs": r.idle_secs, "last_step": r.last_step,
                "cost_usd": r.cost_usd, "model": r.model, "cwd": r.cwd, "parent": r.parent, "paused": r.paused,
                "last_action": r.last_action.as_ref().map(|(t, at)| serde_json::json!({"text": t, "at": at})),
            })
        })
        .collect();
    let doc = serde_json::json!({ "at": now, "agents": items });
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let tmp = path.with_extension(format!("json.{}.tmp", std::process::id()));
    std::fs::write(&tmp, serde_json::to_vec_pretty(&doc)?)?;
    std::fs::rename(&tmp, path)
}

impl std::fmt::Debug for Panel {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Panel").field("version", &self.version()).finish()
    }
}
