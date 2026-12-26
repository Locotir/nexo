//! Part of the agent loop; see the parent module.

use super::*;

mod context;
pub(super) use context::*;
mod wait;
pub(super) use wait::*;

/// Facts about active goal work, sent with each request without changing the goal.
pub(super) fn goal_note(st: &State) -> Option<String> {
    st.goal.as_ref()?;
    let (counts, idle) = if st.goal_state.is_active() {
        // an active goal's work that brings nothing new: the plain facts of it, in place of a generic note
        let idle = st.goal_idle.facts().map(|f| format!("[nexo, not the person: goal work: {f}]"));
        (st.goal_counts.line(st.goal_round, st.cost), idle)
    } else {
        (None, None)
    };
    let lines: Vec<String> = counts.into_iter().chain(idle).collect();
    (!lines.is_empty()).then(|| lines.join("\n"))
}

/// Takes the person's words out of the goal request of `messages`: in each user text whose goal request is
/// `[goal set] <words>`, that request becomes `[goal set]`, and what nexo put around it (notes before, the start note
/// and files after) stays. The system prompt holds the words for the goal's life (`goal_words`), so a request carries
/// them once. Only the request changes: the history, the session file, compaction and the curator keep the words. An
/// earlier goal's request has other words and stays whole. A compaction's summary keeps the request as a part of its
/// own (`[request] [goal set] <words>`), which becomes `[request] [goal set]` the same way.
pub(super) fn bare_goal_set(messages: &mut [Message], words: &str) -> bool {
    let whole = format!("{GOAL_SET_MARK} {words}");
    let mut changed = false;
    let said = |m: &Message| m.role == Role::User && m.text().contains(&whole); // a message that is changed is copied
    for part in messages.iter_mut().filter(|m| said(m)).flat_map(|m| m.content.iter_mut()) {
        let Part::Text { text } = part else { continue };
        if text.strip_prefix(crate::compact::REQUEST) == Some(whole.as_str()) {
            *text = format!("{}{GOAL_SET_MARK}", crate::compact::REQUEST);
            changed = true;
            continue;
        }
        let found = nexo_core::agent::goal_mark_at(text.as_str()).zip(nexo_core::agent::goal_request(text.as_str()));
        if let Some((at, request)) = found.filter(|(_, request)| *request == whole) {
            let end = at + request.len();
            text.replace_range(at..end, GOAL_SET_MARK);
            changed = true;
        }
    }
    changed
}

/// Tells the interface the goal, its round and its state.
pub(super) fn emit_goal(st: &State) {
    // the log goes first: the interface has it when the goal it belongs to arrives
    if st.goal.is_some() {
        emit(&st.events, AgentEvent::GoalLog(goal_log(st)));
    }
    let text = goal_words(st).map(str::to_string).or_else(|| st.goal.clone());
    let event = AgentEvent::Goal { text, round: st.goal_round, max: goal_rounds(), state: st.goal_state.clone() };
    emit(&st.events, event);
}

/// Moves the goal to `to`, saves it with the session (a resumed session finds it as it was) and
/// says why. The rounds start over: a goal that runs again gets all of them.
pub(super) fn goal_to(st: &mut State, to: GoalState, say: String) {
    goal_to_summary(st, to, say, "");
}

pub(super) fn goal_to_summary(st: &mut State, to: GoalState, say: String, summary: &str) {
    // a reason (see `goal_waits`) belongs to a waiting goal only
    if to != GoalState::Waiting {
        st.goal_wait = None;
    }
    // a wait to ask again belongs to the goal as it was
    st.goal_sleep = None;
    st.goal_tries = GoalTries::default();
    st.goal_state = to.clone();
    st.goal_round = 0;
    // a goal that runs again (resumed, or with the person's answer) starts with all its reading tools
    if to.is_active() {
        st.goal_idle = GoalIdle::default();
        st.goal_counts = GoalCounts::new(st.cost);
    }
    // every pause is remembered with its time and reason (Esc, a guard, a limit, an error), for the goal panel
    if let GoalState::Paused(why) = &to {
        remember_stop(&mut st.goal_log.stops, why);
    }
    let saved = match to {
        GoalState::Waiting => st.session.record_goal_wait(st.goal_wait.clone(), st.goal_log.progress()),
        to => st.session.record_goal_state(to, st.goal_log.progress()),
    };
    if let Err(e) = saved {
        notice(&st.events, Level::Warn, format!("cannot save the goal: {e}"));
    }
    // nothing to say: the screen shows the change already (the reply's own mark, the goal chip)
    if !say.is_empty() {
        notice(&st.events, Level::Info, say);
    }
    project_sync::send_state(st, summary);
    emit_goal(st);
}

/// The goal waits for the person, and `why` says what they must answer or do: it is saved with the goal and
/// shown beside the waiting state.
pub(super) fn goal_waits(st: &mut State, why: &str, say: String) {
    let why = why.trim();
    st.goal_wait = (!why.is_empty()).then(|| why.to_string());
    goal_to(st, GoalState::Waiting, say);
}

/// A message of the person starts a turn: a goal waiting for their answer has it, and runs again.
pub(super) fn person_spoke(st: &mut State) {
    st.checked_in = false;
    // the person is back: what waited for them may start again
    st.held = false;
    // what the person says is news: the goal's work counts its progress from here
    st.goal_idle = GoalIdle::default();
    // only a person's message gives a request its checkpoints back: a goal's rounds, a mail or a job's end do not
    st.ck_used = 0;
    st.goal_tries = GoalTries::default();
    if st.goal.is_some() && st.goal_state == GoalState::Waiting {
        goal_to(st, GoalState::Active, String::new());
    }
}

/// What a turn's end does to an active goal, before anything else runs: met, waiting for the
/// person, or paused because the turn did not end on its own (Esc, an error or spend limit, the
/// tool-round limit). A failure that passes by itself is waited out instead (see [`goal_failed`]). A goal that is not
/// active stays as it is.
///
/// A goal set or resumed while the turn ran is not judged by that turn's reply, which was written before the model
/// knew of it. Enter on a queued message (`run_queue`) stops the turn to run that message at once: the goal goes on
/// after it, so it is not paused.
pub(super) async fn goal_settle(state: &Shared, reason: TurnEnd, run_queue: bool) {
    let mut st = state.lock().await;
    let unread = std::mem::take(&mut st.goal_unread);
    let typed = std::mem::take(&mut st.goal_typed);
    if st.goal.is_none() || !st.goal_state.is_active() {
        return;
    }
    if reason == TurnEnd::Interrupted && run_queue && !st.inbox.is_empty() {
        return;
    }
    let paused = |why: &str| GoalState::Paused(why.to_string());
    let (to, say) = match reason {
        TurnEnd::Interrupted => (paused("interrupted"), "goal paused: interrupted · /goal resume goes on".to_string()),
        TurnEnd::Error => match goal_failed(&mut st) {
            Some((why, say)) => (GoalState::Paused(why), say),
            None => {
                // the turn goes on after the wait: what was true of it still is
                (st.goal_unread, st.goal_typed) = (unread, typed);
                return;
            }
        },
        TurnEnd::MaxTurns => match st.ck_stop.take().or_else(|| st.goal_idle.facts()) {
            // a guard that stopped work bringing nothing new: the person gets the facts of it
            Some(why) => (paused(&why), format!("goal paused: {why} · /goal resume goes on")),
            None => (
                paused("the tool-round limit (agent.max_turns)"),
                "goal paused: the turn reached the tool-round limit (agent.max_turns) · /goal resume goes on"
                    .to_string(),
            ),
        },
        TurnEnd::Done => {
            // a goal whose own request has not gone yet is not what any reply answers
            if unread || st.goal_pending.is_some() {
                return;
            }
            let from = st.turn_start.min(st.history.len());
            let last = st.history[from..]
                .iter()
                .rev()
                .find(|m| m.role == Role::Assistant)
                .map(Message::text)
                .unwrap_or_default();
            if goal_done(&last) {
                goal_to_summary(
                    &mut st,
                    GoalState::Done,
                    "goal met · /goal resume reopens it, /goal off clears it".to_string(),
                    &last,
                );
                return;
            } else if goal_wait(&last) {
                // the reply ends in a question: a continuation would talk over the person, so it waits for them
                // (the model should call `goal` with `wait`; this is the net under it)
                st.goal_wait = Some("the reply ends with a question".to_string());
                (GoalState::Waiting, String::new())
            } else if (typed || st.person_at > st.turn_start) && answered_in_words(&st) {
                // the person wrote during the round (their words joined it, or ran right after it) and the model
                // answered them in words (a stop, a question): a continuation would talk over them, so the goal
                // waits for their next message
                st.goal_wait = Some("you wrote during the round".to_string());
                (
                    GoalState::Waiting,
                    "goal waiting: you wrote during the round · your next message resumes it".to_string(),
                )
            } else {
                return;
            }
        }
    };
    goal_to(&mut st, to, say);
}

/// After a turn that ended on its own, with nothing queued: what to submit to keep working towards
/// an active goal. Its continuation window renews when the last round made observable progress;
/// a round with no new successful tool result pauses instead. The first continuation always runs unless
/// NEXO_GOAL_ROUNDS=0 explicitly disables it. A goal set during a
/// turn has not been asked yet: its own request comes first, with its files, and is no continuation round.
pub(super) async fn goal_follow_up(state: &Shared) -> Option<(String, Vec<Attachment>)> {
    let mut st = state.lock().await;
    st.goal.as_ref()?;
    if !st.goal_state.is_active() {
        return None;
    }
    if st.goal_pending.is_some() {
        return Some(goal_request_now(&mut st));
    }
    let max = goal_rounds();
    // a round counts by its progress, not by its calls: a round that only got back what it had did nothing new
    if st.goal_round > 0 && !st.goal_idle.changed {
        let why = match st.goal_idle.facts() {
            _ if st.goal_idle.steps == 0 => "the last round did nothing new".to_string(),
            Some(f) => format!("the last round made no progress ({f})"),
            None => format!("the last round made no progress ({} steps)", st.goal_idle.steps),
        };
        let say = format!("goal paused: {why} · /goal resume goes on, or say what next");
        goal_to(&mut st, GoalState::Paused(why), say);
        return None;
    }
    if max == 0 {
        let why = "automatic continuation disabled (NEXO_GOAL_ROUNDS=0)".to_string();
        let say = format!("goal paused: {why} · set a positive continuation window to continue automatically");
        goal_to(&mut st, GoalState::Paused(why), say);
        return None;
    }
    if st.goal_round >= max {
        // The no-progress check above passed: renew only the display window, not the idle watch,
        // counts, spend/checkpoint budgets or remembered results. Novel tool output is a heuristic,
        // not proof that the goal advanced; existing loop/error and manual-pause guards still apply.
        st.goal_round = 0;
    }
    st.goal_round += 1;
    emit_goal(&st);
    Some((GOAL_CONTINUE.to_string(), Vec::new()))
}

/// The request that goes to the model for the goal now: the `[goal set]` request of a goal set during a turn, with the
/// files the person attached to it (taken: it is asked once), else a continuation.
pub(super) fn goal_request_now(st: &mut State) -> (String, Vec<Attachment>) {
    match st.goal_pending.take() {
        Some(attachments) => {
            let words = goal_words(st).unwrap_or_default();
            (format!("{GOAL_SET_MARK} {words}"), attachments)
        }
        None => (GOAL_CONTINUE.to_string(), Vec::new()),
    }
}

/// Steps without progress after which the goal's work stops and the goal pauses, with the facts for the person:
/// three runs of reads as the supervisor's watch counts them.
pub(super) const GOAL_IDLE_STEPS: u32 = 3 * nexo_supervise::watch::READ_RUN as u32;
/// Repeats (the same call with the same result) after which the facts ride on each request.
const GOAL_REPEATS_SAID: u32 = 2;
/// The most names the facts list among the repeats.
const GOAL_REPEATS_NAMED: usize = 3;

/// How much of a goal's recent work made no progress: steps (tool calls) since the last progress, whether the turn in progress made any, what each non-write call returned in this goal (by tool and arguments),
/// and which of those came back the same since the last progress, by what they were on, with how many times.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(super) struct GoalIdle {
    pub(super) steps: u32,
    pub(super) changed: bool,
    pub(super) seen: HashMap<String, u64>,
    pub(super) again: Vec<(String, u32)>,
}

impl GoalIdle {
    /// The facts of the work without progress, in few tokens: `no progress for 12 steps, same result again: store.rs
    /// ×6, cmd.rs ×5`. None while there is nothing to say.
    pub(super) fn facts(&self) -> Option<String> {
        let repeats: u32 = self.again.iter().map(|(_, n)| n).sum();
        if repeats < GOAL_REPEATS_SAID && self.steps < GOAL_IDLE_STEPS / 3 {
            return None;
        }
        let mut s = format!("no progress for {} steps", self.steps);
        if !self.again.is_empty() {
            let mut top = self.again.clone();
            top.sort_by_key(|t| std::cmp::Reverse(t.1));
            let named: Vec<String> =
                top.iter().take(GOAL_REPEATS_NAMED).map(|(what, n)| format!("{what} ×{n}")).collect();
            s.push_str(&format!(", same result again: {}", named.join(", ")));
        }
        Some(s)
    }
}

/// What one call of a goal's work was: progress (a change, or something new: a file, range, search or command
/// output not seen before in this goal, or one that differs from the last time), a repeat of a call that gave the same
/// result before (on what), or a failure.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum CallWas {
    New,
    Again(String),
    Failed,
}

/// What a step of an active goal leads to (see [`goal_watch`]).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum GoalStep {
    /// Go on as before.
    Go,
    /// The work made no progress for too long: the turn ends and the goal pauses, for this reason.
    Stop(String),
}

/// One tool round of an active goal, call by call. Progress is something new, not only a change: reading files not
/// read before is the work of a goal that asks to find out something. A call that gives back what it gave before in
/// this goal is the waste: the facts of it ride on each request (see [`GoalIdle::facts`]), so the model judges for
/// itself, and after [`GOAL_IDLE_STEPS`] steps without progress the turn ends and the goal pauses with the same facts
/// for the person. No tool is taken away: a model without its reading tools edits blind. Any model, any task: only
/// calls, their arguments and their results are compared, never words.
pub(super) fn goal_watch(idle: &mut GoalIdle, calls: &[CallWas]) -> GoalStep {
    if calls.contains(&CallWas::New) {
        let seen = std::mem::take(&mut idle.seen);
        *idle = GoalIdle { changed: true, seen, ..GoalIdle::default() };
        return GoalStep::Go;
    }
    for c in calls {
        idle.steps += 1;
        if let CallWas::Again(what) = c {
            match idle.again.iter_mut().find(|(w, _)| w == what) {
                Some((_, n)) => *n += 1,
                None => idle.again.push((what.clone(), 1)),
            }
        }
    }
    if idle.steps >= GOAL_IDLE_STEPS {
        let facts = idle.facts().unwrap_or_else(|| format!("no progress for {} steps", idle.steps));
        return GoalStep::Stop(facts);
    }
    GoalStep::Go
}

/// What each call of a round was for the goal's progress (see [`CallWas`]); `ok` tells, call by call, whether it
/// succeeded, and `results` holds their outputs. All calls except explicit writes are remembered in `idle.seen`.
/// Exec is only a conservative permission/verification classification, not evidence of a mutation: an unknown
/// command can just query data. Repeating identical arguments and output must not renew the goal forever.
/// Explicit writes still count as progress; commands can show progress through changed arguments/output or
/// another novel result in the round. A silent repeated real mutation may therefore need an observable read.
pub(super) fn goal_calls(
    st: &State,
    idle: &mut GoalIdle,
    calls: &[(String, String, Value)],
    ok: &[bool],
    results: &[Part],
) -> Vec<CallWas> {
    calls
        .iter()
        .zip(ok)
        .map(|(c, &ok)| {
            if !ok {
                return CallWas::Failed;
            }
            let (id, name, args) = c;
            if st.tools.get(name).is_some_and(|t| t.call_kind(args) == ToolKind::Write) {
                return CallWas::New;
            }
            let out = results.iter().find_map(|p| match p {
                Part::ToolResult { call_id, content, .. } if call_id == id => {
                    Some(content.iter().filter_map(Part::as_text).collect::<Vec<_>>().join("\n"))
                }
                _ => None,
            });
            let mut h = std::hash::DefaultHasher::new();
            std::hash::Hash::hash(&out.unwrap_or_default(), &mut h);
            let hash = std::hash::Hasher::finish(&h);
            match idle.seen.insert(format!("{name} {args}"), hash) {
                Some(before) if before == hash => CallWas::Again(call_target(name, args)),
                _ => CallWas::New,
            }
        })
        .collect()
}

/// What a call was on, short: the file name of its path, else its pattern or command (cut), else the tool.
fn call_target(name: &str, args: &Value) -> String {
    let get = |k: &str| args.get(k).and_then(Value::as_str);
    if let Some(p) = get("path").or_else(|| get("file_path")) {
        return p.rsplit(['/', '\\']).next().unwrap_or(p).to_string();
    }
    match get("pattern").or_else(|| get("command")) {
        Some(t) if t.chars().count() > 30 => format!("{name} {}…", t.chars().take(30).collect::<String>()),
        Some(t) => format!("{name} {t}"),
        None => name.to_string(),
    }
}

/// `/goal pause`: nothing more starts for the goal; a turn in progress finishes as it is.
pub(super) async fn pause_goal(state: &Shared, running: bool) {
    let mut st = state.lock().await;
    if st.goal.is_none() {
        notice(&st.events, Level::Info, "no goal to pause");
        return;
    }
    if matches!(st.goal_state, GoalState::Paused(_)) {
        notice(&st.events, Level::Info, "the goal is already paused · /goal resume goes on");
        return;
    }
    let say = if running {
        "goal paused: the turn in progress finishes, nothing more starts · /goal resume goes on"
    } else {
        "goal paused · /goal resume goes on"
    };
    goal_to(&mut st, GoalState::Paused("paused by you".into()), say.into());
}

/// What `/goal resume` leaves to do (see [`resume_goal`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Resumed {
    /// Nothing runs and nothing is kept: the goal's request starts now.
    Start,
    /// Nothing runs but messages are kept (Esc left them): they start now, and the goal goes on after them.
    Queued,
    /// A turn is running, or the goal waits after a failure: it goes on when that ends.
    Later,
    /// No goal is set.
    No,
}

/// `/goal resume`: the goal is active again with all its rounds. Nothing running starts the goal's request now, or
/// the messages Esc kept (the goal goes on after them); a turn in progress is followed by a continuation when it ends,
/// and its own reply says nothing about the goal (see [`goal_settle`]).
pub(super) async fn resume_goal(state: &Shared, running: bool) -> Resumed {
    let mut st = state.lock().await;
    if st.goal.is_none() {
        notice(&st.events, Level::Info, "no goal set: /goal <text> sets one");
        return Resumed::No;
    }
    // it waits to ask again: the next tick does, on the provider in use now, which the person knows
    if let Some(s) = st.goal_sleep.as_mut().filter(|_| !running) {
        (s.until_ms, s.plan_of) = (0, None);
        st.goal_tries = GoalTries::default();
        notice(&st.events, Level::Info, "goal resumed");
        return Resumed::Later;
    }
    let was_active = st.goal_state.is_active();
    let resumed = if running {
        // a turn of a goal that was running is the goal's own: only a goal that was not running had no say in it
        st.goal_unread |= !was_active;
        Resumed::Later
    } else {
        // the stop is lifted only when something starts now
        st.held = false;
        if st.inbox.is_empty() {
            Resumed::Start
        } else {
            Resumed::Queued
        }
    };
    goal_to(&mut st, GoalState::Active, "goal resumed".into());
    resumed
}

#[cfg(test)]
mod goal_tests;
#[cfg(test)]
mod todo_tests;
