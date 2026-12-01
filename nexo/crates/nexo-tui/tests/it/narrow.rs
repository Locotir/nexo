use std::path::PathBuf;

use nexo_core::agent::AgentEvent;
use nexo_core::message::Message;
use nexo_core::tool::ToolOutput;
use nexo_tui::ui::rows_of;
use nexo_tui::{draw_frame, App, TuiOptions};
use ratatui::backend::TestBackend;
use ratatui::Terminal;
use tokio::sync::mpsc;

fn app() -> App {
    // the captures must not depend on the other tools' folders in this machine's home
    std::env::set_var("NEXO_COMPAT_HOME", "");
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
        session_id: Some("20261102-100000-ef56".into()),
        sessions: vec![],
        skills: vec![],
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

fn draw(a: &mut App, w: u16, h: u16) -> Vec<String> {
    let mut t = Terminal::new(TestBackend::new(w, h)).unwrap();
    draw_frame(&mut t, a).unwrap();
    rows_of(t.backend().buffer())
}

fn tool(a: &mut App, id: &str, name: &str, summary: &str, ok: bool) {
    a.handle_agent(AgentEvent::ToolCall {
        id: id.into(),
        name: name.into(),
        args: serde_json::json!({ "command": summary }),
        summary: summary.into(),
    });
    a.handle_agent(AgentEvent::ToolStart { id: id.into() });
    let o = if ok {
        ToolOutput::ok("out")
    } else {
        ToolOutput::error("error: something failed with a long message that goes past the narrow width")
    };
    a.handle_agent(AgentEvent::ToolDone { id: id.into(), output: o, elapsed_ms: 1200 });
}

fn working() -> App {
    let mut a = app();
    a.handle_agent(AgentEvent::History { index: 0, message: Message::user("fix the failing test") });
    a.handle_agent(AgentEvent::TurnStart { turn: 1 });
    tool(&mut a, "c3", "bash", "false", false);
    a
}

/// The size of a long draft sits at the right of the rule above the box. The working line on that
/// rule used to be laid out for the whole width, so the size was drawn over its last words and left
/// `Esc inter` (or a lone `·`) behind.
#[test]
fn the_draft_size_on_the_rule_never_cuts_the_working_line() {
    for (w, h) in [(60u16, 20u16), (40, 15)] {
        let mut a = working();
        a.input.set_text(&"word ".repeat(80));
        let rows = draw(&mut a, w, h);
        let rule = rows.iter().find(|r| r.contains("Thinking")).expect("working line").clone();
        assert!(rule.contains("chars"), "{w}x{h}: the size tag is gone\n{}", rows.join("\n"));
        let esc = rule.matches("Esc").count();
        assert_eq!(esc, rule.matches("Esc interrupt").count(), "{w}x{h}: a cut hint {rule:?}");
        assert!(!rule.contains("·  "), "{w}x{h}: a dangling dot {rule:?}");
        assert!(rule.chars().count() <= w as usize, "{w}x{h}: {rule:?}");
    }
}

/// Quiet has no other interrupt hint: keep it whole even when the clock no longer fits.
#[test]
fn activity_prefers_interrupt_to_clock_when_narrow() {
    let mut a = app();
    a.opts.detail = nexo_core::config::Detail::Quiet;
    a.handle_agent(AgentEvent::TurnStart { turn: 1 });
    let rows = draw(&mut a, 30, 15);
    let rule = rows.iter().find(|r| r.contains("Thinking")).expect("working line");
    assert!(rule.contains("Esc interrupt"), "{rule:?}");
    assert!(!rule.contains(" · "), "clock or dangling separator: {rule:?}");
}

/// A long activity is clipped at grapheme boundaries before the overlaid draft counter.
#[test]
fn long_unicode_activity_stays_clear_of_the_tag() {
    let mut a = app();
    a.opts.detail = nexo_core::config::Detail::Quiet;
    a.effort = Some("high".into());
    a.input.set_text(&"draft ".repeat(80));
    a.handle_agent(AgentEvent::Preparing { what: format!("preparing e\u{301}👩‍💻 {}", "界".repeat(80)) });
    let rows = draw(&mut a, 60, 20);
    let rule = rows.iter().find(|r| r.contains("Preparing")).expect("working line");
    assert!(rule.contains("e\u{301}") && rule.contains('👩') && rule.contains('💻'), "{rule:?}");
    assert!(!rule.contains('\u{200d}'), "the terminal must not receive a joiner: {rule:?}");
    assert!(rule.contains('…') && !rule.contains("◆ high") && rule.contains("chars"), "{rule:?}");
    assert!(!rule.contains("Esc") && !rule.contains(" ·  "), "{rule:?}");
}

/// With space, retain the full activity and the original clock, tokens, hint order.
#[test]
fn generous_activity_keeps_all_segments() {
    let mut a = app();
    a.handle_agent(AgentEvent::Preparing { what: "preparing the complete request".into() });
    a.streamed_chars = 400;
    let line = nexo_tui::ui::activity_line(&a, &a.activity().unwrap(), 100);
    let text: String = line.spans.iter().map(|s| s.content.as_ref()).collect();
    assert!(text.contains("Preparing the complete request"), "{text:?}");
    let clock = text.find("0s").expect("clock");
    let tokens = text.find("↓ 100 tok").expect("tokens");
    let esc = text.find("Esc interrupt").expect("hint");
    assert!(clock < tokens && tokens < esc, "{text:?}");
}

/// Tiny widths show the activity, not a broken spinner or an invented shortcut.
#[test]
fn tiny_activity_does_not_leave_shortcut_fragments() {
    let a = app();
    for w in 1..=20 {
        let line = nexo_tui::ui::activity_line(&a, "Thinking", w);
        let text: String = line.spans.iter().map(|s| s.content.as_ref()).collect();
        assert!(!text.contains("Esc") && !text.contains('·'), "{w}: {text:?}");
        if (2..6).contains(&w) {
            assert!(text.starts_with('T'), "{w}: {text:?}");
        }
    }
}

/// A folded result that hides a single row said `1 more lines`.
#[test]
fn a_fold_hiding_one_row_says_line_not_lines() {
    let mut a = working();
    let all = draw(&mut a, 24, 10).join("\n");
    assert!(all.contains("1 more line") && !all.contains("1 more lines"), "{all}");
}

/// At 24x10 the scrollbar column overwrote a corner of the welcome card.
#[test]
fn the_scrollbar_never_overwrites_the_welcome_card() {
    let mut a = app();
    let rows = draw(&mut a, 24, 10);
    let all = rows.join("\n");
    let top: Vec<&String> =
        rows.iter().filter(|r| r.trim_start().starts_with('│') || r.trim_start().starts_with('╰')).collect();
    assert!(top.len() >= 3, "no card\n{all}");
    for r in top {
        // the last column is the scrollbar; the card's edge is the one just left of it
        let edge = r.chars().nth(22).unwrap();
        assert!("│╮╯".contains(edge), "card edge hit: {r:?}\n{all}");
    }
}

#[test]
fn assigned_session_name_outranks_the_optional_status_pieces() {
    use nexo_core::{ProviderConfig, Usage};
    use nexo_tui::app::HintHit;
    use std::time::Instant;

    let mut a = app();
    let mut provider = ProviderConfig::new("openai-chat", "https://example.invalid", None);
    provider.login = Some("codex".into());
    a.opts.providers = vec![(a.provider.clone(), provider)];
    a.session_title = "A notably long assigned session name".into();
    a.branch = Some("feature-branch".into());
    a.effort = Some("high".into());
    a.cost = 0.0123;
    a.session_usage = Usage { input: 1000, output: 200, ..Default::default() };
    a.busy = true;
    a.turn_started = Some(Instant::now());
    a.handle_agent(AgentEvent::Context {
        view_tokens: 4000,
        history_tokens: 5000,
        history_bytes: 20000,
        view_bytes: 16000,
        messages_in_view: 2,
        messages_total: 5,
        policy: "curator".into(),
        note: None,
        label: "curator".into(),
        detail: None,
    });
    for w in [40, 60, 80, 120, 200, 300] {
        let rows = draw(&mut a, w, 24);
        let row = rows.iter().find(|r| r.trim_start().starts_with("nexo")).unwrap();
        assert!(row.contains("A notably long"), "{w}: {row:?}");
        assert!(row.contains("ask"), "{w}: {row:?}");
        if w >= 60 {
            assert!(row.contains(&a.session_title), "{w}: {row:?}");
        }
        if w == 40 {
            assert!(row.contains('…') && !row.contains("API value"), "{row:?}");
        }
        // the value piece ("≈$0.0123 API value", a login provider with a cost) is dropped first:
        // it never shows while the billed-token piece is gone, and it is absent when the bar is tight
        if row.contains("API value") {
            assert!(row.contains("billed"), "{w}: value kept but billed dropped: {row:?}");
        }
        if w <= 120 {
            assert!(!row.contains("API value"), "{w}: value should yield to the name: {row:?}");
        }
        if w == 300 {
            assert!(row.contains("≈$0.0123 API value") && row.contains("billed"), "{row:?}");
        }
        let hit = a.hint_hits.iter().find(|(_, h)| *h == HintHit::Session).expect("session hit").0;
        assert_eq!(hit.x + hit.width, w);
        assert_eq!(hit.y as usize, rows.iter().position(|r| std::ptr::eq(r, row)).unwrap());
    }
}

/// The working dots count 1, 2, 3 on the beat and the line never changes width; with the animations off they
/// stand at three.
#[test]
fn the_working_dots_cycle_and_keep_the_width() {
    let mut a = app();
    a.opts.animations = true;
    for w in [40usize, 80, 160] {
        let mut seen = std::collections::BTreeSet::new();
        let mut widths = std::collections::BTreeSet::new();
        for beat in 0..18 {
            a.spinner = beat;
            let line = nexo_tui::ui::activity_line(&a, "Thinking", w);
            let t: String = line.spans.iter().map(|s| s.content.as_ref()).collect();
            let at = t.find("Thinking").unwrap() + "Thinking".len();
            seen.insert(t[at..at + 3].trim_end().to_string());
            widths.insert(t.chars().count());
            assert!(t[at + 3..].starts_with(' ') || t[at + 3..].starts_with('─'), "{w}: {t}");
        }
        assert_eq!(seen.len(), 3, "{w}: {seen:?}");
        assert!(seen.contains(".") && seen.contains("..") && seen.contains("..."), "{w}: {seen:?}");
        assert_eq!(widths.len(), 1, "{w}: width jumps: {widths:?}");
    }
    a.opts.animations = false;
    for beat in 0..18 {
        a.spinner = beat;
        let t: String =
            nexo_tui::ui::activity_line(&a, "Thinking", 80).spans.iter().map(|s| s.content.as_ref()).collect();
        assert!(t.contains("Thinking..."), "{t}");
    }
}
