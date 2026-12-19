//! The look shared by the windows: a dim backdrop, keys in a row of their own, a small
//! empty state.

use std::path::PathBuf;

use nexo_tui::commands::Command;
use nexo_tui::ui::rows_of;
use nexo_tui::{draw_frame, App, TuiOptions};
use ratatui::backend::TestBackend;
use ratatui::Terminal;
use tokio::sync::mpsc;

/// The name and version the welcome card shows.
const SHOWN: &str = concat!("nexo ", env!("CARGO_PKG_VERSION"));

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
        suggest: false,
        hints: true,
        keys: Default::default(),
        status_line: vec![],
        status_command: String::new(),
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
        vim: false,
        prompt: None,
        session_id: Some("20261027-120000-ab12".into()),
        sessions: vec![],
        skills: vec![],
    };
    let mut a = App::new(opts, tx);
    a.root = false;
    a
}

fn draw(a: &mut App, w: u16, h: u16) -> Vec<String> {
    let mut t = Terminal::new(TestBackend::new(w, h)).unwrap();
    draw_frame(&mut t, a).unwrap();
    rows_of(t.backend().buffer())
}

#[test]
fn help_names_the_version_in_its_title() {
    for (w, h) in [(60, 24), (100, 32)] {
        let mut a = app();
        a.run_command(Command::Help);
        let text = draw(&mut a, w, h).join("\n");
        assert!(text.contains(&format!(" help · {SHOWN} ")), "{w}x{h}\n{text}");
    }
}

#[test]
fn an_empty_jobs_window_is_small_and_keeps_its_keys_in_their_own_row() {
    let mut a = app();
    a.run_command(Command::Jobs(None));
    let rows = draw(&mut a, 60, 24);
    let top = rows.iter().position(|r| r.contains("background jobs")).unwrap();
    let bottom = usize::from(a.dialog_size.modal.drawn.bottom()) - 1;
    assert!(bottom - top <= 7, "a box for one line of text\n{}", rows.join("\n"));
    let title = &rows[top];
    assert!(!title.contains("Enter opens") && title.contains('╮'), "{title:?}");
    let all = rows.join("\n");
    assert!(all.contains("No background jobs") && all.contains("Esc"), "{all}");
}

#[test]
fn the_theme_picker_leaves_the_chat_in_sight() {
    for cmd in [Command::Theme(None), Command::Model(None)] {
        let mut a = app();
        a.run_command(cmd.clone());
        let text = draw(&mut a, 140, 40).join("\n");
        assert!(text.contains(SHOWN), "{cmd:?}: the screen behind the picker is not wiped\n{text}");
    }
}

#[test]
fn windows_preserve_the_welcome_card_and_dim_it_except_for_theme_preview() {
    use ratatui::style::Modifier;
    for cmd in [Command::Jobs(None), Command::Model(None), Command::Context, Command::Theme(None)] {
        let mut a = app();
        let mut t = Terminal::new(TestBackend::new(140, 40)).unwrap();
        draw_frame(&mut t, &mut a).unwrap();
        let before = t.backend().buffer().clone();
        a.run_command(cmd.clone());
        draw_frame(&mut t, &mut a).unwrap();
        let after = t.backend().buffer();
        let r = a.dialog_size.modal.drawn;
        assert!(!r.is_empty());
        let mut checked = 0;
        let t = a.transcript_area;
        for y in t.top()..t.bottom() {
            for x in t.left()..t.right() {
                if (r.left()..r.right()).contains(&x) && (r.top()..r.bottom()).contains(&y) {
                    continue;
                }
                let c = &before[(x, y)];
                if matches!(c.symbol(), "╭" | "─" | "╮") {
                    let bg = &after[(x, y)];
                    assert_eq!(bg.symbol(), c.symbol(), "{cmd:?} at {x},{y}");
                    let dim = cmd != Command::Theme(None) || c.modifier.contains(Modifier::DIM);
                    assert_eq!(bg.modifier.contains(Modifier::DIM), dim, "{cmd:?}");
                    checked += 1;
                }
            }
        }
        assert!(checked > 0, "{cmd:?}");
    }
}

#[test]
fn a_short_palette_dims_the_strip_beside_the_list() {
    let mut a = app();
    a.input.set_text("/");
    a.refresh_palette();
    let mut t = Terminal::new(TestBackend::new(160, 12)).unwrap();
    draw_frame(&mut t, &mut a).unwrap();
    let r = a.dialog_size.palette.drawn;
    let text = a.transcript_area;
    assert!(!r.is_empty() && r.top() - text.top() < 5 && r.right() < text.right());
    let cell = &t.backend().buffer()[(r.right(), r.top())];
    assert!(cell.modifier.contains(ratatui::style::Modifier::DIM));
}
