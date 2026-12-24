//! The notification when nexo needs the person while the terminal is unfocused, and the line that says what
//! happened while they were away.

use super::*;
use nexo_core::jobs::{JobInfo, JobKind, JobStatus};
use std::sync::{Arc, Mutex};

struct Rec(Arc<Mutex<Vec<String>>>);
impl crate::notify::Notifier for Rec {
    fn send(&self, text: &str) {
        self.0.lock().unwrap().push(text.to_string());
    }
}

fn recorded() -> (App, Arc<Mutex<Vec<String>>>) {
    let (mut a, _rx) = app();
    let log = Arc::new(Mutex::new(Vec::new()));
    a.notifier = Box::new(Rec(log.clone()));
    (a, log)
}

fn turn(a: &mut App, secs: u64) {
    a.handle_agent(AgentEvent::TurnStart { turn: 1 });
    a.turn_started = Some(Instant::now() - std::time::Duration::from_secs(secs));
    a.handle_agent(AgentEvent::TurnEnd { reason: TurnEnd::Done });
}

fn question() -> nexo_core::permission::Question {
    nexo_core::permission::Question {
        id: "q1".into(),
        header: "Plan".into(),
        question: "Which?".into(),
        options: vec![],
        multi: false,
        auto_at_ms: None,
        plan: None,
    }
}

fn job(id: u32, ok: bool, running: bool) -> JobInfo {
    let status = if running { JobStatus::Running } else { JobStatus::Done { ok, how: "exit 0".into() } };
    JobInfo { id, kind: JobKind::Shell, label: "cargo test".into(), status, elapsed_ms: 0, lines: 0, held: false }
}

fn notes(a: &App) -> Vec<String> {
    a.blocks
        .iter()
        .filter_map(|b| match b {
            Block::Notice { text, .. } => Some(text.clone()),
            _ => None,
        })
        .collect()
}

#[test]
fn an_unfocused_long_turn_notifies_once() {
    let (mut a, log) = recorded();
    a.focus_changed(false);
    turn(&mut a, 192);
    let got = log.lock().unwrap().clone();
    assert_eq!(got.len(), 1, "{got:?}");
    assert!(got[0].starts_with("Turn done in 3m 1"), "{got:?}");
}

#[test]
fn a_focused_or_short_turn_does_not_notify() {
    let (mut a, log) = recorded();
    turn(&mut a, 60);
    a.focus_changed(false);
    a.focus_changed(true);
    turn(&mut a, 60);
    a.focus_changed(false);
    turn(&mut a, 5);
    assert!(log.lock().unwrap().is_empty(), "{:?}", log.lock().unwrap());
}

#[test]
fn a_question_or_permission_waiting_notifies_and_a_goal_met_too() {
    let (mut a, log) = recorded();
    a.focus_changed(false);
    a.handle_agent(AgentEvent::Question { question: question() });
    assert_eq!(*log.lock().unwrap(), vec!["Waiting for your answer".to_string()]);
    let (mut b, log) = recorded();
    b.focus_changed(false);
    let goal = |state| AgentEvent::Goal { text: Some("ship".into()), round: 1, max: 3, state };
    b.handle_agent(goal(GoalState::Active));
    b.handle_agent(goal(GoalState::Done));
    assert_eq!(*log.lock().unwrap(), vec!["Goal met".to_string()]);
}

#[test]
fn notify_false_is_silent() {
    let (mut a, log) = recorded();
    a.opts.notify = false;
    a.focus_changed(false);
    turn(&mut a, 120);
    a.handle_agent(AgentEvent::Question { question: question() });
    assert!(log.lock().unwrap().is_empty());
}

fn away_twelve_minutes(a: &mut App) {
    a.focus_changed(false);
    a.focus.lost_at = Some(Instant::now() - std::time::Duration::from_secs(12 * 60));
}

#[test]
fn coming_back_after_twelve_minutes_says_what_happened() {
    let (mut a, _log) = recorded();
    a.todo = (0..22)
        .map(|i| nexo_core::tool::TodoItem {
            text: format!("t{i}"),
            status: if i < 7 { nexo_core::tool::TodoStatus::Done } else { nexo_core::tool::TodoStatus::Pending },
        })
        .collect();
    away_twelve_minutes(&mut a);
    turn(&mut a, 1);
    a.handle_agent(AgentEvent::TurnStart { turn: 2 });
    a.handle_agent(AgentEvent::TurnEnd { reason: TurnEnd::Done });
    a.handle_agent(AgentEvent::Jobs { jobs: vec![job(1, true, true), job(2, true, true), job(3, true, true)] });
    a.handle_agent(AgentEvent::Jobs { jobs: vec![job(1, true, false), job(2, true, false), job(3, false, false)] });
    a.focus_changed(true);
    let n = notes(&a);
    assert_eq!(
        n.last().map(String::as_str),
        Some("While you were away (12m): 2 turns, 3 jobs ended (1 failed), todo 7/22."),
        "{n:?}"
    );
}

#[test]
fn nothing_happened_or_the_key_off_adds_no_line() {
    let (mut a, _log) = recorded();
    let before = a.blocks.len();
    away_twelve_minutes(&mut a);
    a.focus_changed(true);
    assert_eq!(a.blocks.len(), before);
    let (mut b, _log) = recorded();
    b.opts.away_summary = false;
    away_twelve_minutes(&mut b);
    turn(&mut b, 1);
    let before = b.blocks.len();
    b.focus_changed(true);
    assert_eq!(b.blocks.len(), before);
    // a short absence says nothing either
    let (mut c, _log) = recorded();
    c.focus_changed(false);
    turn(&mut c, 1);
    let before = c.blocks.len();
    c.focus_changed(true);
    assert_eq!(c.blocks.len(), before);
}

#[test]
fn a_goal_that_gives_up_after_its_waits_tells_the_person_once() {
    let goal = |state| AgentEvent::Goal { text: Some("ship".into()), round: 1, max: 5, state };
    let gave_up = "network error, still there after 12 tries";
    // (seconds the failed turn took, whether the goal had waited out the same failure before, what is told)
    let long = (192, false, vec!["Turn failed after 3m 12s".to_string()]);
    for (secs, waited, told) in [(5, true, vec![format!("Goal paused: {gave_up}")]), long] {
        let (mut a, log) = recorded();
        a.focus_changed(false);
        a.handle_agent(goal(GoalState::Active));
        if waited {
            a.handle_agent(AgentEvent::GoalLog(nexo_core::agent::GoalLog { until_ms: 1, ..Default::default() }));
        }
        a.handle_agent(AgentEvent::TurnStart { turn: 1 });
        a.turn_started = Some(Instant::now() - std::time::Duration::from_secs(secs));
        a.handle_agent(AgentEvent::TurnEnd { reason: TurnEnd::Error });
        a.handle_agent(goal(GoalState::Paused(gave_up.into())));
        assert_eq!(*log.lock().unwrap(), told);
        assert_eq!(a.focus.turns, u64::from(!waited), "a try of a goal that waits is no turn of its own");
    }
    // a stop of the person's own is no news
    let (mut a, log) = recorded();
    a.focus_changed(false);
    a.handle_agent(goal(GoalState::Active));
    a.handle_agent(goal(GoalState::Paused("paused by you".into())));
    assert!(log.lock().unwrap().is_empty());
}
