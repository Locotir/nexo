use super::*;
#[tokio::test]
async fn noisy_monitor_and_due_loop_both_make_progress() {
    let d = tempfile::tempdir().unwrap();
    let mut rt = runtime(d.path()).await;
    let job = rt.jobs.start(nexo_core::jobs::JobKind::Shell, "noisy");
    watch(&mut rt, job.id(), false);
    rt.monitors.0[0].push("output");
    rt.monitors.0[0].next = Instant::now() - COOLDOWN;
    scheduled::command(&mut rt, "60s do work", true);
    let (_tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
    let mut prefer_loop = false;
    assert!(!super::super::automatic_tick(&mut rt, &mut rx, &mut prefer_loop).await);
    assert!(rt.turn.is_some(), "monitor should get the first opportunity");
    rt.turn.take().unwrap().abort();
    turn_end(&mut rt, TurnEnd::Done);
    rt.monitors.0[0].push("more output");
    rt.monitors.0[0].next = Instant::now() - COOLDOWN;
    assert!(!super::super::automatic_tick(&mut rt, &mut rx, &mut prefer_loop).await);
    assert!(scheduled::preparing(&rt.loops), "due loop must prepare despite a continuously ready monitor");
    assert!(rt.turn.is_none());
    let outcome = scheduled::wait_hook(&mut rt.loops).await;
    scheduled::hook_done(&mut rt, outcome).await;
    assert!(!super::super::automatic_tick(&mut rt, &mut rx, &mut prefer_loop).await);
    assert!(rt.turn.is_some(), "prepared loop should be admitted");
    rt.turn.take().unwrap().abort();
    scheduled::turn_end(&mut rt, TurnEnd::Done);
    assert!(!super::super::automatic_tick(&mut rt, &mut rx, &mut prefer_loop).await);
    assert_eq!(rt.monitors.1.unwrap().0, job.id(), "monitor gets next opportunity");
    rt.turn.take().unwrap().abort();
}

#[tokio::test]
async fn continuously_ready_monitor_does_not_starve_others() {
    let d = tempfile::tempdir().unwrap();
    let mut rt = runtime(d.path()).await;
    let jobs: Vec<_> = (0..3).map(|_| rt.jobs.start(nexo_core::jobs::JobKind::Shell, "test")).collect();
    let ready = Instant::now() - COOLDOWN;
    for job in &jobs {
        watch(&mut rt, job.id(), false);
        let m = rt.monitors.0.last_mut().unwrap();
        m.push("output");
        m.next = ready;
    }

    for job in &jobs {
        tick(&mut rt).await;
        assert_eq!(rt.monitors.1.unwrap().0, job.id());
        rt.turn.take().unwrap().abort();
        turn_end(&mut rt, TurnEnd::Done);
        // Simulate a noisy job and a turn lasting longer than the cooldown.
        let m = rt.monitors.0.iter_mut().find(|m| m.id == job.id()).unwrap();
        m.push("more output");
        m.next = Instant::now() - Duration::from_secs(1);
    }
    tick(&mut rt).await;
    assert_eq!(rt.monitors.1.unwrap().0, jobs[0].id());
    rt.turn.take().unwrap().abort();
}

#[tokio::test]
async fn create_captures_retained_output_without_replaying_queued_events_even_after_exit() {
    let d = tempfile::tempdir().unwrap();
    let mut rt = runtime(d.path()).await;
    let job = rt.jobs.start(nexo_core::jobs::JobKind::Shell, "quick");
    let id = job.id();
    job.line("before");
    assert!(!command(&mut rt, &serde_json::json!({"action":"create", "id":id})).is_error);
    job.line("after");
    job.finish(true, "done");
    rt.state.lock().await.held = true;
    tick(&mut rt).await;
    assert_eq!(rt.monitors.0[0].pending, "before\nafter\n");
    assert!(rt.monitors.0[0].closing);

    let quick = rt.jobs.start(nexo_core::jobs::JobKind::Shell, "finished");
    let id = quick.id();
    quick.line("already finished");
    quick.finish(true, "done");
    assert!(!command(&mut rt, &serde_json::json!({"action":"create", "id":id})).is_error);
    tick(&mut rt).await;
    assert_eq!(rt.monitors.0.iter().find(|m| m.id == id).unwrap().pending, "already finished\n");
}

#[tokio::test]
async fn long_running_job_keeps_listening_until_finished() {
    let d = tempfile::tempdir().unwrap();
    let mut rt = runtime(d.path()).await;
    let job = rt.jobs.start(nexo_core::jobs::JobKind::Shell, "test");
    watch(&mut rt, job.id(), false);
    rt.state.lock().await.held = true;
    // A deadline older than an hour must not affect the subscription.
    rt.monitors.0[0].next = Instant::now() - Duration::from_secs(7200);
    tick(&mut rt).await;
    assert!(!rt.monitors.0[0].closing);
    job.line("still listening");
    drain(&mut rt);
    assert_eq!(rt.monitors.0[0].pending, "still listening\n");
    job.finish(true, "done");
    tick(&mut rt).await;
    assert!(rt.monitors.0[0].closing);
}

#[tokio::test]
async fn lagged_boundary_counts_omissions_and_drains_retained_lines() {
    let d = tempfile::tempdir().unwrap();
    let mut rt = runtime(d.path()).await;
    let job = rt.jobs.start(nexo_core::jobs::JobKind::Shell, "test");
    watch(&mut rt, job.id(), true);
    rt.state.lock().await.held = true;
    for i in 0..140 {
        job.line(&format!("line-{i}"));
    }
    job.finish(true, "done");
    tick(&mut rt).await;
    let m = &rt.monitors.0[0];
    assert!(m.closing);
    assert_eq!(m.dropped, 0);
    assert!(m.pending.contains("line-0\n"));
    assert!(m.pending.contains("line-139\n"));
    assert_eq!(m.pending.lines().count(), 140);
}

#[tokio::test]
async fn lag_recovery_is_per_job_and_deduplicates_queued_events() {
    let d = tempfile::tempdir().unwrap();
    let mut rt = runtime(d.path()).await;
    let a = rt.jobs.start(nexo_core::jobs::JobKind::Shell, "a");
    let b = rt.jobs.start(nexo_core::jobs::JobKind::Shell, "b");
    let noise = rt.jobs.start(nexo_core::jobs::JobKind::Shell, "noise");
    watch(&mut rt, a.id(), false);
    watch(&mut rt, b.id(), false);
    a.line("a0");
    b.line("b0");
    for _ in 0..140 {
        noise.line("noise");
    }
    a.line("a1");
    drain(&mut rt);
    assert_eq!(rt.monitors.0[0].pending, "a0\na1\n");
    assert_eq!(rt.monitors.0[1].pending, "b0\n");
    assert_eq!(rt.monitors.0[0].dropped, 0);
    assert_eq!(rt.monitors.0[1].dropped, 0);
    b.line("b1");
    drain(&mut rt);
    assert_eq!(rt.monitors.0[1].pending, "b0\nb1\n");
}

#[tokio::test]
async fn lag_recovery_counts_only_evicted_and_pending_limited_lines() {
    let d = tempfile::tempdir().unwrap();
    let mut rt = runtime(d.path()).await;
    let a = rt.jobs.start(nexo_core::jobs::JobKind::Shell, "a");
    let b = rt.jobs.start(nexo_core::jobs::JobKind::Shell, "b");
    watch(&mut rt, a.id(), false);
    watch(&mut rt, b.id(), false);
    b.line("safe");
    for _ in 0..21000 {
        a.line("123456789");
    }
    let (evicted, end, _) = rt.jobs.output_snapshot(a.id()).unwrap();
    assert!(evicted > 0);
    drain(&mut rt);
    let m = &rt.monitors.0[0];
    assert_eq!(m.from, end);
    assert_eq!(m.pending.lines().count(), 800);
    assert_eq!(m.dropped, 21000 - 800);
    assert_eq!(rt.monitors.0[1].pending, "safe\n");
    assert_eq!(rt.monitors.0[1].dropped, 0);
    drain(&mut rt);
    assert_eq!(rt.monitors.0[0].dropped, 21000 - 800);
}

#[tokio::test]
async fn completion_snapshot_recovers_final_line_after_lag_recovery() {
    let d = tempfile::tempdir().unwrap();
    let mut rt = runtime(d.path()).await;
    let job = rt.jobs.start(nexo_core::jobs::JobKind::Shell, "test");
    let noise = rt.jobs.start(nexo_core::jobs::JobKind::Shell, "noise");
    watch(&mut rt, job.id(), false);
    rt.state.lock().await.held = true;
    job.line("first");
    for _ in 0..300 {
        noise.line("noise");
    }
    drain(&mut rt);
    assert_eq!(rt.monitors.0[0].pending, "first\n");
    job.line("final");
    // Simulate the final broadcast event no longer being available at the
    // close boundary; the retained per-job snapshot must still recover it.
    while rt.monitor_lines.try_recv().is_ok() {}
    job.finish(true, "done");
    tick(&mut rt).await;
    assert_eq!(rt.monitors.0[0].pending, "first\nfinal\n");
    assert_eq!(rt.monitors.0[0].dropped, 0);
    assert!(rt.monitors.0[0].terminal.is_some());
}

#[tokio::test]
async fn killed_job_waits_for_runner_and_drains_final_line_on_close() {
    let d = tempfile::tempdir().unwrap();
    let mut rt = runtime(d.path()).await;
    let job = rt.jobs.start(nexo_core::jobs::JobKind::Shell, "test");
    watch(&mut rt, job.id(), false);
    rt.state.lock().await.held = true;
    assert!(rt.jobs.kill(job.id()));
    tick(&mut rt).await;
    assert!(!rt.monitors.0[0].closing);
    job.line("final line");
    job.finish(false, "cancelled");
    tick(&mut rt).await;
    assert!(rt.monitors.0[0].closing);
    assert_eq!(rt.monitors.0[0].pending, "final line\n");
    tick(&mut rt).await;
    assert_eq!(rt.monitors.0[0].pending, "final line\n");
    rt.state.lock().await.held = false;
    tick(&mut rt).await;
    assert!(rt.turn.is_some());
    assert!(!rt.monitors.0.is_empty());
    rt.turn.take().unwrap().abort();
    turn_end(&mut rt, TurnEnd::Interrupted);
    assert!(!rt.monitors.0[0].pending.is_empty());
}
