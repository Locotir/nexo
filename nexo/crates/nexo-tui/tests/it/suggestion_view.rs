//! A suggested next message shows alone in the empty input, where the placeholder would be:
//! the placeholder is not drawn over it.

use std::path::PathBuf;

use nexo_core::agent::AgentEvent;
use nexo_tui::{draw_frame, App, TuiOptions};
use ratatui::backend::TestBackend;
use ratatui::style::Color;
use ratatui::Terminal;
use tokio::sync::mpsc;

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
        group_tools: true,
        complete_words: true,
        suggest: true,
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
        session_id: Some("20261106-100000-ab12".into()),
        sessions: vec![],
        skills: vec![],
    };
    let mut a = App::new(opts, tx);
    a.root = false;
    a.handle_agent(AgentEvent::Ready {
        session_id: "20261106-100000-ab12".into(),
        provider: "deepseek".into(),
        model: "deepseek-chat".into(),
        cwd: PathBuf::from("/tmp/project"),
        permission_mode: nexo_core::permission::PermissionMode::Ask,
    });
    a
}

/// The prompt row: the start screen's own key rows may say `ask anything` too.
fn prompt(s: &str) -> &str {
    s.lines().rev().find(|l| l.starts_with('›')).unwrap_or("")
}

fn screen(a: &mut App) -> String {
    draw(a).0
}

/// The screen as text, and the colour of the first cell of `word` on it.
fn draw(a: &mut App) -> (String, impl Fn(&str) -> Color) {
    let mut t = Terminal::new(TestBackend::new(100, 30)).unwrap();
    draw_frame(&mut t, a).unwrap();
    let buf = t.backend().buffer().clone();
    let text = (0..buf.area.height)
        .map(|y| (0..buf.area.width).map(|x| buf[(x, y)].symbol().to_string()).collect::<String>())
        .collect::<Vec<_>>()
        .join("\n");
    let colour = move |word: &str| {
        let rows: Vec<String> = (0..buf.area.height)
            .map(|y| (0..buf.area.width).map(|x| buf[(x, y)].symbol().to_string()).collect())
            .collect();
        let (y, row) = rows.iter().enumerate().rev().find(|(_, r)| r.contains(word)).expect(word);
        let x = row[..row.find(word).unwrap()].chars().count();
        buf[(x as u16, y as u16)].fg
    };
    (text, colour)
}

#[test]
fn a_suggestion_takes_the_placeholder_row_and_the_placeholder_comes_back_without_it() {
    let mut a = app();
    let (s, colour) = draw(&mut a);
    assert!(prompt(&s).contains("ask anything"));
    let placeholder = colour("ask anything");
    a.handle_agent(AgentEvent::Suggestion { text: "Now implement the TODO: parse args.".into() });
    let s = screen(&mut a);
    assert!(s.contains("Now implement the TODO: parse args."), "{s}");
    assert!(!prompt(&s).contains("ask anything"), "{s}");
    assert_eq!(draw(&mut a).1("Now implement"), placeholder, "drawn in the dim of the placeholder");
    a.suggestion = None;
    assert!(prompt(&screen(&mut a)).contains("ask anything"));
}

#[test]
fn tab_and_right_take_the_ghost_text_into_the_draft_on_screen() {
    use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
    for code in [KeyCode::Tab, KeyCode::Right] {
        let mut a = app();
        a.handle_agent(AgentEvent::Suggestion { text: "run the tests".into() });
        let (s, colour) = draw(&mut a);
        assert!(s.contains("run the tests"), "{s}");
        let ghost = colour("run the tests");
        nexo_tui::event::key(&mut a, KeyEvent::new(code, KeyModifiers::NONE));
        assert_eq!(a.input.text(), "run the tests");
        let (s, colour) = draw(&mut a);
        assert_eq!(s.matches("run the tests").count(), 1, "the draft, not the ghost as well: {s}");
        assert_ne!(colour("run the tests"), ghost, "now typed text, no longer dim");
        assert!(!prompt(&s).contains("ask anything"), "{s}");
    }
}
