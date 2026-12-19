//! Text captures of how ended and running background jobs look: the line nexo starts a request with when jobs
//! end (folded, then opened) and the `/jobs` window. Written only when `NEXO_JOBS_SHOTS` names a file; the test
//! itself checks that nothing is drawn past the screen's edge.

use std::path::PathBuf;

use nexo_core::agent::AgentEvent;
use nexo_core::jobs::{JobInfo, JobKind, JobStatus, JobTail};
use nexo_core::message::Message;
use nexo_tui::render::blocks::Block;
use nexo_tui::ui::rows_of;
use nexo_tui::{draw_frame, App, TuiOptions};
use ratatui::backend::TestBackend;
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
fn ended_and_running_jobs_captured_at_80_and_120_columns() {
    let mut out = String::new();
    for (w, ascii) in [(40u16, true), (80, false), (120, false)] {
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
