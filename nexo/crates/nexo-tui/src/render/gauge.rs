//! The status bar's context gauge in three parts: the cached prefix of the last call, what it
//! sent fresh, and what the curator kept out of the view, against the window (or the whole
//! history when that is larger).

use ratatui::style::Style;

use crate::theme::Theme;
use crate::ui::Seg;

/// Tokens of the last call by where they stand.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Split {
    pub cached: u64,
    pub fresh: u64,
    /// In the history, left out of the view.
    pub out: u64,
}

/// How many of `cells` each part takes: `(cached, fresh, out)`. What the call sent is measured against
/// the window (never against the whole history: a long history kept out of the view would shrink a
/// nearly full gauge to a sliver); what the view left out only fills the track that is left. A part
/// with tokens gets at least one cell while there is room; the three never add up to more than `cells`.
pub fn cells_of(s: Split, den: u64, cells: usize) -> (usize, usize, usize) {
    let den = den.max(s.cached + s.fresh).max(1);
    let cell = |n: u64| ((n as f64 / den as f64) * cells as f64).round() as usize;
    let mut c = [cell(s.cached), cell(s.fresh), 0];
    for (i, n) in [s.cached, s.fresh].into_iter().enumerate() {
        if n > 0 && c[i] == 0 {
            c[i] = 1;
        }
    }
    while c[0] + c[1] > cells {
        let big = if c[0] >= c[1] { 0 } else { 1 };
        c[big] -= 1;
    }
    let room = cells - c[0] - c[1];
    if s.out > 0 {
        c[2] = cell(s.out).max(1).min(room);
    }
    (c[0], c[1], c[2])
}

/// The gauge as coloured pieces of exactly `cells` cells: cached `━` in the cool token, fresh `━`
/// in `colour` (the level colour), out `─` dim, the rest the track.
pub fn stacked(theme: &Theme, s: Split, den: u64, cells: usize, colour: ratatui::style::Color) -> Vec<Seg> {
    let (c, f, o) = cells_of(s, den, cells);
    let track = crate::motion::fade(theme, theme.bar_bg, theme.border, 0.7);
    let rest = cells - c - f - o;
    let parts = [("━", c, theme.info), ("━", f, colour), ("─", o, theme.dim), ("━", rest, track)];
    parts
        .into_iter()
        .filter(|(_, n, _)| *n > 0)
        .map(|(ch, n, col)| Seg { text: ch.repeat(n), style: Style::default().fg(col) })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parts_fill_at_most_the_gauge() {
        let (c, f, o) = cells_of(Split { cached: 60, fresh: 30, out: 10 }, 100, 8);
        assert_eq!(c + f + o, 8);
        assert!(c > f && f >= o);
    }

    #[test]
    fn small_parts_stay_visible() {
        let (c, f, o) = cells_of(Split { cached: 1000, fresh: 1, out: 1 }, 100_000, 8);
        assert_eq!((c, f, o), (1, 1, 1));
    }

    #[test]
    fn history_left_out_never_shrinks_what_was_sent() {
        // 90% of the window sent, eight windows of history kept out: the gauge reads 90%, not a sliver
        let (c, f, o) = cells_of(Split { cached: 800_000, fresh: 100_000, out: 8_000_000 }, 1_000_000, 8);
        assert_eq!((c, f), (6, 1));
        assert_eq!(o, 1, "the left-out part only takes the track that is left");
        let (c, f, o) = cells_of(Split { cached: 50, fresh: 50, out: 100 }, 100, 8);
        assert_eq!((c, f, o), (4, 4, 0));
    }

    #[test]
    fn stacked_is_always_exactly_the_width() {
        let t = Theme::dark();
        for s in [Split::default(), Split { cached: 5, fresh: 5, out: 5 }, Split { cached: 99, fresh: 1, out: 0 }] {
            let segs = stacked(&t, s, 100, 8, t.success);
            let n: usize = segs.iter().map(|g| g.text.chars().count()).sum();
            assert_eq!(n, 8);
        }
    }
}
