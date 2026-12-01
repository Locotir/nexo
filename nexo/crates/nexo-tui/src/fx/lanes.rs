//! Sub-agent lane: a spinner, a 14-cell bar with a 3-cell comet and "working" dots. Pure function of
//! `(ms, lane index, done, motion)`. Rides the beat tick (12 fps): the comet moves one cell per beat.

use ratatui::style::{Color, Modifier, Style};
use ratatui::text::Span;

use crate::theme::Theme;

pub const CELLS: usize = 14;
pub const COMET: usize = 3;
/// Ms per comet cell.
pub const STEP_MS: u64 = 60;
pub const DOTS_MS: u64 = 400;

/// Where the comet head sits: `(ms / 60 + idx * 5) % (cells + 8)`; lanes are offset so they do not sync.
pub fn head(ms: u64, idx: usize) -> usize {
    ((ms / STEP_MS) as usize + idx * 5) % (CELLS + 8)
}

/// The lane colour: accent, accent2, warn in turn.
pub fn lane_colour(idx: usize, th: &Theme) -> Color {
    [th.accent, th.accent2, th.warn][idx % 3]
}

/// The bar: `▰` for the comet, `▱` in `dim2` for the rest; solid `━` when done or without motion.
pub fn bar(ms: u64, idx: usize, done: bool, motion: bool, th: &Theme) -> Vec<Span<'static>> {
    let lane = lane_colour(idx, th);
    if done || !motion {
        let c = if done { th.success } else { lane };
        return vec![Span::styled("━".repeat(CELLS), Style::new().fg(c))];
    }
    let h = head(ms, idx) as i64;
    (0..CELLS as i64)
        .map(|i| {
            if (h - COMET as i64) < i && i <= h {
                Span::styled("▰", Style::new().fg(lane))
            } else {
                Span::styled("▱", Style::new().fg(th.dim2))
            }
        })
        .collect()
}

/// `trabajando`, with 0..=3 dots; the final word without motion or when done.
pub fn label(ms: u64, done: bool, motion: bool) -> &'static str {
    if done {
        return "listo";
    }
    if !motion {
        return "trabajando";
    }
    ["trabajando", "trabajando.", "trabajando..", "trabajando..."][(ms / DOTS_MS) as usize % 4]
}

/// The check that ends a lane, bold success.
pub fn done_mark(th: &Theme) -> Span<'static> {
    Span::styled("✔", Style::new().fg(th.success).add_modifier(Modifier::BOLD))
}

/// A lane needs frames only while a sub-agent runs and the motion is on; a finished lane is still.
pub fn alive(running: bool, motion: bool) -> bool {
    running && motion
}

#[cfg(test)]
mod tests {
    use super::*;

    fn s(v: &[Span<'static>]) -> String {
        v.iter().map(|x| x.content.as_ref()).collect()
    }

    #[test]
    fn comet_moves_and_lanes_differ() {
        let t = Theme::nexo();
        let a = s(&bar(0, 0, false, true, &t));
        let b = s(&bar(STEP_MS * 4, 0, false, true, &t));
        assert_ne!(a, b);
        assert_ne!(s(&bar(100, 0, false, true, &t)), s(&bar(100, 1, false, true, &t)));
        assert_eq!(b.chars().count(), CELLS);
        assert_eq!(b.chars().filter(|c| *c == '▰').count(), COMET);
    }

    #[test]
    fn done_and_reduced_are_solid() {
        let t = Theme::nexo();
        assert_eq!(s(&bar(10, 0, true, true, &t)), "━".repeat(CELLS));
        assert_eq!(bar(10, 0, true, true, &t)[0].style.fg, Some(t.success));
        assert_eq!(bar(10, 1, false, false, &t)[0].style.fg, Some(t.accent2));
        assert_eq!(label(0, true, true), "listo");
        assert_eq!(label(900, false, false), "trabajando");
        assert_eq!(label(DOTS_MS * 2, false, true), "trabajando..");
    }

    #[test]
    fn no_frames_when_finished_or_still() {
        assert!(alive(true, true));
        assert!(!alive(false, true));
        assert!(!alive(true, false));
    }
}
