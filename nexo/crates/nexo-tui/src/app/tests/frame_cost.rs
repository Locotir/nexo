//! The cost of a frame on a long history: a steady frame and a drag of the window edge.

use super::*;
use std::time::Instant as Clock;

const TEXT: &str = "A paragraph of **markdown** with `code` and a [link](https://example.com), long enough to wrap \
                    over several rows when the window is narrow, so that a new width changes its height.\n\n\
                    - first item of a list\n- second item of a list that is a little longer than the first\n\n\
                    ```rust\nfn main() { println!(\"hello\"); }\n```";

fn long_history(blocks: usize) -> App {
    let (mut a, _rx) = bare();
    for i in 0..blocks / 2 {
        a.push(Block::User { text: format!("question {i}: how does this work?"), at: None, looped: None });
        a.push(Block::Assistant {
            text: format!("Answer {i}. {TEXT}"),
            streaming: false,
            at: None,
            started: None,
            took_ms: None,
        });
    }
    a
}

fn frame(t: &mut ratatui::Terminal<ratatui::backend::TestBackend>, a: &mut App) {
    crate::draw_frame(t, a).unwrap();
}

/// How many blocks hold rendered lines.
fn rendered(a: &App) -> usize {
    cached(a)
}

#[test]
fn a_drag_of_the_window_edge_renders_only_what_is_near_the_view() {
    let mut a = long_history(3000);
    a.opts.animations = false;
    let mut t = ratatui::Terminal::new(ratatui::backend::TestBackend::new(120, 36)).unwrap();
    frame(&mut t, &mut a);
    let mid = a.total_lines / 2;
    a.follow = false;
    a.scroll = mid;
    frame(&mut t, &mut a);

    let start = Clock::now();
    for w in (60..120).rev() {
        t.backend_mut().resize(w, 36);
        t.resize(ratatui::layout::Rect::new(0, 0, w, 36)).unwrap();
        frame(&mut t, &mut a);
    }
    let drag = start.elapsed();

    let start = Clock::now();
    for _ in 0..50 {
        frame(&mut t, &mut a);
    }
    let steady = start.elapsed() / 50;
    let start = Clock::now();
    for _ in 0..50 {
        a.layout(119);
    }
    let layout = start.elapsed() / 50;
    let start = Clock::now();
    for _ in 0..50 {
        a.evict_far(a.scroll, 36);
    }
    let evict = start.elapsed() / 50;
    eprintln!("layout alone {layout:?}, eviction alone {evict:?}");
    eprintln!("3000 blocks: drag of 60 widths {drag:?}, steady frame {steady:?}, rendered blocks {}", rendered(&a));
    assert!(rendered(&a) < 400, "{} blocks hold lines after the drag", rendered(&a));
    // the yardstick of the cost: wrapping the whole history at one width, which a drag must not do per width
    a.invalidate_all();
    let start = Clock::now();
    frame(&mut t, &mut a);
    let full = start.elapsed();
    eprintln!("one full re-render {full:?}");
    assert!(drag / 60 < full / 3, "a width of the drag cost {:?}, a full re-render {full:?}", drag / 60);
    assert!(steady < full / 20, "a steady frame cost {steady:?}, a full re-render {full:?}");
}

#[test]
fn the_line_at_the_top_stays_under_the_reader_through_a_resize() {
    let mut a = long_history(600);
    a.opts.animations = false;
    let mut t = ratatui::Terminal::new(ratatui::backend::TestBackend::new(100, 30)).unwrap();
    frame(&mut t, &mut a);
    a.follow = false;
    a.scroll = a.total_lines / 2;
    frame(&mut t, &mut a);
    let top_block = |a: &App| a.offsets.partition_point(|o| *o <= a.scroll).checked_sub(1);
    let before = top_block(&a).unwrap();
    for w in [90u16, 77, 64, 50, 80, 100] {
        t.backend_mut().resize(w, 30);
        t.resize(ratatui::layout::Rect::new(0, 0, w, 30)).unwrap();
        frame(&mut t, &mut a);
        assert_eq!(top_block(&a), Some(before), "width {w}");
    }
    // the estimate gives way to the real height: once settled the offsets are exact
    let exact: usize = (0..a.blocks.len())
        .map(|i| {
            let n = a.shown(i, 99);
            n + a.gap_after(i, n)
        })
        .sum();
    assert_eq!(a.total_lines, exact);
}

#[test]
fn a_steady_frame_at_a_new_width_does_not_search_the_history_again() {
    let mut a = long_history(600);
    a.opts.animations = true;
    let mut t = ratatui::Terminal::new(ratatui::backend::TestBackend::new(100, 30)).unwrap();
    frame(&mut t, &mut a);
    a.follow = false;
    a.scroll = a.total_lines / 2;
    frame(&mut t, &mut a);
    t.backend_mut().resize(70, 30);
    t.resize(ratatui::layout::Rect::new(0, 0, 70, 30)).unwrap();
    // the blocks at the edge of the range settle over a few frames, each shifting the text above by a line
    for _ in 0..8 {
        frame(&mut t, &mut a);
    }
    assert!(a.estimated, "far blocks keep their estimate until the view comes near them");
    // a glide the reader started must run on, not be cut short by a frame that changed nothing
    let before = a.total_lines;
    let runs = a.near_runs;
    for _ in 0..3 {
        let now = a.now();
        a.scroll_fx.retarget(a.scroll as f64 + 3.0, now);
        a.layout(a.last_width);
        assert!(a.scroll_fx.is_moving(a.now()), "a steady layout snapped the scroll glide");
    }
    assert_eq!(a.total_lines, before);
    assert_eq!(a.near_runs, runs, "a layout that changed nothing searched the whole history again");
}

#[test]
fn far_blocks_estimated_at_a_new_width_settle_once_the_view_reaches_them() {
    let mut a = long_history(600);
    a.opts.animations = false;
    let mut t = ratatui::Terminal::new(ratatui::backend::TestBackend::new(100, 30)).unwrap();
    frame(&mut t, &mut a);
    a.follow = false;
    a.scroll = 0;
    frame(&mut t, &mut a);
    t.backend_mut().resize(63, 30);
    t.resize(ratatui::layout::Rect::new(0, 0, 63, 30)).unwrap();
    frame(&mut t, &mut a);
    assert!(a.estimated);
    // walk the view down the history at the new width: every block it passes is wrapped for real
    while a.scroll < a.max_scroll(30) {
        a.scroll_by(25);
        frame(&mut t, &mut a);
    }
    for _ in 0..3 {
        frame(&mut t, &mut a);
    }
    let exact: usize = (0..a.blocks.len())
        .map(|i| {
            let n = a.shown(i, 63);
            n + a.gap_after(i, n)
        })
        .sum();
    assert_eq!(a.total_lines, exact, "offsets are exact once the view has been everywhere");
    assert!(!a.estimated, "nothing is left estimated");
}

/// Same synthetic replay and operations before and after the lazy-layout change.
#[test]
#[ignore = "manual latency measurement"]
fn resume_latency_measurement() {
    use nexo_core::agent::AgentEvent;
    use nexo_core::message::Message;
    use nexo_core::stream::Usage;
    fn stats(name: &str, samples: &mut [f64]) {
        samples.sort_by(f64::total_cmp);
        eprintln!(
            "BENCH {name}: median={:.3}ms p95={:.3}ms max={:.3}ms",
            samples[samples.len() / 2],
            samples[(samples.len() * 95 / 100).min(samples.len() - 1)],
            samples[samples.len() - 1]
        );
    }
    let mut waits = Vec::new();
    let mut draws = Vec::new();
    let mut keys = Vec::new();
    let mut scrolls = Vec::new();
    let mut searches = Vec::new();
    for _ in 0..5 {
        let (mut a, _rx) = bare();
        a.opts.animations = false;
        a.handle_agent(AgentEvent::HistoryCleared);
        for i in 0..3200 {
            let text = format!("message {i}: {TEXT}");
            a.handle_agent(AgentEvent::History {
                index: i,
                message: if i % 2 == 0 { Message::user(text) } else { Message::assistant(text) },
            });
        }
        let mut t = ratatui::Terminal::new(ratatui::backend::TestBackend::new(100, 30)).unwrap();
        let start = Clock::now();
        a.handle_agent(AgentEvent::Usage {
            turn: Usage::default(),
            call: Usage::default(),
            session: Usage::default(),
            cost_usd: 0.0,
        });
        while a.resume_load.is_some() {
            a.tick_frame(false);
            frame(&mut t, &mut a);
            if a.resume_load.is_some() {
                std::thread::sleep(std::time::Duration::from_millis(16));
            }
        }
        frame(&mut t, &mut a);
        waits.push(start.elapsed().as_secs_f64() * 1000.0);
        for _ in 0..20 {
            let start = Clock::now();
            frame(&mut t, &mut a);
            draws.push(start.elapsed().as_secs_f64() * 1000.0);
            let start = Clock::now();
            a.input.key(crossterm::event::KeyEvent::new(
                crossterm::event::KeyCode::Char('x'),
                crossterm::event::KeyModifiers::NONE,
            ));
            frame(&mut t, &mut a);
            keys.push(start.elapsed().as_secs_f64() * 1000.0);
            let start = Clock::now();
            a.scroll_by(-25);
            frame(&mut t, &mut a);
            scrolls.push(start.elapsed().as_secs_f64() * 1000.0);
        }
        let start = Clock::now();
        a.open_search();
        a.search.as_mut().unwrap().query = "message 17:".into();
        a.rematch();
        a.search_first();
        frame(&mut t, &mut a);
        searches.push(start.elapsed().as_secs_f64() * 1000.0);
    }
    for (name, samples) in [
        ("resume", &mut waits),
        ("draw", &mut draws),
        ("keypress", &mut keys),
        ("scroll", &mut scrolls),
        ("search", &mut searches),
    ] {
        stats(name, samples);
    }
}

#[test]
#[ignore = "manual latency measurement"]
fn sub_state_latency_measurement() {
    use nexo_core::jobs::{JobInfo, JobKind, JobStatus};
    use nexo_core::subs::{SubInfo, SubState};
    let mut a = long_history(3000);
    a.opts.animations = false;
    let mut t = ratatui::Terminal::new(ratatui::backend::TestBackend::new(100, 30)).unwrap();
    frame(&mut t, &mut a);
    let mut events = Vec::new();
    let mut frames = Vec::new();
    for i in 0..100 {
        let start = Clock::now();
        a.handle_agent(AgentEvent::SubState {
            info: SubInfo {
                id: "latency-run".into(),
                profile: "general".into(),
                provider: Some("mock".into()),
                model: Some("m1".into()),
                reasoning_effort: None,
                title: "inspect files".into(),
                state: SubState::Background,
                started_ms: 0,
                ended_ms: None,
                tokens_in: i,
                tokens_out: i,
                cost_usd: 0.0,
            },
        });
        events.push(start.elapsed().as_secs_f64() * 1000.0);
        frame(&mut t, &mut a);
        frames.push(start.elapsed().as_secs_f64() * 1000.0);
    }
    let mut jobs = Vec::new();
    for i in 0..100 {
        let start = Clock::now();
        a.handle_agent(AgentEvent::Jobs {
            jobs: vec![JobInfo {
                id: 1,
                kind: JobKind::Shell,
                label: "check".into(),
                status: JobStatus::Running,
                elapsed_ms: i,
                lines: 0,
                held: false,
            }],
        });
        jobs.push(start.elapsed().as_secs_f64() * 1000.0);
    }
    for (name, samples) in [("sub_state", &mut events), ("sub_state_frame", &mut frames), ("jobs", &mut jobs)] {
        samples.sort_by(f64::total_cmp);
        eprintln!("BENCH {name} 3000 blocks: median={:.3}ms max={:.3}ms", samples[50], samples[99]);
    }
}

#[test]
#[ignore = "manual project store latency measurement"]
fn work_io_latency() {
    let dir = tempfile::tempdir().unwrap();
    let store = nexo_core::projects::ProjectStore::open(dir.path());
    let template = store.create_project("template", "Project", "Goal").unwrap();
    for i in 0..60 {
        let mut project = template.clone();
        project.slug = format!("project-{i}");
        project.nodes = (0..200)
            .map(|n| nexo_core::projects::BoardNode {
                id: format!("node-{n}"),
                title: format!("Node {n}"),
                ..Default::default()
            })
            .collect();
        std::fs::write(dir.path().join(format!("{}.json", project.slug)), serde_json::to_vec(&project).unwrap())
            .unwrap();
    }
    let (mut app, _) = bare();
    let mut samples = Vec::new();
    for _ in 0..11 {
        app.work_runs = vec![crate::app::work_state::WorkRun {
            slug: "project-0".into(),
            title: String::new(),
            done: 0,
            total: 0,
            seq: 0,
        }];
        let start = Clock::now();
        app.refresh_work_run_from(store.clone(), "project-0", 1);
        samples.push(start.elapsed().as_secs_f64() * 1000.0);
    }
    samples.sort_by(f64::total_cmp);
    eprintln!("BENCH work refresh: median={:.3}ms max={:.3}ms", samples[5], samples[10]);
}

#[test]
fn work_results_apply_and_discard_stale_sequences() {
    let (mut app, _) = bare();
    let dir = tempfile::tempdir().unwrap();
    let store = nexo_core::projects::ProjectStore::open(dir.path());
    app.work_runs.push(crate::app::work_state::WorkRun {
        slug: "missing".into(),
        title: "old".into(),
        done: 0,
        total: 0,
        seq: 1,
    });
    app.work_inbox.lock().unwrap().push(("missing".into(), 1, None));
    app.work_runs[0].seq = 2;
    app.poll_work_runs();
    assert_eq!(app.work_runs.len(), 1);
    app.refresh_work_run_from(store, "missing", 3);
    for _ in 0..100 {
        app.poll_work_runs();
        if app.work_runs.is_empty() {
            return;
        }
        std::thread::sleep(std::time::Duration::from_millis(2));
    }
    panic!("background result was not applied");
}

#[test]
fn project_views_wake_and_apply_without_an_animation_tick() {
    let (mut app, _) = bare();
    let dir = tempfile::tempdir().unwrap();
    let store = nexo_core::projects::ProjectStore::open(dir.path());
    store.create_project("board", "Board", "Goal").unwrap();
    for work in [false, true] {
        app.modal = Some(if work {
            Modal::Work(Box::new(crate::views::work::WorkView::open_from(store.clone(), "", &[])))
        } else {
            Modal::Agents(Box::new(
                crate::agents_view::AgentsView::new(None, true).with_mission_store(store.clone(), vec![]),
            ))
        });
        assert_eq!(app.project_view_interval(), Some(std::time::Duration::from_millis(16)));
        app.dirty = false;
        let deadline = Clock::now() + std::time::Duration::from_secs(5);
        while !app.dirty {
            app.poll_project_views();
            assert!(Clock::now() < deadline);
            std::thread::sleep(std::time::Duration::from_millis(1));
        }
        assert_eq!(app.project_view_interval(), Some(std::time::Duration::from_millis(250)));
    }
    app.modal = None;
    assert_eq!(app.project_view_interval(), None);
}

#[test]
#[ignore = "manual project view latency measurement"]
fn project_views_io_latency() {
    use nexo_core::projects::{BoardNode, ProjectStore, WorkMeta, WorkState};
    let dir = tempfile::tempdir().unwrap();
    let store = ProjectStore::open(dir.path());
    let template = store.create_project("template", "Project", "Goal").unwrap();
    for i in 0..60 {
        let mut project = template.clone();
        project.slug = format!("project-{i}");
        project.work = Some(WorkMeta { state: WorkState::Running, ..Default::default() });
        project.nodes = (0..200)
            .map(|n| BoardNode { id: format!("node-{n}"), title: format!("Node {n}"), ..Default::default() })
            .collect();
        std::fs::write(dir.path().join(format!("{}.json", project.slug)), serde_json::to_vec(&project).unwrap())
            .unwrap();
    }
    let report = |name: &str, mut ui: Vec<f64>, mut applied: Vec<f64>| {
        ui.sort_by(f64::total_cmp);
        applied.sort_by(f64::total_cmp);
        eprintln!(
            "BENCH {name}: UI median={:.3}ms max={:.3}ms; applied median={:.3}ms max={:.3}ms",
            ui[5], ui[10], applied[5], applied[10]
        );
    };
    for work in [false, true] {
        let mut ui = Vec::new();
        let mut applied = Vec::new();
        let mut refresh_ui = Vec::new();
        let mut refresh_applied = Vec::new();
        for _ in 0..11 {
            let start = Clock::now();
            let mut view = if work {
                Modal::Work(Box::new(crate::views::work::WorkView::open_from(store.clone(), "", &["project-0".into()])))
            } else {
                Modal::Agents(Box::new(
                    crate::agents_view::AgentsView::new(None, true).with_mission_store(store.clone(), vec![]),
                ))
            };
            let mut on_ui = start.elapsed();
            let deadline = start + std::time::Duration::from_secs(5);
            loop {
                let tick = Clock::now();
                let pending = match &mut view {
                    Modal::Agents(v) => {
                        v.poll_project_read();
                        v.project_read_pending().unwrap()
                    }
                    Modal::Work(v) => {
                        v.poll_project_read();
                        v.project_read_pending()
                    }
                    _ => unreachable!(),
                };
                on_ui += tick.elapsed();
                if !pending {
                    break;
                }
                assert!(Clock::now() < deadline);
                std::thread::sleep(std::time::Duration::from_millis(1));
            }
            ui.push(on_ui.as_secs_f64() * 1000.0);
            applied.push(start.elapsed().as_secs_f64() * 1000.0);
            store
                .upsert_node(
                    "project-0",
                    nexo_core::projects::store::NodeUpsert {
                        id: Some("node-0".into()),
                        title: Some("Updated node".into()),
                        ..Default::default()
                    },
                )
                .unwrap();
            // Let the quarter-second throttle expire outside the measured interval.
            std::thread::sleep(std::time::Duration::from_millis(251));
            let start = Clock::now();
            let mut on_ui = std::time::Duration::ZERO;
            loop {
                let tick = Clock::now();
                let pending = match &mut view {
                    Modal::Agents(v) => {
                        v.poll_project_read();
                        v.project_read_pending().unwrap()
                    }
                    Modal::Work(v) => {
                        v.poll_project_read();
                        v.project_read_pending()
                    }
                    _ => unreachable!(),
                };
                on_ui += tick.elapsed();
                if !pending {
                    break;
                }
                assert!(start.elapsed() < std::time::Duration::from_secs(5));
                std::thread::sleep(std::time::Duration::from_millis(1));
            }
            refresh_ui.push(on_ui.as_secs_f64() * 1000.0);
            refresh_applied.push(start.elapsed().as_secs_f64() * 1000.0);
        }
        report(
            if work { "work view refresh, one mounted project" } else { "mission refresh, all projects" },
            refresh_ui,
            refresh_applied,
        );
        report(if work { "work view open, one mounted project" } else { "mission open, all projects" }, ui, applied);
    }
}

const HEAVY: &str = "| name | state | cost |\n|---|---|---|\n| alpha | ok | 1.20 |\n| beta | failed | 0.35 |\n\n\
                     ```mermaid\nflowchart LR\n  A[start] --> B{check}\n  B -->|yes| C[done]\n  B -->|no| A\n```\n\n\
                     ```diff\n- let x = old_value(1);\n+ let x = new_value(1, 2);\n  unchanged();\n```\n\n\
                     ```rust\nfn add(a: i32, b: i32) -> i32 {\n    a + b\n}\n```";

/// A heavy session: 3,000 blocks with code, tables, Mermaid and diffs, scrolled to the middle,
/// ten live sub-agents and twenty lines of mixed Unicode in the input. Prints the median and p99
/// of a steady frame and of a scroll frame over 5 runs.
#[test]
#[ignore = "manual latency measurement"]
fn heavy_session_frame_measurement() {
    use nexo_core::subs::{SubInfo, SubState};
    let (mut steady, mut scrolls) = (Vec::new(), Vec::new());
    for _ in 0..5 {
        let (mut a, _rx) = bare();
        for i in 0..1500 {
            a.push(Block::User { text: format!("question {i}: how does this work?"), at: None, looped: None });
            let body = if i % 3 == 0 { HEAVY } else { TEXT };
            a.push(Block::Assistant {
                text: format!("Answer {i}. {body}"),
                streaming: false,
                at: None,
                started: None,
                took_ms: None,
            });
        }
        for n in 0..10 {
            a.handle_agent(AgentEvent::SubState {
                info: SubInfo {
                    id: format!("run-{n}"),
                    profile: "general".into(),
                    provider: Some("mock".into()),
                    model: Some("m1".into()),
                    reasoning_effort: None,
                    title: format!("inspect files part {n}"),
                    state: SubState::Background,
                    started_ms: 0,
                    ended_ms: None,
                    tokens_in: 100 * n,
                    tokens_out: 10 * n,
                    cost_usd: 0.0,
                },
            });
        }
        a.input.set_text(&(0..20).map(|_| "hello 世界 👩\u{200d}💻 e\u{301} naïve ✓").collect::<Vec<_>>().join("\n"));
        let mut t = ratatui::Terminal::new(ratatui::backend::TestBackend::new(120, 40)).unwrap();
        frame(&mut t, &mut a);
        a.follow = false;
        a.scroll = a.total_lines / 2;
        for _ in 0..20 {
            a.tick_frame(false);
            frame(&mut t, &mut a);
        }
        for _ in 0..200 {
            let start = Clock::now();
            a.tick_frame(false);
            frame(&mut t, &mut a);
            steady.push(start.elapsed().as_secs_f64() * 1000.0);
        }
        for i in 0..200 {
            let start = Clock::now();
            a.scroll_by(if (i / 20) % 2 == 0 { 7 } else { -7 });
            a.scroll_fx.snap(a.scroll as f64);
            frame(&mut t, &mut a);
            scrolls.push(start.elapsed().as_secs_f64() * 1000.0);
        }
    }
    for (name, s) in [("steady", &mut steady), ("scroll", &mut scrolls)] {
        s.sort_by(f64::total_cmp);
        eprintln!("BENCH heavy {name}: median={:.3}ms p99={:.3}ms", s[s.len() / 2], s[s.len() * 99 / 100]);
    }
}

#[test]
#[ignore = "manual latency measurement"]
fn input_palette_latency_measurement() {
    let (mut a, _rx) = bare();
    a.opts.animations = true;
    a.input.set_text(&(0..20).map(|_| "hello 世界 👩‍💻 e\u{301}").collect::<Vec<_>>().join("\n"));
    a.palette = Some(crate::palette::Palette::commands("", 0));
    let mut t = ratatui::Terminal::new(ratatui::backend::TestBackend::new(100, 30)).unwrap();
    for _ in 0..20 {
        frame(&mut t, &mut a);
    }
    let mut samples = Vec::new();
    for _ in 0..1000 {
        let start = Clock::now();
        frame(&mut t, &mut a);
        samples.push(start.elapsed().as_secs_f64() * 1000.0);
    }
    samples.sort_by(f64::total_cmp);
    eprintln!("BENCH input palette: median={:.3}ms p99={:.3}ms", samples[500], samples[990]);
}

#[test]
fn running_subagent_beats_on_lazy_history_keep_layout_stable_and_track_task_cards() {
    use nexo_core::subs::{SubInfo, SubState};

    let (mut a, _rx) = bare();
    a.opts.animations = true;
    a.opts.group_tools = true;
    a.lazy_history = true;
    for i in 0..400 {
        a.push(Block::Tool {
            id: format!("t{i}"),
            name: "task".into(),
            summary: "inspect".into(),
            args: Default::default(),
            status: ToolStatus::Done,
            progress: vec![],
            output: None,
            started: None,
            elapsed_ms: None,
            folded: true,
        });
    }
    let last_card = a.blocks.len() - 1;
    assert!(a.hidden(last_card), "finished task card inside a folded group is hidden");

    let mk_info = |state: SubState| SubInfo {
        id: "t399#1".into(),
        profile: "explore".into(),
        provider: Some("local".into()),
        model: Some("test".into()),
        reasoning_effort: None,
        title: "inspect".into(),
        state,
        started_ms: 1_800_000_000_000,
        ended_ms: (!state.running()).then_some(1_800_000_005_000),
        tokens_in: 100,
        tokens_out: 20,
        cost_usd: 0.0,
    };
    a.handle_agent(AgentEvent::SubState { info: mk_info(SubState::Background) });
    assert!(!a.hidden(last_card), "running task card stays visible out of its folded group");

    let mut t = ratatui::Terminal::new(ratatui::backend::TestBackend::new(100, 30)).unwrap();
    a.follow = true;
    // Settle initial frame and arrival fade.
    for _ in 0..3 {
        frame(&mut t, &mut a);
    }
    let ver_before = a.layout_ver;
    let runs_before = a.near_runs;
    for _ in 0..10 {
        a.tick_frame(true);
        frame(&mut t, &mut a);
    }
    assert_eq!(a.layout_ver, ver_before, "spinner beats must not bump layout_ver when heights are unchanged");
    assert_eq!(a.near_runs, runs_before, "spinner beats must not rerun near_view on lazy_history");

    // Ending the sub-agent folds its task card back into the group.
    a.handle_agent(AgentEvent::SubState { info: mk_info(SubState::Ok) });
    assert!(a.hidden(last_card), "completed task card must fold back into its group");
}

/// A resumed long session like a day of work (thousands of messages: markdown, tables, code, folded
/// tool groups, long sub-agent reports, wide glyphs), scrolled from the end to the top by wheel ticks
/// of 3 lines, one every 16 ms, and back down. Prints per direction the frame time (tick and draw)
/// p50/p95/p99/max, the bytes written to the terminal per frame, and the wheel frames after which the
/// glide had stopped (a layout cut it short). `NEXO_SCROLL_TURNS` sets the size (4 messages a turn).
#[test]
#[ignore = "manual latency measurement"]
fn scroll_long_resumed_history_measurement() {
    use nexo_core::agent::AgentEvent;
    use nexo_core::message::{Message, Part, Role};
    use nexo_core::stream::Usage;
    use ratatui::backend::CrosstermBackend;
    use ratatui::{Terminal, TerminalOptions, Viewport};
    // counts what the backend writes to the terminal
    struct Sink(std::rc::Rc<std::cell::Cell<usize>>);
    impl std::io::Write for Sink {
        fn write(&mut self, b: &[u8]) -> std::io::Result<usize> {
            self.0.set(self.0.get() + b.len());
            Ok(b.len())
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }
    type Term = Terminal<CrosstermBackend<Sink>>;
    let written = std::rc::Rc::new(std::cell::Cell::new(0));
    let turns: usize = std::env::var("NEXO_SCROLL_TURNS").ok().and_then(|v| v.parse().ok()).unwrap_or(2000);
    let report = |i: usize| {
        (0..60)
            .map(|k| format!("- step {k} of report {i}: checked `src/app/mod.rs:{k}` \u{2630} 世界 ✓ and **moved on**"))
            .collect::<Vec<_>>()
            .join("\n")
    };
    let (mut a, _rx) = bare();
    a.opts.animations = true;
    a.opts.group_tools = true;
    let mut clock = Clock::now();
    a.fx.clock = Some(clock);
    a.handle_agent(AgentEvent::HistoryCleared);
    a.handle_agent(AgentEvent::HistoryReplay { total: turns * 4, history_tokens: None });
    let mut index = 0;
    let mut push = |a: &mut App, message: Message| {
        a.handle_agent(AgentEvent::History { index, message });
        index += 1;
    };
    for i in 0..turns {
        push(&mut a, Message::user(format!("question {i}: how does this work? 你好 👩\u{200d}💻")));
        let (c1, c2) = (format!("c{i}a"), format!("c{i}b"));
        let task = i % 5 == 0;
        let calls = if task {
            vec![Part::tool_call(c1.clone(), "task", serde_json::json!({ "prompt": format!("inspect part {i}") }))]
        } else {
            vec![
                Part::tool_call(c1.clone(), "bash", serde_json::json!({ "command": format!("rg -n term{i} src") })),
                Part::tool_call(c2.clone(), "read", serde_json::json!({ "path": format!("src/file{i}.rs") })),
            ]
        };
        push(&mut a, Message::new(Role::Assistant, calls));
        let results = if task {
            vec![Part::tool_result(c1, report(i), false)]
        } else {
            vec![
                Part::tool_result(c1, "src/a.rs:1: one\nsrc/b.rs:2: two", false),
                Part::tool_result(c2, "fn main() {}\n", false),
            ]
        };
        push(&mut a, Message::tool_results(results));
        let body = if i % 3 == 0 { HEAVY } else { TEXT };
        push(&mut a, Message::assistant(format!("Answer {i}. \u{2630} {body}")));
    }
    a.handle_agent(AgentEvent::Usage {
        turn: Usage::default(),
        call: Usage::default(),
        session: Usage::default(),
        cost_usd: 0.0,
    });
    let area = ratatui::layout::Rect::new(0, 0, 120, 40);
    let mut t: Term = Terminal::with_options(
        CrosstermBackend::new(Sink(written.clone())),
        TerminalOptions { viewport: Viewport::Fixed(area) },
    )
    .unwrap();
    // one frame 16 ms after the last: the tick and the draw, timed, and the bytes they wrote
    let mut step = |t: &mut Term, a: &mut App| -> (f64, usize) {
        clock += std::time::Duration::from_millis(16);
        a.fx.clock = Some(clock);
        let start = Clock::now();
        a.tick_frame(false);
        crate::draw_frame(t, a).unwrap();
        let ms = start.elapsed().as_secs_f64() * 1000.0;
        let bytes = written.replace(0);
        (ms, bytes)
    };
    // the completion index of the replayed words fills in idle frames right after a resume: done
    // first, so the scroll is measured alone
    a.words.flush();
    for _ in 0..10 {
        step(&mut t, &mut a);
    }
    eprintln!("BENCH scroll setup: blocks={} lines={}", a.blocks.len(), a.total_lines);
    let max_steps: usize = std::env::var("NEXO_SCROLL_STEPS").ok().and_then(|v| v.parse().ok()).unwrap_or(200_000);
    for up in [true, false] {
        let (mut ms, mut bytes, mut cut) = (Vec::new(), Vec::new(), 0);
        let h = a.transcript_area.height as usize;
        loop {
            let done = if up { a.scroll == 0 } else { a.follow || a.scroll >= a.max_scroll(h) };
            if done || ms.len() >= max_steps {
                break;
            }
            a.scroll_by(if up { -3 } else { 3 });
            let (m, b) = step(&mut t, &mut a);
            ms.push(m);
            bytes.push(b);
            if !a.scroll_fx.is_moving(a.now()) {
                cut += 1;
            }
        }
        // Count everything written, including the last glide landing after the wheel stopped.
        let mut total = bytes.iter().sum::<usize>();
        for _ in 0..20 {
            total += step(&mut t, &mut a).1;
        }
        let mut slow: Vec<(usize, f64)> = ms.iter().copied().enumerate().collect();
        slow.sort_by(|x, y| y.1.total_cmp(&x.1));
        let slow: Vec<String> = slow.iter().take(5).map(|(i, m)| format!("#{i}={m:.1}")).collect();
        eprintln!("BENCH scroll slowest frames: {}", slow.join(" "));
        ms.sort_by(f64::total_cmp);
        bytes.sort_unstable();
        let q = |p: f64| ((ms.len().max(1) - 1) as f64 * p) as usize;
        let mean = bytes.iter().sum::<usize>() / bytes.len().max(1);
        eprintln!(
            "BENCH scroll {}: frames={} p50={:.3}ms p95={:.3}ms p99={:.3}ms max={:.3}ms bytes p50={} p95={} max={} mean={} total={total} glide_cut={} lines={}",
            if up { "up" } else { "down" },
            ms.len(),
            ms[q(0.5)],
            ms[q(0.95)],
            ms[q(0.99)],
            ms[q(1.0)],
            bytes[q(0.5)],
            bytes[q(0.95)],
            bytes[q(1.0)],
            mean,
            cut,
            a.total_lines,
        );
    }
}
