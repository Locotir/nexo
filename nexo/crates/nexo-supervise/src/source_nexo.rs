//! The nexo events adapter: turns this program's own [`AgentEvent`]s and background jobs into observations.
//! The interface (or any host) feeds events in through a [`NexoSource`] handle; the supervisor drains the same
//! handle as a [`Source`]. A sub-agent is keyed `parent.child`.

use std::collections::{HashMap, VecDeque};
use std::sync::{Arc, Mutex};

use nexo_core::agent::{AgentEvent, TurnEnd};
use nexo_core::jobs::{JobKind, JobStatus};
use nexo_core::mail::Stage;
use nexo_core::permission::PermissionMode;

use super::events::{after_command, Ev, EvDetail, EvKind};
use super::source::{one_line, tail, tool_name, tool_step, Source, SourceKind, STEP_CHARS};
use super::{input_hash, ObsKind, Observation, Secs};

const TAIL: usize = 300;
/// Observations kept while nobody drains them.
const QUEUE_MAX: usize = 4096;
const OUTBOX_MAX: usize = 8;
/// Characters of a mail's summary kept for the card.
const MAIL_SUMMARY: usize = 80;
/// Key of the session before it says its id.
pub const LOCAL_KEY: &str = "this-session";

#[derive(Default)]
struct Inner {
    key: Option<String>,
    queue: VecDeque<Observation>,
    /// Tool calls waiting for their result: call id to (name, input hash).
    calls: HashMap<String, (String, u64)>,
    text: String,
    cost: f64,
    model: Option<String>,
    /// The model's context window in tokens, for the share of it the next call fills.
    window: Option<u64>,
    /// Sub-agents still running, by key.
    running: Vec<String>,
    /// What the supervisor wants delivered to this session, oldest first.
    outbox: VecDeque<Nudge>,
    /// The next turn is the supervisor's resume after a check-in, not the person's.
    nudge_turn: bool,
    /// The next turn starts from mail of another session, not from the person.
    mail_turn: bool,
    /// Shell commands waiting for their result: call id to command.
    cmds: HashMap<String, String>,
}

impl Inner {
    fn key(&self) -> String {
        self.key.clone().unwrap_or_else(|| LOCAL_KEY.to_string())
    }
}

/// Something the supervisor wants said to a live session. A `manual` one is a message the person typed in the
/// panel: it goes in as their own message. Any other is evidence for the session's check-in, which asks its
/// own model whether the task is finished and shows nothing in the conversation.
#[derive(Clone, Debug, PartialEq)]
pub struct Nudge {
    pub key: String,
    pub text: String,
    pub manual: bool,
}

/// A handle shared by the host that feeds events and the supervisor that reads them.
#[derive(Clone, Default)]
pub struct NexoSource {
    inner: Arc<Mutex<Inner>>,
}

impl NexoSource {
    pub fn new() -> NexoSource {
        NexoSource::default()
    }

    /// Fold one event in.
    pub fn observe(&self, ev: &AgentEvent, now: Secs) {
        let Ok(mut g) = self.inner.lock() else { return };
        // Fast-path high-frequency sub-agent streaming deltas: coalesce in-place per sub-agent per second
        // so 25 streaming sub-agents never overflow `QUEUE_MAX` or evict real tool/turn observations.
        if let AgentEvent::SubDelta { id, text } = ev {
            if let Some(job) = id.rsplit_once('#').and_then(|(_, n)| n.parse::<u32>().ok()) {
                let cleaned = one_line(text, STEP_CHARS);
                if !cleaned.is_empty() {
                    let agent_key = format!("{}.{}", g.key(), job);
                    if let Some(existing) = g.queue.iter_mut().rev().take(64).find(|o| {
                        o.at == now
                            && o.agent_key == agent_key
                            && matches!(o.kind, ObsKind::Step { .. })
                    }) {
                        existing.kind = ObsKind::Step { text: cleaned };
                        return;
                    }
                    if g.queue.len() >= QUEUE_MAX {
                        g.queue.pop_front();
                    }
                    g.queue.push_back(Observation {
                        agent_key,
                        at: now,
                        kind: ObsKind::Step { text: cleaned },
                    });
                }
            }
            return;
        }
        let obs = translate(&mut g, ev, now);
        for o in obs {
            // a stream of text deltas is one sign of life per second
            let same = o.kind == ObsKind::Activity
                && g.queue
                    .back()
                    .is_some_and(|b| b.kind == ObsKind::Activity && b.agent_key == o.agent_key && b.at == o.at);
            if same {
                continue;
            }
            if g.queue.len() >= QUEUE_MAX {
                g.queue.pop_front();
            }
            g.queue.push_back(o);
        }
    }

    /// True only for the current host session, not an observed or stale session.
    pub fn owns(&self, key: &str) -> bool {
        self.inner.lock().map(|g| g.key() == key).unwrap_or(false)
    }

    /// Queue for this host only; never evict an earlier message silently.
    pub fn send_nudge(&self, key: &str, text: &str, manual: bool) -> Result<(), String> {
        let mut g = self.inner.lock().map_err(|_| "session message queue unavailable".to_string())?;
        if g.key() != key {
            return Err("destination is not this live session".into());
        }
        if g.outbox.len() >= OUTBOX_MAX {
            return Err("session message queue is full".into());
        }
        g.outbox.push_back(Nudge { key: key.to_string(), text: text.to_string(), manual });
        Ok(())
    }

    /// Drop messages addressed to a previous session after a session switch.
    pub fn take_nudges(&self) -> Vec<Nudge> {
        let Ok(mut g) = self.inner.lock() else { return Vec::new() };
        let key = g.key();
        g.outbox.drain(..).filter(|n| n.key == key).collect()
    }

    /// Whether a nudge waits for delivery.
    pub fn has_nudges(&self) -> bool {
        self.inner.lock().map(|g| !g.outbox.is_empty()).unwrap_or(false)
    }
}

fn translate(g: &mut Inner, ev: &AgentEvent, now: Secs) -> Vec<Observation> {
    let key = g.key();
    let mk = |kind: ObsKind| Observation { agent_key: key.clone(), at: now, kind };
    let mut out = Vec::new();
    // a sub-agent is alive while its parent works
    let busy = |g: &Inner, out: &mut Vec<Observation>| {
        for k in &g.running {
            out.push(Observation { agent_key: k.clone(), at: now, kind: ObsKind::Activity });
        }
    };
    match ev {
        AgentEvent::Ready { session_id, model, cwd, permission_mode, .. } => {
            g.key = Some(session_id.clone());
            g.model = Some(model.clone());
            let k = session_id.clone();
            let mk2 = |kind: ObsKind| Observation { agent_key: k.clone(), at: now, kind };
            let mode = if *permission_mode == PermissionMode::Auto { "bypassPermissions" } else { "ask" };
            out.push(mk2(ObsKind::Meta {
                name: None,
                cwd: Some(cwd.display().to_string()),
                permission_mode: Some(mode.to_string()),
            }));
            // opening a session is not work: it stays idle until the person sends something
            out.push(mk2(ObsKind::Spend { usd: g.cost, model: g.model.clone() }));
        }
        AgentEvent::SessionChanged { session_id, title } => {
            g.key = Some(session_id.clone());
            let name = (!title.is_empty()).then(|| title.clone());
            out.push(Observation {
                agent_key: session_id.clone(),
                at: now,
                kind: ObsKind::Meta { name, cwd: None, permission_mode: None },
            });
        }
        AgentEvent::PermissionModeChanged { mode } => {
            let m = if *mode == PermissionMode::Auto { "bypassPermissions" } else { "ask" };
            out.push(mk(ObsKind::Meta { name: None, cwd: None, permission_mode: Some(m.to_string()) }));
        }
        AgentEvent::ModelChanged { model, .. } => {
            g.model = Some(model.clone());
            out.push(mk(ObsKind::Spend { usd: g.cost, model: g.model.clone() }));
        }
        AgentEvent::History { message, .. }
            if message.role == nexo_core::message::Role::User
                && message.text().trim() == nexo_core::agent::SUPERVISOR_RESUME_MARK =>
        {
            g.nudge_turn = true;
        }
        AgentEvent::TurnStart { .. } => {
            g.text.clear();
            let by_mail = std::mem::take(&mut g.mail_turn);
            let by_supervisor = std::mem::take(&mut g.nudge_turn) || by_mail;
            out.push(mk(if by_supervisor { ObsKind::Activity } else { ObsKind::UserInput }));
        }
        AgentEvent::TextDelta { text } => {
            g.text.push_str(text);
            if g.text.chars().count() > TAIL * 2 {
                g.text = tail(&nexo_core::redact::redact(&g.text), TAIL);
            }
            out.push(mk(ObsKind::Activity));
        }
        AgentEvent::ReasoningDelta { .. } => {
            out.push(mk(ObsKind::Activity));
            out.push(mk(ObsKind::Ev(Ev::new(now, EvKind::Thinking))));
        }
        AgentEvent::AssistantStart | AgentEvent::ToolProgress { .. } => {
            out.push(mk(ObsKind::Activity));
        }
        AgentEvent::ToolCall { id, name, args, summary } => {
            g.calls.insert(id.clone(), (name.clone(), input_hash(&args.to_string())));
            if g.calls.len() > 512 {
                g.calls.clear();
            }
            if let Some(c) = args.get("command").and_then(|c| c.as_str()) {
                if g.cmds.len() > 64 {
                    g.cmds.clear();
                }
                g.cmds.insert(id.clone(), c.to_string());
            }
            let text = if summary.is_empty() {
                tool_step(name, args)
            } else {
                format!("{}  {}", tool_name(name), one_line(summary, STEP_CHARS))
            };
            out.push(mk(ObsKind::Step { text }));
            out.push(mk(ObsKind::ToolPending { name: name.clone() }));
            busy(g, &mut out);
        }
        AgentEvent::ToolDone { id, output, .. } => {
            let (name, hash) = g.calls.remove(id).unwrap_or_else(|| ("tool".to_string(), 0));
            out.push(mk(ObsKind::ToolResult { name, input_hash: hash, is_error: output.is_error }));
            if let Some(cmd) = g.cmds.remove(id) {
                if let Some(ev) = after_command(&cmd, &output.content, output.is_error, now) {
                    out.push(mk(ObsKind::Ev(ev)));
                }
            }
            busy(g, &mut out);
        }
        AgentEvent::PermissionAsk { request } => {
            out.push(mk(ObsKind::PermissionPending { tool: request.tool.clone() }))
        }
        AgentEvent::PermissionResolved { .. } => out.push(mk(ObsKind::PermissionResolved)),
        AgentEvent::Question { .. } => out.push(mk(ObsKind::AskPending)),
        AgentEvent::QuestionResolved { .. } => out.push(mk(ObsKind::AskResolved)),
        AgentEvent::Usage { cost_usd, call, .. } => {
            g.cost = *cost_usd;
            if call.output > 0 {
                let n = call.output.min(u32::MAX as u64) as u32;
                out.push(mk(ObsKind::Ev(Ev::with(now, EvKind::Cost, EvDetail::Tokens(n)))));
            }
            out.push(mk(ObsKind::Spend { usd: g.cost, model: g.model.clone() }));
            out.push(mk(ObsKind::Activity));
        }
        AgentEvent::TurnEnd { reason } => {
            let t = tail(&nexo_core::redact::redact(&g.text), TAIL);
            if *reason == TurnEnd::Error {
                out.push(mk(ObsKind::SystemError));
            }
            out.push(mk(ObsKind::TurnEnd { last_text_tail: t }));
        }
        AgentEvent::Sub { id, item } => {
            // The run id ends in the job number the panel's rows use. A run that has not said it yet
            // has no card to write on, so the line waits for the next item.
            if let Some(job) = id.rsplit_once('#').and_then(|(_, n)| n.parse::<u32>().ok()) {
                if let Some(text) = sub_line(item) {
                    let key = format!("{}.{}", g.key(), job);
                    out.push(Observation { agent_key: key.clone(), at: now, kind: ObsKind::Step { text } });
                    out.push(Observation { agent_key: key, at: now, kind: ObsKind::Activity });
                }
            }
        }
        AgentEvent::SubDelta { id, text } => {
            if let Some(job) = id.rsplit_once('#').and_then(|(_, n)| n.parse::<u32>().ok()) {
                let text = one_line(text, STEP_CHARS);
                if !text.is_empty() {
                    out.push(Observation {
                        agent_key: format!("{}.{}", g.key(), job),
                        at: now,
                        kind: ObsKind::Step { text },
                    });
                }
            }
        }
        AgentEvent::SubState { info } => {
            // Run IDs end in the job number used by panel rows. Do not guess a target
            // from the parent session or a profile when the runner has not resolved it.
            if let (Some(job), Some(provider), Some(model)) = (
                info.id.rsplit_once('#').and_then(|(_, n)| n.parse::<u32>().ok()),
                info.provider.as_ref(),
                info.model.as_ref(),
            ) {
                out.push(Observation {
                    agent_key: format!("{}.{}", g.key(), job),
                    at: now,
                    kind: ObsKind::Spend { usd: info.cost_usd, model: Some(format!("{provider}/{model}")) },
                });
            }
        }
        AgentEvent::Jobs { jobs } => {
            let parent = g.key();
            for j in jobs.iter().filter(|j| j.kind == JobKind::Agent) {
                let k = format!("{parent}.{}", j.id);
                let mk3 = |kind: ObsKind| Observation { agent_key: k.clone(), at: now, kind };
                out.push(mk3(ObsKind::Meta { name: Some(one_line(&j.label, 40)), cwd: None, permission_mode: None }));
                if j.status == JobStatus::Running {
                    out.push(mk3(ObsKind::Activity));
                    if !g.running.contains(&k) {
                        out.push(Observation {
                            agent_key: parent.clone(),
                            at: now,
                            kind: ObsKind::Ev(Ev::new(now, EvKind::SubSpawn)),
                        });
                        g.running.push(k.clone());
                    }
                } else {
                    out.push(mk3(ObsKind::Done));
                    if g.running.contains(&k) {
                        out.push(Observation {
                            agent_key: parent.clone(),
                            at: now,
                            kind: ObsKind::Ev(Ev::new(now, EvKind::SubDone)),
                        });
                    }
                    g.running.retain(|r| r != &k);
                }
            }
        }
        AgentEvent::MailSent { id, to, summary, bytes, .. } => {
            out.push(mk(ObsKind::MsgOut {
                to: to.clone(),
                mail: Some(id.clone()),
                summary: one_line(summary, MAIL_SUMMARY),
                bytes: *bytes,
            }));
        }
        AgentEvent::MailArrived { id, from, summary, held, .. } => {
            out.push(mk(ObsKind::MsgIn {
                from: from.clone(),
                mail: Some(id.clone()),
                summary: one_line(summary, MAIL_SUMMARY),
                held: *held,
            }));
        }
        AgentEvent::MailDelivered { ids } => {
            g.mail_turn = true;
            for id in ids {
                out.push(mk(ObsKind::MsgStage { mail: id.clone(), stage: Stage::Delivered }));
            }
        }
        AgentEvent::MailRead { ids } => {
            for id in ids {
                out.push(mk(ObsKind::MsgStage { mail: id.clone(), stage: Stage::Read }));
            }
        }
        AgentEvent::MailStage { id, stage } => {
            out.push(mk(ObsKind::MsgStage { mail: id.clone(), stage: *stage }));
        }
        AgentEvent::ModelLimits { context_window, .. } => g.window = context_window.map(u64::from),
        AgentEvent::Context { view_tokens, .. } => {
            if let Some(w) = g.window.filter(|w| *w > 0) {
                let pct = (view_tokens.saturating_mul(100) / w).min(100) as u8;
                out.push(mk(ObsKind::Ctx { pct }));
            }
        }
        AgentEvent::Goal { text, .. } => {
            let text = text.as_deref().map(|t| one_line(t, 80)).filter(|t| !t.is_empty());
            out.push(mk(ObsKind::Goal { text }));
        }
        AgentEvent::Compacted { .. } => out.push(mk(ObsKind::Ev(Ev::new(now, EvKind::Compact)))),
        AgentEvent::Retrying { wait_secs, rate_limit, .. } => {
            let kind = if *rate_limit { EvKind::RateLimit } else { EvKind::Retry };
            out.push(mk(ObsKind::Ev(Ev::with(now, kind, EvDetail::Wait { secs: *wait_secs }))));
        }
        AgentEvent::TodoChanged { done, total } => {
            out.push(mk(ObsKind::Ev(Ev::with(now, EvKind::Todo, EvDetail::Progress { done: *done, total: *total }))));
        }
        _ => {}
    }
    out
}

/// One short line of what a sub-agent just did, from the item it already keeps. Mail and the task it
/// was given are not a step: the card already shows the task as its name.
fn sub_line(item: &nexo_core::subs::SubItem) -> Option<String> {
    use nexo_core::subs::SubItem;
    let text = match item {
        SubItem::Call { name, summary, .. } => {
            let name = tool_name(name);
            if summary.trim().is_empty() {
                name
            } else {
                format!("{name}  {}", one_line(summary, STEP_CHARS))
            }
        }
        SubItem::Text { text } => one_line(text, STEP_CHARS),
        SubItem::Result { ok: false, output, .. } => format!("failed  {}", one_line(output, STEP_CHARS)),
        SubItem::Task { .. } | SubItem::Person { .. } | SubItem::Parent { .. } | SubItem::Result { .. } => {
            return None;
        }
    };
    (!text.is_empty()).then_some(text)
}

impl Source for NexoSource {
    fn id(&self) -> &str {
        "nexo-events"
    }

    fn kind(&self) -> SourceKind {
        SourceKind::Nexo
    }

    fn poll(&mut self, _now: Secs) -> Vec<Observation> {
        self.inner.lock().map(|mut g| std::mem::take(&mut g.queue).into_iter().collect()).unwrap_or_default()
    }
}

#[cfg(test)]
mod nudge_tests {
    use super::*;

    #[test]
    fn a_nudge_is_taken_once_and_a_resume_turn_is_not_the_persons() {
        let s = NexoSource::new();
        assert!(!s.has_nudges());
        s.send_nudge(LOCAL_KEY, "go on", false).unwrap();
        assert!(s.has_nudges());
        assert_eq!(s.take_nudges(), vec![Nudge { key: LOCAL_KEY.into(), text: "go on".into(), manual: false }]);
        assert!(s.take_nudges().is_empty());
        let mut me = s.clone();
        let resume = nexo_core::message::Message::user(nexo_core::agent::SUPERVISOR_RESUME_MARK);
        s.observe(&AgentEvent::History { index: 4, message: resume }, 9);
        s.observe(&AgentEvent::TurnStart { turn: 1 }, 10);
        let obs = me.poll(11);
        assert!(obs.iter().all(|o| o.kind != ObsKind::UserInput), "{obs:?}");
        s.observe(&AgentEvent::TurnStart { turn: 2 }, 20);
        assert!(me.poll(21).iter().any(|o| o.kind == ObsKind::UserInput), "the person's turn counts again");
    }

    #[test]
    fn a_sub_agent_call_lands_on_its_own_row_and_a_note_wins() {
        use nexo_core::subs::SubItem;
        let s = NexoSource::new();
        let mut me = s.clone();
        s.observe(
            &AgentEvent::Ready {
                session_id: "s1".into(),
                provider: "p".into(),
                model: "m".into(),
                cwd: "/w".into(),
                permission_mode: PermissionMode::Ask,
            },
            1,
        );
        let call =
            SubItem::Call { id: "c".into(), name: "bash".into(), summary: "rm -rf build".into(), args: "{}".into() };
        s.observe(&AgentEvent::Sub { id: "run#7".into(), item: call }, 2);
        let step = |k: &ObsKind| matches!(k, ObsKind::Step { text } if text.contains("rm -rf build"));
        assert!(me.poll(3).iter().any(|o| o.agent_key == "s1.7" && step(&o.kind)));
        // no job number yet: nothing to attach the line to
        s.observe(&AgentEvent::Sub { id: "bare".into(), item: SubItem::Text { text: "x".into() } }, 4);
        assert!(me.poll(5).is_empty());
        s.observe(
            &AgentEvent::Sub {
                id: "run#7".into(),
                item: SubItem::Text { text: "iOS: deleted the builds folder".into() },
            },
            6,
        );
        let got = me.poll(7);
        assert!(got
            .iter()
            .any(|o| matches!(&o.kind, ObsKind::Step { text } if text == "iOS: deleted the builds folder")));
    }

    #[test]
    fn queue_is_bound_to_session_and_never_evicts() {
        let s = NexoSource::new();
        assert!(s.send_nudge("other", "wrong", true).is_err());
        for _ in 0..OUTBOX_MAX {
            s.send_nudge(LOCAL_KEY, "keep", true).unwrap();
        }
        assert!(s.send_nudge(LOCAL_KEY, "overflow", true).is_err());
        assert_eq!(s.take_nudges().len(), OUTBOX_MAX);
        s.send_nudge(LOCAL_KEY, "stale", true).unwrap();
        s.observe(&AgentEvent::SessionChanged { session_id: "new".into(), title: String::new() }, 1);
        assert!(s.take_nudges().is_empty());
        assert!(s.send_nudge(LOCAL_KEY, "wrong", true).is_err());
        s.send_nudge("new", "right", true).unwrap();
        assert_eq!(s.take_nudges()[0].text, "right");
    }

    #[test]
    fn opening_a_session_is_not_work() {
        let s = NexoSource::new();
        let mut me = s.clone();
        let ready = AgentEvent::Ready {
            session_id: "s1".into(),
            provider: "p".into(),
            model: "m".into(),
            cwd: "/w".into(),
            permission_mode: PermissionMode::Ask,
        };
        s.observe(&ready, 5);
        let obs = me.poll(6);
        assert!(!obs.is_empty(), "the session still gets its card");
        assert!(obs.iter().all(|o| !o.kind.is_sign_of_life()), "{obs:?}");
    }
}
