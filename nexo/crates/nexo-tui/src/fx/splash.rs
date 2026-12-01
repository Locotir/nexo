//! The startup splash: `n e x o` typed in 420 ms with a growing trail, over by `END_MS`. Any key ends it at
//! once. Pure function of the elapsed ms; off (never drawn) without motion, on resume or off a terminal: the
//! caller decides with `wanted`.

use ratatui::style::Modifier;
use ratatui::style::Style;
use ratatui::text::{Line, Span};

use crate::theme::Theme;

pub const TYPE_MS: u64 = 420;
pub const COOL_MS: u64 = 120;
/// The hard end: under 600 ms.
pub const END_MS: u64 = 600;
/// One tick of the trail.
pub const TICK_MS: u64 = 50;
const WORD: [&str; 4] = ["n", "e", "x", "o"];

/// Whether a splash should play at all.
pub fn wanted(motion: bool, is_tty: bool, resuming: bool) -> bool {
    motion && is_tty && !resuming
}

/// Still playing at `ms`, and not cut by a key.
pub fn alive(ms: u64, cut: bool) -> bool {
    !cut && ms < END_MS
}

/// Letters shown at `ms` (0..=4).
pub fn shown(ms: u64) -> usize {
    ((ms.min(TYPE_MS) * WORD.len() as u64).div_ceil(TYPE_MS) as usize).min(WORD.len())
}

/// Trail cells at `ms`: one per tick, at most eight.
pub fn trail(ms: u64) -> usize {
    ((ms / TICK_MS) as usize).min(8)
}

/// The splash line at `ms`: letters (accent, bold; `dim` for the last `COOL_MS`) then the `▏` trail in `dim2`.
pub fn line(ms: u64, th: &Theme) -> Line<'static> {
    let cool = ms >= END_MS - COOL_MS;
    let word = Style::new().fg(if cool { th.dim } else { th.accent }).add_modifier(Modifier::BOLD);
    let mut v: Vec<Span<'static>> = Vec::with_capacity(8);
    for (i, l) in WORD.iter().enumerate() {
        if i < shown(ms) {
            v.push(Span::styled(*l, word));
            v.push(Span::raw(" "));
        }
    }
    if ms < TYPE_MS {
        v.push(Span::styled("▏", Style::new().fg(th.dim2)));
    }
    Line::from(v)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn text(l: &Line<'static>) -> String {
        l.spans.iter().map(|s| s.content.as_ref()).collect()
    }

    #[test]
    fn letters_appear_then_settle() {
        let t = Theme::nexo();
        assert_eq!(text(&line(0, &t)), "▏");
        assert!(text(&line(210, &t)).starts_with("n e "));
        assert_eq!(text(&line(500, &t)), "n e x o ");
        assert_eq!(line(550, &t).spans[0].style.fg, Some(t.dim));
        assert_eq!(line(300, &t).spans[0].style.fg, Some(t.accent));
    }

    #[test]
    fn skippable_and_bounded() {
        assert!(alive(0, false));
        assert!(!alive(0, true));
        assert!(!alive(END_MS, false));
        const { assert!(END_MS < 600 + 1 && TYPE_MS + COOL_MS <= END_MS) };
    }

    #[test]
    fn off_without_motion_tty_or_on_resume() {
        assert!(wanted(true, true, false));
        assert!(!wanted(false, true, false));
        assert!(!wanted(true, false, false));
        assert!(!wanted(true, true, true));
    }

    #[test]
    fn trail_grows() {
        assert_eq!(trail(0), 0);
        assert_eq!(trail(120), 2);
        assert_eq!(trail(5_000), 8);
    }
}
