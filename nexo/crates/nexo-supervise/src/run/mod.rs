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

mod fold;
#[cfg(test)]
mod lifecycle_tests;
#[cfg(test)]
mod tests;
pub use fold::*;
mod panel;
pub use panel::*;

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
