//! Text captures of how ended and running background jobs look: the line nexo starts a request with when jobs
//! end (folded, then opened) and the `/jobs` window. Written only when `NEXO_JOBS_SHOTS` names a file (the long
//! session in colour, as terminal bytes, beside it); the tests check that nothing is drawn past the screen's edge.

use std::path::PathBuf;

use nexo_core::agent::AgentEvent;
use nexo_core::jobs::{JobInfo, JobKind, JobStatus, JobTail};
use nexo_core::message::Message;
use nexo_tui::render::blocks::Block;
use nexo_tui::ui::rows_of;
use nexo_tui::{draw_frame, App, TuiOptions};
use ratatui::backend::{Backend, CrosstermBackend, TestBackend};
use ratatui::buffer::Buffer;
use ratatui::Terminal;
use tokio::sync::mpsc;

const NOTE: &str = "[background jobs ended]\n- job 7 sub-agent \"Revisar la vista de trabajos en segundo plano\" done (reported) after 4 min 12 s, 86 lines of output\n- job 8 `cargo test -p nexo-tui --locked -j 2` done (exit 0) after 3 min 5 s, 412 lines of output\n- job 9 `npm run build -- --mode production` done (exit 1) after 41 s, 37 lines of output\n\n--- report of job 7 ---\n### Resumen\n\nLa vista de trabajos mezcla la lista y la salida: cada trabajo ocupa varias filas y el informe completo de un sub-agente llena la pantalla antes de que se vea el siguiente.\n\n**Propuesta**: una fila por trabajo con su estado en columnas, y la salida del trabajo elegido debajo.\n\n- primer hallazgo: la duración y el número de líneas no se alinean\n- segundo hallazgo: el informe no se puede plegar\n- tercer hallazgo: en modo ASCII los glifos se ven bien\nRead the output with the `jobs` tool (action \"output\", the job's id).";

fn app() -> App {
    let (tx, _rx) = mpsc::unbounded_channel();
    let opts = TuiOptions {
        reduced_motion: false,
        cwd: PathBuf::from("/tmp/project"),
        provider: "deepseek".into(),
        model: "deepseek-chat".into(),
        models: vec![("deepseek".into(), "deepseek-chat".into())],
        providers: vec![],
        theme: "dark".into(),
        mouse: true,
        show_reasoning: true,
        timestamps: false,
        fold_after: 4,
        group_tools: false,
        complete_words: true,
        suggest: false,
        hints: true,
        keys: Default::default(),
        notify_after: 15,
        notify: true,
        away_summary: true,
        tab_progress: nexo_core::config::TabProgress::Auto,
        animations: false,
        detail: nexo_core::config::Detail::Full,
        figure: nexo_core::config::Figure::Galaxy,
        home_stars: true,
        bursts: true,
        todo_strip: false,
        status_line: vec![],
        status_command: String::new(),
        vim: false,
        prompt: None,
        session_id: Some("20261027-120000-ab12".into()),
        sessions: vec![],
        skills: vec![],
    };
    let mut a = App::new(opts, tx);
    a.root = false;
    a.handle_agent(AgentEvent::Ready {
        session_id: "20261027-120000-ab12".into(),
        provider: "deepseek".into(),
        model: "deepseek-chat".into(),
        cwd: PathBuf::from("/tmp/project"),
        permission_mode: nexo_core::permission::PermissionMode::Ask,
    });
    a.drop_banner();
    a
}

fn draw(a: &mut App, w: u16, h: u16) -> Vec<String> {
    let mut t = Terminal::new(TestBackend::new(w, h)).unwrap();
    draw_frame(&mut t, a).unwrap();
    rows_of(t.backend().buffer())
}

/// The frame as a terminal without UTF-8 shows it.
fn draw_ascii(a: &mut App, w: u16, h: u16) -> Vec<String> {
    let mut t = Terminal::new(TestBackend::new(w, h)).unwrap();
    t.draw(|f| {
        nexo_tui::ui::draw(f, a);
        nexo_tui::ascii::fold(f.buffer_mut());
    })
    .unwrap();
    rows_of(t.backend().buffer())
}

fn jobs() -> (Vec<JobInfo>, Vec<JobTail>) {
    let job = |id, kind, label: &str, status, elapsed_ms, lines| JobInfo {
        id,
        kind,
        label: label.into(),
        status,
        elapsed_ms,
        lines,
        held: false,
    };
    let report = "### Resumen\n\nLa vista de trabajos mezcla la lista y la salida.\n\n**Propuesta**: una fila por trabajo.\n- primer hallazgo\n- segundo hallazgo";
    let tests = (1..=30).map(|k| format!("test render::case_{k} ... ok")).collect::<Vec<_>>().join("\n");
    (
        vec![
            job(
                7,
                JobKind::Agent,
                "Revisar la vista de trabajos en segundo plano",
                JobStatus::Done { ok: true, how: "reported".into() },
                252_000,
                86,
            ),
            job(8, JobKind::Shell, "cargo test -p nexo-tui --locked -j 2", JobStatus::Running, 185_000, 412),
            job(
                9,
                JobKind::Shell,
                "npm run build -- --mode production",
                JobStatus::Done { ok: false, how: "exit 1".into() },
                41_000,
                37,
            ),
        ],
        vec![
            JobTail { id: 7, ended_ago_ms: Some(65_000), text: report.into() },
            JobTail { id: 8, ended_ago_ms: None, text: format!("running 412 tests\n{tests}") },
            JobTail {
                id: 9,
                ended_ago_ms: Some(12_000),
                text: "> vite build\nerror TS2322: Type 'string' is not assignable to type 'number'.\nBuild failed with 1 error".into(),
            },
        ],
    )
}

#[test]
fn a_long_stop_reason_does_not_squeeze_other_titles() {
    let (mut list, tails) = jobs();
    let title = "cargo test --workspace --locked --all-targets";
    list[1].label = title.into();
    let mut a = app();
    a.fx.clock = Some(std::time::Instant::now());
    a.handle_agent(AgentEvent::Jobs { jobs: list.clone() });
    a.open_jobs();
    a.handle_agent(AgentEvent::JobTails { tails });
    let running = |a: &mut App| draw(a, 120, 30).into_iter().find(|r| r.contains('◐')).unwrap();
    let before = running(&mut a);
    list[2].status =
        JobStatus::Done { ok: false, how: "stopped: a review judged it no longer worth waiting for".into() };
    a.handle_agent(AgentEvent::Jobs { jobs: list });
    let after = running(&mut a);
    assert!(after.contains(title), "{after}");
    assert_eq!(before, after);
}

#[test]
fn identical_commands_show_their_own_descriptions_even_when_the_receipt_arrives_late() {
    let (mut list, _) = jobs();
    list.remove(0);
    let command = "cd /project && ./tools/watch.sh";
    for j in &mut list {
        j.status = JobStatus::Running;
        j.label = command.into();
    }
    let mut a = app();
    launch(&mut a, 8, command, "Watch the release build");
    a.handle_agent(AgentEvent::Jobs { jobs: list.clone() });
    a.open_jobs();
    draw(&mut a, 80, 24);
    launch(&mut a, 9, command, "Watch the test run");
    for w in [80, 120, 200] {
        let rows = draw(&mut a, w, 24);
        let row = |id| rows.iter().find(|r| r.contains(&format!("◐ {id} "))).unwrap();
        assert!(row(8).contains("Watch the release build"), "{}", row(8));
        assert!(row(9).contains("Watch the test run"), "{}", row(9));
        assert!(rows.iter().any(|r| r.contains(command)), "{}", rows.join("\n"));
        a.handle_agent(AgentEvent::Jobs { jobs: list.clone() });
    }
}

#[test]
fn ended_and_running_jobs_captured_at_80_120_and_200_columns() {
    let mut out = String::new();
    for (w, ascii) in [(40u16, true), (60, false), (80, false), (120, false), (200, false)] {
        let draw = |a: &mut App, w, h| if ascii { draw_ascii(a, w, h) } else { draw(a, w, h) };
        let mode = if ascii { " ascii" } else { "" };
        // the line a request nexo started when jobs ended: folded, then opened
        let mut a = app();
        a.handle_agent(AgentEvent::History { index: 0, message: Message::user(NOTE) });
        let i = a.blocks.iter().position(|b| matches!(b, Block::Started { .. })).expect("a started line");
        for (name, open) in [("folded", false), ("opened", true)] {
            if open {
                a.toggle_block(i);
            }
            let rows = draw(&mut a, w, 50);
            assert!(rows.iter().all(|r| nexo_tui::render::wrap::width(r) <= usize::from(w)));
            assert!(ascii || rows.iter().any(|r| r.contains("Revisar la vista")), "{}", rows.join("\n"));
            out.push_str(&format!("===== transcript {name} at {w} cols{mode} =====\n"));
            for r in &rows {
                out.push_str(r.trim_end());
                out.push('\n');
            }
        }
        // the jobs window
        let mut a = app();
        let (list, tails) = jobs();
        a.handle_agent(AgentEvent::Jobs { jobs: list });
        a.run_command(nexo_tui::commands::Command::Jobs(None));
        draw(&mut a, w, 30);
        a.handle_agent(AgentEvent::JobTails { tails });
        let rows = draw(&mut a, w, 30);
        assert!(rows.iter().all(|r| nexo_tui::render::wrap::width(r) <= usize::from(w)));
        assert!(ascii || rows.iter().any(|r| r.contains("cargo test")), "{}", rows.join("\n"));
        if ascii {
            assert!(!rows.iter().any(|r| r.contains(['◐', '✓', '✗', '─', '▸'])), "{}", rows.join("\n"));
        }
        out.push_str(&format!("===== /jobs at {w} cols{mode} =====\n"));
        for r in &rows {
            out.push_str(r.trim_end());
            out.push('\n');
        }
    }
    if let Ok(path) = std::env::var("NEXO_JOBS_SHOTS") {
        std::fs::write(path, out).unwrap();
    }
}

/// Starts a shell job the way the agent does.
fn launch(a: &mut App, id: u32, command: &str, description: &str) {
    let call = format!("launch-{id}");
    a.handle_agent(AgentEvent::ToolCall {
        name: "bash".into(),
        id: call.clone(),
        summary: command.into(),
        args: serde_json::json!({"command": command, "description": description, "background": true}),
    });
    let output = nexo_core::tool::ToolOutput::ok(format!("Started background job {id}: `{command}`."));
    a.handle_agent(AgentEvent::ToolDone { id: call, output, elapsed_ms: 2 });
}

/// A long session: 25 jobs, most of them a script in one folder, some with a description.
fn busy() -> App {
    const S: u64 = 1000;
    const M: u64 = 60 * S;
    let ok = || JobStatus::Done { ok: true, how: "exit 0".into() };
    let judged = "stopped: a review judged it no longer worth waiting for";
    let rows: [(u32, &str, &str, JobStatus, u64, u64); 25] = [
        (
            45,
            "~/project/tools/night/wait-ci-and-start.sh",
            "Tell me when CI ends and start macOS",
            JobStatus::Running,
            9 * S,
            0,
        ),
        (
            44,
            "~/project/tools/night/wait-delivery.sh",
            "Tell me when a new delivery is ready",
            JobStatus::Running,
            2 * M + S,
            0,
        ),
        (
            43,
            "~/project/tools/night/wait-delivery.sh",
            "Tell me when the review of the parser is ready",
            JobStatus::Running,
            154 * S,
            0,
        ),
        (40, "~/project/tools/night/watch-board.sh --every 60", "", JobStatus::Running, 513 * S, 0),
        (
            39,
            "~/project/tools/night/wait-agent.sh docs",
            "Tell me when the docs agent ends",
            JobStatus::Running,
            722 * S,
            0,
        ),
        (42, "~/project/tools/night/wait-delivery.sh", "Tell me when a new delivery is ready", ok(), 20 * S, 5 * M),
        (41, "~/project/tools/night/wait-delivery.sh", "Tell me when a new delivery is ready", ok(), 3 * M, 7 * M),
        (38, "~/project/tools/night/wait-delivery.sh", "Tell me when a new delivery is ready", ok(), 25 * S, 12 * M),
        (37, "~/project/tools/night/wait-delivery.sh", "", ok(), 45 * S, 14 * M),
        (36, "exec /tmp/watch-ci.sh main", "Tell me when the checks of main are green", ok(), 603 * S, 15 * M),
        (35, "~/project/tools/night/wait-delivery.sh", "Tell me when a new delivery is ready", ok(), 20 * S, 16 * M),
        (34, "~/project/tools/night/wait-delivery.sh", "Tell me when a new delivery is ready", ok(), 803 * S, 17 * M),
        (33, "~/project/tools/night/wait-delivery.sh", "构建完成后通知我，并把结果写进报告里", ok(), 170 * S, 18 * M),
        (32, "cd ~/project/night && ./tools/merge.sh a b", "", ok(), 40 * S, 19 * M),
        (31, "~/project/tools/night/wait-delivery.sh", "Tell me when a new delivery is ready", ok(), 186 * S, 20 * M),
        (
            30,
            "for i in $(seq 1 200); do test -f done && break; sleep 20; done",
            "",
            JobStatus::Killed,
            1327 * S,
            21 * M,
        ),
        (
            29,
            "cd ~/project/night && ./tools/wait-agent.sh ui",
            "Tell me when the interface agent ends",
            JobStatus::Done { ok: false, how: judged.into() },
            892 * S,
            22 * M,
        ),
        (28, "cd ~/project/night && ./tools/bundle.sh", "Save a bundle of every branch", ok(), 150 * S, 23 * M),
        (27, "cd ~/project/night && ./tools/check.sh", "Check the texts of the release", ok(), 70 * S, 24 * M),
        (
            26,
            "cd ~/project/night && ./tools/push.sh group-a",
            "Push group A when CI is green",
            JobStatus::Done { ok: false, how: "exit 1".into() },
            251 * S,
            25 * M,
        ),
        (25, "cd ~/project/night && python3 tools/report.py --all", "", ok(), 100 * S, 28 * M),
        (24, "cd ~/project/night && ./tools/check.sh", "Check the notes of the release", ok(), 115 * S, 31 * M),
        (
            23,
            "Map the parser and list what its tests leave out",
            "",
            JobStatus::Done { ok: true, how: "reported".into() },
            408 * S,
            35 * M,
        ),
        (
            22,
            "for id in 101 102 103; do ./tools/wait-run.sh $id; done",
            "Wait for the three runs",
            ok(),
            691 * S,
            38 * M,
        ),
        (21, "cd ~/project/night && ./tools/sync.sh", "Copy the results to the server", ok(), 330 * S, 125 * M),
    ];
    let mut a = app();
    let (mut list, mut tails) = (Vec::new(), Vec::new());
    for (id, command, description, status, elapsed_ms, ago) in rows {
        let kind = if id == 23 { JobKind::Agent } else { JobKind::Shell };
        if !description.is_empty() {
            launch(&mut a, id, command, description);
        }
        let text = match id {
            45 => String::new(),
            26 => "waiting for the checks of group-a\ncheck windows-1: failed\nnot pushed: 1 of 6 checks failed".into(),
            _ => format!("started\nround 1 of job {id}\nround 2 of job {id}"),
        };
        let lines = text.lines().count();
        tails.push(JobTail { id, ended_ago_ms: (!status.running()).then_some(ago), text });
        list.push(JobInfo { id, kind, label: command.into(), status, elapsed_ms, lines, held: false });
    }
    a.handle_agent(AgentEvent::Jobs { jobs: list });
    a.open_jobs();
    a.handle_agent(AgentEvent::JobTails { tails });
    a
}

#[test]
fn a_long_session_reads_at_every_width() {
    use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
    let press = |a: &mut App, code| nexo_tui::event::key(a, KeyEvent::new(code, KeyModifiers::NONE));
    let mut a = busy();
    for (w, h) in [(80, 40), (120, 45), (200, 60)] {
        let mut t = Terminal::new(TestBackend::new(w, h)).unwrap();
        let start = std::time::Instant::now();
        for _ in 0..200 {
            draw_frame(&mut t, &mut a).unwrap();
        }
        eprintln!("jobs window with 25 jobs at {w}x{h}: {} us a frame", start.elapsed().as_micros() / 200);
    }
    for (w, h) in [(40u16, 30u16), (60, 40), (80, 40), (120, 45), (200, 60)] {
        let mut t = Terminal::new(TestBackend::new(w, h)).unwrap();
        press(&mut a, KeyCode::Home);
        for (shot, code) in [("running", KeyCode::Home), ("failed", KeyCode::Down), ("last", KeyCode::End)] {
            // the failed job is the twentieth row
            for _ in 0..if shot == "failed" { 19 } else { 1 } {
                press(&mut a, code);
            }
            draw_frame(&mut t, &mut a).unwrap();
            let buf = t.backend().buffer();
            let rows = rows_of(buf);
            let text = rows.join("\n");
            // both edges of the window are whole: no row, with wide characters or not, is pushed past them
            let edge = |x: u16| (0..h).filter(|&y| buf[(x, y)].symbol() == "│").count();
            let corner = |c: &str| (0..w).find(|&x| (0..h).any(|y| buf[(x, y)].symbol() == c)).expect(c);
            let (left, right) = (edge(corner("╭")), edge(corner("╮")));
            assert!(left > 10 && left == right, "{left} {right} at {w}:\n{text}");
            // every job is on screen, or the rule says how many are not
            let marks = ["◐ ", "✓ ", "■ ", "✗ "];
            let listed = rows.iter().filter(|r| r.contains('│') && marks.iter().any(|m| r.contains(m))).count();
            let rule = rows.iter().find(|r| r.contains("── ") && r.contains(" · shell · ")).expect("the rule");
            let whole = !rule.contains(['↑', '↓']);
            assert_eq!(whole, listed == 25, "{listed} listed at {w}:\n{text}");
            assert!(w < 120 || whole, "{listed} listed at {w}:\n{text}");
            let said = match shot {
                "running" => ["◐ 45  Tell me when CI", "── 45 · shell · running", "-start.sh", "no output yet"],
                "failed" => ["✗ 26  Push group A", "── 26 · shell · exit 1", "$ cd ~/project", "not pushed: 1 of 6"],
                _ => ["✓ 21  Copy the results", "── 21 · shell · exit 0", "sync.sh", "round 2 of job 21"],
            };
            assert!(said.iter().all(|s| text.contains(s)), "{said:?} at {w}:\n{text}");
            if let Some(path) = std::env::var_os("NEXO_JOBS_SHOTS") {
                let mut bytes = b"\x1b[2J".to_vec();
                CrosstermBackend::new(&mut bytes).draw(Buffer::empty(buf.area).diff(buf).into_iter()).unwrap();
                std::fs::write(PathBuf::from(path).with_extension(format!("{shot}_{w}x{h}.ansi")), bytes).unwrap();
            }
        }
    }
}
