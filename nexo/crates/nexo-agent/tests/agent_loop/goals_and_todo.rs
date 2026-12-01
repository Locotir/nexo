use super::*;

fn goal_of(evs: &[AgentEvent]) -> Option<(Option<String>, u32, u32)> {
    evs.iter().rev().find_map(|e| match e {
        AgentEvent::Goal { text, round, max, .. } => Some((text.clone(), *round, *max)),
        _ => None,
    })
}

fn last_goal_log(evs: &[AgentEvent]) -> Option<nexo_core::agent::GoalLog> {
    evs.iter().rev().find_map(|e| match e {
        AgentEvent::GoalLog(l) => Some(l.clone()),
        _ => None,
    })
}

fn user_texts(evs: &[AgentEvent]) -> Vec<String> {
    evs.iter()
        .filter_map(|e| match e {
            AgentEvent::History { message, .. } if message.role == nexo_core::message::Role::User => {
                Some(nexo_core::agent::person_words(&message.text()).to_string())
            }
            _ => None,
        })
        .collect()
}

/// The last text part of a request's last message: where what rides on that request only (notes) goes.
fn last_text_part(q: &ModelRequest) -> Option<String> {
    let parts = &q.messages.last()?.content;
    parts.iter().rev().find_map(|p| if let Part::Text { text } = p { Some(text.clone()) } else { None })
}

/// The text of every user message of a request, in order.
fn user_messages_of(q: &ModelRequest) -> Vec<String> {
    q.messages.iter().filter(|m| m.role == nexo_core::message::Role::User).map(Message::text).collect()
}

const CONTINUE: &str = "[goal: continue]";

#[tokio::test]
async fn a_goal_starts_the_work_and_keeps_going_until_it_says_goal_done() {
    let dir = test_tmpdir().unwrap();
    let client = Scripted::new(vec![
        Reply::Events(text("working on it")),
        // the first continuation does real work: a call, then its reply
        Reply::Events(call("c1", "write", json!({"path": "a.rs"}))),
        Reply::Events(text("more work")),
        Reply::Events(call("c2", "write", json!({"path": "b.rs"}))),
        Reply::Events(text("all set\nGOAL DONE. Thanks!")),
    ]);
    let mut r = start(client.clone(), config(PermissionMode::Auto), None, dir.path()).await;
    r.until(|e| matches!(e, AgentEvent::ModelLimits { .. })).await;
    r.send(AgentCommand::SetGoal { text: Some("  make the tests pass ".into()), attachments: vec![] });
    let evs = r.until(|e| matches!(e, AgentEvent::Goal { .. })).await;
    assert_eq!(goal_of(&evs), Some((Some("make the tests pass".into()), 0, 5)));
    // /goal starts the work by itself: the goal is the first request
    let t1 = r.turn().await;
    assert_eq!(user_texts(&t1), vec!["[goal set] make the tests pass"]);
    assert_eq!(text_of(&t1), "working on it");
    // the agent continues by itself, twice, then the model declares the goal met (with a closing sentence)
    let t2 = r.turn().await;
    assert!(user_texts(&t2).contains(&CONTINUE.to_string()), "{:?}", user_texts(&t2));
    assert_eq!(goal_of(&t2).map(|g| g.1), Some(1));
    let t3 = r.turn().await;
    assert_eq!(goal_of(&t3).map(|g| g.1), Some(2));
    assert!(text_of(&t3).contains("GOAL DONE"));
    let after = r.until(|e| matches!(e, AgentEvent::Goal { .. })).await;
    assert_eq!(goal_of(&after), Some((Some("make the tests pass".into()), 0, 5)));
    assert!(after.iter().any(|e| matches!(e, AgentEvent::Notice { text, .. } if text.starts_with("goal met"))));
    assert_eq!(goal_state_of(&after), Some(GoalState::Done));
    let reqs = client.requests();
    assert_eq!(reqs.len(), 5);
    assert!(reqs.iter().all(|q| q.system.contains("Goal, in the person's words: make the tests pass\n")));
    r.stop().await;
}

#[tokio::test]
async fn the_goal_words_go_once_per_request() {
    let dir = test_tmpdir().unwrap();
    let client = Scripted::new(vec![Reply::Events(text("done\nGOAL DONE"))]);
    let mut r = start(client.clone(), config(PermissionMode::Auto), None, dir.path()).await;
    r.until(|e| matches!(e, AgentEvent::ModelLimits { .. })).await;
    r.send(AgentCommand::SetGoal { text: Some("make the tests pass".into()), attachments: vec![] });
    let t1 = r.turn().await;
    r.stop().await;
    let reqs = client.requests();
    // the system prompt holds the words, the request holds the mark
    assert!(reqs[0].system.contains("Goal, in the person's words: make the tests pass\n"));
    let first = user_messages_of(&reqs[0]).remove(0);
    assert!(first.starts_with("[goal set]"), "{first}");
    assert!(!first.contains("make the tests pass"), "{first}");
    // the history keeps the words whole
    assert_eq!(user_texts(&t1), vec!["[goal set] make the tests pass"]);
}

#[tokio::test]
async fn an_older_goals_words_stay_in_the_request() {
    let dir = test_tmpdir().unwrap();
    let client = Scripted::new(vec![Reply::Events(text("done\nGOAL DONE")), Reply::Events(text("again\nGOAL DONE"))]);
    let mut r = start(client.clone(), config(PermissionMode::Auto), None, dir.path()).await;
    r.until(|e| matches!(e, AgentEvent::ModelLimits { .. })).await;
    r.send(AgentCommand::SetGoal { text: Some("fix the parser".into()), attachments: vec![] });
    r.turn().await;
    r.until(|e| matches!(e, AgentEvent::Goal { .. })).await;
    r.send(AgentCommand::SetGoal { text: Some("write the docs".into()), attachments: vec![] });
    r.turn().await;
    r.stop().await;
    let reqs = client.requests();
    let sent = user_messages_of(&reqs[1]);
    assert!(sent[0].starts_with("[goal set] fix the parser"), "the first goal's words stay: {sent:?}");
    let second = sent.last().unwrap();
    assert!(second.starts_with("[goal set]") && !second.contains("write the docs"), "{second}");
    assert!(reqs[1].system.contains("Goal, in the person's words: write the docs\n"));
    assert!(!reqs[1].system.contains("fix the parser"));
}

#[tokio::test]
async fn without_a_goal_there_is_no_goal_brief_to_call() {
    let dir = test_tmpdir().unwrap();
    let client = Scripted::new(vec![Reply::Events(text("hi"))]);
    let mut r = start(client.clone(), config(PermissionMode::Auto), None, dir.path()).await;
    r.send(AgentCommand::Submit { text: "hello".into(), attachments: vec![] });
    r.turn().await;
    assert!(!client.requests()[0].tools.iter().any(|t| t.name == "goal_brief"));
    r.stop().await;
}

#[tokio::test]
async fn a_goal_set_while_a_turn_runs_only_pins_it() {
    let dir = test_tmpdir().unwrap();
    let client = Scripted::new(vec![Reply::Events(text("first")), Reply::Events(text("GOAL DONE"))]);
    let mut r = start(client.clone(), config(PermissionMode::Auto), None, dir.path()).await;
    r.until(|e| matches!(e, AgentEvent::ModelLimits { .. })).await;
    r.send(AgentCommand::Submit { text: "go".into(), attachments: vec![] });
    r.send(AgentCommand::SetGoal { text: Some("finish it".into()), attachments: vec![] });
    let t1 = r.turn().await;
    assert_eq!(user_texts(&t1), vec!["go"], "no second request while the turn runs");
    assert!(t1.iter().any(|e| matches!(e, AgentEvent::Notice { text, .. } if text.contains("from the next turn"))));
    // that turn ended before the model knew of the goal: its own request follows, with the goal's words
    let t2 = r.turn().await;
    assert_eq!(user_texts(&t2), vec!["[goal set] finish it"]);
    assert_eq!(client.requests().len(), 2);
    r.stop().await;
}

#[tokio::test]
async fn a_goal_continuation_leaves_the_round_to_the_interface() {
    let dir = test_tmpdir().unwrap();
    let client = Scripted::new(vec![Reply::Events(text("first")), Reply::Events(text("GOAL DONE"))]);
    let mut r = start(client.clone(), config(PermissionMode::Auto), None, dir.path()).await;
    r.until(|e| matches!(e, AgentEvent::ModelLimits { .. })).await;
    r.send(AgentCommand::SetGoal { text: Some("finish it".into()), attachments: vec![] });
    r.turn().await;
    let t2 = r.turn().await;
    assert!(user_texts(&t2).contains(&CONTINUE.to_string()));
    assert!(t2.iter().any(|e| matches!(e, AgentEvent::Goal { round: 1, .. })));
    assert!(
        !t2.iter().any(|e| matches!(e, AgentEvent::Notice { text, .. } if text.contains("goal: continuing"))),
        "the interface draws the line itself: {t2:?}"
    );
    r.stop().await;
}

#[tokio::test]
async fn a_continuation_without_tool_calls_ends_the_goal_loop() {
    let dir = test_tmpdir().unwrap();
    let client = Scripted::new(vec![Reply::Events(text("working")), Reply::Events(text("nothing more to do"))]);
    let mut r = start(client.clone(), config(PermissionMode::Auto), None, dir.path()).await;
    r.until(|e| matches!(e, AgentEvent::ModelLimits { .. })).await;
    r.send(AgentCommand::SetGoal { text: Some("tidy up".into()), attachments: vec![] });
    r.turn().await;
    // the first continuation always runs; it made no call, so the loop stops there
    let t2 = r.turn().await;
    assert_eq!(goal_of(&t2).map(|g| g.1), Some(1));
    let evs = r.until(|e| matches!(e, AgentEvent::Goal { .. })).await;
    assert_eq!(goal_of(&evs), Some((Some("tidy up".into()), 0, 5)), "rounds reset");
    assert_eq!(goal_state_of(&evs), Some(GoalState::Paused("the last round did nothing new".into())));
    assert!(evs
        .iter()
        .any(|e| matches!(e, AgentEvent::Notice { text, .. } if text.starts_with("goal paused: the last round"))));
    r.send(AgentCommand::Shutdown);
    let rest = r.until(|e| matches!(e, AgentEvent::Shutdown)).await;
    assert!(!rest.iter().any(|e| matches!(e, AgentEvent::TurnStart { .. })));
    assert_eq!(client.requests().len(), 2);
    r.task.await.unwrap().unwrap();
}

#[tokio::test]
async fn the_goal_renews_its_rounds_with_progress_then_stops_without_it_and_when_cleared() {
    let dir = test_tmpdir().unwrap();
    // Successful writes keep the goal running across two five-round windows.
    let mut replies = vec![Reply::Events(text("still at it"))];
    for i in 0..11 {
        replies.push(Reply::Events(call(&format!("c{i}"), "write", json!({"path": "a.rs"}))));
        replies.push(Reply::Events(text("still at it")));
    }
    replies.push(Reply::Events(text("no further tool work")));
    replies.push(Reply::Events(text("again")));
    let client = Scripted::new(replies);
    let mut r = start(client.clone(), config(PermissionMode::Auto), None, dir.path()).await;
    r.until(|e| matches!(e, AgentEvent::ModelLimits { .. })).await;
    r.send(AgentCommand::SetGoal { text: Some("never done".into()), attachments: vec![] });
    r.turn().await;
    for round in 1..=12u32 {
        let t = r.turn().await;
        assert_eq!(goal_of(&t).map(|g| g.1), Some((round - 1) % 5 + 1), "round {round}");
    }
    let warned = r
        .until(|e| matches!(e, AgentEvent::Notice { text, .. } if text.contains("the last round did nothing new")))
        .await;
    assert!(notices(&warned).iter().any(|t| t.contains("/goal resume")));
    assert!(!notices(&warned).iter().any(|t| t.contains("GOAL DONE")));
    assert!(!warned.iter().any(|e| matches!(e, AgentEvent::TurnStart { .. })));
    let reset = r.until(|e| matches!(e, AgentEvent::Goal { .. })).await;
    assert_eq!(goal_of(&reset).map(|g| g.1), Some(0), "rounds reset after no progress");
    assert_eq!(goal_state_of(&reset), Some(GoalState::Paused("the last round did nothing new".into())));
    assert_eq!(client.requests().len(), 24, "initial turn, eleven productive continuations and one idle round");
    // clearing the goal: a turn ends and nothing follows
    r.send(AgentCommand::SetGoal { text: None, attachments: vec![] });
    let evs = r.until(|e| matches!(e, AgentEvent::Goal { .. })).await;
    assert_eq!(goal_of(&evs), Some((None, 0, 5)));
    r.send(AgentCommand::Submit { text: "again".into(), attachments: vec![] });
    r.turn().await;
    r.send(AgentCommand::Shutdown);
    let rest = r.until(|e| matches!(e, AgentEvent::Shutdown)).await;
    assert!(!rest.iter().any(|e| matches!(e, AgentEvent::TurnStart { .. } | AgentEvent::Goal { .. })));
    assert_eq!(client.requests().len(), 25);
    r.task.await.unwrap().unwrap();
}

#[tokio::test]
async fn a_resumed_session_brings_its_goal_back() {
    let dir = test_tmpdir().unwrap();
    let client = Scripted::new(vec![Reply::Events(text("GOAL DONE"))]);
    let mut r = start(client, config(PermissionMode::Auto), None, dir.path()).await;
    let id = match r.next().await {
        AgentEvent::Ready { session_id, .. } => session_id,
        other => panic!("{other:?}"),
    };
    r.send(AgentCommand::SetGoal { text: Some("keep it green".into()), attachments: vec![] });
    r.turn().await;
    r.stop().await;

    let client = Scripted::new(vec![]);
    let mut r = start(client, config(PermissionMode::Auto), Some(id), dir.path()).await;
    let evs = r.until(|e| matches!(e, AgentEvent::Goal { .. })).await;
    assert_eq!(goal_of(&evs), Some((Some("keep it green".into()), 0, 5)));
    assert_eq!(goal_state_of(&evs), Some(GoalState::Done), "a met goal is still met after a resume");
    r.stop().await;
}

#[tokio::test]
async fn a_session_closed_mid_goal_reopens_paused() {
    let d = test_tmpdir().unwrap();
    data_dir();
    // the session was closed while the goal ran: the file ends with the goal active
    let mut s = nexo_agent::session::Session::create(d.path(), "mock", "m1").unwrap();
    s.append(&Message::user("[goal set] ship it")).unwrap();
    s.record_goal(Some("ship it")).unwrap();
    let id = s.id().to_string();
    drop(s);
    let paused = GoalState::Paused("session reopened".into());
    for round in 0..2 {
        let mut r = start(Scripted::new(vec![]), config(PermissionMode::Auto), Some(id.clone()), d.path()).await;
        let evs = r.until(|e| matches!(e, AgentEvent::Goal { .. })).await;
        assert_eq!(goal_of(&evs).and_then(|g| g.0).as_deref(), Some("ship it"));
        assert_eq!(goal_state_of(&evs), Some(paused.clone()), "start {round}: shown as paused, not as working");
        let log = last_goal_log(&evs).expect("the log is sent");
        assert_eq!(log.original.as_deref(), Some("ship it"));
        let whys: Vec<&str> = log.stops.iter().map(|s| s.why.as_str()).collect();
        assert_eq!(whys, ["session reopened"], "start {round}: one stop, not one per start");
        r.stop().await;
        let s = nexo_agent::session::Session::open(&id).unwrap();
        assert_eq!(s.goal_state(), &paused, "it is saved paused");
    }
}

#[tokio::test]
async fn a_goal_waiting_or_met_stays_so_when_the_session_reopens() {
    let d = test_tmpdir().unwrap();
    data_dir();
    let mut s = nexo_agent::session::Session::create(d.path(), "mock", "m1").unwrap();
    s.append(&Message::user("[goal set] ask me")).unwrap();
    s.record_goal(Some("ask me")).unwrap();
    s.record_goal_state(GoalState::Waiting, nexo_core::agent::GoalProgress::default()).unwrap();
    let id = s.id().to_string();
    drop(s);
    let mut r = start(Scripted::new(vec![]), config(PermissionMode::Auto), Some(id), d.path()).await;
    let evs = r.until(|e| matches!(e, AgentEvent::Goal { .. })).await;
    assert_eq!(goal_state_of(&evs), Some(GoalState::Waiting));
    assert!(last_goal_log(&evs).expect("the log is sent").stops.is_empty());
    r.stop().await;
}

#[tokio::test]
async fn a_session_resumed_at_startup_cuts_its_current_goal() {
    let d = test_tmpdir().unwrap();
    data_dir();
    let words = format!("make it fast {}", "and keep every test green ".repeat(12));
    assert!(words.chars().count() > 200, "longer than a notice line carries");
    let mut s = nexo_agent::session::Session::create(d.path(), "mock", "m1").unwrap();
    s.append(&Message::user(format!("[goal set] {words}"))).unwrap();
    s.record_goal(Some(words.as_str())).unwrap();
    let id = s.id().to_string();
    drop(s);
    let mut r = start(Scripted::new(vec![]), config(PermissionMode::Auto), Some(id), d.path()).await;
    let evs = r.until(|e| matches!(e, AgentEvent::ModelLimits { .. })).await;
    let log_at = evs.iter().position(|e| matches!(e, AgentEvent::GoalLog(l) if l.original.as_deref() == Some(&*words)));
    let replayed_at = evs
        .iter()
        .position(|e| matches!(e, AgentEvent::History { message, .. } if message.text().starts_with("[goal set]")));
    // the interface draws the replayed goal against the goal log it has by then: it cuts the line only when
    // the log already holds these words (the goal window has the rest)
    let (log_at, replayed_at) = (log_at.expect("the goal log is sent"), replayed_at.expect("the goal is replayed"));
    assert!(log_at < replayed_at, "the goal log comes before the replay: {log_at} vs {replayed_at}");
    r.stop().await;
}

#[tokio::test]
async fn a_restatement_keeps_a_met_goal_met_on_disk() {
    let d = test_tmpdir().unwrap();
    let brief = json!({"want": "ship it", "why": "w", "how": "h", "done": "d"});
    let client = Scripted::new(vec![
        Reply::Events(text("GOAL DONE")),
        Reply::Events(call("g1", "goal_brief", brief)),
        Reply::Events(text("ok")),
    ]);
    let mut r = start(client, config(PermissionMode::Auto), None, d.path()).await;
    let id = match r.next().await {
        AgentEvent::Ready { session_id, .. } => session_id,
        other => panic!("{other:?}"),
    };
    r.send(AgentCommand::SetGoal { text: Some("ship it".into()), attachments: vec![] });
    r.turn().await;
    let met = r.until(|e| matches!(e, AgentEvent::Goal { .. })).await;
    assert_eq!(goal_state_of(&met), Some(GoalState::Done));
    r.send(AgentCommand::Submit { text: "and the docs".into(), attachments: vec![] });
    r.turn().await;
    r.stop().await;
    let s = nexo_agent::session::Session::open(&id).unwrap();
    assert_eq!(s.goal(), Some("ship it"), "a met goal cannot be restated");
    assert_eq!(s.goal_original(), Some("ship it"));
    assert_eq!(s.goal_state(), &GoalState::Done, "and the goal stays met");
}

#[tokio::test]
async fn a_reply_that_asks_waits_for_the_answer_and_the_answer_resumes_the_goal() {
    let dir = test_tmpdir().unwrap();
    let client = Scripted::new(vec![
        Reply::Events(text("Two branches could take the fix.\n\n**Which one should I use, `main` or `next`?**")),
        Reply::Events(call("c1", "read", json!({"path": "a.rs"}))),
        Reply::Events(text("fixed on main")),
        Reply::Events(text("all green\nGOAL DONE")),
    ]);
    let mut r = start(client.clone(), config(PermissionMode::Auto), None, dir.path()).await;
    r.until(|e| matches!(e, AgentEvent::ModelLimits { .. })).await;
    r.send(AgentCommand::SetGoal { text: Some("fix the bug".into()), attachments: vec![] });
    r.turn().await;
    // the question stops the loop: no continuation answers it in the person's place
    let evs = r.until(|e| matches!(e, AgentEvent::Goal { .. })).await;
    assert_eq!(goal_state_of(&evs), Some(GoalState::Waiting));
    // the reply's own waiting mark says it: no second line repeats it
    assert!(!evs
        .iter()
        .any(|e| matches!(e, AgentEvent::Notice { text, .. } if text.contains("waiting for your answer"))));
    assert_eq!(client.requests().len(), 1);
    // the answer makes the goal active again, and the loop goes on after it
    r.send(AgentCommand::Submit { text: "main".into(), attachments: vec![] });
    let t2 = r.turn().await;
    assert_eq!(goal_state_of(&t2), Some(GoalState::Active));
    assert_eq!(user_texts(&t2), vec!["main"]);
    let t3 = r.turn().await;
    assert!(user_texts(&t3).contains(&CONTINUE.to_string()));
    let evs = r.until(|e| matches!(e, AgentEvent::Goal { .. })).await;
    assert_eq!(goal_state_of(&evs), Some(GoalState::Done));
    assert_eq!(client.requests().len(), 4);
    r.stop().await;
}

#[tokio::test]
async fn a_met_goal_is_not_restarted_by_the_next_message() {
    let dir = test_tmpdir().unwrap();
    let client = Scripted::new(vec![Reply::Events(text("done\nGOAL DONE")), Reply::Events(text("you're welcome"))]);
    let mut r = start(client.clone(), config(PermissionMode::Auto), None, dir.path()).await;
    r.until(|e| matches!(e, AgentEvent::ModelLimits { .. })).await;
    r.send(AgentCommand::SetGoal { text: Some("ship it".into()), attachments: vec![] });
    r.turn().await;
    r.until(|e| matches!(e, AgentEvent::Goal { .. })).await;
    r.send(AgentCommand::Submit { text: "thanks".into(), attachments: vec![] });
    r.turn().await;
    r.send(AgentCommand::Shutdown);
    let rest = r.until(|e| matches!(e, AgentEvent::Shutdown)).await;
    assert!(!rest.iter().any(|e| matches!(e, AgentEvent::TurnStart { .. })), "no continuation after a met goal");
    assert_eq!(client.requests().len(), 2);
    r.task.await.unwrap().unwrap();
}

#[tokio::test]
async fn esc_and_a_failed_turn_pause_the_goal_and_resume_goes_on() {
    let dir = test_tmpdir().unwrap();
    let client = Scripted::new(vec![
        Reply::Hang(vec![StreamEvent::TextDelta("half".into())]),
        Reply::Err(ProviderError::new(ErrorKind::BadRequest, "bad request")),
        Reply::Events(text("all set\nGOAL DONE")),
    ]);
    let mut r = start(client.clone(), config(PermissionMode::Auto), None, dir.path()).await;
    r.until(|e| matches!(e, AgentEvent::ModelLimits { .. })).await;
    r.send(AgentCommand::SetGoal { text: Some("tidy up".into()), attachments: vec![] });
    r.until(|e| matches!(e, AgentEvent::TextDelta { .. })).await;
    r.send(AgentCommand::Interrupt);
    assert_eq!(end_of(&r.turn().await), TurnEnd::Interrupted);
    let evs = r.until(|e| matches!(e, AgentEvent::Goal { .. })).await;
    assert_eq!(goal_state_of(&evs), Some(GoalState::Paused("interrupted".into())));
    // resume starts a continuation at once; it fails, and the goal pauses again instead of looping
    r.send(AgentCommand::ResumeGoal);
    let t = r.turn().await;
    assert_eq!(goal_state_of(&t), Some(GoalState::Active));
    assert_eq!(user_texts(&t), vec![CONTINUE.to_string()]);
    assert_eq!(end_of(&t), TurnEnd::Error);
    let evs = r.until(|e| matches!(e, AgentEvent::Goal { .. })).await;
    assert_eq!(goal_state_of(&evs), Some(GoalState::Paused("the turn failed".into())));
    // each stop is kept with its reason and its time, the goal's own words are not touched
    let log = last_goal_log(&evs).expect("the goal's log is sent");
    let whys: Vec<&str> = log.stops.iter().map(|s| s.why.as_str()).collect();
    assert_eq!(whys, vec!["interrupted", "the turn failed"]);
    assert!(log.stops.iter().all(|s| s.at_ms > 0) && log.stops[0].at_ms <= log.stops[1].at_ms);
    assert_eq!(log.original.as_deref(), Some("tidy up"));
    assert_eq!(log.brief, None);
    r.send(AgentCommand::ResumeGoal);
    r.turn().await;
    let evs = r.until(|e| matches!(e, AgentEvent::Goal { state: GoalState::Done, .. })).await;
    assert_eq!(goal_state_of(&evs), Some(GoalState::Done));
    assert_eq!(client.requests().len(), 3);
    r.stop().await;
}

#[tokio::test]
async fn a_paused_goal_holds_through_messages_until_resume() {
    let dir = test_tmpdir().unwrap();
    let client = Scripted::new(vec![
        Reply::Events(text("I need one thing from you.\nGOAL WAIT")),
        Reply::Events(text("noted")),
        Reply::Events(text("finished\nGOAL DONE")),
    ]);
    let mut r = start(client.clone(), config(PermissionMode::Auto), None, dir.path()).await;
    let id = match r.next().await {
        AgentEvent::Ready { session_id, .. } => session_id,
        other => panic!("{other:?}"),
    };
    r.send(AgentCommand::SetGoal { text: Some("clean the logs".into()), attachments: vec![] });
    r.turn().await;
    let evs = r.until(|e| matches!(e, AgentEvent::Goal { .. })).await;
    assert_eq!(goal_state_of(&evs), Some(GoalState::Waiting), "GOAL WAIT waits as a question does");
    r.send(AgentCommand::PauseGoal);
    let evs = r.until(|e| matches!(e, AgentEvent::Goal { .. })).await;
    assert_eq!(goal_state_of(&evs), Some(GoalState::Paused("paused by you".into())));
    // a message while paused is answered, and nothing more starts
    r.send(AgentCommand::Submit { text: "note this".into(), attachments: vec![] });
    let t = r.turn().await;
    assert_eq!(goal_state_of(&t), None, "the message does not touch a paused goal");
    r.stop().await;
    assert_eq!(client.requests().len(), 2);

    // the pause is kept with the session; resume goes on
    let mut r = start(client.clone(), config(PermissionMode::Auto), Some(id), dir.path()).await;
    let evs = r.until(|e| matches!(e, AgentEvent::ModelLimits { .. })).await;
    assert_eq!(goal_state_of(&evs), Some(GoalState::Paused("paused by you".into())));
    r.send(AgentCommand::ResumeGoal);
    let t = r.turn().await;
    assert_eq!(user_texts(&t), vec![CONTINUE.to_string()]);
    let evs = r.until(|e| matches!(e, AgentEvent::Goal { .. })).await;
    assert_eq!(goal_state_of(&evs), Some(GoalState::Done));
    assert_eq!(client.requests().len(), 3);
    r.stop().await;
}

#[tokio::test]
async fn a_todo_call_shows_the_list_and_the_replay_keeps_it() {
    let dir = test_tmpdir().unwrap();
    let items = json!({"items": [{"text": "read", "status": "done"}, {"text": "fix", "status": "in_progress"}, {"text": "test"}]});
    let client = Scripted::new(vec![Reply::Events(call("c1", "todo", items)), Reply::Events(text("on it"))]);
    let todo_tools = tools().with(Arc::new(nexo_tools::todo::Todo::with_dir(dir.path().to_path_buf())));
    // A todo mutation requires approval in Ask mode.
    let mut r = start_with(client, config(PermissionMode::Ask), None, dir.path(), todo_tools).await;
    let id = match r.next().await {
        AgentEvent::Ready { session_id, .. } => session_id,
        other => panic!("{other:?}"),
    };
    r.send(AgentCommand::Submit { text: "plan".into(), attachments: vec![] });
    let mut evs = r.approve_todo("c1").await;
    evs.extend(r.turn().await);
    let done = evs.iter().find_map(|e| match e {
        AgentEvent::ToolDone { output, .. } => Some(output.clone()),
        _ => None,
    });
    let out = done.expect("the todo call ran");
    assert_eq!(out.content, "[x] read\n[>] fix\n[ ] test\n1/3 done");
    assert!(matches!(&out.display, nexo_core::ToolDisplay::Todo { items } if items.len() == 3));
    assert!(evs.iter().any(|e| matches!(e, AgentEvent::ToolCall { summary, .. } if summary == "todo: 1/3 done")));
    r.stop().await;

    let client = Scripted::new(vec![]);
    let mut r = start(client, config(PermissionMode::Ask), Some(id), dir.path()).await;
    let evs = r.until(|e| matches!(e, AgentEvent::ModelLimits { .. })).await;
    assert!(evs.iter().any(|e| matches!(e, AgentEvent::ToolDone { output, .. } if matches!(output.display, nexo_core::ToolDisplay::Todo { .. }))));
    r.stop().await;
}

fn last_user_of(client: &Scripted, k: usize) -> String {
    client.requests()[k].messages.last().unwrap().text()
}

#[tokio::test]
async fn a_met_goal_adds_its_state_line_to_the_next_person_message() {
    let dir = test_tmpdir().unwrap();
    let client = Scripted::new(vec![Reply::Events(text("done\nGOAL DONE")), Reply::Events(text("sure"))]);
    let mut r = start(client.clone(), config(PermissionMode::Auto), None, dir.path()).await;
    r.until(|e| matches!(e, AgentEvent::ModelLimits { .. })).await;
    r.send(AgentCommand::SetGoal { text: Some("ship it".into()), attachments: vec![] });
    r.turn().await;
    r.until(|e| matches!(e, AgentEvent::Goal { .. })).await;
    r.send(AgentCommand::Submit { text: "something else".into(), attachments: vec![] });
    r.turn().await;
    r.stop().await;
    let sent = last_user_of(&client, 1);
    let line = "[goal: met, not running; /goal resume reopens it]";
    assert!(sent.starts_with(line), "{sent}");
    assert!(sent.ends_with(&format!("{}\nsomething else", nexo_core::agent::PERSON_MARK)), "{sent}");
}

#[tokio::test]
async fn an_active_goal_adds_no_state_line() {
    let dir = test_tmpdir().unwrap();
    let client = Scripted::new(vec![Reply::Events(text("I need one thing.\nGOAL WAIT")), Reply::Events(text("ok"))]);
    let mut r = start(client.clone(), config(PermissionMode::Auto), None, dir.path()).await;
    r.until(|e| matches!(e, AgentEvent::ModelLimits { .. })).await;
    r.send(AgentCommand::SetGoal { text: Some("ship it".into()), attachments: vec![] });
    r.turn().await;
    r.until(|e| matches!(e, AgentEvent::Goal { .. })).await;
    // the answer resumes the waiting goal, so it is not labelled as not running
    r.send(AgentCommand::Submit { text: "here it is".into(), attachments: vec![] });
    r.turn().await;
    r.stop().await;
    assert_eq!(nexo_core::agent::person_words(&last_user_of(&client, 1)), "here it is");
    assert!(!client.requests()[0].messages.last().unwrap().text().contains("not running"));
}

#[tokio::test]
async fn a_paused_goal_shows_its_reason_in_the_next_person_message() {
    let dir = test_tmpdir().unwrap();
    let client = Scripted::new(vec![Reply::Events(text("I need one thing.\nGOAL WAIT")), Reply::Events(text("noted"))]);
    let mut r = start(client.clone(), config(PermissionMode::Auto), None, dir.path()).await;
    r.until(|e| matches!(e, AgentEvent::ModelLimits { .. })).await;
    r.send(AgentCommand::SetGoal { text: Some("clean the logs".into()), attachments: vec![] });
    r.turn().await;
    r.until(|e| matches!(e, AgentEvent::Goal { .. })).await;
    r.send(AgentCommand::PauseGoal);
    r.until(|e| matches!(e, AgentEvent::Goal { .. })).await;
    r.send(AgentCommand::Submit { text: "note this".into(), attachments: vec![] });
    let turn = r.turn().await;
    assert!(
        !notices(&turn).iter().any(|t| t.starts_with("goal paused")),
        "ordinary paused turns do not repeat the stop"
    );
    r.send(AgentCommand::PauseGoal);
    let ack = r.until(|e| matches!(e, AgentEvent::Notice { text, .. } if text.contains("already paused"))).await;
    assert!(!ack.iter().any(|e| matches!(e, AgentEvent::Goal { .. })), "a repeated pause is not a new transition");
    r.stop().await;
    let sent = last_user_of(&client, 1);
    assert!(sent.starts_with("[goal: paused (paused by you), not running; /goal resume goes on]"), "{sent}");
    assert!(sent.ends_with("note this"), "{sent}");
}

#[tokio::test]
async fn the_system_prompt_is_the_same_before_and_after_the_goal_is_met() {
    let dir = test_tmpdir().unwrap();
    let client = Scripted::new(vec![Reply::Events(text("done\nGOAL DONE")), Reply::Events(text("sure"))]);
    let mut r = start(client.clone(), config(PermissionMode::Auto), None, dir.path()).await;
    r.until(|e| matches!(e, AgentEvent::ModelLimits { .. })).await;
    r.send(AgentCommand::SetGoal { text: Some("ship it".into()), attachments: vec![] });
    r.turn().await;
    r.until(|e| matches!(e, AgentEvent::Goal { .. })).await;
    r.send(AgentCommand::Submit { text: "something else".into(), attachments: vec![] });
    r.turn().await;
    r.stop().await;
    let reqs = client.requests();
    assert!(reqs[0].system.contains("Goal, in the person's words: ship it"));
    assert_eq!(reqs[0].system, reqs[1].system, "the cached prefix does not change when the goal is met");
}

fn clock_line_of(sent: &str) -> &str {
    sent.split(nexo_core::agent::PERSON_MARK).next().unwrap().trim().lines().last().unwrap_or("")
}

#[tokio::test]
async fn each_person_message_carries_its_time_and_the_gap_since_the_previous_one() {
    let dir = test_tmpdir().unwrap();
    let client = Scripted::new(vec![Reply::Events(text("one")), Reply::Events(text("two"))]);
    let mut r = start(client.clone(), config(PermissionMode::Auto), None, dir.path()).await;
    r.until(|e| matches!(e, AgentEvent::ModelLimits { .. })).await;
    r.send(AgentCommand::Submit { text: "first words".into(), attachments: vec![] });
    r.turn().await;
    r.send(AgentCommand::Submit { text: "ok, now the tests".into(), attachments: vec![] });
    r.turn().await;
    r.stop().await;
    let (a, b) = (last_user_of(&client, 0), last_user_of(&client, 1));
    let time_only = |l: &str| l.len() == 10 && l.starts_with('[') && l.ends_with(']') && l.as_bytes()[3] == b':';
    assert!(time_only(clock_line_of(&a)), "{a}");
    let line = clock_line_of(&b);
    let ok = line.starts_with('[')
        && line.as_bytes()[3] == b':'
        && line.as_bytes()[6] == b':'
        && line.ends_with(" after your previous message]")
        && line[1..9].bytes().all(|c| c.is_ascii_digit() || c == b':')
        && line[9..].starts_with(", ");
    assert!(ok, "{b}");
    assert!(b.ends_with(&format!("{}\nok, now the tests", nexo_core::agent::PERSON_MARK)), "{b}");
}

/// A goal set during a turn is judged by what comes after: the reply of that turn was written before the model knew
/// of the goal, so a `GOAL DONE` in it does not meet the goal. The goal then gets its own `[goal set]` request.
#[cfg(unix)]
#[tokio::test]
async fn a_goal_set_during_a_turn_is_not_judged_by_that_turns_reply() {
    let dir = test_tmpdir().unwrap();
    let client = Scripted::new(vec![
        Reply::Events(call("b1", "bash", json!({"command": "sleep 1"}))),
        Reply::Events(text("done\nGOAL DONE")),
        Reply::Events(text("on it")),
        Reply::Events(text("all set\nGOAL DONE")),
    ]);
    let set = tools().with(Arc::new(nexo_tools::bash::Bash));
    let mut r = start_with(client.clone(), config(PermissionMode::Auto), None, dir.path(), set).await;
    r.until(|e| matches!(e, AgentEvent::ModelLimits { .. })).await;
    r.send(AgentCommand::Submit { text: "hi".into(), attachments: vec![] });
    r.until(|e| matches!(e, AgentEvent::ToolStart { .. })).await;
    r.send(AgentCommand::SetGoal { text: Some("write REPORT.md".into()), attachments: vec![] });
    let t1 = r.turn().await;
    assert_eq!(goal_state_of(&t1), Some(GoalState::Active));
    // the goal is still active after that turn: its own request follows, in the history, which
    // keeps the words whole whatever the request carries
    let t2 = r.turn().await;
    assert_eq!(user_texts(&t2), vec!["[goal set] write REPORT.md"]);
    // that request is the goal's first round: the continuation comes after it, and its reply meets the goal
    let evs = r.until(|e| matches!(e, AgentEvent::Goal { state: GoalState::Done, .. })).await;
    assert!(user_texts(&evs).contains(&CONTINUE.to_string()), "{:?}", user_texts(&evs));
    assert_eq!(client.requests().len(), 4);
    r.stop().await;
}

/// The same for a goal resumed during a turn: the reply of that turn does not meet it.
#[cfg(unix)]
#[tokio::test]
async fn a_goal_resumed_during_a_turn_is_not_judged_by_that_turns_reply() {
    let dir = test_tmpdir().unwrap();
    let client = Scripted::new(vec![
        Reply::Events(text("I need one thing from you.\nGOAL WAIT")),
        Reply::Events(call("b1", "bash", json!({"command": "sleep 1"}))),
        Reply::Events(text("all done\nGOAL DONE")),
        Reply::Events(text("checked\nGOAL DONE")),
    ]);
    let set = tools().with(Arc::new(nexo_tools::bash::Bash));
    let mut r = start_with(client.clone(), config(PermissionMode::Auto), None, dir.path(), set).await;
    r.until(|e| matches!(e, AgentEvent::ModelLimits { .. })).await;
    r.send(AgentCommand::SetGoal { text: Some("clean the logs".into()), attachments: vec![] });
    r.turn().await;
    r.until(|e| matches!(e, AgentEvent::Goal { state: GoalState::Waiting, .. })).await;
    r.send(AgentCommand::PauseGoal);
    r.until(|e| matches!(e, AgentEvent::Goal { state: GoalState::Paused(_), .. })).await;
    r.send(AgentCommand::Submit { text: "look at the logs".into(), attachments: vec![] });
    r.until(|e| matches!(e, AgentEvent::ToolStart { .. })).await;
    r.send(AgentCommand::ResumeGoal);
    let t2 = r.turn().await;
    assert_eq!(goal_state_of(&t2), Some(GoalState::Active));
    // the reply of that turn said GOAL DONE before the goal was back: the goal stays active and goes on
    let t3 = r.turn().await;
    assert_eq!(user_texts(&t3), vec![CONTINUE.to_string()]);
    r.until(|e| matches!(e, AgentEvent::Goal { state: GoalState::Done, .. })).await;
    assert_eq!(client.requests().len(), 4);
    r.stop().await;
}

/// The files the person attached to a goal set during a turn wait for that goal's own request and go with it.
#[cfg(unix)]
#[tokio::test]
async fn a_goal_set_during_a_turn_keeps_its_files_for_its_first_request() {
    let dir = test_tmpdir().unwrap();
    std::fs::write(dir.path().join("notes.md"), "the plan is to ship on friday").unwrap();
    let client = Scripted::new(vec![
        Reply::Events(call("b1", "bash", json!({"command": "sleep 1"}))),
        Reply::Events(text("ok")),
        Reply::Events(text("noted\nGOAL DONE")),
    ]);
    let set = tools().with(Arc::new(nexo_tools::bash::Bash));
    let mut r = start_with(client.clone(), config(PermissionMode::Auto), None, dir.path(), set).await;
    r.until(|e| matches!(e, AgentEvent::ModelLimits { .. })).await;
    r.send(AgentCommand::Submit { text: "hi".into(), attachments: vec![] });
    r.until(|e| matches!(e, AgentEvent::ToolStart { .. })).await;
    r.send(AgentCommand::SetGoal {
        text: Some("summarise @notes.md into REPORT.md".into()),
        attachments: vec![nexo_core::agent::Attachment { path: PathBuf::from("notes.md") }],
    });
    r.turn().await;
    let t2 = r.turn().await;
    r.stop().await;
    // the goal's words are read from the history, which keeps them whole whatever the request carries
    let first = user_texts(&t2);
    assert!(first.len() == 1 && first[0].starts_with("[goal set] summarise @notes.md into REPORT.md"), "{first:?}");
    let reqs = client.requests();
    assert_eq!(reqs.len(), 3);
    assert!(!reqs[0].messages[0].text().contains("ship on friday"), "the running turn did not get the file");
    let sent = reqs[2].messages.last().unwrap().text();
    let file = "@notes.md (attached in full, as it is now):\n```md\nthe plan is to ship on friday\n```";
    assert!(sent.contains(file), "{sent}");
    assert_eq!(sent.matches("the plan is to ship on friday").count(), 1, "the file comes once: {sent}");
    assert!(sent.contains("[goal set]"), "{sent}");
}

/// Enter on a queued message stops the turn to run that message at once: the goal is not paused by it, it goes on
/// after the message.
#[tokio::test]
async fn enter_on_a_queued_message_keeps_the_goal_running() {
    let dir = test_tmpdir().unwrap();
    let client = Scripted::new(vec![
        Reply::Hang(vec![StreamEvent::TextDelta("part".into())]),
        Reply::Events(text("second")),
        Reply::Events(text("all set\nGOAL DONE")),
    ]);
    let mut r = start(client.clone(), config(PermissionMode::Auto), None, dir.path()).await;
    r.until(|e| matches!(e, AgentEvent::ModelLimits { .. })).await;
    r.send(AgentCommand::SetGoal { text: Some("tidy up".into()), attachments: vec![] });
    r.until(|e| matches!(e, AgentEvent::TextDelta { .. })).await;
    r.send(AgentCommand::Submit { text: "also check X".into(), attachments: vec![] });
    r.until(|e| matches!(e, AgentEvent::Queued { pending: 1 })).await;
    r.send(AgentCommand::InterruptRun);
    let t1 = r.turn().await;
    assert_eq!(end_of(&t1), TurnEnd::Interrupted);
    // the queued text runs
    let t2 = r.turn().await;
    assert_eq!(text_of(&t2), "second");
    assert!(user_texts(&t2).iter().any(|t| t.contains("also check X")), "{:?}", user_texts(&t2));
    let said: Vec<String> = notices(&t1).into_iter().chain(notices(&t2)).collect();
    assert!(!said.iter().any(|n| n.starts_with("goal paused")), "{said:?}");
    // then the goal goes on by itself
    let t3 = r.turn().await;
    assert!(user_texts(&t3).contains(&CONTINUE.to_string()), "{:?}", user_texts(&t3));
    let evs = r.until(|e| matches!(e, AgentEvent::Goal { state: GoalState::Done, .. })).await;
    assert_eq!(goal_state_of(&evs), Some(GoalState::Done));
    r.stop().await;
}

/// Esc pauses the goal and keeps the queued messages for the person; `/goal resume` starts those messages and the
/// goal goes on after them, where it used to say "goal resumed" and start nothing.
#[tokio::test]
async fn goal_resume_after_esc_runs_the_kept_messages() {
    let dir = test_tmpdir().unwrap();
    let client = Scripted::new(vec![
        Reply::Hang(vec![StreamEvent::TextDelta("part".into())]),
        Reply::Events(text("did X\nGOAL DONE")),
    ]);
    let mut r = start(client.clone(), config(PermissionMode::Auto), None, dir.path()).await;
    r.until(|e| matches!(e, AgentEvent::ModelLimits { .. })).await;
    r.send(AgentCommand::SetGoal { text: Some("tidy up".into()), attachments: vec![] });
    r.until(|e| matches!(e, AgentEvent::TextDelta { .. })).await;
    r.send(AgentCommand::Submit { text: "also X".into(), attachments: vec![] });
    r.until(|e| matches!(e, AgentEvent::Queued { pending: 1 })).await;
    r.send(AgentCommand::Interrupt);
    assert_eq!(end_of(&r.turn().await), TurnEnd::Interrupted);
    let evs =
        r.until(|e| matches!(e, AgentEvent::Notice { text, .. } if text.contains("queued request(s) kept"))).await;
    assert_eq!(goal_state_of(&evs), Some(GoalState::Paused("interrupted".into())));
    r.send(AgentCommand::ResumeGoal);
    let t2 = r.turn().await;
    assert_eq!(goal_state_of(&t2), Some(GoalState::Active));
    assert!(user_texts(&t2).iter().any(|t| t.contains("also X")), "{:?}", user_texts(&t2));
    r.until(|e| matches!(e, AgentEvent::Goal { state: GoalState::Done, .. })).await;
    assert!(client.requests()[1].messages.last().unwrap().text().contains("also X"));
    r.stop().await;
}

/// The person types "stop" while a goal round runs: it joins the round after the read, the model answers it in words,
/// and that reply is neither GOAL DONE nor GOAL WAIT. The goal waits for the person's next message instead of sending
/// `[goal: continue]` over their stop.
#[tokio::test]
async fn a_stop_typed_during_a_goal_round_leaves_the_goal_waiting() {
    let dir = test_tmpdir().unwrap();
    let client = Scripted::new(vec![]);
    let mut r = start(client.clone(), config(PermissionMode::Auto), None, dir.path()).await;
    {
        let mut replies = client.replies.lock().unwrap();
        replies.push_back(Reply::Midway(
            r.handle.commands.clone(),
            Box::new(AgentCommand::Submit { text: "stop".into(), attachments: vec![] }),
            call("c1", "read", json!({"path": "a.rs"})),
        ));
        replies.push_back(Reply::Events(text("OK, stopping")));
        // what the base sends next: the goal's continuation
        replies.push_back(Reply::Events(call("c2", "read", json!({"path": "b.rs"}))));
        replies.push_back(Reply::Events(text("went on\nGOAL DONE")));
    }
    r.until(|e| matches!(e, AgentEvent::ModelLimits { .. })).await;
    r.send(AgentCommand::SetGoal { text: Some("fix the bug".into()), attachments: vec![] });
    r.turn().await;
    let evs = r.until(|e| matches!(e, AgentEvent::Goal { .. })).await;
    assert_eq!(goal_state_of(&evs), Some(GoalState::Waiting), "{:?}", notices(&evs));
    assert!(notices(&evs).iter().any(|n| n.contains("goal waiting: you wrote during the round")));
    super::person_stop::no_turn_within(&mut r, 600).await;
    assert_eq!(client.requests().len(), 2, "the read and the answer to the stop: no continuation");
    // the next message resumes the goal
    r.send(AgentCommand::Submit { text: "go on".into(), attachments: vec![] });
    let t = r.turn().await;
    assert_eq!(goal_state_of(&t), Some(GoalState::Active));
    r.stop().await;
}

/// The same "stop" typed while the round's last reply streams: no tool round takes it in, so it runs as its own
/// request right after the round. Answered in words, it leaves the goal waiting too, instead of a `[goal: continue]`.
#[tokio::test]
async fn a_stop_typed_as_a_goal_round_ends_leaves_the_goal_waiting() {
    let dir = test_tmpdir().unwrap();
    let client = Scripted::new(vec![]);
    let mut r = start(client.clone(), config(PermissionMode::Auto), None, dir.path()).await;
    {
        let mut replies = client.replies.lock().unwrap();
        replies.push_back(Reply::Midway(
            r.handle.commands.clone(),
            Box::new(AgentCommand::Submit { text: "stop".into(), attachments: vec![] }),
            text("looked at the logs"),
        ));
        replies.push_back(Reply::Events(text("OK, stopping")));
        // what the base sends next: the goal's continuation
        replies.push_back(Reply::Events(text("went on\nGOAL DONE")));
    }
    r.until(|e| matches!(e, AgentEvent::ModelLimits { .. })).await;
    r.send(AgentCommand::SetGoal { text: Some("fix the bug".into()), attachments: vec![] });
    r.turn().await;
    let t2 = r.turn().await;
    let said = user_texts(&t2);
    assert!(said.iter().any(|t| t.contains("stop")), "the stop runs as its own request: {said:?}");
    let evs = r.until(|e| matches!(e, AgentEvent::Goal { .. })).await;
    assert_eq!(goal_state_of(&evs), Some(GoalState::Waiting), "{:?}", notices(&evs));
    super::person_stop::no_turn_within(&mut r, 600).await;
    assert_eq!(client.requests().len(), 2, "the round and the answer to the stop: no continuation");
    r.stop().await;
}

#[tokio::test]
async fn first_erroneous_brief_cannot_replace_goal_even_after_reopen() {
    let dir = test_tmpdir().unwrap();
    let original = "Take over the billing service on example.com";
    let unrelated = json!({"want":"Fix Race", "why":"context", "how":"edit code", "done":"tests"});
    let client =
        Scripted::new(vec![Reply::Events(call("g1", "goal_brief", unrelated)), Reply::Events(text("GOAL WAIT"))]);
    let mut r = start(client.clone(), config(PermissionMode::Auto), None, dir.path()).await;
    let id = match r.next().await {
        AgentEvent::Ready { session_id, .. } => session_id,
        e => panic!("{e:?}"),
    };
    r.send(AgentCommand::SetGoal { text: Some(original.into()), attachments: vec![] });
    let evs = r.turn().await;
    assert!(!evs.iter().any(|e| matches!(e, AgentEvent::Goal { text: Some(t), .. } if t.contains("Race"))));
    let reqs = client.requests();
    assert!(reqs.iter().all(|q| q.system.contains(original) && !q.system.contains("Race")));
    assert!(reqs.iter().all(|q| !q.tools.iter().any(|t| t.name == "goal_brief")));
    assert!(!last_text_part(reqs.last().unwrap()).unwrap_or_default().contains("Want: Fix Race"));
    r.stop().await;
    let s = nexo_agent::session::Session::open(&id).unwrap();
    assert_eq!(s.goal(), Some(original));
    assert_eq!(s.goal_original(), Some(original));
    let mut r = start(Scripted::new(vec![]), config(PermissionMode::Auto), Some(id), dir.path()).await;
    let evs = r.until(|e| matches!(e, AgentEvent::Goal { .. })).await;
    assert_eq!(goal_of(&evs).and_then(|g| g.0), Some(original.into()));
    assert!(last_goal_log(&evs).unwrap().brief.is_none());
    r.stop().await;
}

#[tokio::test]
async fn reopening_legacy_brief_with_original_never_injects_it_as_goal() {
    let d = test_tmpdir().unwrap();
    data_dir();
    let mut s = nexo_agent::session::Session::create(d.path(), "mock", "m1").unwrap();
    s.record_goal(Some("Take over the billing service")).unwrap();
    s.record_goal_text("Want: Fix Race\nWhy: context\nHow: edit\nDone when: tests", Default::default()).unwrap();
    let id = s.id().to_string();
    drop(s);
    let client = Scripted::new(vec![Reply::Events(text("ok"))]);
    let mut r = start(client.clone(), config(PermissionMode::Auto), Some(id), d.path()).await;
    let evs = r.until(|e| matches!(e, AgentEvent::Goal { .. })).await;
    assert_eq!(goal_of(&evs).and_then(|g| g.0).as_deref(), Some("Take over the billing service"));
    assert!(last_goal_log(&evs).unwrap().brief.is_none());
    r.send(AgentCommand::Submit { text: "hello".into(), attachments: vec![] });
    r.turn().await;
    let reqs = client.requests();
    assert!(reqs[0].system.contains("Take over the billing service"));
    assert!(!reqs[0].system.contains("Race"));
    assert!(!last_text_part(&reqs[0]).unwrap_or_default().contains("Race"));
    r.stop().await;
}

/// A run with the goal check on: what the scripted model says to it, then the goal's own work.
async fn checked_goal(replies: Vec<Reply>, goal: &str) -> (Vec<ModelRequest>, Vec<AgentEvent>) {
    let dir = test_tmpdir().unwrap();
    let client = Scripted::new(replies);
    let mut cfg = config(PermissionMode::Auto);
    cfg.agent.goal_check = true;
    let mut r = start(client.clone(), cfg, None, dir.path()).await;
    r.until(|e| matches!(e, AgentEvent::ModelLimits { .. })).await;
    r.send(AgentCommand::SetGoal { text: Some(goal.into()), attachments: vec![] });
    let evs = r.turn().await;
    let log = r.until(|e| matches!(e, AgentEvent::Goal { .. })).await;
    r.stop().await;
    (client.requests(), [evs, log].concat())
}

#[tokio::test]
async fn a_clear_goal_keeps_the_persons_words_and_gets_no_brief() {
    let (reqs, evs) =
        checked_goal(vec![Reply::Events(text("CLEAR")), Reply::Events(text("done\nGOAL DONE"))], "make the tests pass")
            .await;
    assert_eq!(reqs.len(), 2, "one check, one round");
    assert!(reqs[0].system.contains("CLEAR") && reqs[0].tools.is_empty() && reqs[0].max_tokens <= 2048);
    assert!(reqs[1].system.contains("Goal, in the person's words: make the tests pass"));
    assert!(!reqs[1].system.contains("ordered by a quick check"));
    assert_eq!(last_goal_log(&evs).unwrap().brief, None);
}

#[tokio::test]
async fn a_messy_goal_gets_a_brief_beside_the_persons_words() {
    let brief = "REWRITE\nWant: 1. fix the lexer 2. then the parser\nWhy: the build is red\nHow: small commits\nDone when: cargo test passes";
    let (reqs, evs) =
        checked_goal(vec![Reply::Events(text(brief)), Reply::Events(text("done\nGOAL DONE"))], "parser lexer fix pls")
            .await;
    assert_eq!(reqs.len(), 2);
    let sys = &reqs[1].system;
    assert!(sys.contains("Goal, in the person's words: parser lexer fix pls"), "{sys}");
    assert!(sys.contains("ordered by a quick check") && sys.contains("Want: 1. fix the lexer 2. then the parser"));
    assert!(sys.contains("Done when: cargo test passes"));
    let log = last_goal_log(&evs).unwrap();
    assert_eq!(log.original.as_deref(), Some("parser lexer fix pls"));
    assert!(log.brief.as_deref().is_some_and(|b| b.starts_with("Want: ")));
}

#[tokio::test]
async fn a_failed_goal_check_falls_back_to_the_goal_as_typed_without_a_warning() {
    let err = ProviderError::new(ErrorKind::Other, "boom");
    let (reqs, evs) =
        checked_goal(vec![Reply::Err(err), Reply::Events(text("done\nGOAL DONE"))], "parser lexer fix pls").await;
    assert_eq!(reqs.len(), 2);
    assert!(reqs[1].system.contains("parser lexer fix pls") && !reqs[1].system.contains("ordered by a quick check"));
    assert_eq!(last_goal_log(&evs).unwrap().brief, None);
    assert!(
        !evs.iter().any(|e| matches!(e, AgentEvent::Notice { level: Level::Warn | Level::Error, .. })),
        "{:?}",
        notices(&evs)
    );
}

#[tokio::test]
async fn slow_goal_check_does_not_delay_the_turn() {
    let dir = test_tmpdir().unwrap();
    let client = Scripted::new(vec![Reply::Hang(vec![]), Reply::Events(text("working\nGOAL DONE"))]);
    let mut cfg = config(PermissionMode::Auto);
    cfg.agent.goal_check = true;
    let mut r = start(client, cfg, None, dir.path()).await;
    r.until(|e| matches!(e, AgentEvent::ModelLimits { .. })).await;
    r.send(AgentCommand::SetGoal { text: Some("work".into()), attachments: vec![] });
    let events =
        tokio::time::timeout(std::time::Duration::from_secs(3), r.turn()).await.expect("goal turn blocked by check");
    assert!(text_of(&events).contains("working"));
    r.stop().await;
}

/// Runs three `todo` calls (open, all done, all done again) and gives what the model was sent as tool results.
async fn todo_results(on: bool) -> String {
    let dir = test_tmpdir().unwrap();
    let open = json!({"items": [{"text": "a", "status": "done"}, {"text": "b", "status": "pending"}]});
    let all = json!({"items": [{"text": "a", "status": "done"}, {"text": "b", "status": "done"}]});
    let client = Scripted::new(vec![
        Reply::Events(call("c1", "todo", open)),
        Reply::Events(call("c2", "todo", all.clone())),
        Reply::Events(call("c3", "todo", all)),
        Reply::Events(text("ok")),
    ]);
    let todo_tools = tools().with(Arc::new(nexo_tools::todo::Todo::with_dir(dir.path().to_path_buf())));
    let mut cfg = config(PermissionMode::Auto);
    cfg.agent.time_report = on;
    let mut r = start_with(client.clone(), cfg, None, dir.path(), todo_tools).await;
    r.until(|e| matches!(e, AgentEvent::ModelLimits { .. })).await;
    r.send(AgentCommand::Submit { text: "plan".into(), attachments: vec![] });
    r.turn().await;
    let reqs = client.requests();
    let last = reqs.last().expect("a request");
    let s = format!("{:?}", last.messages);
    r.stop().await;
    s
}

#[tokio::test]
async fn the_time_report_rides_once_on_the_todo_call_that_completes_the_list() {
    let on = todo_results(true).await;
    assert_eq!(
        on.matches("[nexo analytics | measured by nexo, not written by the person | no reply needed]").count(),
        1,
        "{on}"
    );
    assert!(on.contains("Todo list \\\"a; b\\\" done in"), "{on}");
}

#[tokio::test]
async fn without_time_report_a_todo_result_has_no_report() {
    let off = todo_results(false).await;
    assert!(!off.contains("nexo analytics"), "{off}");
}

#[test]
fn the_time_report_is_on_by_default() {
    assert!(nexo_core::config::AgentConfig::default().time_report);
}

/// Runs the scripted calls (each a tool call, in order) under a goal when `goal`, and gives, per call, the
/// tool result the model was sent.
async fn note_results(calls: Vec<(&str, serde_json::Value)>, goal: bool, on: bool) -> Vec<String> {
    let dir = test_tmpdir().unwrap();
    let n = calls.len();
    let mut replies: Vec<Reply> =
        calls.into_iter().enumerate().map(|(i, (name, a))| Reply::Events(call(&format!("c{i}"), name, a))).collect();
    replies.push(Reply::Events(text("ok")));
    let client = Scripted::new(replies);
    let todo_tools = tools().with(Arc::new(nexo_tools::todo::Todo::with_dir(dir.path().to_path_buf())));
    let mut cfg = config(PermissionMode::Auto);
    cfg.agent.goal_todo_note = on;
    cfg.agent.goal_check = false;
    let mut r = start_with(client.clone(), cfg, None, dir.path(), todo_tools).await;
    r.until(|e| matches!(e, AgentEvent::ModelLimits { .. })).await;
    if goal {
        r.send(AgentCommand::SetGoal { text: Some("work".into()), attachments: vec![] });
    } else {
        r.send(AgentCommand::Submit { text: "plan".into(), attachments: vec![] });
    }
    r.turn().await;
    let reqs = client.requests();
    // request i+1 carries the result of call i
    let out = (1..=n).map(|i| format!("{:?}", reqs[i].messages.last().unwrap())).collect();
    r.stop().await;
    out
}

fn items(v: &[(&str, &str)]) -> serde_json::Value {
    json!({"items": v.iter().map(|(t, s)| json!({"text": t, "status": s})).collect::<Vec<_>>()})
}

const NO_GOAL: &str = "[nexo] No goal is running and";

#[tokio::test]
async fn goal_done_with_open_todo_items_lists_them() {
    let o = note_results(
        vec![
            ("todo", items(&[("a", "done"), ("fix the parser", "pending"), ("ship", "in_progress")])),
            ("goal", json!({"action": "done"})),
        ],
        true,
        true,
    )
    .await;
    println!("{}", o[1]);
    assert!(
        o[1].contains("goal met") && o[1].contains("still has 2 open items: \\\"fix the parser\\\", \\\"ship\\\""),
        "{}",
        o[1]
    );
    assert!(o[1].contains("resume the goal") && o[1].contains("wait on the person"), "{}", o[1]);
    assert!(!o[0].contains(NO_GOAL), "a running goal is not nagged: {}", o[0]);
}

#[tokio::test]
async fn goal_done_with_everything_done_has_no_note() {
    let o =
        note_results(vec![("todo", items(&[("a", "done")])), ("goal", json!({"action": "done"}))], true, true).await;
    assert!(o[1].contains("goal met") && !o[1].contains("open item"), "{}", o[1]);
}

#[tokio::test]
async fn todo_with_open_items_and_no_goal_says_so_once_per_change() {
    let two = items(&[("a", "pending"), ("b", "pending")]);
    let ticked = items(&[("a", "done"), ("b", "pending")]);
    let three = items(&[("a", "pending"), ("b", "pending"), ("c", "pending")]);
    let o =
        note_results(vec![("todo", two.clone()), ("todo", two), ("todo", ticked), ("todo", three)], false, true).await;
    println!("{}", o[0]);
    assert!(o[0].contains("[nexo] No goal is running and 2 todo items are open; set a goal to keep working on them across turns, or leave it if they wait on the person."), "{}", o[0]);
    assert!(!o[1].contains(NO_GOAL), "{}", o[1]);
    assert!(!o[2].contains(NO_GOAL), "ticking one off is not a change: {}", o[2]);
    assert!(o[3].contains("and 3 todo items"), "{}", o[3]);
}

#[tokio::test]
async fn the_goal_todo_note_off_adds_nothing() {
    let open = items(&[("a", "pending")]);
    let o = note_results(vec![("todo", open), ("goal", json!({"action": "done"}))], true, false).await;
    assert!(!o[0].contains("[nexo]") && !o[1].contains("open item"), "{o:?}");
    let o = note_results(vec![("todo", items(&[("a", "pending")]))], false, false).await;
    assert!(!o[0].contains(NO_GOAL), "{o:?}");
}

#[test]
fn the_goal_todo_note_is_on_by_default() {
    assert!(nexo_core::config::AgentConfig::default().goal_todo_note);
}

/// With `time_report` and `goal_todo_note` both off, a result is exactly what the tool alone says.
#[tokio::test]
async fn with_the_time_report_off_goal_done_and_todo_done_are_unchanged() {
    for report in [false] {
        let dir = test_tmpdir().unwrap();
        let all = items(&[("a", "done"), ("b", "done")]);
        let client = Scripted::new(vec![
            Reply::Events(call("c0", "todo", all.clone())),
            Reply::Events(call("c1", "goal", json!({"action": "done"}))),
            Reply::Events(text("ok")),
        ]);
        let todo_tools = tools().with(Arc::new(nexo_tools::todo::Todo::with_dir(dir.path().to_path_buf())));
        let mut cfg = config(PermissionMode::Auto);
        cfg.agent.time_report = report;
        cfg.agent.goal_todo_note = false;
        cfg.agent.goal_check = false;
        let mut r = start_with(client.clone(), cfg, None, dir.path(), todo_tools).await;
        r.until(|e| matches!(e, AgentEvent::ModelLimits { .. })).await;
        r.send(AgentCommand::SetGoal { text: Some("work".into()), attachments: vec![] });
        r.turn().await;
        let reqs = client.requests();
        let goal_msg = format!("{:?}", reqs[2].messages.last().unwrap());
        let todo_msg = format!("{:?}", reqs[1].messages.last().unwrap());
        r.stop().await;
        // the expected todo result is the tool's own output, computed without the agent loop
        let own = nexo_tools::todo::Todo::with_dir(dir.path().join("own"));
        let expected =
            nexo_core::tool::Tool::run(&own, all, &nexo_core::tool::ToolContext::new(dir.path().to_path_buf())).await;
        println!("{goal_msg}\n{todo_msg}\n{expected:?}");
        assert!(
            goal_msg.contains("\"goal met\"") && !goal_msg.contains("nexo analytics") && !goal_msg.contains("[nexo]"),
            "{goal_msg}"
        );
        assert!(!todo_msg.contains("nexo analytics") && !todo_msg.contains("[nexo]"), "{todo_msg}");
        // exactly the tool's own text, then the end of the message: nothing appended
        let inner = expected.content.escape_debug().to_string();
        assert!(todo_msg.contains(&format!("{inner}\"")), "{todo_msg}");
        let goal_tail = goal_msg.split("goal met").nth(1).unwrap_or("");
        assert!(goal_tail.trim_start_matches(|c: char| c != '"').starts_with('"'), "{goal_msg}");
    }
}
