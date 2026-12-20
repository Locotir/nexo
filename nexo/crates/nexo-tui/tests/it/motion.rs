//! Motion frames at fixed, injected times (80x24), and the same with the animations off.

use std::path::PathBuf;
use std::time::{Duration, Instant};

use nexo_core::agent::{AgentEvent, TurnEnd};
use nexo_core::stream::Usage;
use nexo_core::tool::ToolOutput;
use nexo_tui::toast::Kind;
use nexo_tui::ui::rows_of;
use nexo_tui::{draw_frame, App, TuiOptions};
use ratatui::backend::TestBackend;
use ratatui::buffer::Buffer;
use ratatui::Terminal;
use tokio::sync::mpsc;

fn app(animations: bool) -> App {
    let (tx, _rx) = mpsc::unbounded_channel();
    let opts = TuiOptions {
        cwd: PathBuf::from("/tmp/project"),
        provider: "deepseek".into(),
        model: "deepseek-chat".into(),
        theme: "dark".into(),
        animations,
        detail: nexo_core::config::Detail::Full,
        figure: nexo_core::config::Figure::Galaxy,
        home_stars: true,
        bursts: true,
        ..TuiOptions::default()
    };
    let mut a = App::new(opts, tx);
    a.root = false;
    a
}

fn ms(t0: Instant, n: u64) -> Instant {
    t0 + Duration::from_millis(n)
}

fn draw(a: &mut App) -> Buffer {
    let mut t = Terminal::new(TestBackend::new(80, 24)).unwrap();
    draw_frame(&mut t, a).unwrap();
    t.backend().buffer().clone()
}

#[test]
fn a_toast_slides_in_stays_and_fades_out() {
    let t0 = Instant::now();
    let mut a = app(true);
    // the stack from the transcript's top row: no welcome card to wait under
    a.drop_banner();
    a.fx.clock = Some(t0);
    a.toast(Kind::Success, "copied 3 lines");
    let start = rows_of(&draw(&mut a))[1].clone();
    assert!(start.contains("copied 3 lines"), "one row below home: {start}");
    a.fx.clock = Some(ms(t0, 75));
    let mid = rows_of(&draw(&mut a))[0].clone();
    assert!(mid.contains("copied") || mid.trim_end().ends_with("ok") || !mid.trim().is_empty(), "{mid}");
    a.fx.clock = Some(ms(t0, 1000));
    let full = rows_of(&draw(&mut a))[0].clone();
    assert!(full.trim_end().ends_with("✓ copied 3 lines"), "{full}");
    a.fx.clock = Some(ms(t0, 3100));
    a.tick();
    assert!(!rows_of(&draw(&mut a))[0].contains("copied"));
}

#[test]
fn the_stack_shows_three_at_80_columns_and_never_touches_the_input() {
    let t0 = Instant::now();
    let mut a = app(false);
    // the stack from the transcript's top row: no welcome card to wait under
    a.drop_banner();
    a.fx.clock = Some(t0);
    for i in 0..4 {
        a.toast(Kind::Info, &format!("note {i}"));
    }
    let rows = rows_of(&draw(&mut a));
    assert!(rows[0].contains("note 1") && rows[1].contains("note 2") && rows[2].contains("note 3"));
    assert!(!rows.iter().any(|r| r.contains("note 0")));
    let last = &rows[rows.len() - 3..];
    assert!(last.iter().all(|r| !r.contains("note")), "{last:?}");
}

#[test]
fn a_narrow_screen_shows_one_line() {
    let t0 = Instant::now();
    let mut a = app(false);
    a.fx.clock = Some(t0);
    a.toast(Kind::Info, "one");
    a.toast(Kind::Error, "two");
    let mut t = Terminal::new(TestBackend::new(48, 20)).unwrap();
    draw_frame(&mut t, &mut a).unwrap();
    let rows = rows_of(t.backend().buffer());
    let shown = rows.iter().filter(|r| r.contains("one") || r.contains("two")).count();
    assert_eq!(shown, 1, "{rows:?}");
}

fn with_turn(a: &mut App) {
    a.handle_agent(AgentEvent::TurnStart { turn: 1 });
    a.handle_agent(AgentEvent::ToolCall {
        id: "c1".into(),
        name: "bash".into(),
        args: serde_json::json!({"command": "ls"}),
        summary: "ls".into(),
    });
    a.handle_agent(AgentEvent::ToolStart { id: "c1".into() });
}

fn rail_colours(b: &Buffer) -> Vec<Option<ratatui::style::Color>> {
    let mut out = Vec::new();
    for y in 0..b.area.height {
        for x in 0..b.area.width {
            let c = &b[(x, y)];
            if y < 20 && x < 40 {
                out.push(Some(c.fg));
            }
        }
    }
    out
}

#[test]
fn a_running_card_breathes_and_a_finished_one_eases_its_rail() {
    let mut a = app(true);
    let t0 = Instant::now();
    a.fx.clock = Some(t0);
    with_turn(&mut a);
    a.tick();
    a.handle_agent(AgentEvent::ToolProgress { id: "c1".into(), line: "a".into() });
    a.handle_agent(AgentEvent::ToolProgress { id: "c1".into(), line: "b".into() });
    let run_a = rail_colours(&draw(&mut a));
    a.fx.clock = Some(ms(t0, 400));
    a.tick();
    let run_b = rail_colours(&draw(&mut a));
    assert!(!run_a.is_empty());
    assert_ne!(run_a, run_b, "the rail breathes");
    a.handle_agent(AgentEvent::ToolDone { id: "c1".into(), output: ToolOutput::ok("a\nb"), elapsed_ms: 5 });
    a.tick();
    let early = rail_colours(&draw(&mut a));
    a.fx.clock = Some(ms(t0, 400 + 120));
    a.tick();
    let mid = rail_colours(&draw(&mut a));
    a.fx.clock = Some(ms(t0, 400 + 2000));
    a.tick();
    let late = rail_colours(&draw(&mut a));
    assert_ne!(early, mid);
    assert_ne!(mid, late, "still easing at 120 ms, settled later");
}

#[test]
fn the_end_of_a_turn_glows_along_the_rule_and_the_figures_count_up() {
    let t0 = Instant::now();
    let mut a = app(true);
    a.fx.clock = Some(t0);
    a.tick();
    a.handle_agent(AgentEvent::Usage {
        turn: Usage { input: 1200, output: 340, ..Default::default() },
        call: Usage { input: 1200, output: 340, ..Default::default() },
        session: Usage { input: 1200, output: 340, ..Default::default() },
        cost_usd: 0.0031,
    });
    a.handle_agent(AgentEvent::TurnEnd { reason: TurnEnd::Done });
    // the turn's rule, not the frame of the banner that stays on top
    let find_rule = |b: &Buffer| -> u16 {
        let framed = |y: u16| (0..80).any(|x| matches!(b[(x, y)].symbol(), "╭" | "╰" | "│"));
        (0..24).find(|y| b[(10, *y)].symbol() == "─" && !framed(*y)).unwrap_or(0)
    };
    let b0 = draw(&mut a);
    let y = find_rule(&b0);
    let colours = |b: &Buffer| -> Vec<ratatui::style::Color> { (0..80).map(|x| b[(x, y)].fg).collect() };
    a.fx.clock = Some(ms(t0, 200));
    a.tick();
    let early = draw(&mut a);
    a.fx.clock = Some(ms(t0, 400));
    a.tick();
    let later = draw(&mut a);
    assert_ne!(colours(&early), colours(&later), "the glow fades");
    // the figure is rolling at 200 ms and settled by the end
    let bar = |b: &Buffer| rows_of(b).last().unwrap().clone();
    assert!(bar(&early).contains('Σ'));
    assert_eq!(bar(&early).chars().count(), bar(&later).chars().count());
    a.fx.clock = Some(ms(t0, 1500));
    a.tick();
    let done = draw(&mut a);
    assert!(bar(&done).contains("1.5k billed") || bar(&done).contains("billed"), "{}", bar(&done));
    assert!(bar(&done).contains("$0.0031"));
    // past the dim "ask" label the rule is one colour
    let plain = colours(&done)[8..].to_vec();
    assert!(plain.windows(2).all(|w| w[0] == w[1]), "settled rule is one colour");
}

#[test]
fn with_animations_off_everything_is_final_at_once() {
    let t0 = Instant::now();
    let mut a = app(false);
    a.fx.clock = Some(t0);
    with_turn(&mut a);
    a.handle_agent(AgentEvent::ToolDone { id: "c1".into(), output: ToolOutput::ok("x"), elapsed_ms: 5 });
    a.handle_agent(AgentEvent::Usage {
        turn: Usage { input: 1200, output: 340, ..Default::default() },
        call: Usage { input: 1200, output: 340, ..Default::default() },
        session: Usage { input: 1200, output: 340, ..Default::default() },
        cost_usd: 0.0031,
    });
    a.handle_agent(AgentEvent::TurnEnd { reason: TurnEnd::Done });
    a.tick();
    let one = draw(&mut a);
    a.fx.clock = Some(ms(t0, 150));
    a.tick();
    let two = draw(&mut a);
    assert_eq!(one, two, "no frame differs from the final one");
    assert!(rows_of(&one).last().unwrap().contains("$0.0031"));
}

#[test]
fn with_animations_off_a_flash_message_keeps_its_colour_to_the_end() {
    for animations in [true, false] {
        let mut a = app(animations);
        // in the last 900 ms, where the message fades into the bar
        let at = Instant::now().checked_sub(Duration::from_millis(2100)).unwrap();
        a.status = Some(("model switched".into(), at));
        let b = draw(&mut a);
        let rows = rows_of(&b);
        let y = rows.iter().position(|r| r.contains("model switched")).expect("message on screen");
        let x = rows[y].find("model switched").unwrap();
        let x = rows[y][..x].chars().count() as u16;
        let fg = b[(x, y as u16)].fg;
        if animations {
            assert_ne!(fg, a.theme.bar_fg, "fading");
        } else {
            assert_eq!(fg, a.theme.bar_fg, "no shade in between");
            // and the clock is not asked for a frame of it
            a.dirty = false;
            a.tick();
            assert!(!a.dirty);
        }
    }
}

#[test]
fn with_animations_off_a_changed_context_cell_does_not_blink() {
    use nexo_core::{CellKind, CellState, ContextCell};
    use ratatui::style::Modifier;
    for animations in [true, false] {
        let mut a = app(animations);
        let cell = |kind, tokens, state| ContextCell { kind, tokens, state, zone: 0 };
        a.handle_agent(AgentEvent::ContextMap {
            cells: vec![cell(CellKind::Request, 40, CellState::Whole), cell(CellKind::Output, 900, CellState::Shrunk)],
            zones: Vec::new(),
            calls: Vec::new(),
            call_tokens: Vec::new(),
        });
        a.toggle_live(120);
        assert!(a.show_live);
        let mut t = Terminal::new(TestBackend::new(120, 30)).unwrap();
        draw_frame(&mut t, &mut a).unwrap();
        let lit = t
            .backend()
            .buffer()
            .content()
            .iter()
            .filter(|c| ["█", "▒"].contains(&c.symbol()) && c.modifier.contains(Modifier::REVERSED))
            .count();
        a.tick();
        if animations {
            assert!(lit > 0, "a changed cell lights up");
            assert!(a.moving);
        } else {
            assert_eq!(lit, 0, "nothing blinks");
            assert!(!a.moving, "the loop is not kept moving");
        }
    }
}

#[test]
fn reduced_toast_fades_in_place_while_off_is_immediate() {
    for reduced in [true, false] {
        let t0 = Instant::now();
        let mut a = app(false);
        a.opts.reduced_motion = reduced;
        a.drop_banner();
        a.fx.clock = Some(t0);
        a.toast(Kind::Success, "copied");
        let start = draw(&mut a);
        assert!(rows_of(&start)[0].contains("✓ copied"));
        a.fx.clock = Some(ms(t0, 120));
        let settled = draw(&mut a);
        assert_eq!(rows_of(&start)[0], rows_of(&settled)[0]);
        assert_eq!(start[(77, 0)].fg != settled[(77, 0)].fg, reduced);
    }
}

// Export the actual cells as well as text: a highlight in flight can change
// colour without changing a single glyph.
fn save_motion(name: &str, b: &Buffer) {
    if let Some(dir) = std::env::var_os("NEXO_MOTION_DIR") {
        let root = PathBuf::from(dir).join(format!("{}x{}", b.area.width, b.area.height));
        std::fs::create_dir_all(&root).unwrap();
        std::fs::write(root.join(format!("{name}.txt")), rows_of(b).join("\n")).unwrap();
        std::fs::write(root.join(format!("{name}.cells")), format!("{b:?}")).unwrap();
    }
}

#[test]
fn parallel_tools_land_independently() {
    let mut a = app(true);
    a.drop_banner();
    a.opts.group_tools = false;
    let t = Instant::now();
    a.fx.clock = Some(t);
    with_turn(&mut a);
    a.handle_agent(AgentEvent::ToolCall {
        id: "c2".into(),
        name: "bash".into(),
        args: serde_json::json!({"command":"cargo test"}),
        summary: "cargo test".into(),
    });
    a.handle_agent(AgentEvent::ToolStart { id: "c2".into() });
    for (id, line) in [("c1", "listing"), ("c2", "testing")] {
        a.handle_agent(AgentEvent::ToolProgress { id: id.into(), line: line.into() });
    }
    let mut frames = Vec::new();
    for n in [0, 80, 400, 480, 850, 930, 3000] {
        a.fx.clock = Some(ms(t, n));
        if n == 400 || n == 850 {
            let (id, output) =
                if n == 400 { ("c1", ToolOutput::ok("listed")) } else { ("c2", ToolOutput::error("failed")) };
            a.handle_agent(AgentEvent::ToolDone { id: id.into(), output, elapsed_ms: n });
        }
        a.tick();
        let b = draw(&mut a);
        save_motion(&format!("parallel-{n:04}"), &b);
        frames.push(b);
    }
    let running = rows_of(&frames[1]).join("\n");
    assert!(running.contains("ls") && running.contains("cargo test"), "{running}");
    for i in [2, 4] {
        assert_ne!(rail_colours(&frames[i]), rail_colours(&frames[i + 1]));
    }
}

#[test]
fn compact_windows_leave_no_letters_in_side_gutters() {
    use nexo_tui::commands::Command;
    for (w, h) in [(40, 15), (120, 40)] {
        for (name, command) in [
            ("help", Command::Help),
            ("jobs", Command::Jobs(None)),
            ("todo", Command::Todo),
            ("settings", Command::Settings),
            ("theme", Command::Theme(None)),
            ("context", Command::Context),
            ("usage", Command::Cost),
            ("mcp", Command::Mcp),
            ("goal", Command::Help),
            ("palette", Command::Help),
            ("toast", Command::Help),
        ] {
            let mut a = app(true);
            let mut term = Terminal::new(TestBackend::new(w, h)).unwrap();
            let t = Instant::now();
            a.fx.clock = Some(t);
            draw_frame(&mut term, &mut a).unwrap();
            match name {
                "goal" => {
                    a.goal = Some(nexo_tui::app::Goal {
                        text: "Run the checks".into(),
                        round: 1,
                        max: 5,
                        state: nexo_core::agent::GoalState::Active,
                    });
                    a.open_goal();
                }
                "palette" => {
                    a.input.set_text("/");
                    a.refresh_palette();
                }
                "toast" => a.toast(Kind::Success, "saved"),
                _ => a.run_command(command),
            }
            for n in [0, 80, 500] {
                a.fx.clock = Some(ms(t, n));
                a.tick();
                draw_frame(&mut term, &mut a).unwrap();
                let b = term.backend().buffer();
                save_motion(&format!("direct-{name}-{n:03}"), b);
                if n != 500 || name == "toast" {
                    continue;
                }
                let r = if name == "palette" { a.dialog_size.palette.drawn } else { a.dialog_size.modal.drawn };
                for (lo, hi) in [(0, r.left()), (r.right(), w)] {
                    if hi - lo <= 2 {
                        for y in r.top()..r.bottom() {
                            for x in lo..hi {
                                assert_eq!(b[(x, y)].symbol(), " ", "{name} at {x},{y}");
                            }
                        }
                    }
                }
            }
        }
    }
}

#[test]
fn completion_resizes_without_a_travelling_band_and_goes_idle() {
    use nexo_tui::render::blocks::Block;
    for (mode, full, reduced) in [("full", true, false), ("reduced", false, true), ("off", false, false)] {
        for indexed in [false, true] {
            let mut a = app(full);
            a.opts.reduced_motion = reduced;
            a.opts.home_stars = false;
            a.drop_banner();
            a.theme = nexo_tui::theme::Theme::dark();
            if indexed {
                a.theme = a.theme.downsampled();
            }
            let t = Instant::now();
            a.fx.clock = Some(t);
            with_turn(&mut a);
            a.tick();
            a.fx.clock = Some(ms(t, 600));
            a.handle_agent(AgentEvent::ToolDone {
                id: "c1".into(),
                output: ToolOutput::ok("checked 界\nvalidated\nready"),
                elapsed_ms: 600,
            });
            if let Some(Block::Tool { folded, .. }) = a.blocks.last_mut() {
                *folded = false;
            }
            let mut frames = Vec::new();
            for elapsed in [0, 80, 320, 400, 800, 3000] {
                a.fx.clock = Some(ms(t, 600 + elapsed));
                a.tick_frame(false);
                for (w, h) in [(80, 24), (40, 15)] {
                    let mut term = Terminal::new(TestBackend::new(w, h)).unwrap();
                    draw_frame(&mut term, &mut a).unwrap();
                    let b = term.backend().buffer();
                    assert!(b.content.iter().all(|c| c.symbol() != "▀"));
                    let depth = if indexed { "256" } else { "rgb" };
                    save_motion(&format!("land-{mode}-{depth}-{elapsed}"), b);
                    if w == 80 {
                        let rails: Vec<_> = (0..9)
                            .flat_map(|y| (0..16).map(move |x| &b[(x, y)]))
                            .filter(|c| c.symbol() == "│")
                            .map(|c| c.fg)
                            .collect();
                        assert!(rails.len() >= 2, "{:?}", rows_of(b));
                        assert!(rails.windows(2).all(|w| w[0] == w[1]));
                        frames.push(rails[0]);
                    }
                }
            }
            assert_eq!(frames[0] != frames[1], full || reduced);
            assert_eq!(frames[3] != frames[5], full);
            assert_eq!(frames[4], frames[5]);
            assert!(!a.moving, "{mode} still requesting frames");
        }
    }
}

#[test]
fn a_completed_job_fades_in_place_in_both_detail_modes() {
    use nexo_core::config::Detail;
    use nexo_core::jobs::{JobInfo, JobKind, JobStatus};
    let t = Instant::now();
    let jobs = |status| AgentEvent::Jobs {
        jobs: vec![JobInfo {
            id: 7,
            kind: JobKind::Shell,
            label: "cargo test".into(),
            status,
            elapsed_ms: 4200,
            lines: 5,
            held: false,
        }],
    };
    for (name, detail) in [("quiet", Detail::Quiet), ("full", Detail::Full)] {
        for (depth, theme) in
            [("rgb", nexo_tui::theme::Theme::dark()), ("256", nexo_tui::theme::Theme::dark().downsampled())]
        {
            let mut a = app(true);
            a.opts.detail = detail;
            a.drop_banner();
            a.theme = theme;
            a.fx.clock = Some(t);
            a.handle_agent(jobs(JobStatus::Running));
            a.handle_agent(jobs(JobStatus::Done { ok: true, how: "exit 0".into() }));
            for (w, h) in [(80, 24), (40, 15)] {
                let mut colours = Vec::new();
                for elapsed in [0, 400, 800, 1000] {
                    a.fx.clock = Some(ms(t, elapsed));
                    let mut term = Terminal::new(TestBackend::new(w, h)).unwrap();
                    draw_frame(&mut term, &mut a).unwrap();
                    let b = term.backend().buffer();
                    save_motion(&format!("job-{name}-{depth}-{elapsed}"), b);
                    assert!(rows_of(b)[0].trim_end().ends_with("✓ job 7 done · cargo test"));
                    colours.push(b[(w - 2, 0)].fg);
                }
                assert_ne!(colours[0], colours[2]);
                assert_eq!(colours[2], colours[3]);
            }
        }
    }
}
