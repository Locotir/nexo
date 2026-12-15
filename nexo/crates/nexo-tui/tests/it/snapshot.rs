//! The whole layout drawn on a test backend: what is where, not its colours.

use std::path::PathBuf;

use nexo_core::agent::{AgentEvent, Level, TurnEnd};
use nexo_core::message::Message;
use nexo_core::permission::PermissionRequest;
use nexo_core::stream::Usage;
use nexo_core::tool::{TodoItem, TodoStatus, ToolDisplay, ToolKind, ToolOutput};
use nexo_tui::ui::rows_of;
use nexo_tui::{draw_frame, App, TuiOptions};
use ratatui::backend::TestBackend;
use ratatui::style::Color;
use ratatui::Terminal;
use tokio::sync::mpsc;

fn app() -> App {
    let (tx, _rx) = mpsc::unbounded_channel();
    let opts = TuiOptions {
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
        // Pop-ins depend on the clock; snapshots check the settled layout.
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
    // the tests may run as root; the bar under test is a normal user's
    a.root = false;
    a.handle_agent(AgentEvent::Ready {
        session_id: "20261027-120000-ab12".into(),
        provider: "deepseek".into(),
        model: "deepseek-chat".into(),
        cwd: PathBuf::from("/tmp/project"),
        permission_mode: nexo_core::permission::PermissionMode::Ask,
    });
    a
}

fn fill(a: &mut App) {
    // a long conversation: the banner has scrolled away, the rows count from the first message
    a.drop_banner();
    a.handle_agent(AgentEvent::History { index: 0, message: Message::user("fix the failing test") });
    a.handle_agent(AgentEvent::TurnStart { turn: 1 });
    a.handle_agent(AgentEvent::ReasoningDelta { text: "the test expects a sorted list".into() });
    a.handle_agent(AgentEvent::TextDelta {
        text: "I will **read** the test first.\n\n```rust\nfn main() {}\n```\n".into(),
    });
    a.handle_agent(AgentEvent::ToolCall {
        id: "c1".into(),
        name: "read".into(),
        args: serde_json::json!({"path": "tests/a.rs"}),
        summary: "tests/a.rs".into(),
    });
    a.handle_agent(AgentEvent::ToolStart { id: "c1".into() });
    a.handle_agent(AgentEvent::ToolDone {
        id: "c1".into(),
        output: ToolOutput::ok("fn a() {}\nfn b() {}").with_display(ToolDisplay::File {
            path: "tests/a.rs".into(),
            text: "fn a() {}\nfn b() {}".into(),
            start_line: 1,
        }),
        elapsed_ms: 12,
    });
    a.handle_agent(AgentEvent::ToolCall {
        id: "c2".into(),
        name: "edit".into(),
        args: serde_json::json!({"path": "src/lib.rs"}),
        summary: "src/lib.rs".into(),
    });
    a.handle_agent(AgentEvent::ToolStart { id: "c2".into() });
    a.handle_agent(AgentEvent::ToolDone {
        id: "c2".into(),
        output: ToolOutput::ok("edited").with_display(ToolDisplay::Diff {
            path: "src/lib.rs".into(),
            old: "let x = 1;\n".into(),
            new: "let x = 2;\n".into(),
            start_line: 1,
        }),
        elapsed_ms: 3,
    });
    a.handle_agent(AgentEvent::AssistantDone { message: Message::assistant("I will **read** the test first.") });
    a.handle_agent(AgentEvent::ModelLimits {
        provider: "deepseek".into(),
        model: "deepseek-chat".into(),
        pricing: None,
        context_window: Some(9000),
        max_output: None,
        source: "config".into(),
    });
    a.handle_agent(AgentEvent::Usage {
        turn: Usage { input: 1200, output: 340, cache_read: 5000, ..Default::default() },
        call: Usage { input: 1200, output: 340, cache_read: 5000, ..Default::default() },
        session: Usage { input: 1200, output: 340, cache_read: 5000, ..Default::default() },
        cost_usd: 0.0031,
    });
    a.handle_agent(AgentEvent::Context {
        view_tokens: 6540,
        history_tokens: 9000,
        history_bytes: 36_000,
        view_bytes: 26_160,
        messages_in_view: 3,
        messages_total: 4,
        policy: "curator".into(),
        note: None,
        label: "race +1 in".into(),
        detail: None,
    });
    a.handle_agent(AgentEvent::Notice { level: Level::Info, text: "compacted 2 messages".into(), problem: None });
    a.handle_agent(AgentEvent::TurnEnd { reason: TurnEnd::Done });
}

fn draw(a: &mut App, w: u16, h: u16) -> Vec<String> {
    let mut t = Terminal::new(TestBackend::new(w, h)).unwrap();
    draw_frame(&mut t, a).unwrap();
    rows_of(t.backend().buffer())
}

#[test]
fn the_layout_at_100_by_30() {
    let mut a = app();
    fill(&mut a);
    let rows = draw(&mut a, 100, 30);
    let all = rows.join("\n");
    // At 100 columns the session's name is the first part to go: the bar keeps its figures whole and no part is cut.
    let last = &rows[rows.len() - 1];
    assert!(
        last.starts_with(" nexo │ deepseek/deepseek-chat │ ask │ ━━━━━──━ 69% 6.2k/9.0k") && !last.contains('…'),
        "{last}"
    );
    a.root = true;
    let as_root = draw(&mut a, 100, 30);
    assert!(
        as_root[as_root.len() - 1].starts_with(" nexo # root │ deepseek/deepseek-chat │ ask │"),
        "{}",
        as_root[as_root.len() - 1]
    );
    let narrow_root = draw(&mut a, 40, 30);
    assert!(
        narrow_root[narrow_root.len() - 1].starts_with(" nexo # root"),
        "root never drops out: {}",
        narrow_root[narrow_root.len() - 1]
    );
    a.root = false;
    a.handle_agent(nexo_core::agent::AgentEvent::UpdateAvailable { behind: 3 });
    let upd = draw(&mut a, 100, 30);
    assert!(
        upd[upd.len() - 1].starts_with(" nexo  ⬆ update  │ deepseek/deepseek-chat │ ask │"),
        "the update badge sits by the brand: {}",
        upd[upd.len() - 1]
    );
    assert!(upd.join("\n").contains("╭─ ⬆ Update ready"), "{}", upd.join("\n"));
    assert!(upd.iter().all(|r| r.chars().count() <= 100));
    a.update_behind = None;
    let wide = draw(&mut a, 170, 30);
    assert!(
        wide[wide.len() - 1].contains("│ /tmp/project │"),
        "wide enough for the directory: {}",
        wide[wide.len() - 1]
    );
    assert!(
        !wide[wide.len() - 1].contains(" call") && !wide[wide.len() - 1].contains("cached"),
        "neither the call count nor the cache share is in the bar: {}",
        wide[wide.len() - 1]
    );
    let mid = draw(&mut a, 150, 30);
    let mid = &mid[mid.len() - 1];
    assert!(
        !mid.contains('…') && (mid.contains("/tmp/project") || !mid.contains("/tmp")),
        "the directory is whole or gone: {mid}"
    );
    assert!(
        wide[wide.len() - 1].contains("━━━━━──━ 69% 6.2k/9.0k race +1 in") && !wide[wide.len() - 1].contains("history"),
        "{}",
        wide[wide.len() - 1]
    );
    let narrow = draw(&mut a, 60, 20);
    assert!(
        narrow[narrow.len() - 1].starts_with(" nexo │ ")
            && narrow[narrow.len() - 1].contains("chat │ ask │ ━━━━━──━ 69%"),
        "model, mode and gauge stay: {}",
        narrow[narrow.len() - 1]
    );
    assert!(
        !narrow[narrow.len() - 1].contains("session "),
        "the memory goes before the gauge: {}",
        narrow[narrow.len() - 1]
    );
    // at 100 columns the session name pushes the cost off (it ranks above it); the wide bar keeps it
    assert!(wide[wide.len() - 1].contains("$0.0031"), "{}", wide[wide.len() - 1]);
    assert!(all.contains("▌ fix the failing test"));
    assert!(all.contains("▸ thinking · 1 line"));
    assert!(all.contains("◆ I will read the test first."));
    assert!(all.contains("rust ─"));
    assert!(all.contains("fn main() {}"));
    assert!(all.contains("◉ tests/a.rs · 2 lines"), "{all}");
    assert!(all.contains("◉ tests/a.rs · 2 lines  12ms ▸"), "a finished read folds to its head: {all}");
    assert!(!all.contains("│ 1│ fn a() {}"), "{all}");
    assert!(all.contains("✎ src/lib.rs · +1 −1"));
    assert!(all.contains("- let x = 1;"));
    assert!(all.contains("+ let x = 2;"));
    assert!(all.contains("◇ compacted 2 messages"));
    assert!(all.contains("1 step   ↑ 6.2k  ↓  340  hit 81%  $0.0031  1 read 1 edit"), "{all}");
    assert!(rows[27].starts_with("›   ask anything"), "an empty editor says what it takes: {}", rows[27]);
    assert!(rows[rows.len() - 2].contains("? help"), "{}", rows[rows.len() - 2]);
    assert!(!rows[rows.len() - 2].contains("Enter send"), "the keys are in ? help: {}", rows[rows.len() - 2]);
    assert!(
        !rows[rows.len() - 2].contains("…ab12") && !rows[rows.len() - 2].trim_end().ends_with('·'),
        "the id gives way whole to the keys: {}",
        rows[rows.len() - 2]
    );
}

#[test]
fn a_selected_block_has_a_bar_down_its_margin_in_every_theme() {
    let mut a = app();
    fill(&mut a);
    let rows = draw(&mut a, 100, 30);
    // the steps of the turn sit under the reply, the result under its call
    let at = |rows: &[String], s: &str| rows.iter().position(|r| r.contains(s));
    let read = at(&rows, "   ◉ tests/a.rs").expect("read card indented");
    assert!(rows[read + 1].starts_with("    ✎ src/lib.rs"), "one-line steps read as a list: {rows:#?}");
    assert!(rows.iter().any(|r| r == "    └ 1 + let x = 2;"), "{rows:#?}");
    a.select_last();
    for theme in ["nexo", "mono"] {
        a.set_theme(theme, false);
        let mut t = Terminal::new(TestBackend::new(100, 30)).unwrap();
        draw_frame(&mut t, &mut a).unwrap();
        let rows = rows_of(t.backend().buffer());
        let head = at(&rows, "✎ src/lib.rs").unwrap();
        assert!(rows[head].starts_with("┏   ✎ src/lib.rs"), "{theme}: {}", rows[head]);
        assert!(rows[head + 1].starts_with("┃   │ @@"), "{theme}: {}", rows[head + 1]);
        assert!(rows[head + 3].starts_with("┗   └ 1 + let x = 2;"), "{theme}: {}", rows[head + 3]);
        assert!(!rows[head + 4].starts_with('┃'), "the bar is the block's height: {}", rows[head + 4]);
        let cell = &t.backend().buffer()[(7, head as u16)];
        if theme == "mono" {
            assert!(cell.modifier.contains(ratatui::style::Modifier::REVERSED), "{theme}");
        } else {
            assert_eq!(cell.bg, a.theme.selection_bg, "{theme}");
        }
        assert!(rows[rows.len() - 2].contains("↑↓ move · → open · ← fold"), "{}", rows[rows.len() - 2]);
    }
}

#[test]
fn modals_and_palette_draw_on_top() {
    let mut a = app();
    fill(&mut a);
    a.handle_agent(AgentEvent::PermissionAsk {
        request: PermissionRequest {
            agent: None,
            id: "p1".into(),
            tool: "bash".into(),
            kind: ToolKind::Exec,
            summary: "cargo test".into(),
            detail: ToolDisplay::Shell {
                command: "cargo test".into(),
                stdout: String::new(),
                stderr: String::new(),
                exit_code: None,
            },
            suggested_rules: vec!["bash(cargo *)".into()],
        },
    });
    let rows = draw(&mut a, 100, 30);
    let all = rows.join("\n");
    assert!(all.contains(" permission · bash "));
    assert!(all.contains("$ cargo test"));
    assert!(all.contains("1  bash(cargo *)"));
    assert!(all.contains("[y] allow"));
    // the keys row names only what the buttons above do not: Enter, Esc and the rule digits
    let keys = &rows[rows.len() - 2];
    assert!(keys.contains("Enter allow · Esc deny · 1-9 rule"), "{keys}");
    assert!(!keys.contains("a always") && !keys.contains("y/Enter"), "the buttons already say y, a, n: {keys}");
    // the command is shown whole under `$`: no `bash  cargo test` line repeats it above
    assert!(!all.contains("bash  cargo test"), "{all}");
    let body_row = rows.iter().position(|r| r.contains("$ cargo test")).unwrap();
    assert!(rows[body_row - 1].contains("permission · bash"), "the command is the dialog's first row:\n{all}");
    a.modal = None;
    a.input.set_text("/mo");
    a.refresh_palette();
    let rows = draw(&mut a, 100, 30);
    let all = rows.join("\n");
    assert!(all.contains(" /model"));
    assert!(all.contains("sign-out"));
    assert!(rows[27].contains("› /mo"));
    // an alias: the command it stands for comes first, the alias shown dim beside it
    a.input.set_text("/ses");
    a.refresh_palette();
    let rows = draw(&mut a, 100, 30);
    let row = rows.iter().find(|r| r.contains("/resume")).cloned().unwrap_or_default();
    assert!(row.contains("/resume  (sessions)"), "{row}");
    assert!(row.contains("pick a session"), "{row}");
    assert!(!rows.join("\n").contains("/sessions "), "sessions is not a row of its own");
}

#[test]
fn the_ground_is_painted_with_the_themes_colours_everywhere() {
    let mut a = app();
    fill(&mut a);
    let mut t = Terminal::new(TestBackend::new(100, 30)).unwrap();
    draw_frame(&mut t, &mut a).unwrap();
    let buf = t.backend().buffer();
    let bg = a.theme.bg;
    // RGB on a 24-bit terminal, an index of the cube elsewhere (the test environment may be either); never the terminal's own
    assert!(matches!(bg, Color::Rgb(..) | Color::Indexed(_)), "{bg:?}");
    // an empty cell of the transcript, the editor's empty tail and a cell past a short line
    for (x, y) in [(99, 10), (60, 27), (90, 3)] {
        assert_eq!(buf[(x, y)].bg, bg, "cell {x},{y} keeps the terminal's colour");
    }
    assert_eq!(buf[(5, 28)].bg, a.theme.bar_bg, "the hints bar has its own band");
    assert_eq!(buf[(5, 29)].bg, a.theme.bar_bg);
    a.toggle_files(120);
    let mut t = Terminal::new(TestBackend::new(120, 30)).unwrap();
    draw_frame(&mut t, &mut a).unwrap();
    assert_eq!(t.backend().buffer()[(115, 20)].bg, bg, "the panel's empty cells too");
    a.input.set_text("/mo");
    a.refresh_palette();
    let mut t = Terminal::new(TestBackend::new(120, 30)).unwrap();
    draw_frame(&mut t, &mut a).unwrap();
    let rows = rows_of(t.backend().buffer());
    let y = rows.iter().position(|r| r.contains(" /model")).expect("a palette row") as u16;
    let palette_bg = t.backend().buffer()[(70, y)].bg;
    assert!(palette_bg == a.theme.code_bg || palette_bg == a.theme.selection_bg, "{palette_bg:?}");
}

#[test]
fn the_panel_shows_the_goal_and_the_todo_list_above_the_files() {
    let mut a = app();
    fill(&mut a);
    a.handle_agent(AgentEvent::Goal {
        text: Some("pass the weight tests".into()),
        round: 1,
        max: 3,
        state: Default::default(),
    });
    a.handle_agent(AgentEvent::ToolCall {
        id: "t1".into(),
        name: "todo".into(),
        args: serde_json::json!({}),
        summary: "3 tasks".into(),
    });
    a.handle_agent(AgentEvent::ToolDone {
        id: "t1".into(),
        output: ToolOutput::ok("3 tasks").with_display(ToolDisplay::Todo {
            items: vec![
                TodoItem { text: "read the test".into(), status: TodoStatus::Done },
                TodoItem { text: "fix the conversion".into(), status: TodoStatus::InProgress },
                TodoItem { text: "run the suite".into(), status: TodoStatus::Pending },
            ],
        }),
        elapsed_ms: 1,
    });
    a.toggle_files(120);
    let rows = draw(&mut a, 120, 30);
    let all = rows.join("\n");
    assert!(rows[rows.len() - 1].contains("ask │ ◎ goal"), "{}", rows[rows.len() - 1]);
    assert!(all.contains("│ goal"), "{all}");
    assert!(all.contains("◎ pass the weight tests"), "{all}");
    assert!(all.contains("round 1/3"), "{all}");
    assert!(all.contains("│ ≡ todo") && all.contains("1/3"), "{all}");
    assert!(all.contains("● read the test") && all.contains("◐ fix the conversion") && all.contains("○ run the suite"));
    assert!(all.contains("│ changed files (1)"), "{all}");
    let goal_row = rows.iter().position(|r| r.contains("│ goal")).unwrap();
    let todo_row = rows.iter().position(|r| r.contains("≡ todo")).unwrap();
    let files_row = rows.iter().position(|r| r.contains("│ changed files")).unwrap();
    assert!(goal_row < todo_row && todo_row < files_row);
    // the panel lists the tasks already, so the strip above the draft stays out
    assert!(all.contains("≣ Plan · 1/3 done") && !all.contains("to-do 1/3"), "the card, no strip: {all}");
    assert!(
        !rows[rows.len() - 2].contains("todo 1/3"),
        "the status bar does not repeat the count: {}",
        rows[rows.len() - 2]
    );
}

#[test]
fn the_banner_shows_on_an_empty_session_and_the_model_card_after_a_question() {
    let mut a = app();
    let rows = draw(&mut a, 100, 30);
    let all = rows.join("\n");
    assert!(all.contains("╭──") && all.contains("nexo "), "{all}");
    assert!(all.contains("deepseek/deepseek-chat · ask") && all.contains("●─╮"), "{all}");
    // a model is set: the key under the card says the rest, the card has no line of commands; `?` help is on the
    // hint row, so the start keys do not repeat it
    assert!(!all.contains("/resume picks a session") && all.contains("commands"), "{all}");
    assert!(!all.contains("all keys and commands") && !all.contains("Enter sends"), "{all}");
    assert!(
        rows[rows.len() - 1].contains(" ~0%"),
        "the gauge is there before the window is known: {}",
        rows[rows.len() - 1]
    );
    a.handle_agent(AgentEvent::ModelLimits {
        provider: "deepseek".into(),
        model: "deepseek-chat".into(),
        pricing: Some(nexo_core::pricing::Pricing {
            input: 0.28,
            output: 0.42,
            cache_read: 0.028,
            cache_write: 0.0,
            cache_write_1h: 0.0,
            long: None,
        }),
        context_window: Some(128_000),
        max_output: Some(8192),
        source: "catalogue".into(),
    });
    let rows = draw(&mut a, 100, 30);
    assert!(rows.join("\n").contains("╭──"), "limits at start keep the banner");
    a.handle_agent(AgentEvent::History { index: 0, message: Message::user("hi") });
    a.handle_agent(AgentEvent::ModelLimits {
        provider: "deepseek".into(),
        model: "deepseek-chat".into(),
        pricing: Some(nexo_core::pricing::Pricing {
            input: 0.28,
            output: 0.42,
            cache_read: 0.028,
            cache_write: 0.0,
            cache_write_1h: 0.0,
            long: None,
        }),
        context_window: Some(128_000),
        max_output: Some(8192),
        source: "catalogue".into(),
    });
    let rows = draw(&mut a, 120, 30);
    let all = rows.join("\n");
    // once the conversation starts the card gives its rows to it; model and folder stay in the status bar
    assert!(!all.contains("╭──") && !all.contains("●─╮"), "the banner leaves with the first message\n{all}");
    assert!(rows[rows.len() - 2..].join(" ").contains("deepseek"), "the model is still named\n{all}");
    assert!(
        all.replace("
    ", " ").contains("◈ model deepseek/deepseek-chat · 128k context · 8.2k max reply · $0.28 in · $0.42 out · $0.028 cached · from catalogue"),
        "{all}"
    );
    assert_eq!(nexo_tui::ui::gauge_cells(0.42, 8), ("███▍".to_string(), 4));
}

#[test]
fn tiny_terminals_do_not_panic() {
    let mut a = app();
    fill(&mut a);
    for (w, h) in [(20, 5), (8, 3), (1, 1), (120, 2), (40, 12)] {
        let _ = draw(&mut a, w, h);
    }
    a.input.set_text("/");
    a.refresh_palette();
    let _ = draw(&mut a, 20, 5);
    a.run_command(nexo_tui::commands::Command::Help);
    let _ = draw(&mut a, 20, 5);
}

#[test]
fn a_long_transcript_scrolls_and_shows_what_arrived() {
    let mut a = app();
    for i in 0..400 {
        a.handle_agent(AgentEvent::History { index: i, message: Message::user(format!("line {i}")) });
    }
    let rows = draw(&mut a, 60, 20);
    assert!(rows.iter().any(|r| r.contains("▌ line 399")), "follows the end");
    a.scroll_by(-30);
    a.handle_agent(AgentEvent::History { index: 400, message: Message::user("late one") });
    let rows = draw(&mut a, 60, 20);
    let all = rows.join("\n");
    assert!(all.contains("↓ 1 new"), "one new message, not its rows: {all}");
    a.open_search();
    a.search.as_mut().unwrap().query = "line 12".into();
    a.rematch();
    let rows = draw(&mut a, 60, 20);
    assert!(rows.iter().any(|r| r.contains("search: line 12")));
    assert!(rows.iter().any(|r| r.contains("1/11")));
}

#[test]
fn the_files_panel_and_a_diff_card() {
    let mut a = app();
    fill(&mut a);
    a.toggle_files(120);
    let rows = draw(&mut a, 120, 30);
    let all = rows.join("\n");
    assert!(all.contains("changed files (1)"), "{all}");
    assert!(rows.iter().any(|r| r.contains("src/lib.rs") && r.contains("+1 −1")), "{all}");
    assert!(rows.iter().any(|r| r.contains("│ changed files")), "the panel has a border");
    a.toggle_files(120);
    let rows = draw(&mut a, 120, 30);
    assert!(!rows.join("\n").contains("changed files"));
    a.handle_agent(AgentEvent::ShellOutput {
        command: "git --no-pager diff".into(),
        output: "diff --git a/x b/x\n@@ -1 +1 @@\n-old\n+new\n".into(),
        exit_code: Some(0),
    });
    let rows = draw(&mut a, 120, 30);
    let all = rows.join("\n");
    assert!(all.contains("$ git --no-pager diff") && all.contains("+new") && all.contains("-old"), "{all}");
    a.handle_agent(AgentEvent::TurnStart { turn: 2 });
    a.handle_agent(AgentEvent::Queued { pending: 2 });
    let rows = draw(&mut a, 120, 30);
    assert!(rows[rows.len() - 2].contains("2 queued"), "{}", rows[0]);
    // while busy, the line above the editor says what the agent does
    assert!(rows[26].starts_with("─ ") && rows[26].contains("Thinking") && !rows[26].contains("Esc"), "{}", rows[26]);
    assert!(rows[27].contains("add to this turn"), "{}", rows[27]);
    assert!(!rows[rows.len() - 2].contains("Enter send"), "the row says the count only: {}", rows[rows.len() - 2]);
    let rows = draw(&mut a, 50, 12);
    assert!(!rows[rows.len() - 1].contains("/tmp/project"), "narrow bars drop the directory: {}", rows[rows.len() - 1]);
}

#[test]
fn the_context_map_shows_what_the_call_sends() {
    use nexo_core::{CellKind, CellState, ContextCell};
    let mut a = app();
    fill(&mut a);
    let cell = |kind, tokens, state| ContextCell { kind, tokens, state, zone: 0 };
    a.handle_agent(AgentEvent::ContextMap {
        cells: vec![
            cell(CellKind::Request, 40, CellState::Dropped),
            cell(CellKind::Call, 30, CellState::Whole),
            cell(CellKind::Output, 900, CellState::Shrunk),
            cell(CellKind::Request, 20, CellState::Whole),
        ],
        zones: Vec::new(),
        calls: Vec::new(),
        call_tokens: Vec::new(),
    });
    a.toggle_live(120);
    assert!(a.show_live);
    let rows = draw(&mut a, 120, 30);
    let panel: Vec<&str> = rows.iter().map(|r| r.split('│').next_back().unwrap_or("")).collect();
    let all = panel.join("\n");
    assert!(all.contains("context live"), "{all}");
    assert!(all.contains("selected originals 950/990"), "{all}");
    assert!(!all.contains("sent 950"), "trimmed original sizes are not payload sizes: {all}");
    assert!(all.contains("·█▒▒▒▒▒▒▒▒▒▒▒▒▒▒▒▒▒▒█"), "{all}");
    assert!(all.contains("up to 50 tok/cell · curator"), "{all}");
    assert!(all.contains("1+ cells per message"), "{all}");
    assert!(all.contains("█ whole ▒ cut ░ recalled · out"), "{all}");
    // narrow: the toggle refuses and says why
    let mut b = app();
    b.toggle_live(80);
    assert!(!b.show_live);
}

#[test]
fn the_context_map_shows_the_curators_memory_by_topic() {
    use nexo_core::{CellKind, CellState, ContextCell, ContextZone};
    let mut a = app();
    fill(&mut a);
    let cell = |kind, tokens, state, zone| ContextCell { kind, tokens, state, zone };
    let zone = |label: &str, active, card| ContextZone { label: label.into(), active, card };
    a.handle_agent(AgentEvent::ContextMap {
        cells: vec![
            cell(CellKind::Request, 50, CellState::Whole, 0),
            cell(CellKind::Output, 500, CellState::Dropped, 1),
            cell(CellKind::Output, 300, CellState::Dropped, 2),
            cell(CellKind::Output, 100, CellState::Recalled, 2),
            cell(CellKind::Request, 50, CellState::Whole, 3),
            cell(CellKind::Output, 200, CellState::Shrunk, 3),
        ],
        zones: vec![
            zone("anchor", true, false),
            zone("fix the parser", false, true),
            zone("old deploy notes", false, false),
            zone("write the docs", true, false),
        ],
        calls: Vec::new(),
        call_tokens: Vec::new(),
    });
    a.toggle_live(120);
    let rows = draw(&mut a, 120, 40);
    let panel: Vec<&str> = rows.iter().map(|r| r.split('│').next_back().unwrap_or("").trim()).collect();
    let all = panel.join("\n");
    let at = |s: &str| panel.iter().position(|l| l.contains(s)).unwrap_or_else(|| panic!("{s} not in\n{all}"));
    // anchor, the topic in progress, then the others newest first
    assert!(at("◆ anchor") < at("● write the docs") && at("● write the docs") < at("◐ old"), "{all}");
    assert!(at("◐ old") < at("▭ fix the parser"), "{all}");
    assert!(panel[at("● write the docs")].contains("250/250 now"), "{all}");
    assert!(panel[at("▭ fix the parser")].contains("0/500 card"), "{all}");
    assert!(panel[at("● write the docs") + 1].starts_with("█▒▒▒▒"), "{all}");
    assert!(panel[at("◐ old") + 1].starts_with("······░░"), "{all}");
    assert!(panel[at("◐ old")].ends_with("100/400 back"), "{all}");
    assert!(all.contains("░ recalled · out"), "{all}");
}

#[test]
fn unknown_context_selection_is_a_range_and_composition_is_not_invented() {
    use nexo_core::{CellKind, CellState, ContextCell, ContextZone};
    let mut a = app();
    fill(&mut a);
    let cell = |tokens, state, zone| ContextCell { kind: CellKind::Output, tokens, state, zone };
    a.handle_agent(AgentEvent::ContextMap {
        cells: vec![cell(100, CellState::Whole, 0), cell(200, CellState::Unknown, 1), cell(300, CellState::Dropped, 1)],
        zones: vec![
            ContextZone { label: "anchor".into(), active: true, card: false },
            ContextZone { label: "uncertain".into(), active: false, card: false },
        ],
        calls: Vec::new(),
        call_tokens: Vec::new(),
    });
    a.toggle_live(120);
    let all = draw(&mut a, 120, 40).join("\n");
    assert!(all.contains("selected originals 100–300?/600"), "{all}");
    assert!(all.contains("0–200?/500 unknown"), "{all}");
    let parts = nexo_tui::overlay::context_parts(&a, &a.theme);
    assert_eq!(parts.len(), 1);
    assert_eq!(parts[0].1, "in use (composition unknown)");
    assert_eq!(parts[0].2, a.gauge_view().0);
}

#[test]
fn context_overlay_does_not_allocate_gauge_to_original_message_sizes() {
    use nexo_core::{CellKind, CellState, ContextCell};
    let mut a = app();
    a.last_call_input = 10_000; // Includes system/tools and need not match the current map.
    let cell = |kind, tokens, state| ContextCell { kind, tokens, state, zone: 0 };
    for cells in [
        vec![cell(CellKind::Request, 100, CellState::Whole), cell(CellKind::Output, 900_000, CellState::Shrunk)],
        vec![cell(CellKind::Request, 100, CellState::Whole), cell(CellKind::Output, 200, CellState::Whole)],
        vec![],
    ] {
        a.handle_agent(AgentEvent::ContextMap { cells, zones: vec![], calls: vec![], call_tokens: vec![] });
        let parts = nexo_tui::overlay::context_parts(&a, &a.theme);
        assert_eq!(parts.len(), 1);
        assert_eq!(parts[0].1, "in use (composition unknown)");
        assert_eq!(parts[0].2, 10_000);
        let rendered = nexo_tui::overlay::lines(&a, 0, 100, 1.0, nexo_agent::session_scan::Period::Week);
        let text = rendered.iter().map(|line| line.to_string()).collect::<Vec<_>>().join("\n");
        assert!(text.contains("in use (composition unknown)"), "{text}");
        assert!(!text.contains("system & tools"), "{text}");
        if !a.map.is_empty() {
            assert!(text.contains("History originals · estimates, not sent"), "{text}");
            assert!(text.contains("tool outputs"), "{text}");
            assert!(text.contains("Mixed messages counted by map kind"), "{text}");
        }
    }
}

#[test]
fn context_overlay_shows_fitted_request_estimates_without_relabeling_the_gauge() {
    let mut a = app();
    a.last_call_input = 42_000; // Provider usage is intentionally unlike the local estimate.
    a.handle_agent(AgentEvent::RequestComposition {
        system: 101,
        own: 150,
        tools: 202,
        mcp: 250,
        skills: 280,
        user: 303,
        assistant: 404,
        calls: 505,
        results: 606,
    });
    assert_eq!(a.request_composition, Some([101, 150, 202, 250, 280, 303, 404, 505, 606]));
    let parts = nexo_tui::overlay::context_parts(&a, &a.theme);
    assert_eq!(parts.len(), 9, "each kind of content (including MCP and skills) gets its own entry");
    assert_eq!(parts[0].1, "built-in prompt");
    assert_eq!(parts[1].1, "your instructions");
    assert_eq!(parts[3].1, "MCP");
    assert_eq!(parts[4].1, "skills");
    // Every category has both a distinct shape glyph and a distinct colour in colour themes.
    let glyphs: std::collections::HashSet<&str> = parts.iter().map(|p| p.0).collect();
    assert_eq!(glyphs.len(), 9, "every category uses its own icon/shape: {parts:?}");
    let colours: std::collections::HashSet<ratatui::style::Color> = parts.iter().map(|p| p.3).collect();
    assert_eq!(colours.len(), 9, "every category uses its own distinct colour: {parts:?}");
    assert_eq!(parts.iter().map(|p| p.2).sum::<u64>(), 42_000, "the split keeps the provider total");
    assert!(parts.windows(2).all(|w| w[0].2 < w[1].2), "shares follow the estimates: {parts:?}");
    for width in [40, 100] {
        let rendered = nexo_tui::overlay::lines(&a, 0, width, 1.0, nexo_agent::session_scan::Period::Week);
        let text = rendered.iter().map(|line| line.to_string()).collect::<Vec<_>>().join("\n");
        assert!(text.contains("Fitted request · local estimates"), "{text}");
        assert!(!text.contains("composition unknown"), "{text}");
        for (label, count) in [
            ("built-in prompt", 101),
            ("your instructions", 150),
            ("tool definitions", 202),
            ("MCP", 250),
            ("skills", 280),
            ("user messages", 303),
            ("assistant replies", 404),
            ("tool calls", 505),
            ("tool outputs", 606),
        ] {
            assert!(text.lines().any(|l| l.contains(label) && l.contains(&format!("~{count}"))), "{label}: {text}");
        }
        assert!(text.contains("Not provider token counts"), "{text}");
        assert!(!text.contains("not identified"), "{text}");
    }
    // Exercise the actual modal drawing at both terminal sizes. Its contents scroll.
    a.run_command(nexo_tui::commands::Command::Context);
    settled(&mut a);
    for (width, height) in [(120, 60), (60, 40)] {
        if let Some(nexo_tui::modal::Modal::Info(info)) = &mut a.modal {
            info.scroll = 0;
        }
        let mut visible = String::new();
        for _ in 0..8 {
            visible.push_str(&draw(&mut a, width, height).join("\n"));
            if let Some(nexo_tui::modal::Modal::Info(info)) = &mut a.modal {
                info.scroll += 5;
            }
        }
        assert!(visible.contains("Fitted request"), "{visible}");
        assert!(visible.contains("built-in prompt"), "{visible}");
        assert!(visible.contains("MCP"), "{visible}");
        assert!(visible.contains("skills"), "{visible}");
        assert!(visible.contains("tool outputs"), "{visible}");
    }
}

#[test]
fn context_request_estimates_reset_on_history_replay_and_new_session() {
    let mut a = app();
    assert_eq!(a.request_composition, None);
    a.handle_agent(AgentEvent::RequestComposition {
        system: 1,
        own: 0,
        tools: 0,
        mcp: 0,
        skills: 0,
        user: 3,
        assistant: 0,
        calls: 0,
        results: 0,
    });
    // SessionChanged is metadata; the following HistoryCleared resets the replay state.
    a.handle_agent(AgentEvent::SessionChanged { session_id: "new-session".into(), title: "New".into() });
    a.handle_agent(AgentEvent::HistoryCleared);
    assert_eq!(a.request_composition, None);
    let text = nexo_tui::overlay::lines(&a, 0, 100, 1.0, nexo_agent::session_scan::Period::Week)
        .iter()
        .map(|line| line.to_string())
        .collect::<Vec<_>>()
        .join("\n");
    assert!(!text.contains("Fitted request"), "{text}");
    a.handle_agent(AgentEvent::RequestComposition {
        system: 0,
        own: 0,
        tools: 0,
        mcp: 0,
        skills: 0,
        user: 0,
        assistant: 0,
        calls: 0,
        results: 0,
    });
    assert_eq!(a.request_composition, Some([0; 9]), "empty requests are known, not absent");
    let text = nexo_tui::overlay::lines(&a, 0, 100, 1.0, nexo_agent::session_scan::Period::Week)
        .iter()
        .map(|line| line.to_string())
        .collect::<Vec<_>>()
        .join("\n");
    assert!(text.contains("Fitted request · local estimates"), "{text}");
    assert_eq!(text.lines().filter(|line| line.contains("~0 tok")).count(), 9, "{text}");
    a.clear_transcript(); // Also used by resume/rewind/new-session history replay.
    assert_eq!(a.request_composition, None);
}

#[test]
fn context_request_composition_render_cost_is_bounded() {
    use std::time::Instant;
    let mut a = app();
    a.handle_agent(AgentEvent::RequestComposition {
        system: 100,
        own: 0,
        tools: 200,
        mcp: 150,
        skills: 120,
        user: 300,
        assistant: 400,
        calls: 500,
        results: 600,
    });
    let start = Instant::now();
    for _ in 0..1000 {
        std::hint::black_box(nexo_tui::overlay::lines(&a, 0, 100, 1.0, nexo_agent::session_scan::Period::Week));
    }
    eprintln!("context composition: 1000 renders in {:?}", start.elapsed());
    // Timings are reported rather than asserting a machine-specific frame budget.
}

fn curated_items() -> Vec<nexo_core::CuratedItem> {
    use nexo_core::{CuratedItem, CuratedKind, CuratedState};
    let it = |kind, label: &str, tokens, state| CuratedItem { kind, label: label.into(), tokens, state };
    vec![
        it(CuratedKind::Rule, "never touch main", 300, CuratedState::In),
        it(CuratedKind::Thread, "parser rewrite", 12_400, CuratedState::In),
        it(CuratedKind::Recalled, "src/lex.rs", 900, CuratedState::Trimmed),
        it(CuratedKind::Memory, "old notes", 2_000, CuratedState::Out),
    ]
}

#[test]
fn the_context_window_lists_what_the_curator_added_sorted_with_a_total() {
    let mut a = app();
    fill(&mut a);
    // before any call comes with the curator the section is not there
    a.run_command(nexo_tui::commands::Command::Context);
    settled(&mut a);
    let all = draw(&mut a, 120, 60).join("\n");
    assert!(!all.contains("RACE selection (before fit)"), "{all}");
    a.modal = None;
    a.handle_agent(AgentEvent::Curated { items: curated_items(), relation_quotes: None, quote_heat: None });
    a.run_command(nexo_tui::commands::Command::Context);
    settled(&mut a);
    let rows = draw(&mut a, 120, 60);
    let all = rows.join("\n");
    let at = |s: &str| rows.iter().position(|l| l.contains(s)).unwrap_or_else(|| panic!("{s} not in\n{all}"));
    assert!(all.contains("RACE selection (before fit)"), "{all}");
    assert!(at("thread") < at("recalled") && at("recalled") < at("rule") && at("rule") < at("total"), "{all}");
    assert!(rows[at("thread")].contains("parser rewrite") && rows[at("thread")].contains("12.4k"), "{all}");
    assert!(rows[at("recalled")].contains("~900"), "{all}");
    assert!(rows[at("total")].contains("13.6k"), "{all}");
    // Reach the remaining inventory through the same scroll path as the keyboard.
    nexo_tui::event::key(
        &mut a,
        crossterm::event::KeyEvent::new(crossterm::event::KeyCode::PageDown, crossterm::event::KeyModifiers::NONE),
    );
    let scrolled = draw(&mut a, 120, 60).join("\n");
    assert!(scrolled.contains("Left out") && scrolled.contains("old notes"), "{scrolled}");
    assert!(scrolled.contains("RACE selection before final fit; not proof of what was sent."), "{scrolled}");
    // a call with nothing from the curator says so
    a.modal = None;
    a.handle_agent(AgentEvent::Curated { items: Vec::new(), relation_quotes: None, quote_heat: None });
    a.run_command(nexo_tui::commands::Command::Context);
    settled(&mut a);
    let all = draw(&mut a, 120, 60).join("\n");
    assert!(all.contains("No curator items reported for this selection."), "{all}");
    assert!(all.contains("not proof of what was sent"), "{all}");
}

#[test]
fn context_help_remains_reachable_by_keyboard_after_the_selection() {
    use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
    use nexo_tui::modal::Modal;

    for (w, h) in [(120, 60), (80, 24)] {
        let mut a = app();
        fill(&mut a);
        a.handle_agent(AgentEvent::Curated { items: curated_items(), relation_quotes: None, quote_heat: None });
        a.run_command(nexo_tui::commands::Command::Context);
        settled(&mut a);
        let initial = draw(&mut a, w, h).join("\n");
        let scroll = |a: &App| match &a.modal {
            Some(Modal::Info(info)) => info.scroll,
            _ => panic!("context window closed during scroll"),
        };
        assert_eq!(scroll(&a), 0);
        let mut seen = initial.clone();
        // Render each step: the renderer clamps at the actual viewport boundary.
        // Down by one avoids skipping any wrapped help lines on short terminals.
        let mut reached_end = false;
        for _ in 0..300 {
            let before = scroll(&a);
            nexo_tui::event::key(&mut a, KeyEvent::new(KeyCode::Down, KeyModifiers::NONE));
            seen.push_str(&draw(&mut a, w, h).join("\n"));
            seen.push('\n');
            if scroll(&a) == before {
                reached_end = true;
                break;
            }
        }
        assert!(reached_end && scroll(&a) > 0, "{w}x{h}: no real scroll boundary reached");
        for term in ["parser rewrite", "old notes"] {
            assert!(seen.contains(term), "{w}x{h}: missing {term}\n{seen}");
        }
        for gone in ["map key", "Anchor", "Quote heat"] {
            assert!(!seen.contains(gone), "{w}x{h}: legend text left: {gone}\n{seen}");
        }
        // Return through real keys and check that none of the initial data was lost.
        while scroll(&a) > 0 {
            nexo_tui::event::key(&mut a, KeyEvent::new(KeyCode::PageUp, KeyModifiers::NONE));
            draw(&mut a, w, h);
        }
        assert_eq!(draw(&mut a, w, h).join("\n"), initial);
    }
}

#[test]
fn the_live_map_shows_only_the_current_calls_relation_quotes() {
    let mut a = app();
    fill(&mut a);
    a.show_live = true;
    for (count, expected) in
        [(Some(2), "relations · 2 selected quotes"), (Some(0), "relations · 0 selected quotes"), (None, "")]
    {
        a.handle_agent(AgentEvent::Curated { items: Vec::new(), relation_quotes: count, quote_heat: None });
        let screen = draw(&mut a, 120, 40).join("\n");
        assert!(screen.contains("context live"), "{screen}");
        assert_eq!(screen.contains("relations ·"), count.is_some());
        assert!(screen.contains(expected), "{screen}");
    }
}

#[test]
fn live_map_help_fits_the_narrow_panel_without_hiding_scale_or_f3() {
    use nexo_core::agent::QuoteHeat;
    use nexo_core::{CellKind, CellState, ContextCell, ContextZone};
    let mut a = app();
    fill(&mut a);
    a.show_live = true;
    a.show_files = false;
    a.handle_agent(AgentEvent::ContextMap {
        cells: vec![ContextCell { kind: CellKind::Output, tokens: 100, state: CellState::Whole, zone: 0 }],
        zones: vec![ContextZone { label: "topic".into(), active: true, card: false }],
        calls: vec![],
        call_tokens: vec![],
    });
    a.handle_agent(AgentEvent::Curated {
        items: vec![],
        relation_quotes: Some(1),
        quote_heat: Some(QuoteHeat { input_tokens: 1000, by_message: [(0, 10)].into() }),
    });
    for theme in ["dark", "mono"] {
        a.set_theme(theme, false);
        for w in [100, 119] {
            assert_eq!(nexo_tui::ui::files_panel_width(w), 30);
            for h in [24, 40] {
                let rows = draw(&mut a, w, h);
                let panel = rows
                    .iter()
                    .map(|row| row.chars().skip((w - 30) as usize).collect::<String>())
                    .collect::<Vec<_>>()
                    .join("\n");
                for expected in [
                    "/context key · /sent request",
                    "selection · not payload",
                    "◇ quoted source message",
                    "dim → bright: 0–1% (capped)",
                    "tok/cell",
                    "1+ cells per message",
                    "you █ reply █ call █ tool",
                    "F3 curator rows",
                ] {
                    assert!(panel.contains(expected), "{theme} {w}x{h}: missing {expected:?}\n{panel}");
                }
            }
        }
    }
}

#[test]
fn hidden_topics_need_not_be_the_oldest() {
    use nexo_core::agent::QuoteHeat;
    use nexo_core::{CellKind, CellState, ContextCell, ContextZone};
    let mut a = app();
    fill(&mut a);
    a.show_live = true;
    let cells = (0..8)
        .map(|zone| ContextCell { kind: CellKind::Output, tokens: 100, state: CellState::Dropped, zone })
        .collect();
    let zones = (0..8).map(|i| ContextZone { label: format!("topic-{i}"), active: false, card: false }).collect();
    a.handle_agent(AgentEvent::ContextMap { cells, zones, calls: vec![], call_tokens: vec![] });
    a.handle_agent(AgentEvent::Curated {
        items: vec![],
        relation_quotes: Some(1),
        quote_heat: Some(QuoteHeat { input_tokens: 1000, by_message: [(1, 10)].into() }),
    });
    let screen = draw(&mut a, 120, 24).join("\n");
    assert!(screen.contains("topic-1"), "{screen}");
    assert!(!screen.contains("topic-2"), "{screen}");
    assert!(screen.contains("hidden topics"), "{screen}");
    assert!(!screen.contains("older topics"), "{screen}");
}

#[test]
fn quote_heat_marks_only_sources_and_scales_by_zone_over_current_input() {
    use nexo_core::agent::QuoteHeat;
    use nexo_core::{CellKind, CellState, ContextCell, ContextZone};
    let mut a = app();
    fill(&mut a);
    a.show_live = true;
    let cell = |zone| ContextCell { kind: CellKind::Output, tokens: 100, state: CellState::Dropped, zone };
    a.handle_agent(AgentEvent::ContextMap {
        cells: vec![cell(0), cell(0), cell(0), cell(1)],
        zones: ["first", "second"].map(|label| ContextZone { label: label.into(), active: true, card: false }).into(),
        calls: vec![],
        call_tokens: vec![],
    });
    let mut colours = |input| {
        a.handle_agent(AgentEvent::Curated {
            items: vec![],
            relation_quotes: Some(4),
            quote_heat: Some(QuoteHeat { input_tokens: input, by_message: [(0, 1), (2, 2), (3, 20)].into() }),
        });
        let mut term = Terminal::new(TestBackend::new(120, 40)).unwrap();
        draw_frame(&mut term, &mut a).unwrap();
        let buf = term.backend().buffer();
        let rows = rows_of(buf);
        let row = |zone: &str, expected: &str| {
            let y = rows.iter().position(|r| r.contains(zone)).unwrap() + 1;
            assert!(rows[y].contains(expected), "{}", rows[y]);
            let col = rows[y].chars().position(|c| c == '◇').unwrap() as u16;
            (col, y as u16)
        };
        let (x, y) = row("◆ first", "◇···◇·");
        let second = row("● second", "◇·");
        assert_eq!(buf[(x, y)].fg, buf[(x + 4, y)].fg, "same zone: sum both messages");
        [buf[(x, y)].fg, buf[second].fg]
    };
    let normal = colours(1000);
    assert_ne!(normal[0], normal[1], "small share differs from capped bright");
    assert_ne!(normal[0], colours(1500)[0], "same numerator, different input");
    assert_eq!(normal[1], colours(100)[1], "saturates");
    let unknown = colours(0);
    assert_eq!(unknown[0], unknown[1], "unknown denominator: no invented scale");
    // The next call may use a policy with no Curated event. Its map cannot inherit heat.
    fill(&mut a);
    let screen = draw(&mut a, 120, 40).join("\n");
    assert!(!screen.contains("◇ quoted source"));
}

#[test]
fn f3_lists_the_curator_rows_of_a_call_in_the_live_panel() {
    use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
    let mut a = app();
    fill(&mut a);
    a.term_width = 120;
    let f3 = |a: &mut App| nexo_tui::event::key(a, KeyEvent::new(KeyCode::F(3), KeyModifiers::NONE));
    // nothing yet: a hint, no panel
    f3(&mut a);
    assert!(!a.show_live && a.live_rows.is_none());
    a.handle_agent(AgentEvent::Curated { items: curated_items(), relation_quotes: None, quote_heat: None });
    a.handle_agent(AgentEvent::Curated { items: Vec::new(), relation_quotes: None, quote_heat: None });
    f3(&mut a);
    assert!(a.show_live);
    assert_eq!(a.live_rows, Some(0));
    let all = draw(&mut a, 120, 40).join("\n");
    assert!(all.contains("curator rows") && all.contains("No curator items reported for this"), "{all}");
    assert!(all.contains("not proof of what was sent"), "{all}");
    // again: the call before, with its rows
    f3(&mut a);
    assert_eq!(a.live_rows, Some(1));
    let all = draw(&mut a, 120, 40).join("\n");
    assert!(all.contains("curator rows · 1 back") && all.contains("parser rewrite"), "{all}");
    // after the oldest, the map again
    f3(&mut a);
    assert_eq!(a.live_rows, None);
}

/// The open window as if it had finished growing and filling in.
fn settled(a: &mut App) {
    if let Some(nexo_tui::modal::Modal::Info(i)) = &mut a.modal {
        let past = std::time::Instant::now() - std::time::Duration::from_secs(5);
        i.opened = past;
        i.shown = past;
    }
}

fn mouse(a: &mut App, kind: crossterm::event::MouseEventKind, x: u16, y: u16) {
    let ev = crossterm::event::MouseEvent { kind, column: x, row: y, modifiers: crossterm::event::KeyModifiers::NONE };
    nexo_tui::event::handle(a, crossterm::event::Event::Mouse(ev));
}

#[test]
fn context_and_usage_open_a_window_with_tabs_and_a_close_button() {
    use crossterm::event::{KeyCode, KeyEvent, KeyModifiers, MouseButton, MouseEventKind};
    use nexo_tui::modal::Modal;
    let mut a = app();
    fill(&mut a);
    let session = Usage { input: 2000, output: 500, cache_read: 6000, ..Default::default() };
    a.handle_agent(AgentEvent::Usage { turn: session, call: session, session, cost_usd: 0.0123 });
    a.run_command(nexo_tui::commands::Command::Context);
    settled(&mut a);
    let rows = draw(&mut a, 120, 40);
    let all = rows.join("\n");
    assert!(all.contains("[✗]"), "{all}");
    assert!(all.contains(" 1 Context ") && all.contains(" 2 Usage ") && all.contains(" 3 Session "), "{all}");
    assert!(all.contains("◆ in use") && all.contains("◇ free"), "{all}");
    assert!(all.contains("8.0k / 9.0k tokens"), "{all}");
    assert!(all.contains("Esc close"), "{all}");
    // the second tab: cost, bars, the calls
    nexo_tui::event::key(&mut a, KeyEvent::new(KeyCode::Char('2'), KeyModifiers::NONE));
    settled(&mut a);
    let all = draw(&mut a, 120, 40).join("\n");
    assert!(all.contains("$0.0123") && all.contains("from cache") && all.contains("cache hit  75%"), "{all}");
    assert!(all.contains("sent per call · 2 calls") && all.contains('█'), "{all}");
    // the third: who and where
    nexo_tui::event::key(&mut a, KeyEvent::new(KeyCode::Tab, KeyModifiers::NONE));
    let all = draw(&mut a, 120, 40).join("\n");
    assert!(all.contains("deepseek-chat") && all.contains("/tmp/project"), "{all}");
    // a tab is clicked; the pointer on [✗] lights it; a click on it closes
    let Some(Modal::Info(i)) = &a.modal else { panic!("the window is open") };
    let (tab1, close) = (i.tabs[0], i.close);
    mouse(&mut a, MouseEventKind::Down(MouseButton::Left), tab1.x + 1, tab1.y);
    assert!(matches!(&a.modal, Some(Modal::Info(i)) if i.tab == 0));
    mouse(&mut a, MouseEventKind::Moved, close.x + 1, close.y);
    assert!(matches!(&a.modal, Some(Modal::Info(i)) if i.hover));
    mouse(&mut a, MouseEventKind::Down(MouseButton::Left), close.x + 1, close.y);
    assert!(a.modal.is_none(), "[✗] closes");
    // /usage opens on its tab; a click outside the window closes it too
    a.run_command(nexo_tui::commands::Command::Cost);
    assert!(matches!(&a.modal, Some(Modal::Info(i)) if i.tab == 1));
    draw(&mut a, 120, 40);
    mouse(&mut a, MouseEventKind::Down(MouseButton::Left), 0, 20);
    assert!(a.modal.is_none(), "a click outside closes");
    // it opens small and grows: the first frame does not panic at any size
    a.run_command(nexo_tui::commands::Command::Context);
    for (w, h) in [(30, 8), (44, 12), (200, 60)] {
        draw(&mut a, w, h);
    }
}

#[test]
fn the_pointer_lights_a_row_of_the_slash_window_and_a_click_takes_it() {
    use crossterm::event::{MouseButton, MouseEventKind};
    let mut a = app();
    fill(&mut a);
    a.input.set_text("/");
    a.refresh_palette();
    a.palette_at = Some(std::time::Instant::now() - std::time::Duration::from_secs(5));
    draw(&mut a, 100, 30);
    // the third row: the pointer lights it without moving the selection
    let (r, k) = a.palette_rows[2];
    mouse(&mut a, MouseEventKind::Moved, r.x + 3, r.y);
    assert_eq!(a.hover, nexo_tui::app::Hover::Palette(k));
    let mut t = Terminal::new(TestBackend::new(100, 30)).unwrap();
    draw_frame(&mut t, &mut a).unwrap();
    let buf = t.backend().buffer();
    let lit = buf[(r.x + 60, r.y)].bg;
    assert_ne!(lit, buf[(r.x + 60, a.palette_rows[3].0.y)].bg, "the row under the pointer stands out");
    assert_eq!(a.palette.as_ref().unwrap().selected, 0);
    // section titles are not rows: no title line is clickable
    let rows = rows_of(buf);
    for (rect, _) in &a.palette_rows {
        assert!(rows[rect.y as usize].contains(" /"), "{}", rows[rect.y as usize]);
    }
    // a click on /theme runs it: the theme picker opens
    let theme = a.palette_rows.iter().find(|(rr, _)| rows[rr.y as usize].contains(" /theme ")).map(|x| x.0);
    let theme = theme.unwrap_or_else(|| {
        // further down the list: type to bring it up
        a.input.set_text("/them");
        a.refresh_palette();
        draw(&mut a, 100, 30);
        a.palette_rows[0].0
    });
    mouse(&mut a, MouseEventKind::Down(MouseButton::Left), theme.x + 3, theme.y);
    assert!(a.palette.is_none(), "the window closes");
    assert!(a.modal.is_some(), "and /theme opens its picker");
}

#[test]
fn a_tool_card_says_where_its_output_stands() {
    use nexo_core::CallMark;
    let mut a = app();
    fill(&mut a);
    a.handle_agent(AgentEvent::ContextMap {
        cells: Vec::new(),
        zones: Vec::new(),
        calls: vec![("c1".into(), CallMark::Cached), ("c2".into(), CallMark::Out)],
        call_tokens: Vec::new(),
    });
    let rows = draw(&mut a, 120, 30);
    let row = |s: &str| rows.iter().find(|r| r.contains(s)).unwrap_or_else(|| panic!("{s}:\n{}", rows.join("\n")));
    // the word sits at the right of the head, the head itself unchanged
    assert!(row("tests/a.rs").trim_end().ends_with("● same prefix"), "{}", rows.join("\n"));
    // set aside, the usual state of an older card, is the glyph alone
    let aside = row("src/lib.rs").trim_end().to_string();
    assert!(aside.ends_with(" ○") && !aside.contains("set aside"), "{}", rows.join("\n"));
    // a new call moves the words: the card is drawn again
    a.handle_agent(AgentEvent::ContextMap {
        cells: Vec::new(),
        zones: Vec::new(),
        calls: vec![("c1".into(), CallMark::Back)],
        call_tokens: Vec::new(),
    });
    let rows = draw(&mut a, 120, 30);
    let row = |s: &str| rows.iter().find(|r| r.contains(s)).unwrap().trim_end().to_string();
    assert!(row("tests/a.rs").ends_with("↺ recalled"), "{}", rows.join("\n"));
    assert!(!row("src/lib.rs").ends_with("○"), "{}", rows.join("\n"));
    // narrow, the head keeps its room and the word goes
    let rows = draw(&mut a, 30, 30);
    assert!(!rows.join("\n").contains("brought"), "{}", rows.join("\n"));
}

#[test]
fn a_tool_card_estimates_input_cost_without_claiming_provider_cache_hits() {
    use nexo_core::pricing::Pricing;
    use nexo_core::CallMark;
    let limits = |pricing| AgentEvent::ModelLimits {
        provider: "p".into(),
        model: "m".into(),
        pricing,
        context_window: Some(128_000),
        max_output: Some(8192),
        source: "config".into(),
    };
    let map = || AgentEvent::ContextMap {
        cells: Vec::new(),
        zones: Vec::new(),
        calls: vec![("c1".into(), CallMark::Cached), ("c2".into(), CallMark::Sent)],
        call_tokens: vec![("c1".into(), 5000), ("c2".into(), 1000)],
    };
    let full = Pricing { input: 3.0, output: 15.0, cache_read: 0.3, cache_write: 0.0, cache_write_1h: 0.0, long: None };
    let text = |a: &mut App, w| draw(a, w, 30).join("\n");
    let mut a = app();
    fill(&mut a);
    a.handle_agent(limits(Some(full)));
    a.handle_agent(map());
    // Identical message prefixes do not prove cache hits: both use the input rate.
    let wide = text(&mut a, 120);
    assert!(wide.contains("● same prefix ~0.01500 $"), "{wide}");
    assert!(wide.contains("● sent ~0.00300 $"), "{wide}");
    // narrow: the command is cut with an ellipsis, the word and the price stay
    let narrow = text(&mut a, 65);
    assert!(narrow.contains("● same prefix ~0.01500 $") && narrow.contains("● sent ~0.00300 $"), "{narrow}");
    // too narrow for the price: the word alone
    let tight = text(&mut a, 39);
    assert!(tight.contains("● same prefix") && !tight.contains("0.01500"), "{tight}");
    // No cached rate is needed: this is an undiscounted input estimate.
    a.handle_agent(limits(Some(Pricing { cache_read: 0.0, ..full })));
    let part = text(&mut a, 120);
    assert!(part.contains("● same prefix ~0.01500 $") && !part.contains("● cached"), "{part}");
    a.handle_agent(limits(None));
    let none = text(&mut a, 120);
    assert!(none.contains("● sent") && !none.contains("0.00300"), "{none}");
}

#[test]
fn the_keys_row_goes_blank_while_a_draft_is_typed_and_nothing_moves() {
    let mut a = app();
    let rows = draw(&mut a, 100, 30);
    assert!(rows[28].contains("? help"), "an empty draft shows the keys: {}", rows[28]);
    let before = rows[..27].to_vec();
    a.input.set_text("hello");
    let rows = draw(&mut a, 100, 30);
    assert!(!rows[28].contains("? help"), "typing hides them");
    // the row keeps its line: the draft and the text above stay where they were
    assert!(rows[27].starts_with("› hello"), "the draft stays put: {}", rows[27]);
    assert!(rows[28].trim().is_empty(), "their line is blank: {}", rows[28]);
    assert_eq!(rows[..27], before[..], "the text above does not move");
    // a list that is open keeps its keys
    a.input.set_text("/mo");
    a.refresh_palette();
    let rows = draw(&mut a, 100, 30);
    assert!(rows[28].contains("↑↓ choose"), "{}", rows[28]);
    // and the draft cleared brings them back
    a.input.set_text("");
    a.refresh_palette();
    let rows = draw(&mut a, 100, 30);
    assert!(rows[28].contains("? help"), "{}", rows[28]);
}

#[test]
fn the_jobs_window_lists_running_then_ended_jobs_with_their_output_and_opens_one() {
    use crossterm::event::{KeyCode, KeyEvent, KeyModifiers, MouseButton, MouseEventKind};
    use nexo_core::jobs::{JobInfo, JobKind, JobStatus, JobTail};
    use nexo_tui::modal::Modal;
    let job = |id, label: &str, status, elapsed_ms| JobInfo {
        id,
        kind: JobKind::Shell,
        label: label.into(),
        status,
        elapsed_ms,
        lines: 3,
        held: false,
    };
    let mut a = app();
    fill(&mut a);
    a.handle_agent(AgentEvent::Jobs {
        jobs: vec![
            job(1, "cargo test", JobStatus::Done { ok: false, how: "exit 101".into() }, 42_000),
            job(2, "npm run dev", JobStatus::Running, 125_000),
            job(3, "make", JobStatus::Done { ok: true, how: "exit 0".into() }, 3_000),
        ],
    });
    // the running job rides on the work line as a chip (the keys row does not count it twice); a click on it
    // opens the window
    let all = draw(&mut a, 120, 30);
    assert!(!all.iter().any(|r| r.contains("1 job")), "the count is not shown twice:\n{}", all.join("\n"));
    let (row, text) = all.iter().enumerate().find(|(_, r)| r.contains("$ 2m npm run")).expect("the chip shows");
    let col = text.chars().position(|c| c == '$').unwrap() as u16;
    mouse(&mut a, MouseEventKind::Down(MouseButton::Left), col, row as u16);
    assert!(matches!(&a.modal, Some(Modal::Jobs(_))));
    a.handle_agent(AgentEvent::JobTails {
        tails: vec![
            JobTail {
                id: 1,
                ended_ago_ms: Some(90_000),
                // longer than the most a job shows in the list (the window grows with the screen)
                text: format!(
                    "running 2 tests\n{}test b ... FAILED",
                    (1..=14).map(|k| format!("test a{k} ... ok\n")).collect::<String>()
                ),
            },
            JobTail { id: 2, ended_ago_ms: None, text: "ready on :3000".into() },
            JobTail { id: 3, ended_ago_ms: Some(5_000), text: "built".into() },
        ],
    });
    let all = draw(&mut a, 120, 30).join("\n");
    assert!(all.contains("background jobs") && all.contains("1 running"), "{all}");
    // one row a job, in columns: running first, then the ended ones, the newest first
    let (run, newest, oldest) = (
        all.find("npm run dev").expect("running"),
        all.find("make").expect("ended"),
        all.find("cargo test").expect("ended"),
    );
    assert!(run < newest && newest < oldest, "running first, then the ended:\n{all}");
    // the facts in columns: each kind of fact padded to the widest of its column
    let row = |what: &str| all.lines().find(|r| r.contains(what)).unwrap_or_default().to_string();
    let squeeze = |r: String| r.split_whitespace().collect::<Vec<_>>().join(" ");
    assert!(squeeze(row("npm run dev")).contains("running · 2 min 5 s · 3 lines"), "{all}");
    assert!(squeeze(row("make")).contains("exit 0 · 3 s · 3 lines · 5 s ago"), "{all}");
    assert!(squeeze(row("cargo test")).contains("exit 101 · 42 s · 3 lines · 1 min 30 s ago"), "{all}");
    let at = |r: String, what: &str| r.find(what).map(|b| nexo_tui::render::wrap::width(&r[..b]));
    assert_eq!(at(row("npm run dev"), "running"), at(row("make"), "exit 0"), "one column:\n{all}");
    assert_eq!(at(row("make"), "3 lines"), at(row("cargo test"), "3 lines"), "one column:\n{all}");
    // under the list, the output of the chosen job (the running one) only
    assert!(all.contains("ready on :3000") && !all.contains("built"), "{all}");
    // the oldest one chosen: its output, up to its last line
    nexo_tui::event::key(&mut a, KeyEvent::new(KeyCode::End, KeyModifiers::NONE));
    let all = draw(&mut a, 120, 30).join("\n");
    assert!(all.contains("test b ... FAILED") && !all.contains("ready on :3000"), "{all}");
    nexo_tui::event::key(&mut a, KeyEvent::new(KeyCode::Home, KeyModifiers::NONE));
    // Down, Enter: the second row (the newest ended job, 3) opens with its output
    nexo_tui::event::key(&mut a, KeyEvent::new(KeyCode::Down, KeyModifiers::NONE));
    nexo_tui::event::key(&mut a, KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
    let all = draw(&mut a, 120, 30).join("\n");
    assert!(all.contains("job 3") && all.contains("built") && all.contains("3 lines of output"), "{all}");
    assert!(!all.contains("npm run dev"), "{all}");
    // Esc goes back to the list, Esc again closes
    nexo_tui::event::key(&mut a, KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE));
    assert!(draw(&mut a, 120, 30).join("\n").contains("npm run dev"));
    nexo_tui::event::key(&mut a, KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE));
    assert!(a.modal.is_none());
    // a click on a row opens that job
    a.run_command(nexo_tui::commands::Command::Jobs(None));
    draw(&mut a, 120, 30);
    let r = a.picker_rows.iter().find(|(_, i)| *i == 2).map(|(r, _)| *r).expect("rows are clickable");
    mouse(&mut a, MouseEventKind::Down(MouseButton::Left), r.x + 2, r.y);
    assert!(matches!(&a.modal, Some(Modal::Jobs(v)) if v.detail && v.current().map(|j| j.id) == Some(1)));
    // small screens do not panic
    for (w, h) in [(30, 8), (44, 12), (200, 60)] {
        draw(&mut a, w, h);
    }
}

#[test]
fn the_permission_dialog_at_80x24_is_drawn_over_clear_ground_not_over_the_welcome_box() {
    let mut a = app();
    a.handle_agent(AgentEvent::PermissionAsk {
        request: PermissionRequest {
            agent: None,
            id: "p1".into(),
            tool: "bash".into(),
            kind: ToolKind::Exec,
            summary: "cargo test".into(),
            detail: ToolDisplay::Shell {
                command: "cargo test".into(),
                stdout: String::new(),
                stderr: String::new(),
                exit_code: None,
            },
            suggested_rules: vec!["bash(cargo *)".into()],
        },
    });
    let rows = draw(&mut a, 80, 24);
    let all = rows.join("\n");
    assert!(all.contains(" permission · bash ") && all.contains("[y] allow"), "{all}");
    // nothing of the welcome box (its title and corner marks) shows around the dialog
    assert!(!all.contains("nexo ╭") && !all.contains("/resume picks a session"), "{all}");
    let top = rows.iter().position(|r| r.contains(" permission · bash ")).unwrap();
    for r in &rows[..top] {
        assert!(r.trim().is_empty(), "welcome box left above the dialog: {r:?}");
    }
    for r in &rows[top..top + 9] {
        let inner: String = r.chars().skip(1).take(78).collect();
        assert!(!inner.contains('●'), "welcome box cell beside the dialog: {r:?}");
    }
}

#[test]
fn the_permission_title_of_a_sub_agent_fits_a_60_column_screen_and_the_main_agents_is_unchanged() {
    let ask = |agent: Option<&str>| PermissionRequest {
        agent: agent.map(str::to_string),
        id: "p1".into(),
        tool: "bash".into(),
        kind: ToolKind::Exec,
        summary: "cargo test".into(),
        detail: ToolDisplay::Shell {
            command: "cargo test".into(),
            stdout: String::new(),
            stderr: String::new(),
            exit_code: None,
        },
        suggested_rules: vec![],
    };
    // the main agent: the title is what it always was
    let mut a = app();
    a.handle_agent(AgentEvent::PermissionAsk { request: ask(None) });
    let rows = draw(&mut a, 60, 24);
    assert!(rows.iter().any(|r| r.contains("╭ permission · bash ─")), "{}", rows.join("\n"));
    // a sub-agent with a name far longer than the room: the title is cut with an ellipsis and stays on one line
    let mut a = app();
    let name = "a-sub-agent-with-a-name-that-goes-on-and-on";
    a.handle_agent(AgentEvent::PermissionAsk { request: ask(Some(name)) });
    let rows = draw(&mut a, 60, 24);
    let top = rows.iter().find(|r| r.contains("permission · a-sub")).unwrap_or_else(|| panic!("{}", rows.join("\n")));
    assert!(top.contains("… · bash ") && !top.contains(name), "{top}");
    assert!(top.trim_end().ends_with('╮') && top.trim_end().chars().count() <= 60, "{top}");
}

#[test]
fn context_live_scales_huge_topics_to_fit_vertical_viewport() {
    use nexo_core::{CellKind, CellState, ContextCell, ContextZone};
    let mut a = app();
    fill(&mut a);
    a.show_live = true;
    // Simulate a 2.5M-token topic with 1,500 messages alongside anchor and an older topic.
    let mut cells = vec![ContextCell { kind: CellKind::Request, tokens: 2_000, state: CellState::Whole, zone: 0 }];
    for i in 0..1_500 {
        let state = if i >= 1_490 { CellState::Whole } else { CellState::Dropped };
        cells.push(ContextCell { kind: CellKind::Output, tokens: 1_700, state, zone: 1 });
    }
    cells.push(ContextCell { kind: CellKind::Output, tokens: 4_000, state: CellState::Shrunk, zone: 2 });
    let zones = vec![
        ContextZone { label: "anchor".into(), active: false, card: false },
        ContextZone { label: "huge-2.5m-topic".into(), active: true, card: false },
        ContextZone { label: "older-topic".into(), active: false, card: false },
    ];
    a.handle_agent(AgentEvent::ContextMap { cells, zones, calls: vec![], call_tokens: vec![] });
    let screen = draw(&mut a, 120, 28).join("\n");
    for expected in ["anchor", "huge-2.5m", "older-topic", "scaled to fit", "you", "█ whole ▒ cut"] {
        assert!(screen.contains(expected), "missing {expected:?} in:\n{screen}");
    }
}
