//! Three sub-agents starting from one message, against a long conversation.
//!
//! An event consumer on a worker also ticks every 5 ms. The longest gap
//! includes host request preparation and the workers' first requests. This probes
//! event-woken scheduling, not real-terminal frame latency. Printed rather
//! than asserted because scheduling jitter varies between machines.

use std::time::{Duration, Instant};

use nexo_core::agent::AgentCommand;
use nexo_core::permission::PermissionMode;
use nexo_core::stream::{FinishReason, StreamEvent};

use super::*;

const TICK_MS: u64 = 5;
const MESSAGES: usize = 1000;
const TOOL_BYTES: usize = 4000;

fn long_history(n: usize) -> Vec<Message> {
    let body = "x".repeat(TOOL_BYTES);
    let mut out = Vec::with_capacity(n);
    for i in 0..n {
        let (id, name) = (format!("c{i}"), if i % 2 == 0 { "read" } else { "grep" });
        out.push(Message::assistant(format!("looking at item {i}")));
        out.push(Message::new(
            Role::Assistant,
            vec![Part::ToolCall { id: id.clone(), name: name.into(), args: json!({"path": format!("f{i}.rs")}) }],
        ));
        out.push(Message::tool_results(vec![Part::ToolResult {
            call_id: id,
            name: Some(name.into()),
            content: vec![Part::text(format!("{name} f{i}.rs\n{body}"))],
            is_error: false,
        }]));
    }
    out.push(Message::user("three look at the files above"));
    out
}

#[tokio::test(flavor = "multi_thread", worker_threads = 1)]
async fn three_sub_agent_setups_leave_the_runtime_a_gap() {
    tokio::spawn(setup_stall(1)).await.unwrap();
}

#[test]
#[ignore = "manual latency measurement"]
fn setup_latency_measurement() {
    for workers in [1, 2, 4] {
        let runtime = tokio::runtime::Builder::new_multi_thread().worker_threads(workers).enable_all().build().unwrap();
        let mut gaps = Vec::new();
        for _ in 0..3 {
            gaps.push(runtime.block_on(async move { tokio::spawn(setup_stall(workers)).await.unwrap() }));
        }
        gaps.sort_unstable();
        eprintln!("BENCH setup workers={workers}: worst_gap_median={}ms max={}ms", gaps[1], gaps[2]);
    }
}

async fn setup_stall(workers: usize) -> u64 {
    let d = test_tmpdir().unwrap();
    // A real persisted conversation, replayed before measuring spawn.
    let seed = Scripted::new(vec![Reply::Events(text("ok"))]);
    let mut seeding = start(seed, config(PermissionMode::Auto), None, d.path()).await;
    let AgentEvent::Ready { session_id: id, .. } = seeding.next().await else { panic!("no Ready") };
    seeding.send(AgentCommand::Submit { text: "seed".into(), attachments: vec![] });
    seeding.turn().await;
    seeding.stop().await;
    let mut session = nexo_agent::Session::open(&id).unwrap();
    for m in long_history(MESSAGES) {
        session.append(&m).unwrap();
    }

    let three = vec![
        StreamEvent::ToolCallStart { id: "t1".into(), name: "task".into() },
        StreamEvent::ToolCallEnd { id: "t1".into(), name: "task".into(), args: json!({"prompt": "look at f1.rs"}) },
        StreamEvent::ToolCallStart { id: "t2".into(), name: "task".into() },
        StreamEvent::ToolCallEnd { id: "t2".into(), name: "task".into(), args: json!({"prompt": "look at f2.rs"}) },
        StreamEvent::ToolCallStart { id: "t3".into(), name: "task".into() },
        StreamEvent::ToolCallEnd { id: "t3".into(), name: "task".into(), args: json!({"prompt": "look at f3.rs"}) },
        StreamEvent::Finish(FinishReason::ToolUse),
        StreamEvent::Done,
    ];
    let client = Scripted::new(vec![
        Reply::Events(three),
        Reply::Events(text("report one")),
        Reply::Events(text("report two")),
        Reply::Events(text("report three")),
        Reply::Events(text("done")),
    ]);
    let mut cfg = config(PermissionMode::Auto);
    cfg.context.policy = "curator".into();
    cfg.agent.subagent_brief = 3000;
    cfg.agent.parallel_tasks = true;

    let mut r = start(client, cfg, Some(id), d.path()).await;
    // Finish replay before starting the timer: resume is not part of spawn latency.
    let _ = r.until_within(|e| matches!(e, AgentEvent::Usage { .. }), Duration::from_secs(120)).await;

    r.next().await;
    // The gap that matters is the three setups, not the resume that preceded them.
    let mut tick = tokio::time::interval(Duration::from_millis(TICK_MS));
    tokio::time::sleep(Duration::from_millis(20)).await;
    let started = Instant::now();
    r.send(AgentCommand::Submit { text: "go".into(), attachments: vec![] });
    // Like the TUI, one task waits on both agent events and a frame timer. A timer
    // alone may be stolen by an idle worker while an event-woken task stays local.
    let mut last = Instant::now();
    let mut setup = 0;
    let deadline = tokio::time::Instant::now() + Duration::from_secs(120);
    loop {
        let ended = tokio::select! {
            ev = r.handle.events.recv() => matches!(ev.expect("agent alive"), AgentEvent::TurnEnd { .. }),
            _ = tick.tick() => false,
            _ = tokio::time::sleep_until(deadline) => panic!("turn timed out"),
        };
        setup = setup.max(last.elapsed().as_millis() as u64);
        last = Instant::now();
        if ended {
            break;
        }
    }
    let elapsed = started.elapsed().as_millis();
    eprintln!(
        "BENCH setup sample workers={workers}: worst_gap={setup}ms total={elapsed}ms messages={}",
        MESSAGES * 3 + 1
    );
    r.stop().await;
    setup
}
