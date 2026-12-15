//! Multi-subagent TUI frame latency, CPU, `/panel` redraw, folded tool, and `TurnEnd` benchmarks.
//!
//! Run in release mode:
//! `cargo test -p nexo-tui --test it subagent_tui_perf --release -- --ignored --nocapture --test-threads=1`

use std::time::{Duration, Instant};

use crossterm::event::{Event, KeyCode, KeyEvent, KeyModifiers, MouseEvent, MouseEventKind};
use nexo_core::agent::{AgentEvent, TurnEnd};
use nexo_core::jobs::{JobInfo, JobKind, JobStatus};
use nexo_core::subs::{SubInfo, SubItem, SubState, SubTranscript};
use nexo_core::tool::{ToolDisplay, ToolOutput};
use nexo_supervise::{AgentRow, Ev, EvDetail, EvKind, SourceKind, State};
use nexo_tui::agents_view::AgentsView;
use nexo_tui::frame::Load;
use nexo_tui::render::blocks::{AgentRun, Block, ToolStatus};
use nexo_tui::theme::Theme;
use nexo_tui::{draw_frame, event, App, TuiOptions};
use ratatui::backend::TestBackend;
use ratatui::Terminal;
use serde_json::json;

type Term = Terminal<TestBackend>;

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

fn pct(samples: &mut [f64], p: usize) -> f64 {
    samples.sort_by(|a, b| a.total_cmp(b));
    let n = samples.len();
    if n == 0 {
        return 0.0;
    }
    samples[(n * p).div_ceil(100).saturating_sub(1)]
}

fn new_app(animations: bool) -> (App, tempfile::TempDir) {
    let cwd = tempfile::tempdir().unwrap();
    let (tx, _rx) = tokio::sync::mpsc::unbounded_channel();
    let opts = TuiOptions { cwd: cwd.path().into(), animations, group_tools: true, ..Default::default() };
    let mut a = App::new(opts, tx);
    a.unlock();
    a.drop_banner();
    (a, cwd)
}

fn seed_mixed_history(a: &mut App, pairs: usize) {
    for i in 0..pairs {
        a.push(Block::User {
            text: format!("Turn {i}: inspect module_{i}.rs and fix warnings."),
            at: None,
            looped: None,
        });
        let body = format!("pub fn f_{i}(x: usize) -> usize {{ x + {i} }}\n").repeat(30);
        a.push(Block::Tool {
            id: format!("hist_r_{i}"),
            name: "read".into(),
            summary: format!("src/module_{i}.rs"),
            args: json!({"path": format!("src/module_{i}.rs")}),
            status: ToolStatus::Done,
            progress: vec![],
            output: Some(ToolOutput {
                content: body.clone(),
                is_error: false,
                display: ToolDisplay::File { path: format!("src/module_{i}.rs"), text: body, start_line: 1 },
                images: vec![],
            }),
            started: None,
            elapsed_ms: Some(12),
            folded: true,
        });
        a.push(Block::Assistant {
            text: format!(
                "Updated `src/module_{i}.rs`.\n\n```rust\npub fn f_{i}(x: usize) -> usize {{\n    x.saturating_add({i})\n}}\n```\n"
            ),
            streaming: false,
            started: None,
            took_ms: None,
            at: None,
        });
    }
}

/// T1: 25 active concurrent subagents streaming SubDelta + ToolProgress + Jobs over 900-block history.
#[test]
#[ignore]
fn bench_tui_25_subagents_storm() {
    let (mut a, _d) = new_app(true);
    seed_mixed_history(&mut a, 300); // 900 blocks
    let mut jobs = Vec::new();
    for s in 0..25 {
        let tid = format!("task_{s}");
        let sid = format!("sub_{s}");
        a.push(Block::Tool {
            id: tid.clone(),
            name: "task".into(),
            summary: format!("worker {s}"),
            args: json!({"prompt": format!("audit module {s}")}),
            status: ToolStatus::Running,
            progress: vec![format!("starting {s}")],
            output: None,
            started: Some(Instant::now()),
            elapsed_ms: None,
            folded: true,
        });
        a.push(Block::Agent(AgentRun {
            id: sid.clone(),
            profile: "general".into(),
            model: "xai/grok-4".into(),
            effort: Some("high".into()),
            title: format!("audit module {s}"),
            running: true,
            state: nexo_core::subs::SubState::Background,
            started_ms: nexo_core::mailbox::now_ms().max(0) as u64,
            ended_ms: None,
            last_call: None,
        }));
        a.handle_agent(AgentEvent::SubState {
            info: SubInfo {
                id: sid.clone(),
                profile: "general".into(),
                provider: Some("xai".into()),
                model: Some("grok-4".into()),
                reasoning_effort: Some("high".into()),
                title: format!("audit module {s}"),
                state: SubState::Background,
                started_ms: 1_800_000_000_000,
                ended_ms: None,
                tokens_in: 5000,
                tokens_out: 300,
                cost_usd: 0.01,
            },
        });
        jobs.push(JobInfo {
            id: (s + 1) as u32,
            kind: JobKind::Agent,
            label: format!("audit module {s}"),
            status: JobStatus::Running,
            elapsed_ms: 1200,
            lines: 10,
            held: false,
        });
    }
    a.handle_agent(AgentEvent::Jobs { jobs: jobs.clone() });
    let mut term = Term::new(TestBackend::new(160, 44)).unwrap();
    a.follow = true;
    draw_frame(&mut term, &mut a).unwrap();

    let cpu0 = process_cpu_ms();
    let t0 = Instant::now();
    let mut frame_us = Vec::with_capacity(60);
    let mut motion_frames = 0usize;
    let mut dirty_frames = 0usize;
    for f in 0..60usize {
        let fs = Instant::now();
        // Simulate 16ms worth of incoming events from 25 streaming subagents: 50 SubDelta + 5 ToolProgress + 1 Jobs
        for s in 0..25 {
            a.handle_agent(AgentEvent::SubDelta { id: format!("sub_{s}"), text: format!("tok_{f}_{s} ") });
            a.handle_agent(AgentEvent::SubDelta { id: format!("sub_{s}"), text: "next ".into() });
        }
        for s in 0..5 {
            a.handle_agent(AgentEvent::ToolProgress {
                id: format!("task_{}", (f + s) % 25),
                line: format!("scanning file_{f}_{s}.rs"),
            });
        }
        a.handle_agent(AgentEvent::Jobs { jobs: jobs.clone() });
        let beat = f % 5 == 0;
        if a.load() == Load::Motion {
            motion_frames += 1;
        }
        a.tick_frame(beat);
        if a.dirty {
            dirty_frames += 1;
            a.dirty = false;
            draw_frame(&mut term, &mut a).unwrap();
        }
        frame_us.push(fs.elapsed().as_secs_f64() * 1_000_000.0);
    }
    let wall = t0.elapsed().as_secs_f64() * 1000.0;
    let cpu = process_cpu_ms() - cpu0;
    let p50 = pct(&mut frame_us, 50);
    let p95 = pct(&mut frame_us, 95);
    let max = pct(&mut frame_us, 100);
    eprintln!(
        "BENCH tui_25_subagents_storm (60f): wall={wall:.2} ms  cpu={cpu:.2} ms  frame_us(p50={p50:.0}, p95={p95:.0}, max={max:.0})  motion={motion_frames}/60  drawn={dirty_frames}/60"
    );

    // Steady-state streaming (after initial unlock/scroll fades have expired, 1 second of 25 streaming subagents):
    // verifies that running subagents step on the 12 Hz beat rather than locking the TUI at 60 FPS.
    let steady_base = Instant::now() + Duration::from_secs(5);
    a.fx.clock = Some(steady_base);
    a.tick_frame(true);
    draw_frame(&mut term, &mut a).unwrap();
    a.dirty = false;
    let s_cpu0 = process_cpu_ms();
    let s_t0 = Instant::now();
    let mut s_motion = 0usize;
    let mut s_drawn = 0usize;
    for f in 0..60usize {
        a.fx.clock = Some(steady_base + Duration::from_millis((f as u64 + 1) * 16));
        for s in 0..25 {
            a.handle_agent(AgentEvent::SubDelta { id: format!("sub_{s}"), text: format!("tok_{f}_{s} ") });
        }
        let beat = f % 5 == 0;
        if a.load() == Load::Motion {
            s_motion += 1;
        }
        a.tick_frame(beat);
        if a.dirty {
            s_drawn += 1;
            a.dirty = false;
            draw_frame(&mut term, &mut a).unwrap();
        }
    }
    let s_wall = s_t0.elapsed().as_secs_f64() * 1000.0;
    let s_cpu = process_cpu_ms() - s_cpu0;
    eprintln!(
        "BENCH tui_25_subagents_steady (60f): wall={s_wall:.2} ms  cpu={s_cpu:.2} ms  motion={s_motion}/60  drawn={s_drawn}/60"
    );
}

/// T2: `/panel` (`AgentsView`) open with 25 working subagents + parent/lanes across 60 frames at 170x48.
#[test]
#[ignore]
fn bench_tui_agents_panel_25_subs() {
    const NOW: i64 = 1_800_000_000;
    let mk = |key: &str, name: &str, state: State, parent: Option<&str>| AgentRow {
        key: key.into(),
        name: name.into(),
        source: SourceKind::Nexo,
        program: "nexo".into(),
        state,
        since: NOW - 120,
        last_step: Some("Read src/lib.rs".into()),
        last_conclusion: None,
        idle_secs: Some(1),
        cost_usd: Some(0.12),
        model: Some("xai/grok-4".into()),
        cwd: Some("/workspace/nexo".into()),
        permission_mode: None,
        parent: parent.map(Into::into),
        last_action: None,
        paused: false,
        ribbon: vec![Ev { at: NOW - 10, kind: EvKind::Read, n: 4, detail: EvDetail::None }],
        spark: vec![1, 4, 7, 5, 8, 6],
        todo: None,
        tests: None,
        subs: vec![],
        unread: 0,
        held: 0,
        retry_secs: None,
        ctx_pct: Some(35),
        goal: None,
        lane: None,
    };
    let mut rows = vec![mk("s1", "coordinator", State::Working, None)];
    for i in 0..25 {
        rows.push(mk(&format!("s1.{i}"), &format!("worker-{i:02} audit"), State::Working, Some("s1")));
    }
    for i in 0..4 {
        let mut ext = mk(&format!("ext:{i}"), &format!("peer-{i}"), State::Idle { min: 2 }, None);
        ext.source = SourceKind::External;
        ext.program = "claude".into();
        rows.push(ext);
    }

    let mut view = AgentsView::with_rows(rows, NOW, false);
    let theme = Theme::dark();
    let mut term = Term::new(TestBackend::new(170, 48)).unwrap();
    let t_base = Instant::now();
    term.draw(|f| view.draw(f, f.area(), &theme, t_base, true)).unwrap();

    let cpu0 = process_cpu_ms();
    let t0 = Instant::now();
    let mut frame_us = Vec::with_capacity(60);
    for i in 0..60u64 {
        let fs = Instant::now();
        let now = t_base + Duration::from_millis(i * 16);
        term.draw(|f| view.draw(f, f.area(), &theme, now, true)).unwrap();
        frame_us.push(fs.elapsed().as_secs_f64() * 1_000_000.0);
    }
    let wall = t0.elapsed().as_secs_f64() * 1000.0;
    let cpu = process_cpu_ms() - cpu0;
    let p50 = pct(&mut frame_us, 50);
    let p95 = pct(&mut frame_us, 95);
    let max = pct(&mut frame_us, 100);
    eprintln!(
        "BENCH tui_agents_panel_25_subs (60f): wall={wall:.2} ms  cpu={cpu:.2} ms  frame_us(p50={p50:.0}, p95={p95:.0}, max={max:.0})"
    );
}

/// T3/T4/T5/T6/T7: Folded large tool outputs, `TurnEnd` invalidate_all stall, URL hover 60f, `in_sub()` refresh, typing.
#[test]
#[ignore]
fn bench_tui_render_hotspots() {
    // T5: 20 folded large tool blocks (read 2000-line Rust, edit large diff, bash 2000-line log)
    {
        let (mut a, _d) = new_app(true);
        let big_rs: String =
            (0..2000).map(|l| format!("pub fn fn_{l}(x: i64) -> i64 {{ x.wrapping_mul({l}) }}\n")).collect();
        let big_log: String =
            (0..2000).map(|l| format!("[INFO] step {l:04}: processed shard alpha beta gamma\n")).collect();
        let diff_old: String = (0..800).map(|l| format!("let v_{l} = {l};\n")).collect();
        let diff_new: String =
            (0..800).map(|l| format!("let v_{l} = {};\n", if l % 10 == 0 { l + 1 } else { l })).collect();
        for i in 0..8 {
            a.push(Block::Tool {
                id: format!("r{i}"),
                name: "read".into(),
                summary: format!("src/big_{i}.rs"),
                args: json!({"path": format!("src/big_{i}.rs")}),
                status: ToolStatus::Done,
                progress: vec![],
                output: Some(ToolOutput {
                    content: big_rs.clone(),
                    is_error: false,
                    display: ToolDisplay::File { path: format!("src/big_{i}.rs"), text: big_rs.clone(), start_line: 1 },
                    images: vec![],
                }),
                started: None,
                elapsed_ms: Some(5),
                folded: true,
            });
        }
        for i in 0..6 {
            a.push(Block::Tool {
                id: format!("e{i}"),
                name: "edit".into(),
                summary: format!("src/edit_{i}.rs"),
                args: json!({"path": format!("src/edit_{i}.rs")}),
                status: ToolStatus::Done,
                progress: vec![],
                output: Some(ToolOutput {
                    content: "edited".into(),
                    is_error: false,
                    display: ToolDisplay::Diff {
                        path: format!("src/edit_{i}.rs"),
                        old: diff_old.clone(),
                        new: diff_new.clone(),
                        start_line: 1,
                    },
                    images: vec![],
                }),
                started: None,
                elapsed_ms: Some(5),
                folded: true,
            });
        }
        for i in 0..6 {
            a.push(Block::Tool {
                id: format!("b{i}"),
                name: "bash".into(),
                summary: "cargo test".into(),
                args: json!({"command": "cargo test"}),
                status: ToolStatus::Done,
                progress: vec![],
                output: Some(ToolOutput {
                    content: big_log.clone(),
                    is_error: false,
                    display: ToolDisplay::Shell {
                        command: "cargo test".into(),
                        stdout: big_log.clone(),
                        stderr: String::new(),
                        exit_code: Some(0),
                    },
                    images: vec![],
                }),
                started: None,
                elapsed_ms: Some(5),
                folded: true,
            });
        }
        let mut term = Term::new(TestBackend::new(140, 40)).unwrap();
        let t0 = Instant::now();
        draw_frame(&mut term, &mut a).unwrap();
        let ms = t0.elapsed().as_secs_f64() * 1000.0;
        eprintln!("BENCH tui_folded_20_large_tools: first_draw={ms:.2} ms");
    }

    // T4: `on_turn_end` invalidate_all stall on 900-block mixed history
    {
        let (mut a, _d) = new_app(true);
        seed_mixed_history(&mut a, 300); // 900 blocks
        let mut term = Term::new(TestBackend::new(140, 40)).unwrap();
        a.follow = true;
        draw_frame(&mut term, &mut a).unwrap();
        a.handle_agent(AgentEvent::TurnStart { turn: 301 });
        a.handle_agent(AgentEvent::TextDelta { text: "Done fixing everything.".into() });
        draw_frame(&mut term, &mut a).unwrap();

        let t0 = Instant::now();
        a.handle_agent(AgentEvent::TurnEnd { reason: TurnEnd::Done });
        draw_frame(&mut term, &mut a).unwrap();
        let ms = t0.elapsed().as_secs_f64() * 1000.0;
        eprintln!("BENCH tui_turn_end_900_blocks: turn_end_plus_draw={ms:.2} ms");
    }

    // T6: Stationary mouse hover over URL-containing paragraph (60 frames)
    {
        let (mut a, _d) = new_app(true);
        seed_mixed_history(&mut a, 100);
        a.push(Block::Assistant {
            text: format!(
                "{}See https://github.com/Locotir/nexo/issues/42 for full details.\n{}",
                "Context paragraph line with detailed explanation of cache behavior. ".repeat(15),
                "Additional explanation lines after link. ".repeat(10),
            ),
            streaming: false,
            started: None,
            took_ms: None,
            at: None,
        });
        let mut term = Term::new(TestBackend::new(140, 40)).unwrap();
        a.follow = true;
        draw_frame(&mut term, &mut a).unwrap();
        let x = a.transcript_area.x + 8;
        let y = a.transcript_area.y + a.transcript_area.height.saturating_sub(4);
        event::handle(
            &mut a,
            Event::Mouse(MouseEvent { kind: MouseEventKind::Moved, column: x, row: y, modifiers: KeyModifiers::NONE }),
        );
        draw_frame(&mut term, &mut a).unwrap();

        let mut frame_us = Vec::with_capacity(60);
        for _ in 0..60 {
            let fs = Instant::now();
            draw_frame(&mut term, &mut a).unwrap();
            frame_us.push(fs.elapsed().as_secs_f64() * 1_000_000.0);
        }
        let p50 = pct(&mut frame_us, 50);
        let p95 = pct(&mut frame_us, 95);
        let max = pct(&mut frame_us, 100);
        eprintln!("BENCH tui_url_hover_stationary (60f): frame_us(p50={p50:.0}, p95={p95:.0}, max={max:.0})");
    }

    // T3: Open subagent transcript (`in_sub()`) refresh with 120 items + 1 unfolded tool (20 refreshes)
    {
        let (mut a, _d) = new_app(true);
        let sid = "sub_view_1".to_string();
        a.handle_agent(AgentEvent::SubState {
            info: SubInfo {
                id: sid.clone(),
                profile: "general".into(),
                provider: Some("xai".into()),
                model: Some("grok-4".into()),
                reasoning_effort: None,
                title: "deep audit".into(),
                state: SubState::Background,
                started_ms: 1_800_000_000_000,
                ended_ms: None,
                tokens_in: 12_000,
                tokens_out: 2_000,
                cost_usd: 0.05,
            },
        });
        let mut items = Vec::with_capacity(121);
        items.push(SubItem::Task { text: "Audit the full subsystem.".into() });
        for i in 0..40 {
            items.push(SubItem::Call {
                id: format!("sc{i}"),
                name: "read".into(),
                summary: format!("src/f{i}.rs"),
                args: json!({"path": format!("src/f{i}.rs"), "offset": 1, "limit": 200}).to_string(),
            });
            let out = format!("fn sub_f{i}() {{ println!(\"hi\"); }}\n").repeat(25);
            items.push(SubItem::Result { id: format!("sc{i}"), ok: true, bytes: out.len(), output: out });
            items.push(SubItem::Text { text: format!("Analyzed `src/f{i}.rs` cleanly.") });
        }
        a.open_sub(&sid);
        let mut term = Term::new(TestBackend::new(140, 40)).unwrap();
        a.handle_agent(AgentEvent::SubTranscript {
            id: sid.clone(),
            request: 1,
            transcript: Some(SubTranscript { items: items.clone(), dropped: 0, partial: "streaming...".into() }),
        });
        if let Some(Block::Tool { folded, .. }) = a.blocks.iter_mut().find(|b| matches!(b, Block::Tool { .. })) {
            *folded = false;
        }
        draw_frame(&mut term, &mut a).unwrap();

        let mut frame_us = Vec::with_capacity(20);
        for k in 0..20 {
            let fs = Instant::now();
            a.handle_agent(AgentEvent::SubTranscript {
                id: sid.clone(),
                request: (k + 2) as u64,
                transcript: Some(SubTranscript {
                    items: items.clone(),
                    dropped: 0,
                    partial: format!("streaming chunk {k} ... ").repeat(k + 1),
                }),
            });
            draw_frame(&mut term, &mut a).unwrap();
            frame_us.push(fs.elapsed().as_secs_f64() * 1_000_000.0);
        }
        let p50 = pct(&mut frame_us, 50);
        let p95 = pct(&mut frame_us, 95);
        let max = pct(&mut frame_us, 100);
        eprintln!("BENCH tui_in_sub_refresh_120_items (20x): frame_us(p50={p50:.0}, p95={p95:.0}, max={max:.0})");
    }

    // T7: Keystroke + draw on 600-block mixed history
    {
        let (mut a, _d) = new_app(true);
        seed_mixed_history(&mut a, 200);
        let mut term = Term::new(TestBackend::new(140, 40)).unwrap();
        draw_frame(&mut term, &mut a).unwrap();
        let mut key_us = Vec::with_capacity(40);
        for i in 0..40 {
            let ch = (b'a' + (i % 26) as u8) as char;
            let fs = Instant::now();
            event::handle(&mut a, Event::Key(KeyEvent::new(KeyCode::Char(ch), KeyModifiers::NONE)));
            draw_frame(&mut term, &mut a).unwrap();
            key_us.push(fs.elapsed().as_secs_f64() * 1_000_000.0);
        }
        let p50 = pct(&mut key_us, 50);
        let p95 = pct(&mut key_us, 95);
        let max = pct(&mut key_us, 100);
        eprintln!("BENCH tui_typing_600_blocks (40 keys): key_us(p50={p50:.0}, p95={p95:.0}, max={max:.0})");
    }
}

fn screen(term: &Term) -> String {
    let b = term.backend().buffer();
    let w = b.area.width as usize;
    b.content.chunks(w).map(|row| row.iter().map(|c| c.symbol()).collect::<String>() + "\n").collect()
}

fn sub_info(k: usize, state: SubState) -> SubInfo {
    SubInfo {
        id: format!("sub_{k}"),
        profile: "general".into(),
        provider: Some("mock".into()),
        model: Some("mock".into()),
        reasoning_effort: None,
        title: format!("Bench spawn {k}"),
        state,
        started_ms: 1_800_000_000_000,
        ended_ms: None,
        tokens_in: 0,
        tokens_out: 0,
        cost_usd: 0.0,
    }
}

/// Ten task requests sent in quick succession while the first one's turn runs: the first goes out, the
/// other nine wait in the queue, and the screen says so (a count and a `◷` row each, newest in sight), so
/// none is silently pending. Then all ten run as sub-agents. Each step's frame (events handled and
/// drawn) stays under a bound: the live run of 10 spawns in a pty measured a worst gap of 20–25 ms
/// between frames over five runs, so 50 ms is twice that, and debug builds get ten times the room.
#[test]
fn ten_quick_task_submits_all_show_as_queued_or_running() {
    let cwd = tempfile::tempdir().unwrap();
    // the receiver stays alive: with it dropped, submit takes the "agent has stopped" path
    let (tx, _rx) = tokio::sync::mpsc::unbounded_channel();
    let opts = TuiOptions { cwd: cwd.path().into(), animations: false, group_tools: true, ..Default::default() };
    let mut a = App::new(opts, tx);
    a.unlock();
    a.drop_banner();
    seed_mixed_history(&mut a, 200);
    let mut term = Term::new(TestBackend::new(120, 40)).unwrap();
    a.follow = true;
    draw_frame(&mut term, &mut a).unwrap();
    let bound_ms = if cfg!(debug_assertions) { 500.0 } else { 50.0 };
    let mut worst = 0.0f64;
    let frame = |a: &mut App, term: &mut Term, worst: &mut f64| {
        let t = Instant::now();
        draw_frame(term, a).unwrap();
        *worst = worst.max(t.elapsed().as_secs_f64() * 1000.0);
    };
    for k in 0..10 {
        let t = Instant::now();
        a.input.set_text(&format!("tool:task {{\"prompt\":\"Reply with the word ready {k}.\",\"background\":true}}"));
        a.submit();
        if k == 0 {
            a.handle_agent(AgentEvent::TurnStart { turn: 1 });
        } else {
            a.handle_agent(AgentEvent::Queued { pending: k });
        }
        worst = worst.max(t.elapsed().as_secs_f64() * 1000.0);
        frame(&mut a, &mut term, &mut worst);
    }
    assert_eq!(a.queued_msgs.len(), 9, "the nine sent during the turn wait in the queue");
    let s = screen(&term);
    assert!(s.contains("◷ 6 more · tool:task"), "the requests without a row of their own are counted:\n{s}");
    assert!(s.contains("◷ tool:task"), "the newest waiting requests have rows of their own:\n{s}");
    // the first one's task starts; at its next step the turn takes the nine, and they start too
    for k in 0..10 {
        let t = Instant::now();
        if k == 1 {
            a.handle_agent(AgentEvent::Queued { pending: 0 });
        }
        a.handle_agent(AgentEvent::SubState { info: sub_info(k, SubState::Background) });
        worst = worst.max(t.elapsed().as_secs_f64() * 1000.0);
        frame(&mut a, &mut term, &mut worst);
    }
    assert!(a.queued_msgs.is_empty(), "the queue is empty once the turn took the requests");
    let running = a.sub_runs.iter().filter(|r| r.info.state.running()).count();
    assert_eq!(running, 10, "all ten run as sub-agents");
    eprintln!("ten submits: worst step {worst:.1} ms (bound {bound_ms} ms)\n{}", screen(&term));
    assert!(worst < bound_ms, "a step took {worst:.1} ms while ten tasks started (bound {bound_ms} ms)");
}
