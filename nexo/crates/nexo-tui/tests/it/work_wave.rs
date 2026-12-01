//! The rule over the draft while the agent works: nothing on it moves; only the clock text changes.

use std::path::PathBuf;
use std::time::{Duration, Instant};

use nexo_core::agent::AgentEvent;
use nexo_tui::{draw_frame, App, TuiOptions};
use ratatui::backend::TestBackend;
use ratatui::buffer::Buffer;
use ratatui::style::Style;
use ratatui::Terminal;
use tokio::sync::mpsc;

fn app(theme: &str, animations: bool) -> (App, Instant) {
    let (tx, _rx) = mpsc::unbounded_channel();
    let opts = TuiOptions {
        cwd: PathBuf::from("/tmp/project"),
        provider: "deepseek".into(),
        model: "deepseek-chat".into(),
        theme: theme.into(),
        animations,
        detail: nexo_core::config::Detail::Full,
        figure: nexo_core::config::Figure::Galaxy,
        home_stars: true,
        bursts: true,
        ..TuiOptions::default()
    };
    let mut a = App::new(opts, tx);
    a.root = false;
    let t0 = Instant::now();
    a.fx.clock = Some(t0);
    a.handle_agent(AgentEvent::TurnStart { turn: 1 });
    (a, t0)
}

fn draw(a: &mut App, w: u16, ms_in: u64, t0: Instant) -> Buffer {
    a.fx.clock = Some(t0 + Duration::from_millis(ms_in));
    let mut t = Terminal::new(TestBackend::new(w, 24)).unwrap();
    draw_frame(&mut t, a).unwrap();
    t.backend().buffer().clone()
}

/// The work line's cells with their styles, the clock digits blanked (they are the only thing allowed to change).
fn work_line(b: &Buffer) -> Vec<(String, Style)> {
    let y = (0..b.area.height)
        .find(|y| {
            (0..b.area.width).map(|x| b[(x, *y)].symbol().to_string()).collect::<String>().contains("Esc interrupt")
        })
        .expect("the work line");
    (0..b.area.width)
        .map(|x| {
            let c = &b[(x, y)];
            let sym = if c.symbol().chars().all(|ch| ch.is_ascii_digit() || ch == '.' || ch == 's') {
                " "
            } else {
                c.symbol()
            };
            (sym.to_string(), c.style())
        })
        .collect()
}

#[test]
fn two_frames_a_third_of_a_second_apart_have_identical_styles() {
    for w in [80u16, 200] {
        let (mut a, t0) = app("dark", true);
        // the first frame notes the turn's start; the one-shot rise is over well before 5 s
        draw(&mut a, w, 0, t0);
        let first = work_line(&draw(&mut a, w, 5000, t0));
        let second = work_line(&draw(&mut a, w, 5300, t0));
        assert_eq!(first, second, "{w}: nothing loops on the line");
        let third = work_line(&draw(&mut a, w, 7700, t0));
        assert_eq!(first, third);
    }
}

#[test]
fn the_rule_after_the_words_is_one_plain_colour() {
    for (theme, animations) in [("dark", true), ("dark", false), ("mono", true), ("mono", false)] {
        let (mut a, t0) = app(theme, animations);
        let line = work_line(&draw(&mut a, 120, 5000, t0));
        let tail: Vec<_> = line.iter().rev().take_while(|(s, _)| s == "─").collect();
        assert!(tail.len() > 40, "{theme} {animations}: a long plain rule");
        assert!(tail.iter().all(|(_, st)| *st == tail[0].1), "{theme} {animations}: one style all along");
    }
}
