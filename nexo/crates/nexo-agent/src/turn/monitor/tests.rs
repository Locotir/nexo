use super::*;
#[tokio::test]
async fn monitor_snapshots_follow_state_transitions() {
    use nexo_core::agent::MonitorStatus::*;
    let d = tempfile::tempdir().unwrap();
    let mut rt = runtime(d.path()).await;
    let (mut handle, ends) = nexo_core::agent::channels();
    rt.events = ends.events;
    let job = rt.jobs.start(nexo_core::jobs::JobKind::Shell, "work");
    let id = job.id();
    command(&mut rt, &serde_json::json!({"action":"create", "id":id}));
    let state = |event| match event {
        AgentEvent::Monitors { states, .. } => states,
        other => panic!("{other:?}"),
    };
    assert_eq!(state(handle.events.try_recv().unwrap()), vec![(id, Listening)]);
    rt.monitors.1 = Some((id, 0, 0));
    turn_end(&mut rt, TurnEnd::Error);
    // Failure also sends a notice.
    let events: Vec<_> = std::iter::from_fn(|| handle.events.try_recv().ok()).collect();
    assert!(events.iter().any(|e| matches!(e, AgentEvent::Monitors { states, .. } if states == &vec![(id, Paused)])));
    command(&mut rt, &serde_json::json!({"action":"resume", "id":id}));
    assert_eq!(state(handle.events.try_recv().unwrap()), vec![(id, Listening)]);
    command(&mut rt, &serde_json::json!({"action":"cancel", "id":id}));
    assert_eq!(state(handle.events.try_recv().unwrap()), vec![(id, Closing)]);
    tick(&mut rt).await;
    assert_eq!(state(handle.events.try_recv().unwrap()), vec![]);
}

#[test]
fn monitor_queue_is_bounded_and_counts_loss() {
    let now = Instant::now();
    let mut m = Monitor {
        id: 1,
        claim: None,
        terminal: None,
        terminal_inflight: false,
        completion_consumed: false,
        from: 0,
        pending: String::new(),
        dropped: 0,
        next: now,
        closing: false,
        paused: false,
        failed: None,
    };
    m.push("hello");
    m.push(&"x".repeat(MAX_PENDING));
    assert!(m.pending.starts_with("hello\n"));
    assert_eq!(m.dropped, 1);
    assert!(m.pending.len() <= MAX_PENDING);
}

#[test]
fn long_unicode_line_keeps_valid_prefix() {
    let now = Instant::now();
    let mut m = Monitor {
        id: 1,
        claim: None,
        terminal: None,
        terminal_inflight: false,
        completion_consumed: false,
        from: 0,
        pending: String::new(),
        dropped: 0,
        next: now,
        closing: false,
        paused: false,
        failed: None,
    };
    m.push(&"é".repeat(MAX_PENDING));
    assert!(!m.pending.trim().is_empty());
    assert!(m.pending.len() <= MAX_PENDING);
    assert_eq!(m.dropped, 1);
}

#[tokio::test]
async fn failure_pauses_without_replay_and_retains_output() {
    let d = tempfile::tempdir().unwrap();
    let mut rt = runtime(d.path()).await;
    watch(&mut rt, 1, false);
    rt.monitors.0[0].push("first");
    rt.monitors.1 = Some((1, rt.monitors.0[0].pending.len(), 0));
    rt.monitors.0[0].push("later");
    turn_end(&mut rt, TurnEnd::Error);
    assert_eq!(rt.monitors.0[0].pending, "first\nlater\n");
    assert!(rt.monitors.0[0].paused);
    rt.monitors.0[0].next = Instant::now() - COOLDOWN;
    tick(&mut rt).await;
    assert!(rt.turn.is_none());
    assert_eq!(rt.monitors.0[0].pending, "first\nlater\n");
    let shown = command(&mut rt, &serde_json::json!({"action":"show", "id":1}));
    assert!(!shown.is_error);
    assert!(format!("{shown:?}").contains("first\\\\nlater"));
    let listed = command(&mut rt, &serde_json::json!({"action":"list"}));
    assert!(format!("{listed:?}").contains("paused"));
    let resumed = command(&mut rt, &serde_json::json!({"action":"resume", "id":1}));
    assert!(!resumed.is_error);
    assert_eq!(rt.monitors.0[0].pending, "later\n");
    assert!(!rt.monitors.0[0].paused);
    assert!(command(&mut rt, &serde_json::json!({"action":"resume", "id":1})).is_error);
}

#[tokio::test]
async fn failed_monitor_suppresses_later_job_completion_turn() {
    let d = tempfile::tempdir().unwrap();
    let mut rt = runtime(d.path()).await;
    let job = rt.jobs.start(nexo_core::jobs::JobKind::Shell, "test");
    let id = job.id();
    watch(&mut rt, id, false);
    rt.monitors.0[0].push("uncertain action");
    rt.monitors.1 = Some((id, rt.monitors.0[0].pending.len(), 0));
    turn_end(&mut rt, TurnEnd::Error);
    job.finish(true, "done");
    let info = rt.jobs.get(id).unwrap();
    super::super::lifecycle::on_job_change(&mut rt, Ok(nexo_core::jobs::JobChange(info))).await;
    assert!(rt.turn.is_none());
    assert!(rt.jobs.untold().iter().all(|j| j.id != id));
    assert!(rt.monitors.0[0].paused);
}

#[tokio::test]
async fn paused_monitor_blocks_reviews_until_cancelled() {
    let d = tempfile::tempdir().unwrap();
    let mut rt = runtime(d.path()).await;
    let job = rt.jobs.start(nexo_core::jobs::JobKind::Shell, "test");
    let id = job.id();
    let generation = rt.jobs.review_generation(id).unwrap();
    watch(&mut rt, id, false);
    rt.monitors.0[0].push("uncertain action");
    rt.monitors.1 = Some((id, rt.monitors.0[0].pending.len(), 0));
    turn_end(&mut rt, TurnEnd::Error);
    assert!(rt.jobs.monitored(id));
    assert!(rt.jobs.review_generation(id).is_none());
    assert!(!rt.jobs.stop_for_review(id, generation, 0, "stale"));
    assert!(!command(&mut rt, &serde_json::json!({"action":"cancel", "id":id})).is_error);
    assert!(!rt.jobs.monitored(id));
    assert!(!rt.jobs.stop_for_review(id, generation, 0, "stale after cancellation"));
    assert!(rt.jobs.review_generation(id).is_some());
}

#[tokio::test]
async fn failure_then_resume_preserves_later_terminal() {
    let d = tempfile::tempdir().unwrap();
    let mut rt = runtime(d.path()).await;
    let job = rt.jobs.start(nexo_core::jobs::JobKind::Shell, "test");
    let id = job.id();
    watch(&mut rt, id, false);
    rt.monitors.0[0].push("first");
    rt.monitors.1 = Some((id, 6, 0));
    turn_end(&mut rt, TurnEnd::Error);
    assert!(!command(&mut rt, &serde_json::json!({"action":"resume", "id":id})).is_error);
    job.finish(true, "exit 0");
    rt.state.lock().await.held = true;
    tick(&mut rt).await;
    assert!(rt.monitors.0[0].terminal.is_some());
    assert!(rt.jobs.take_ended().is_empty());
}

#[tokio::test]
async fn clear_consumes_uncertain_but_releases_idle_claim() {
    for inflight in [false, true] {
        let d = tempfile::tempdir().unwrap();
        let mut rt = runtime(d.path()).await;
        let job = rt.jobs.start(nexo_core::jobs::JobKind::Shell, "test");
        let id = job.id();
        watch(&mut rt, id, false);
        if inflight {
            rt.monitors.1 = Some((id, 0, 0));
        }
        clear(&mut rt);
        job.finish(true, "done");
        assert_eq!(rt.jobs.take_ended().len(), usize::from(!inflight));
    }
}

#[tokio::test]
async fn completion_during_monitor_turn_does_not_start_another_turn_after_failure() {
    let d = tempfile::tempdir().unwrap();
    let mut rt = runtime(d.path()).await;
    let job = rt.jobs.start(nexo_core::jobs::JobKind::Shell, "test");
    let id = job.id();
    watch(&mut rt, id, false);
    rt.monitors.0[0].push("uncertain action");
    rt.monitors.1 = Some((id, rt.monitors.0[0].pending.len(), 0));
    rt.turn = Some(tokio::spawn(async { std::future::pending::<super::super::start::TurnResult>().await }));
    job.finish(true, "done");
    let info = rt.jobs.get(id).unwrap();
    super::super::lifecycle::on_job_change(&mut rt, Ok(nexo_core::jobs::JobChange(info))).await;
    assert!(!rt.turn.as_ref().unwrap().is_finished());
    rt.turn.take().unwrap().abort();
    super::super::lifecycle::on_turn_end(&mut rt, Ok(super::super::start::TurnResult::Ended(TurnEnd::Error))).await;
    assert!(rt.turn.is_none());
    assert!(rt.jobs.untold().iter().all(|j| j.id != id));
    assert!(rt.monitors.0[0].paused);
}

#[tokio::test]
async fn cancel_during_delivery_waits_for_outcome() {
    for reason in [TurnEnd::Done, TurnEnd::Error] {
        let d = tempfile::tempdir().unwrap();
        let mut rt = runtime(d.path()).await;
        let job = rt.jobs.start(nexo_core::jobs::JobKind::Shell, "test");
        let id = job.id();
        watch(&mut rt, id, false);
        rt.monitors.0[0].push("uncertain action");
        rt.monitors.1 = Some((id, rt.monitors.0[0].pending.len(), 0));
        job.line("later buffered");
        assert!(!command(&mut rt, &serde_json::json!({"action":"cancel", "id":id})).is_error);
        assert!(command(&mut rt, &serde_json::json!({"action":"cancel", "id":id})).is_error);
        job.line("after cancel");
        drain(&mut rt);
        job.finish(true, "done");
        turn_end(&mut rt, reason);
        assert!(rt.jobs.untold().is_empty());
        if reason == TurnEnd::Done {
            assert_eq!(rt.monitors.0[0].pending, "later buffered\n");
            rt.monitors.0[0].next = Instant::now() - COOLDOWN;
            tick(&mut rt).await;
            assert!(rt.turn.is_some());
            rt.turn.take().unwrap().abort();
            turn_end(&mut rt, TurnEnd::Done);
            tick(&mut rt).await;
            assert!(rt.monitors.0.is_empty());
        } else {
            assert!(rt.monitors.0[0].paused);
            assert_eq!(rt.monitors.0[0].pending, "uncertain action\nlater buffered\n");
            assert!(!command(&mut rt, &serde_json::json!({"action":"resume", "id":id})).is_error);
            assert_eq!(rt.monitors.0[0].pending, "later buffered\n");
        }
    }
}

#[tokio::test]
async fn cancel_during_delivery_recovers_lagged_lines_at_boundary() {
    let d = tempfile::tempdir().unwrap();
    let mut rt = runtime(d.path()).await;
    let job = rt.jobs.start(nexo_core::jobs::JobKind::Shell, "test");
    let noise = rt.jobs.start(nexo_core::jobs::JobKind::Shell, "noise");
    let id = job.id();
    assert!(!command(&mut rt, &serde_json::json!({"action":"create", "id":id})).is_error);
    job.line("first");
    drain(&mut rt);
    tick(&mut rt).await;
    assert!(rt.turn.is_some());
    job.line("before cancel");
    for _ in 0..300 {
        noise.line("noise");
    }
    assert!(!command(&mut rt, &serde_json::json!({"action":"cancel", "id":id})).is_error);
    job.line("after cancel");
    drain(&mut rt);
    rt.turn.take().unwrap().abort();
    turn_end(&mut rt, TurnEnd::Done);
    assert_eq!(rt.monitors.0[0].pending, "before cancel\n");
    assert_eq!(rt.monitors.0[0].dropped, 0);
}

#[tokio::test]
async fn create_transfers_completion_even_during_another_turn() {
    let d = tempfile::tempdir().unwrap();
    let mut rt = runtime(d.path()).await;
    let job = rt.jobs.start(nexo_core::jobs::JobKind::Shell, "test");
    let id = job.id();
    assert!(!command(&mut rt, &serde_json::json!({"action":"create", "id":id})).is_error);
    job.line("output");
    job.finish(true, "done");
    assert!(rt.jobs.take_ended().is_empty());
    let info = rt.jobs.get(id).unwrap();
    super::super::lifecycle::on_job_change(&mut rt, Ok(nexo_core::jobs::JobChange(info))).await;
    assert!(rt.turn.is_none());
    rt.state.lock().await.held = true;
    tick(&mut rt).await;
    assert_eq!(rt.monitors.0[0].pending, "output\n");
}

#[tokio::test]
async fn success_only_acknowledges_delivered_prefix() {
    let d = tempfile::tempdir().unwrap();
    let mut rt = runtime(d.path()).await;
    watch(&mut rt, 1, false);
    rt.monitors.0[0].push("first");
    rt.monitors.1 = Some((1, 6, 0));
    rt.monitors.0[0].push("later");
    turn_end(&mut rt, TurnEnd::Done);
    assert_eq!(rt.monitors.0[0].pending, "later\n");
    assert!(!rt.monitors.0[0].paused);
}

#[tokio::test]
async fn silent_terminal_is_delivered_and_failure_does_not_replay() {
    for ok in [true, false] {
        let d = tempfile::tempdir().unwrap();
        let mut rt = runtime(d.path()).await;
        let job = rt.jobs.start(nexo_core::jobs::JobKind::Shell, "silent");
        let id = job.id();
        assert!(!command(&mut rt, &serde_json::json!({"action":"create", "id":id})).is_error);
        job.finish(ok, if ok { "exit 0" } else { "exit 7" });
        tick(&mut rt).await;
        assert!(rt.turn.is_some());
        assert!(rt.monitors.0[0].terminal.is_some());
        assert!(rt.jobs.take_ended().is_empty());
        rt.turn.take().unwrap().abort();
        turn_end(&mut rt, TurnEnd::Error);
        assert!(rt.monitors.0[0].paused);
        assert!(format!("{:?}", command(&mut rt, &serde_json::json!({"action":"show", "id":id}))).contains("exit"));
        tick(&mut rt).await;
        assert!(rt.turn.is_none());
        assert!(!command(&mut rt, &serde_json::json!({"action":"resume", "id":id})).is_error);
        tick(&mut rt).await;
        assert!(rt.monitors.0.is_empty());
        assert!(rt.jobs.take_ended().is_empty());
    }
}

#[tokio::test]
async fn already_delivered_completion_cannot_be_monitored() {
    let d = tempfile::tempdir().unwrap();
    let mut rt = runtime(d.path()).await;
    let job = rt.jobs.start(nexo_core::jobs::JobKind::Shell, "done");
    let id = job.id();
    job.finish(true, "exit 0");
    assert_eq!(rt.jobs.take_ended().len(), 1);
    assert!(command(&mut rt, &serde_json::json!({"action":"create", "id":id})).is_error);
}

struct Idle;

#[async_trait::async_trait]
impl ModelClient for Idle {
    async fn stream(
        &self,
        _: &ProviderConfig,
        _: &ModelRequest,
        _: u32,
    ) -> Result<nexo_core::provider::EventStream, ProviderError> {
        Err(ProviderError::new(ErrorKind::Other, "not called"))
    }
}

pub(in crate::turn) async fn runtime(d: &Path) -> Runtime {
    let mut config = Config::default();
    let mut provider = ProviderConfig::new("mock", "http://mock", None);
    provider.models = vec!["m1".into()];
    config.providers.insert("mock".into(), provider);
    config.agent.attach_budget = 0;
    config.agent.check_at_start = false;
    let (_handle, ends) = nexo_core::agent::channels();
    Runtime::build(
        ends.events,
        AgentSetup {
            config,
            cwd: d.to_path_buf(),
            provider: "mock".into(),
            model: "m1".into(),
            tools: ToolSet::new(),
            client: Arc::new(Idle),
            resume: None,
            gate: None,
            mail: None,
            mcp: None,
            model_pinned: false,
        },
    )
    .await
    .unwrap()
}

pub(super) fn watch(rt: &mut Runtime, id: u32, _expired: bool) {
    let now = Instant::now();
    rt.monitors.0.push(Monitor {
        id,
        claim: rt.jobs.register_monitor(id),
        terminal: None,
        terminal_inflight: false,
        completion_consumed: false,
        from: 0,
        pending: String::new(),
        dropped: 0,
        next: now + COOLDOWN,
        closing: false,
        paused: false,
        failed: None,
    });
}

mod more;
