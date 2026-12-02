//! Multi-subagent concurrency, CPU, lock-contention, and runtime-jitter benchmarks.
//!
//! Run in release mode:
//! `cargo test -p nexo-agent --test subagent_perf --release -- --ignored --nocapture --test-threads=1`

use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use async_trait::async_trait;
use nexo_agent::{AgentSetup, ModelClient};
use nexo_core::agent::{channels, AgentCommand, AgentEvent};
use nexo_core::config::{Config, ProviderConfig};
use nexo_core::error::ProviderError;
use nexo_core::jobs::Jobs;
use nexo_core::message::{Message, Part, Role};
use nexo_core::permission::PermissionMode;
use nexo_core::projects::store::NodeUpsert;
use nexo_core::projects::work;
use nexo_core::projects::ProjectStore;
use nexo_core::provider::{EventStream, ModelRequest};
use nexo_core::seen::Seen;
use nexo_core::stream::{FinishReason, StreamEvent, Usage};
use nexo_core::subs::Subs;
use nexo_core::tool::{Tool, ToolContext, ToolSet};
use serde_json::json;

#[cfg(unix)]
fn process_cpu_ms() -> f64 {
    let mut u: libc::rusage = unsafe { std::mem::zeroed() };
    let rc = unsafe { libc::getrusage(libc::RUSAGE_SELF, &mut u) };
    if rc != 0 {
        return 0.0;
    }
    let user = (u.ru_utime.tv_sec as f64) * 1000.0 + (u.ru_utime.tv_usec as f64) / 1000.0;
    let sys = (u.ru_stime.tv_sec as f64) * 1000.0 + (u.ru_stime.tv_usec as f64) / 1000.0;
    user + sys
}

#[cfg(not(unix))]
fn process_cpu_ms() -> f64 {
    0.0
}

fn current_threads() -> usize {
    std::fs::read_to_string("/proc/self/status")
        .ok()
        .and_then(|s| {
            s.lines()
                .find(|l| l.starts_with("Threads:"))
                .and_then(|l| l.split_whitespace().nth(1))
                .and_then(|n| n.parse::<usize>().ok())
        })
        .unwrap_or(0)
}

fn test_tmpdir() -> std::io::Result<tempfile::TempDir> {
    tempfile::Builder::new()
        .prefix("nexo-subperf-")
        .tempdir_in(nexo_core::compat::scratch_base(Path::new(env!("CARGO_TARGET_TMPDIR"))))
}

fn watch_probe(stop: Arc<AtomicBool>, gaps_us: Arc<Mutex<Vec<u64>>>) -> tokio::task::JoinHandle<()> {
    tokio::spawn(async move {
        let step = Duration::from_millis(5);
        let mut last = Instant::now();
        while !stop.load(Ordering::Relaxed) {
            tokio::time::sleep(step).await;
            let elapsed = last.elapsed();
            let over_us = elapsed.saturating_sub(step).as_micros() as u64;
            gaps_us.lock().unwrap().push(over_us);
            last = Instant::now();
        }
    })
}

fn summarize_us(samples: &mut [u64]) -> (f64, f64, f64) {
    if samples.is_empty() {
        return (0.0, 0.0, 0.0);
    }
    samples.sort_unstable();
    let n = samples.len();
    let at = |p: usize| samples[(n * p).div_ceil(100).saturating_sub(1)] as f64 / 1000.0;
    (at(50), at(95), at(100))
}

/// 1. Measure `SubRun::delta` throughput on a 64 KiB stream in 4-byte chunks (exposes O(N^2) copy).
#[test]
#[ignore]
fn bench_sub_delta_64k() {
    let subs = Subs::new();
    let _rx = subs.changes();
    let run = subs.begin("sub-1", "general", "stream 64k", true);
    let cpu0 = process_cpu_ms();
    let t0 = Instant::now();
    for _ in 0..16_000 {
        run.delta("abcd");
    }
    let wall = t0.elapsed().as_secs_f64() * 1000.0;
    let cpu = process_cpu_ms() - cpu0;
    let tr = subs.transcript("sub-1").unwrap();
    assert_eq!(tr.partial.len(), 64_000);
    eprintln!("BENCH sub_delta_64k: wall={wall:.2} ms  cpu={cpu:.2} ms  bytes={}", tr.partial.len());
}

/// 2. Measure 16 concurrent `Grep` calls (CPU, wall time, and peak OS thread explosion).
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore]
async fn bench_16_concurrent_grep() {
    let repo = Path::new(env!("CARGO_MANIFEST_DIR")).parent().unwrap().join("nexo-race/src");
    let stop = Arc::new(AtomicBool::new(false));
    let peak_threads = Arc::new(AtomicUsize::new(current_threads()));
    let stop_m = stop.clone();
    let peak_m = peak_threads.clone();
    let monitor = std::thread::spawn(move || {
        while !stop_m.load(Ordering::Relaxed) {
            peak_m.fetch_max(current_threads(), Ordering::Relaxed);
            std::thread::sleep(Duration::from_millis(2));
        }
    });

    let jobs = Jobs::new();
    let seen = Seen::default();
    let patterns = [
        "plan_epoch",
        "ToolResult",
        "evidence",
        "snapshot",
        "cur_sizes",
        "reread",
        "window",
        "budget",
        "prefix",
        "masked",
        "stub",
        "FailureGuard",
        "FileVersionTable",
        "EntityStateLedger",
        "TurnEvidence",
        "MaskPlanner",
    ];
    let cpu0 = process_cpu_ms();
    let t0 = Instant::now();
    let mut handles = Vec::new();
    for (i, pat) in patterns.iter().enumerate() {
        let mut ctx = ToolContext::new(repo.clone());
        ctx.session_id = "bench".into();
        ctx.call_id = format!("g{i}");
        ctx.jobs = jobs.clone();
        ctx.seen = seen.clone();
        let args = json!({"pattern": pat});
        handles.push(tokio::spawn(async move {
            let g = nexo_tools::grep::Grep;
            g.run(args, &ctx).await
        }));
    }
    let mut total_bytes = 0usize;
    for h in handles {
        total_bytes += h.await.unwrap().content.len();
    }
    let wall = t0.elapsed().as_secs_f64() * 1000.0;
    let cpu = process_cpu_ms() - cpu0;
    stop.store(true, Ordering::Relaxed);
    let _ = monitor.join();
    eprintln!(
        "BENCH 16_concurrent_grep: wall={wall:.2} ms  cpu={cpu:.2} ms  peak_threads={}  out_bytes={total_bytes}",
        peak_threads.load(Ordering::Relaxed)
    );
}

/// 3. Measure 16 concurrent node-bound `ProjectStore` workers doing 6 tool-call activity+heartbeat updates.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore]
async fn bench_16_concurrent_project_store() {
    let dir = test_tmpdir().unwrap();
    let store = ProjectStore::open(dir.path().join("projects"));
    store.create_project("perf", "Perf", "Measure lock contention").unwrap();
    let mut tokens = Vec::new();
    for i in 0..16 {
        let nid = format!("n{i}");
        store
            .upsert_node(
                "perf",
                NodeUpsert {
                    id: Some(nid.clone()),
                    title: Some(format!("Node {i}")),
                    ..Default::default()
                },
            )
            .unwrap();
        let lease = work::claim(&store, "perf", &nid, &format!("worker-{i}")).unwrap();
        tokens.push((nid, lease.token));
    }

    let stop = Arc::new(AtomicBool::new(false));
    let gaps = Arc::new(Mutex::new(Vec::new()));
    let probe = watch_probe(stop.clone(), gaps.clone());
    let cpu0 = process_cpu_ms();
    let t0 = Instant::now();

    let mut handles = Vec::new();
    for (nid, tok) in tokens {
        let st = store.clone();
        handles.push(tokio::spawn(async move {
            for step in 0..6 {
                let _ = st.touch_node_activity("perf", &nid, &format!("read file_{step}.rs"));
                let _ = work::heartbeat(&st, "perf", &nid, &tok);
                tokio::task::yield_now().await;
            }
        }));
    }
    for h in handles {
        h.await.unwrap();
    }
    let wall = t0.elapsed().as_secs_f64() * 1000.0;
    let cpu = process_cpu_ms() - cpu0;
    stop.store(true, Ordering::Relaxed);
    let _ = probe.await;
    let mut g = gaps.lock().unwrap();
    let (p50, p95, max) = summarize_us(&mut g);
    eprintln!(
        "BENCH 16_project_store (96 pairs): wall={wall:.2} ms  cpu={cpu:.2} ms  probe_over_ms(p50={p50:.2}, p95={p95:.2}, max={max:.2})"
    );
}

/// Scripted multi-subagent model: parent spawns `N` parallel `task` calls; each subagent runs
/// `read` + `grep` + `write`, streaming 40 tokens per reply across 3 rounds.
struct SwarmModel {
    n_subs: usize,
    calls: AtomicU64,
}

#[async_trait]
impl ModelClient for SwarmModel {
    async fn stream(&self, _: &ProviderConfig, req: &ModelRequest, _: u32) -> Result<EventStream, ProviderError> {
        let idx = self.calls.fetch_add(1, Ordering::Relaxed);
        // Detect parent coordinator call vs subagent call by user prompt marker.
        let last_user = req
            .messages
            .iter()
            .rev()
            .find(|m| m.role == Role::User)
            .map(|m| {
                m.content
                    .iter()
                    .filter_map(|p| match p {
                        Part::Text { text } => Some(text.as_str()),
                        _ => None,
                    })
                    .collect::<String>()
            })
            .unwrap_or_default();

        let has_tool_result = req
            .messages
            .last()
            .is_some_and(|m| m.content.iter().any(|p| matches!(p, Part::ToolResult { .. })));

        if last_user.contains("COORDINATOR_LAUNCH") && !has_tool_result {
            let mut evs = vec![StreamEvent::Start { response_id: None, model: None }];
            for i in 0..self.n_subs {
                let id = format!("task_{i}");
                evs.push(StreamEvent::ToolCallStart { id: id.clone(), name: "task".into() });
                evs.push(StreamEvent::ToolCallEnd {
                    id,
                    name: "task".into(),
                    args: json!({
                        "prompt": format!("SUB_WORK_{i}: read src/mod_{i}.rs, grep token_{i}, write out/res_{i}.txt"),
                        "profile": "general",
                    }),
                });
            }
            evs.push(StreamEvent::Usage(Usage { input: 2000, output: 200, ..Default::default() }));
            evs.push(StreamEvent::Finish(FinishReason::ToolUse));
            evs.push(StreamEvent::Done);
            return Ok(Box::pin(futures::stream::iter(evs)));
        }

        if last_user.contains("COORDINATOR_LAUNCH") && has_tool_result {
            let evs = vec![
                StreamEvent::Start { response_id: None, model: None },
                StreamEvent::TextDelta("All subagents finished.".into()),
                StreamEvent::Usage(Usage { input: 4000, output: 20, ..Default::default() }),
                StreamEvent::Finish(FinishReason::Stop),
                StreamEvent::Done,
            ];
            return Ok(Box::pin(futures::stream::iter(evs)));
        }

        // Subagent turn: count prior assistant messages to determine round 0, 1, or 2.
        let rounds_done = req.messages.iter().filter(|m| m.role == Role::Assistant).count();
        let sub_id = last_user
            .split("SUB_WORK_")
            .nth(1)
            .and_then(|s| s.split(':').next())
            .and_then(|s| s.parse::<usize>().ok())
            .unwrap_or((idx as usize) % self.n_subs.max(1));

        let mut evs = vec![StreamEvent::Start { response_id: None, model: None }];
        for chunk in 0..40 {
            evs.push(StreamEvent::TextDelta(format!("step{rounds_done}_sub{sub_id}_tok{chunk} ")));
        }
        match rounds_done {
            0 => {
                let cid1 = format!("r_{sub_id}_{idx}");
                let cid2 = format!("g_{sub_id}_{idx}");
                evs.push(StreamEvent::ToolCallStart { id: cid1.clone(), name: "read".into() });
                evs.push(StreamEvent::ToolCallEnd {
                    id: cid1,
                    name: "read".into(),
                    args: json!({"path": format!("src/mod_{sub_id}.rs")}),
                });
                evs.push(StreamEvent::ToolCallStart { id: cid2.clone(), name: "grep".into() });
                evs.push(StreamEvent::ToolCallEnd {
                    id: cid2,
                    name: "grep".into(),
                    args: json!({"pattern": format!("token_{sub_id}")}),
                });
                evs.push(StreamEvent::Usage(Usage { input: 1500, output: 120, ..Default::default() }));
                evs.push(StreamEvent::Finish(FinishReason::ToolUse));
            }
            1 => {
                let cid = format!("w_{sub_id}_{idx}");
                evs.push(StreamEvent::ToolCallStart { id: cid.clone(), name: "write".into() });
                evs.push(StreamEvent::ToolCallEnd {
                    id: cid,
                    name: "write".into(),
                    args: json!({
                        "path": format!("out/res_{sub_id}.txt"),
                        "content": format!("summary for sub {sub_id}\n").repeat(20),
                    }),
                });
                evs.push(StreamEvent::Usage(Usage { input: 2200, output: 140, ..Default::default() }));
                evs.push(StreamEvent::Finish(FinishReason::ToolUse));
            }
            _ => {
                evs.push(StreamEvent::Usage(Usage { input: 2600, output: 100, ..Default::default() }));
                evs.push(StreamEvent::Finish(FinishReason::Stop));
            }
        }
        evs.push(StreamEvent::Done);
        Ok(Box::pin(futures::stream::iter(evs)))
    }
}

/// 4. Full single-PID 24-subagent stress test: 200-msg parent history, 24 parallel subagents
/// streaming 120 tokens each + running `read`/`grep`/`write` on a 120-file temp workspace.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore]
async fn bench_24_concurrent_subagents() {
    const N_SUBS: usize = 24;
    let d = test_tmpdir().unwrap();
    let ws = d.path().join("ws");
    std::fs::create_dir_all(ws.join("src")).unwrap();
    std::fs::create_dir_all(ws.join("out")).unwrap();
    for i in 0..120 {
        std::fs::write(
            ws.join(format!("src/mod_{i}.rs")),
            format!("// module {i}\npub const TOKEN_{i}: &str = \"token_{i}\";\n{}", "pub fn helper() {}\n".repeat(40)),
        )
        .unwrap();
    }
    std::env::set_var("NEXO_DATA_DIR", d.path().join("data"));
    std::env::set_var("NEXO_CONFIG_DIR", d.path().join("cfg"));
    std::env::set_var("NEXO_CACHE_DIR", d.path().join("cache"));
    std::env::set_var("NEXO_MACHINE_MAP", "0");

    // Seed a 200-message parent session so `brief::build` and curator work are realistic.
    let mut sess = nexo_agent::Session::create(&ws, "mock", "m1").unwrap();
    for i in 0..50 {
        sess.append(&Message::user(format!("Inspect module {i} and check token_{i}."))).unwrap();
        sess.append(&Message::new(
            Role::Assistant,
            vec![Part::tool_call(format!("hc{i}"), "read", json!({"path": format!("src/mod_{i}.rs")}))],
        ))
        .unwrap();
        sess.append(&Message::tool_results(vec![Part::tool_result(
            format!("hc{i}"),
            format!("// mod {i}\n").repeat(40),
            false,
        )]))
        .unwrap();
        sess.append(&Message::assistant(format!("Checked module {i}."))).unwrap();
    }
    let sid = sess.id().to_string();
    drop(sess);

    let mut cfg = Config::default();
    let mut p = ProviderConfig::new("mock", "http://mock", None);
    p.models = vec!["m1".into()];
    cfg.providers.insert("mock".into(), p);
    cfg.permissions.mode = PermissionMode::Auto;
    cfg.context.policy = "curator".into();
    cfg.agent.parallel_tasks = true;
    cfg.agent.subagent_brief = 2000;

    let mut tools = ToolSet::new();
    tools.add(Arc::new(nexo_tools::read::Read));
    tools.add(Arc::new(nexo_tools::grep::Grep));
    tools.add(Arc::new(nexo_tools::write::Write));

    let (mut handle, ends) = channels();
    let client = Arc::new(SwarmModel { n_subs: N_SUBS, calls: AtomicU64::new(0) });
    let setup = AgentSetup {
        config: cfg,
        cwd: ws.clone(),
        provider: "mock".into(),
        model: "m1".into(),
        tools,
        client,
        resume: Some(sid),
        gate: None,
        mail: None,
        mcp: None,
        model_pinned: false,
    };
    let task = tokio::spawn(nexo_agent::run(ends, setup));

    // Wait for Ready + initial resume replay.
    loop {
        let ev = tokio::time::timeout(Duration::from_secs(60), handle.events.recv()).await.unwrap().unwrap();
        if matches!(ev, AgentEvent::Usage { .. }) {
            break;
        }
    }

    let stop = Arc::new(AtomicBool::new(false));
    let gaps = Arc::new(Mutex::new(Vec::new()));
    let peak_threads = Arc::new(AtomicUsize::new(current_threads()));
    let stop_m = stop.clone();
    let peak_m = peak_threads.clone();
    let tmon = std::thread::spawn(move || {
        while !stop_m.load(Ordering::Relaxed) {
            peak_m.fetch_max(current_threads(), Ordering::Relaxed);
            std::thread::sleep(Duration::from_millis(2));
        }
    });
    let probe = watch_probe(stop.clone(), gaps.clone());

    let cpu0 = process_cpu_ms();
    let t0 = Instant::now();
    handle
        .commands
        .send(AgentCommand::Submit { text: "COORDINATOR_LAUNCH".into(), attachments: vec![] })
        .unwrap();

    let mut total_events = 0usize;
    let mut sub_deltas = 0usize;
    loop {
        let ev = tokio::time::timeout(Duration::from_secs(120), handle.events.recv()).await.unwrap().unwrap();
        total_events += 1;
        if matches!(ev, AgentEvent::SubDelta { .. }) {
            sub_deltas += 1;
        }
        if matches!(ev, AgentEvent::TurnEnd { .. }) {
            break;
        }
    }
    let wall = t0.elapsed().as_secs_f64() * 1000.0;
    let cpu = process_cpu_ms() - cpu0;
    stop.store(true, Ordering::Relaxed);
    let _ = probe.await;
    let _ = tmon.join();

    handle.commands.send(AgentCommand::Shutdown).unwrap();
    while let Some(ev) = handle.events.recv().await {
        if matches!(ev, AgentEvent::Shutdown) {
            break;
        }
    }
    let _ = task.await;

    let mut g = gaps.lock().unwrap();
    let (p50, p95, max) = summarize_us(&mut g);
    eprintln!(
        "BENCH 24_concurrent_subagents: wall={wall:.2} ms  cpu={cpu:.2} ms  events={total_events} (sub_deltas={sub_deltas})  peak_threads={}  probe_over_ms(p50={p50:.2}, p95={p95:.2}, max={max:.2})",
        peak_threads.load(Ordering::Relaxed)
    );
}
