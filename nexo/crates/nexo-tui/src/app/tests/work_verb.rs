//! The work line names what runs (`Running cargo test`, `Reading 3 files`), and shows the plan's progress.

use super::*;
use crate::render::blocks::{Block, ToolStatus};
use nexo_core::tool::{TodoItem, TodoStatus};
use serde_json::json;

fn tool(a: &mut App, name: &str, args: serde_json::Value) {
    a.push(Block::Tool {
        id: format!("t{}", a.blocks.len() + 1),
        name: name.into(),
        summary: String::new(),
        args,
        status: ToolStatus::Running,
        progress: Vec::new(),
        output: None,
        started: Some(a.now()),
        elapsed_ms: None,
        folded: false,
    });
}

fn busy() -> App {
    let (mut a, _rx) = bare();
    a.busy = true;
    a.turn_started = Some(a.now());
    a
}

fn verb(a: &App) -> String {
    let base = a.activity().unwrap();
    crate::ui::activity_phrase(a, &base)
}

fn screen(a: &mut App, w: u16) -> Vec<String> {
    let mut t = ratatui::Terminal::new(ratatui::backend::TestBackend::new(w, 24)).unwrap();
    crate::draw_frame(&mut t, a).unwrap();
    let b = t.backend().buffer();
    (0..b.area.height)
        .map(|y| (0..b.area.width).map(|x| b[(x, y)].symbol().to_string()).collect::<String>())
        .collect()
}

fn line(rows: &[String]) -> String {
    rows.iter().find(|r| r.contains("Esc interrupt") || r.contains("•")).cloned().unwrap_or_default()
}

#[test]
fn each_kind_of_tool_words_itself() {
    let cases = [
        ("bash", json!({"command": "cd x && cargo test -p y --lib"}), "Running cargo test"),
        ("bash", json!({"command": "ls", "description": "Lists the files"}), "Running Lists the files"),
        ("read", json!({"path": "/a/b/tools.rs"}), "Reading tools.rs"),
        ("edit", json!({"path": "/a/b/tools.rs"}), "Editing tools.rs"),
        ("write", json!({"file_path": "x/new.rs"}), "Editing new.rs"),
        ("grep", json!({"pattern": "x"}), "Searching"),
        ("glob", json!({"pattern": "*.rs"}), "Searching"),
        ("web_fetch", json!({"url": "https://x"}), "Browsing"),
        ("web_search", json!({"query": "x"}), "Browsing"),
        ("task", json!({}), "Waiting"),
        ("mcp__x__y", json!({}), "Running"),
    ];
    for (name, args, want) in cases {
        let mut a = busy();
        tool(&mut a, name, args);
        assert_eq!(verb(&a), want, "{name}");
    }
}

#[test]
fn several_calls_are_counted_and_the_other_phases_stay() {
    let mut a = busy();
    for p in ["a.rs", "b.rs", "c.rs"] {
        tool(&mut a, "read", json!({"path": p}));
    }
    assert_eq!(verb(&a), "Reading 3 files");
    let mut a = busy();
    tool(&mut a, "edit", json!({"path": "a.rs"}));
    tool(&mut a, "edit", json!({"path": "b.rs"}));
    assert_eq!(verb(&a), "Editing 2 files");
    let mut a = busy();
    tool(&mut a, "task", json!({}));
    tool(&mut a, "task", json!({}));
    assert_eq!(verb(&a), "Waiting on 2 sub-agents");
    // no live tool: the model's own phases
    assert_eq!(verb(&busy()), "Thinking");
    let mut a = busy();
    a.push(Block::Assistant { text: "hi".into(), streaming: true, at: None, started: None, took_ms: None });
    assert_eq!(verb(&a), "Writing");
}

#[test]
fn the_phrase_is_capped() {
    let mut a = busy();
    tool(&mut a, "bash", json!({"command": "x", "description": "Builds the whole workspace in release mode now"}));
    let v = verb(&a);
    assert!(v.chars().count() <= crate::ui::ACTIVITY_CAP, "{v}");
    assert!(v.starts_with("Running Builds"), "{v}");
}

#[test]
fn the_plan_shows_after_the_clock_and_goes_first_when_narrow() {
    let item = |s| TodoItem { text: "x".into(), status: s };
    let mut a = busy();
    a.todo = vec![item(TodoStatus::Done), item(TodoStatus::Pending), item(TodoStatus::Pending)];
    tool(&mut a, "bash", json!({"command": "cargo test"}));
    for w in [80u16, 160] {
        let l = line(&screen(&mut a, w));
        assert!(l.contains("todo 1/3") && l.contains("Esc interrupt") && l.contains("Running cargo test"), "w{w}: {l}");
        assert!(l.find("0s").unwrap() < l.find("todo 1/3").unwrap(), "after the clock: {l}");
    }
    let l = line(&screen(&mut a, 40));
    assert!(!l.contains("todo"), "dropped at 40: {l}");
    assert!(l.contains("Esc interrupt") || l.contains("Running"), "{l}");
    // no plan, no piece
    let mut b = busy();
    assert!(!line(&screen(&mut b, 80)).contains("todo"));
}

#[test]
fn chips_and_the_hint_stay_beside_the_verb() {
    use nexo_core::jobs::{JobInfo, JobKind, JobStatus};
    let mut a = busy();
    tool(&mut a, "read", json!({"path": "a.rs"}));
    a.jobs = vec![JobInfo {
        id: 1,
        kind: JobKind::Shell,
        label: "cargo build".into(),
        status: JobStatus::Running,
        elapsed_ms: 1000,
        lines: 0,
        held: false,
    }];
    let l = line(&screen(&mut a, 100));
    assert!(l.contains("Reading a.rs") && l.contains("$ cargo build") && l.contains("Esc interrupt"), "{l}");
}
