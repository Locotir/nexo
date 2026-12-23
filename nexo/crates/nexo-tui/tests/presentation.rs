//! Fast loop: `cargo test -p nexo-tui --test presentation`. Set NEXO_PRESENT_DIR to export
//! every screen as text and ANSI, and add `-- --nocapture` for per-turn rows and timings.
//! NEXO_UPDATE_GOLDEN=1 refreshes the folded transcript captures (review the diff).

use std::path::Path;
use std::time::{Duration, Instant};

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use nexo_core::agent::{AgentEvent as E, CallMark, GoalState, TurnEnd};
use nexo_core::config::VoiceConfig;
use nexo_core::jobs::{ended_note, JobInfo, JobKind, JobStatus};
use nexo_core::message::Message;
use nexo_core::permission::PermissionRequest;
use nexo_core::tool::{TodoItem, TodoStatus, ToolDisplay, ToolKind, ToolOutput};
use nexo_tui::voice::{Setup, Stage, Voice};
use nexo_tui::{draw_frame, event, ui::rows_of, App, TuiOptions};
use ratatui::backend::{Backend, CrosstermBackend, TestBackend};
use ratatui::buffer::Buffer;
use ratatui::Terminal;
use serde_json::json;

const SIZES: [(u16, u16); 5] = [(40, 15), (60, 20), (80, 24), (120, 40), (200, 60)];
const CMD: &str = "python3 /project/tools/quality/checks/validate_catalog.py --all-locales --strict --offline";
const TURNS: [&str; 6] = ["quick", "failure", "report", "batch", "tests", "change"];

fn history(a: &mut App, index: usize, text: &str) {
    a.handle_agent(E::History { index, message: Message::user(text) });
    a.handle_agent(E::TurnStart { turn: 1 });
    a.turn_started = None;
}

fn done(a: &mut App, reply: &str) {
    let call = nexo_core::stream::Usage { input: 500, output: 100, ..Default::default() };
    a.handle_agent(E::Usage { turn: call, call, session: call, cost_usd: 0.001 });
    a.handle_agent(E::AssistantDone { message: Message::assistant(reply) });
    a.handle_agent(E::TurnEnd { reason: TurnEnd::Done });
}

fn call(a: &mut App, name: &str, args: serde_json::Value, summary: &str, out: Option<ToolOutput>) {
    a.handle_agent(E::ToolCall { id: name.into(), name: name.into(), args, summary: summary.into() });
    a.handle_agent(E::ToolStart { id: name.into() });
    if let Some(output) = out {
        a.handle_agent(E::ToolDone { id: name.into(), output, elapsed_ms: 42 });
    }
}

// Return the first block of the turn being measured. The shell launch belongs to the previous one.
fn jobs(a: &mut App, scene: &str) -> usize {
    let mut list = Vec::new();
    let mut report = "";
    if scene != "report" {
        history(a, 0, "Check the translations.");
        let quick = scene == "quick";
        let started = ToolOutput::ok(format!("Started background job 7: `{CMD}`. It runs on while you work."));
        let args = json!({"command": CMD, "description": "Check translations", "background": true});
        call(a, "bash", args, &format!("bash: {CMD}"), Some(started));
        done(a, "Checking the catalog.");
        list.push(JobInfo {
            id: 7,
            kind: JobKind::Shell,
            label: CMD.into(),
            status: JobStatus::Done { ok: quick, how: if quick { "exit 0" } else { "exit 2" }.into() },
            elapsed_ms: if quick { 210 } else { 14_000 },
            lines: if quick { 0 } else { 35 },
            held: false,
        });
    }
    if matches!(scene, "report" | "batch") {
        list.push(JobInfo {
            id: 8,
            kind: JobKind::Agent,
            label: "Review the parser".into(),
            status: JobStatus::Done { ok: true, how: "reported".into() },
            elapsed_ms: 65_000,
            lines: 4,
            held: false,
        });
        report = "\n\n--- report of job 8 ---\n### Parser\n\nTwo missing keys.\n\nSee `labels.json`.";
    }
    let mut running = list.clone();
    for j in &mut running {
        j.status = JobStatus::Running;
    }
    a.handle_agent(E::Jobs { jobs: running });
    let note = ended_note(&list);
    let (body, tail) = note.rsplit_once('\n').unwrap();
    let note = if report.is_empty() {
        note
    } else if list.len() == 1 {
        format!("{body}{report}")
    } else {
        format!("{body}{report}\n{tail}")
    };
    a.handle_agent(E::Jobs { jobs: list });
    let start = a.blocks.len();
    history(a, 3, &note);
    done(a, if scene == "quick" { "All keys present." } else { "Two missing keys." });
    // Measure the settled transcript; toast expiry must not move any history.
    a.fx.clock = Some(a.opened + Duration::from_secs(16));
    start
}

fn scene(name: &str) -> (App, usize) {
    let opts = TuiOptions {
        cwd: "/project".into(),
        provider: "local".into(),
        model: "demo".into(),
        animations: false,
        notify: false,
        hints: false,
        timestamps: false,
        detail: nexo_core::config::Detail::Quiet,
        status_line: nexo_core::config::UiConfig::default().status_line,
        ..TuiOptions::default()
    };
    let mut a = App::new(opts, tokio::sync::mpsc::unbounded_channel().0);
    a.root = false;
    a.fx.wall = Some("12:01".into());
    a.fx.clock = Some(a.opened + Duration::from_secs(10));
    if name == "home" {
        return (a, 0);
    }
    a.drop_banner();
    let start = match name {
        "quick" | "failure" | "report" | "batch" => jobs(&mut a, name),
        "tests" => {
            history(&mut a, 0, "Check the translations.");
            let stdout = format!("{}error: formatter not found\n", "Checking locale\n".repeat(60));
            let out = ToolOutput::error(&stdout).with_display(ToolDisplay::Shell {
                command: CMD.into(),
                stdout,
                stderr: String::new(),
                exit_code: Some(127),
            });
            let args = json!({"command": CMD, "description": "Check translations"});
            call(&mut a, "bash", args, &format!("bash: {CMD}"), Some(out));
            done(&mut a, "Install the formatter.");
            0
        }
        "change" => {
            history(&mut a, 0, "Fix the count.");
            let out = ToolOutput::ok("edited").with_display(ToolDisplay::Diff {
                path: "count.txt".into(),
                old: "one\n".into(),
                new: "two\n".into(),
                start_line: 1,
            });
            call(&mut a, "edit", json!({"path":"count.txt"}), "edit count.txt", Some(out));
            done(&mut a, "Updated the count.");
            a.marks.insert("edit".into(), CallMark::Back);
            0
        }
        "work" => {
            history(&mut a, 0, "Prepare a release.");
            a.handle_agent(E::Goal { text: Some("Publish".into()), round: 1, max: 3, state: GoalState::Active });
            let items = vec![TodoItem { text: "Run tests".into(), status: TodoStatus::InProgress }];
            let out = ToolOutput::ok("ok").with_display(ToolDisplay::Todo { items });
            call(&mut a, "todo", json!({}), "todo", Some(out));
            call(&mut a, "bash", json!({"command":"make test","description":"Run tests"}), "bash: make test", None);
            0
        }
        "permission" => {
            a.handle_agent(E::PermissionAsk {
                request: PermissionRequest {
                    agent: None,
                    id: "p1".into(),
                    tool: "bash".into(),
                    kind: ToolKind::Exec,
                    summary: "make test".into(),
                    suggested_rules: vec!["bash(make *)".into()],
                    detail: ToolDisplay::Shell {
                        command: "make test".into(),
                        stdout: String::new(),
                        stderr: String::new(),
                        exit_code: None,
                    },
                },
            });
            0
        }
        _ => unreachable!(),
    };
    (a, start)
}

fn export(dir: &Path, name: &str, buf: &Buffer, text: &str) {
    std::fs::create_dir_all(dir).unwrap();
    let file = dir.join(format!("{name}_{}x{}", buf.area.width, buf.area.height));
    std::fs::write(file.with_extension("txt"), text).unwrap();
    let mut bytes = b"\x1b[2J".to_vec();
    CrosstermBackend::new(&mut bytes).draw(Buffer::empty(buf.area).diff(buf).into_iter()).unwrap();
    std::fs::write(file.with_extension("ansi"), bytes).unwrap();
}

#[test]
fn presentation() {
    let dir = std::env::var_os("NEXO_PRESENT_DIR");
    nexo_core::version::set("demo");
    for (w, h) in SIZES {
        let mut golden = String::new();
        for name in TURNS.into_iter().chain(["work", "permission", "home"]) {
            let (mut a, start) = scene(name);
            let mut t = Terminal::new(TestBackend::new(w, h)).unwrap();
            // Capture the alert first: drawing the settled receipt can retire its toast.
            if matches!(name, "quick" | "failure" | "report" | "batch") {
                if let Some(dir) = &dir {
                    a.fx.clock = Some(a.opened + Duration::from_secs(11));
                    draw_frame(&mut t, &mut a).unwrap();
                    let buf = t.backend().buffer();
                    let toast = rows_of(buf).join("\n") + "\n";
                    export(Path::new(dir), &format!("{name}_notice"), buf, &toast);
                    a.fx.clock = Some(a.opened + Duration::from_secs(16));
                }
            }
            draw_frame(&mut t, &mut a).unwrap();
            let buf = t.backend().buffer();
            let rows = rows_of(buf);
            let text = rows.join("\n") + "\n";
            assert!(rows.last().unwrap().contains("nexo") && text.contains('›'), "{name} {w}x{h}\n{text}");
            if let Some(dir) = &dir {
                export(Path::new(dir), name, buf, &text);
            }
            // Store nonempty rows with positions. The foreground shell label varies by OS.
            if matches!(name, "batch" | "quick" | "report") {
                golden.push_str(&format!("[{name}]\n"));
                for (y, line) in rows.iter().enumerate().filter(|(_, l)| !l.is_empty()) {
                    golden.push_str(&format!("{y}: {line}\n"));
                }
            }
            if TURNS.contains(&name) {
                let width = a.last_width;
                let lines: usize = (start..a.blocks.len()).map(|i| a.shown(i, width)).sum();
                eprintln!("rows {w}x{h} {name} {lines} spaced={}", a.total_lines - a.offsets[start]);
            }
            if name == "batch" {
                a.toggle_block(start);
                draw_frame(&mut t, &mut a).unwrap();
                let buf = t.backend().buffer();
                let text = rows_of(buf).join("\n") + "\n";
                if let Some(dir) = &dir {
                    export(Path::new(dir), "opened", buf, &text);
                }
                let doc =
                    a.lines(start, a.last_width).iter().map(nexo_tui::render::markdown::text_of).collect::<String>();
                assert!(doc.contains("labels.json"), "{w}x{h}\n{doc}");
            }
        }
        let path = Path::new(env!("CARGO_MANIFEST_DIR")).join(format!("tests/captures/presentation_{w}x{h}.txt"));
        if std::env::var("NEXO_UPDATE_GOLDEN").as_deref() == Ok("1") {
            std::fs::write(path, golden).unwrap();
        } else {
            assert_eq!(std::fs::read_to_string(path).unwrap(), golden, "{w}x{h}");
        }
    }
}

/// A microphone that gives sound without end, and a dictation that uses it.
fn recorder() -> (tempfile::TempDir, Setup) {
    let d = tempfile::tempdir().unwrap();
    let program = d.path().join(if cfg!(target_os = "macos") { "sox" } else { "pw-record" });
    let script = "#!/bin/sh\nPATH=/usr/bin:/bin\nwhile printf 0123456789abcdef0123456789abcdef; do sleep 0.001; done\n";
    std::fs::write(&program, script).unwrap();
    #[cfg(unix)]
    std::fs::set_permissions(&program, std::os::unix::fs::PermissionsExt::from_mode(0o755)).unwrap();
    let mut setup = Setup::new(VoiceConfig { model: None, command: Some("true".into()) });
    (setup.path, setup.dir) = (d.path().into(), d.path().into());
    (d, setup)
}

/// Opt-in to keep the edit loop short. Timers exclude setup, export and assertions.
#[test]
fn latency() {
    if std::env::var_os("NEXO_PRESENT_DIR").is_none() {
        return;
    }
    let runs = SIZES.into_iter().flat_map(|s| [(s, false), (s, true)]);
    for ((w, h), recording) in runs.filter(|(_, r)| !r || cfg!(unix)) {
        let tools = recorder();
        let mut draw = Vec::new();
        let mut key = Vec::new();
        for name in TURNS {
            let (mut a, _) = scene(name);
            let mut t = Terminal::new(TestBackend::new(w, h)).unwrap();
            if recording {
                a.voice_setup = tools.1.clone();
                a.toggle_voice();
                while a.voice.as_ref().is_some_and(|v| v.stage != Stage::Recording) {
                    if let Some(said) = a.voice.as_mut().and_then(Voice::try_next) {
                        a.voice_said(said);
                    }
                }
                assert!(a.voice_records());
            }
            draw_frame(&mut t, &mut a).unwrap();
            for i in 0..40 {
                a.invalidate_all();
                let begin = Instant::now();
                draw_frame(&mut t, &mut a).unwrap();
                draw.push(begin.elapsed());
                let code = if i % 2 == 0 { KeyCode::Char('z') } else { KeyCode::Backspace };
                let begin = Instant::now();
                event::key(&mut a, KeyEvent::new(code, KeyModifiers::NONE));
                draw_frame(&mut t, &mut a).unwrap();
                key.push(begin.elapsed());
                assert_eq!(a.input.is_empty(), i % 2 == 1);
            }
        }
        let names = if recording { ["draw recording", "key recording"] } else { ["draw", "key"] };
        for (label, mut samples) in names.into_iter().zip([draw, key]) {
            samples.sort_unstable();
            let n = samples.len();
            let us = |pct: usize| samples[(n * pct / 100) - 1].as_micros();
            assert_eq!(n, TURNS.len() * 40);
            assert!(us(95) < 33_000, "{w}x{h} {label}: {} us exceeds frame budget", us(95));
            eprintln!("latency {w}x{h} {label} n={n} p50={} p95={} us", us(50), us(95));
        }
    }
}
