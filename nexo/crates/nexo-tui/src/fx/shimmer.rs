//! Colour on text that is already in the buffer: a shimmer sweep (a soft band of light crossing a span from
//! left to right, then a pause) and a static gradient. Both are pure functions of the time they are asked
//! about, touch only the foreground of the cells of `area` that hold a glyph, never move a cell and allocate
//! nothing. Colours go through `motion::fade`, so a truecolor theme blends smoothly, a 256-colour theme steps
//! between palette entries and a 16-colour one switches half way. With the motion off or a mono theme they do
//! nothing (the text keeps its own colour); a mono theme may use `bold_band` for a colourless cue.

use ratatui::buffer::Buffer;
use ratatui::layout::Rect;
use ratatui::style::{Color, Modifier};

use crate::motion::fade;
use crate::theme::Theme;

/// One pass of the band plus the pause before the next one. Ambient: draw it on the beat (12 fps), not at 60.
pub const PERIOD_MS: u64 = 2200;
/// How long the band takes to cross; the rest of the period is the pause.
pub const SWEEP_MS: u64 = 1300;
/// Half width of the band in cells (the glow falls to nothing this far from the head).
pub const BAND: f32 = 5.0;

/// How lit the cell `x` (0-based) of a span `len` cells wide is `ms` after the start: 0..1, 0 in the pause.
/// The band is a raised cosine, so it has no hard edge.
pub fn level(x: u16, len: u16, ms: u64) -> f32 {
    let phase = ms % PERIOD_MS;
    if phase >= SWEEP_MS || len == 0 {
        return 0.0;
    }
    let p = phase as f32 / SWEEP_MS as f32;
    let head = -BAND + p * (len as f32 + 2.0 * BAND);
    let d = (x as f32 - head).abs() / BAND;
    if d >= 1.0 {
        0.0
    } else {
        0.5 + 0.5 * (d * std::f32::consts::PI).cos()
    }
}

/// Whether the shimmer is inside its sweep (the frames where it changes anything); the pause is free.
pub fn active(ms: u64) -> bool {
    ms % PERIOD_MS < SWEEP_MS
}

/// Sweeps the band over the glyph cells of `area` (one row or more; every row shares the same head, so a
/// wrapped paragraph shimmers as one) from `base` to `lit`. Returns whether it painted anything.
pub fn sweep(buf: &mut Buffer, area: Rect, theme: &Theme, base: Color, lit: Color, ms: u64, on: bool) -> bool {
    if !on || theme.mono || !active(ms) {
        return false;
    }
    let area = area.intersection(buf.area);
    let mut any = false;
    for y in area.y..area.y.saturating_add(area.height) {
        for x in 0..area.width {
            let k = level(x, area.width, ms);
            if k <= 0.01 {
                continue;
            }
            let Some(cell) = buf.cell_mut((area.x + x, y)) else { continue };
            if cell.symbol().trim().is_empty() {
                continue;
            }
            cell.fg = fade(theme, base, lit, k);
            any = true;
        }
    }
    any
}

/// A colourless version of the sweep for a mono theme: the cell under the head turns bold.
pub fn bold_band(buf: &mut Buffer, area: Rect, ms: u64, on: bool) -> bool {
    if !on || !active(ms) {
        return false;
    }
    let area = area.intersection(buf.area);
    let mut any = false;
    for y in area.y..area.y.saturating_add(area.height) {
        for x in 0..area.width {
            if level(x, area.width, ms) < 0.8 {
                continue;
            }
            let Some(cell) = buf.cell_mut((area.x + x, y)) else { continue };
            if !cell.symbol().trim().is_empty() {
                cell.modifier.insert(Modifier::BOLD);
                any = true;
            }
        }
    }
    any
}

/// The colour of cell `i` of `n` on a gradient from `from` to `to`.
pub fn gradient_at(theme: &Theme, from: Color, to: Color, i: u16, n: u16) -> Color {
    let t = if n <= 1 { 0.0 } else { i as f32 / (n - 1) as f32 };
    fade(theme, from, to, t)
}

/// Paints a left-to-right gradient on the glyph cells of one row `area` (use it on a title or a banner once,
/// it needs no clock). Nothing under a mono theme or with the motion off, so plain text stays plain.
pub fn gradient(buf: &mut Buffer, area: Rect, theme: &Theme, from: Color, to: Color, on: bool) -> bool {
    if !on || theme.mono {
        return false;
    }
    let area = area.intersection(buf.area);
    let mut any = false;
    for y in area.y..area.y.saturating_add(area.height) {
        for x in 0..area.width {
            let Some(cell) = buf.cell_mut((area.x + x, y)) else { continue };
            if cell.symbol().trim().is_empty() {
                continue;
            }
            cell.fg = gradient_at(theme, from, to, x, area.width);
            any = true;
        }
    }
    any
}

#[cfg(test)]
mod tests {
    use super::*;
    use ratatui::style::Style;

    fn row(text: &str) -> (Buffer, Rect) {
        let area = Rect::new(0, 0, text.chars().count() as u16, 1);
        let mut buf = Buffer::empty(area);
        buf.set_string(0, 0, text, Style::default().fg(Color::Rgb(100, 100, 100)));
        (buf, area)
    }

    fn lit_cells(buf: &Buffer, area: Rect) -> String {
        (0..area.width)
            .map(|x| if buf.cell((x, 0)).unwrap().fg != Color::Rgb(100, 100, 100) { '#' } else { '.' })
            .collect()
    }

    #[test]
    fn the_band_is_soft_and_moves_right() {
        let mut heads = Vec::new();
        for ms in [300u64, 500, 800, 1100] {
            let best = (0..40u16).max_by(|a, b| level(*a, 40, ms).total_cmp(&level(*b, 40, ms))).unwrap();
            heads.push(best);
            assert!(level(best, 40, ms) > 0.9);
        }
        assert!(heads.windows(2).all(|w| w[0] < w[1]), "{heads:?}");
        assert!(level(0, 40, ms_of_pause()) == 0.0);
    }

    fn ms_of_pause() -> u64 {
        SWEEP_MS + 100
    }

    #[test]
    fn the_sweep_lights_a_few_cells_and_repeats() {
        let theme = Theme::nexo();
        let (mut buf, area) = row("a long line of assistant text here");
        assert!(sweep(&mut buf, area, &theme, Color::Rgb(100, 100, 100), Color::Rgb(255, 255, 255), 650, true));
        let s = lit_cells(&buf, area);
        let n = s.matches('#').count();
        assert!((3..=11).contains(&n), "{s}");
        let (mut again, area) = row("a long line of assistant text here");
        sweep(&mut again, area, &theme, Color::Rgb(100, 100, 100), Color::Rgb(255, 255, 255), 650 + PERIOD_MS, true);
        assert_eq!(lit_cells(&again, area), s);
    }

    #[test]
    fn nothing_in_the_pause_off_or_mono() {
        let theme = Theme::nexo();
        let (mut buf, area) = row("text that waits");
        let (b, l) = (Color::Rgb(100, 100, 100), Color::Rgb(255, 255, 255));
        assert!(!sweep(&mut buf, area, &theme, b, l, ms_of_pause(), true));
        assert!(!sweep(&mut buf, area, &theme, b, l, 500, false));
        assert!(!sweep(&mut buf, area, &Theme::mono(), b, l, 500, true));
        assert!(!gradient(&mut buf, area, &Theme::mono(), b, l, true));
        assert!(!gradient(&mut buf, area, &theme, b, l, false));
        assert_eq!(lit_cells(&buf, area), ".".repeat(15));
    }

    #[test]
    fn spaces_keep_their_colour() {
        let theme = Theme::nexo();
        let (mut buf, area) = row("ab      cd");
        gradient(&mut buf, area, &theme, Color::Rgb(0, 0, 0), Color::Rgb(255, 255, 255), true);
        assert_eq!(buf.cell((3, 0)).unwrap().fg, Color::Rgb(100, 100, 100));
        assert_ne!(buf.cell((9, 0)).unwrap().fg, Color::Rgb(100, 100, 100));
    }

    #[test]
    fn the_gradient_runs_from_one_end_to_the_other() {
        let theme = Theme::nexo();
        let (a, b) = (Color::Rgb(0, 0, 0), Color::Rgb(200, 100, 50));
        assert_eq!(gradient_at(&theme, a, b, 0, 11), a);
        assert_eq!(gradient_at(&theme, a, b, 10, 11), b);
        assert_eq!(gradient_at(&theme, a, b, 5, 11), Color::Rgb(100, 50, 25));
        assert_eq!(gradient_at(&theme, a, b, 0, 1), a);
    }

    #[test]
    fn a_256_colour_theme_steps_between_palette_entries() {
        let theme = Theme::nexo();
        let (a, b) = (Color::Indexed(16), Color::Indexed(231));
        let mid = gradient_at(&theme, a, b, 5, 11);
        assert!(matches!(mid, Color::Indexed(_)));
        assert_ne!(mid, a);
        assert_ne!(mid, b);
    }

    #[test]
    fn the_mono_cue_is_bold() {
        let (mut buf, area) = row("mono text goes bold here");
        assert!(bold_band(&mut buf, area, 650, true));
        assert!((0..area.width).any(|x| buf.cell((x, 0)).unwrap().modifier.contains(Modifier::BOLD)));
        let (mut off, area) = row("mono");
        assert!(!bold_band(&mut off, area, 650, false));
    }
}
