//! A long turn as the person follows it: the agent's sentences between runs of tool calls (reads, edits,
//! a command with a long output, a sub-agent's report, a plan update). The reader must keep the thread: the
//! agent's words stay on screen, each step says what it touched, and long outputs wait behind their card.

use std::path::PathBuf;
use std::time::Instant;

use nexo_core::agent::{AgentEvent, TurnEnd};
use nexo_core::message::Message;
use nexo_core::tool::{TodoItem, TodoStatus, ToolDisplay, ToolOutput};
use nexo_tui::render::blocks::Block;
use nexo_tui::ui::rows_of;
use nexo_tui::{draw_frame, App, TuiOptions};
use ratatui::backend::TestBackend;
use ratatui::Terminal;
use serde_json::json;
use tokio::sync::mpsc;

fn app() -> App {
    std::env::set_var("NEXO_COMPAT_HOME", "");
    let (tx, _rx) = mpsc::unbounded_channel();
    // the defaults a person has: grouped calls, quiet detail, twelve lines before a fold
    let opts = TuiOptions {
        cwd: PathBuf::from("/tmp/project"),
        provider: "deepseek".into(),
        model: "deepseek-chat".into(),
        models: vec![("deepseek".into(), "deepseek-chat".into())],
        theme: "dark".into(),
        timestamps: false,
        animations: false,
        suggest: false,
        session_id: Some("20261102-100000-ef56".into()),
        ..TuiOptions::default()
    };
    let mut a = App::new(opts, tx);
    a.root = false;
    a.handle_agent(AgentEvent::Ready {
        session_id: "20261102-100000-ef56".into(),
        provider: "deepseek".into(),
        model: "deepseek-chat".into(),
        cwd: PathBuf::from("/tmp/project"),
        permission_mode: nexo_core::permission::PermissionMode::Ask,
    });
    a
}

fn call(a: &mut App, id: &str, name: &str, args: serde_json::Value, summary: &str, out: ToolOutput) {
    a.handle_agent(AgentEvent::ToolCall { id: id.into(), name: name.into(), args, summary: summary.into() });
    a.handle_agent(AgentEvent::ToolStart { id: id.into() });
    a.handle_agent(AgentEvent::ToolDone { id: id.into(), output: out, elapsed_ms: 40 });
}

fn say(a: &mut App, text: &str) {
    a.handle_agent(AgentEvent::AssistantStart);
    a.handle_agent(AgentEvent::TextDelta { text: text.into() });
}

fn read(a: &mut App, id: &str, path: &str, n: usize) {
    let text: String = (1..=n).map(|i| format!("fn f{i}() {{}}\n")).collect();
    let out = ToolOutput::ok(text.clone()).with_display(ToolDisplay::File { path: path.into(), text, start_line: 1 });
    call(a, id, "read", json!({ "path": path }), path, out);
}

fn edit(a: &mut App, id: &str, path: &str, old: &str, new: &str) {
    let out = ToolOutput::ok("edited").with_display(ToolDisplay::Diff {
        path: path.into(),
        old: old.into(),
        new: new.into(),
        start_line: 10,
    });
    call(a, id, "edit", json!({ "path": path, "old_string": old, "new_string": new }), path, out);
}

fn bash(a: &mut App, id: &str, cmd: &str, lines: usize) {
    let stdout: String = (1..=lines).map(|i| format!("test parser::case_{i} ... ok\n")).collect();
    let out = ToolOutput::ok(stdout.clone()).with_display(ToolDisplay::Shell {
        command: cmd.into(),
        stdout,
        stderr: String::new(),
        exit_code: Some(0),
    });
    call(a, id, "bash", json!({ "command": cmd }), &format!("bash: {cmd}"), out);
}

fn todo(a: &mut App, id: &str, done: usize) {
    let items: Vec<TodoItem> = ["read the parser", "fix the sort", "run the tests", "update the docs"]
        .iter()
        .enumerate()
        .map(|(i, t)| TodoItem {
            text: (*t).into(),
            status: if i < done {
                TodoStatus::Done
            } else if i == done {
                TodoStatus::InProgress
            } else {
                TodoStatus::Pending
            },
        })
        .collect();
    let out = ToolOutput::ok("ok").with_display(ToolDisplay::Todo { items: items.clone() });
    call(a, id, "todo", json!({ "items": items.iter().map(|i| &i.text).collect::<Vec<_>>() }), "todo", out);
}

/// One long turn: four steps of sentences and calls, then the closing reply.
pub fn long_turn(a: &mut App) {
    a.handle_agent(AgentEvent::History { index: 0, message: Message::user("fix the failing parser test and tidy up") });
    a.handle_agent(AgentEvent::TurnStart { turn: 1 });
    say(a, "I will read the parser and its test first.");
    todo(a, "t1", 0);
    read(a, "r1", "src/parser.rs", 240);
    read(a, "r2", "tests/parser.rs", 80);
    read(a, "r3", "src/lexer.rs", 120);
    say(a, "The sort compares bytes, not numbers. I will fix the comparison in two places.");
    todo(a, "t2", 1);
    edit(a, "e1", "src/parser.rs", "a.cmp(b)\nlet x = 1;\n", "a.parse::<i64>().cmp(&b.parse())\nlet x = 1;\n");
    edit(a, "e2", "src/lexer.rs", "Token::Num(s)\n", "Token::Num(s.trim())\n");
    say(a, "Now the tests.");
    bash(a, "b1", "cargo test -p parser", 60);
    let report = "## Findings\n\nThe docs name the old comparison in three places:\n\n- docs/parser.md line 12\n- docs/parser.md line 40\n- README.md line 88\n\nNothing else refers to it. I changed no files.\n\nDetails: the section on numbers says bytes sort first, which is now wrong; the example output lists `10 2 3`.";
    call(
        a,
        "s1",
        "task",
        json!({ "description": "find stale docs", "prompt": "find docs that mention the byte sort" }),
        "task: find stale docs",
        ToolOutput::ok(report),
    );
    todo(a, "t3", 3);
    edit(a, "e3", "docs/parser.md", "bytes sort first\n", "numbers sort by value\n");
    say(a, "Fixed: numbers sort by value now, the 60 parser tests pass and the docs say so.");
    a.handle_agent(AgentEvent::AssistantDone { message: Message::assistant("done") });
    a.turn_started = None;
    a.handle_agent(AgentEvent::TurnEnd { reason: TurnEnd::Done });
    for b in a.blocks.iter_mut() {
        match b {
            Block::Usage { elapsed_ms, .. } => *elapsed_ms = 0,
            Block::Reasoning { elapsed_ms, .. } => *elapsed_ms = Some(0),
            Block::Assistant { took_ms, .. } => *took_ms = None,
            _ => {}
        }
    }
}

fn capture(a: &mut App, w: u16, h: u16) -> Vec<String> {
    let mut t = Terminal::new(TestBackend::new(w, h)).unwrap();
    draw_frame(&mut t, a).unwrap();
    rows_of(t.backend().buffer())
}

/// The whole transcript, drawn on a screen tall enough to hold it.
fn whole(a: &mut App, w: u16) -> Vec<String> {
    capture(a, w, 200)
}

fn dump(name: &str, rows: &[String]) {
    if let Ok(dir) = std::env::var("NEXO_SCREENS") {
        std::fs::write(PathBuf::from(dir).join(name), rows.join("\n")).unwrap();
    }
}

#[test]
fn a_long_turn_drawn_at_two_sizes() {
    for (w, h) in [(80u16, 24u16), (120, 40)] {
        let mut a = app();
        long_turn(&mut a);
        dump(&format!("long_{w}x{h}.txt"), &capture(&mut a, w, h));
        dump(&format!("long_{w}_whole.txt"), &whole(&mut a, w));
        a.fold_all();
        dump(&format!("long_{w}_open.txt"), &whole(&mut a, w));
    }
}

#[test]
fn a_folded_group_names_the_files_it_edited() {
    for w in [80u16, 120] {
        let mut a = app();
        long_turn(&mut a);
        let s = whole(&mut a, w).join("\n");
        assert!(s.contains("✓ todo, 2 edit · +2 −2 parser.rs, lexer.rs"), "{w}:\n{s}");
        assert!(s.contains("1 edit · +1 −1 parser.md"), "{w}:\n{s}");
        assert!(!s.contains(" in 2 files") && !s.contains(" in 1 file"), "{w}:\n{s}");
    }
}

#[test]
fn drawing_the_long_turn_stays_fast() {
    let mut a = app();
    long_turn(&mut a);
    let mut t = Terminal::new(TestBackend::new(120, 40)).unwrap();
    draw_frame(&mut t, &mut a).unwrap();
    let n = 400;
    let t0 = Instant::now();
    for i in 0..n {
        a.scroll = i % 40;
        a.dirty = true;
        draw_frame(&mut t, &mut a).unwrap();
    }
    let per = t0.elapsed().as_micros() as f64 / n as f64;
    if let Ok(dir) = std::env::var("NEXO_SCREENS") {
        std::fs::write(PathBuf::from(dir).join("draw_us.txt"), format!("{per:.1}\n")).unwrap();
    }
}

/// The long turn and a failing run after it: 80 lines with two failures in the middle.
fn with_failures(a: &mut App) -> usize {
    long_turn(a);
    let stdout: String = (1..=80)
        .map(|i| match i {
            30 => "test parser::case_30 ... FAILED\n".to_string(),
            50 => "thread 'case_50' panicked at src/parser.rs:9:5\n".to_string(),
            _ => format!("test parser::case_{i} ... ok\n"),
        })
        .collect();
    let out = ToolOutput::ok(stdout.clone()).with_display(ToolDisplay::Shell {
        command: "cargo test".into(),
        stdout,
        stderr: String::new(),
        exit_code: Some(0),
    });
    call(a, "b2", "bash", json!({ "command": "cargo test" }), "bash: cargo test", out);
    a.blocks.iter().rposition(|b| matches!(b, Block::Tool { id, .. } if id == "b2")).unwrap()
}

/// The rows of block `i` as drawn on a `w`x`h` screen.
fn card(a: &mut App, i: usize, w: u16, h: u16) -> String {
    capture(a, w, h);
    let lw = a.last_width;
    a.lines(i, lw)
        .iter()
        .map(|l| l.spans.iter().map(|s| s.content.as_ref()).collect::<String>())
        .collect::<Vec<_>>()
        .join("\n")
}

#[test]
fn an_opened_output_is_bounded_until_a_second_right() {
    for (w, h) in [(80u16, 24u16), (120, 40)] {
        let mut a = app();
        let i = with_failures(&mut a);
        a.fold_all();
        a.selected = Some(i);
        // opened, the card keeps its ends and its failures and says what it left out
        let s = card(&mut a, i, w, h);
        assert!(s.contains("more lines · → all"), "{w}x{h}:\n{s}");
        assert!(s.contains("case_1 ... ok") && s.contains("case_80 ... ok"), "{w}x{h}:\n{s}");
        assert!(s.contains("case_30 ... FAILED") && s.contains("'case_50' panicked"), "{w}x{h}:\n{s}");
        assert!(!s.contains("case_40 ... ok"), "{w}x{h}:\n{s}");
        assert!(s.lines().count() <= h as usize, "{w}x{h}:\n{s}");
        dump(&format!("bounded_{w}x{h}.txt"), &capture(&mut a, w, h));
        // a second → shows it whole; ← folds it, and the next opening is bounded again
        a.open_selected(true);
        let s = card(&mut a, i, w, h);
        assert!(s.contains("case_40 ... ok") && s.contains("case_65 ... ok"), "{w}x{h}:\n{s}");
        assert!(!s.contains("→ all"), "{w}x{h}:\n{s}");
        a.open_selected(false);
        a.open_selected(true);
        let s = card(&mut a, i, w, h);
        assert!(s.contains("→ all") && !s.contains("case_40 ... ok"), "{w}x{h}:\n{s}");
    }
}
