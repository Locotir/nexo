//! The one-time light that crosses a `#` heading when its block arrives.

use ratatui::style::Modifier;
use ratatui::text::{Line, Span};

use crate::motion::fade;
use crate::theme::Theme;

/// How long the light takes to cross a heading; after it the heading is plain gold for good.
pub const SWEEP_MS: u64 = 700;
/// Cells lit around the head of the light.
const TAIL: f32 = 6.0;

/// Whether `s` is a span of a `#` heading (gold, bold, underlined: what `Renderer::base_style` gives H1).
fn is_h1(s: &Span<'_>, theme: &Theme) -> bool {
    s.style.fg == Some(theme.h1) && s.style.add_modifier.contains(Modifier::BOLD | Modifier::UNDERLINED)
}

/// `line` with the light `ms` after its block arrived. Lines with no H1 span, a mono theme, or `ms` past
/// `SWEEP_MS` come back untouched, so the sweep never replays and asks for no frames once done.
pub fn h1_sweep(line: Line<'static>, theme: &Theme, ms: u64) -> Line<'static> {
    if theme.mono || ms >= SWEEP_MS || !line.spans.iter().any(|s| is_h1(s, theme)) {
        return line;
    }
    let total: usize = line.spans.iter().filter(|s| is_h1(s, theme)).map(|s| s.content.chars().count()).sum();
    let p = ms as f32 / SWEEP_MS as f32;
    let head = -TAIL + p * (total as f32 + 2.0 * TAIL);
    let mut col = 0usize;
    let mut out: Vec<Span<'static>> = Vec::with_capacity(line.spans.len());
    for s in line.spans {
        if !is_h1(&s, theme) {
            out.push(s);
            continue;
        }
        for ch in s.content.chars() {
            let d = (head - col as f32).abs();
            let glow = (1.0 - d / TAIL).max(0.0) * 0.8;
            let mut st = s.style;
            st.fg = Some(fade(theme, theme.h1, theme.strong, glow));
            match out.last_mut() {
                Some(last) if last.style == st => last.content.to_mut().push(ch),
                _ => out.push(Span::styled(ch.to_string(), st)),
            }
            col += 1;
        }
    }
    Line::from(out).style(line.style)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::render::markdown::render;

    fn h1(theme: &Theme) -> Line<'static> {
        render("# Title here\n\ntext", 40, theme).remove(0)
    }

    #[test]
    fn the_light_crosses_once_and_leaves_gold() {
        let t = Theme::dark();
        let base = h1(&t);
        let mid = h1_sweep(base.clone(), &t, SWEEP_MS / 2);
        assert_ne!(mid, base, "lit while it crosses");
        assert!(mid.spans.iter().any(|s| s.style.fg != Some(t.h1)));
        assert_eq!(h1_sweep(base.clone(), &t, SWEEP_MS), base, "nothing after the sweep");
        assert_eq!(h1_sweep(base.clone(), &t, 10_000), base, "never replays");
        let text: String = mid.spans.iter().map(|s| s.content.as_ref()).collect();
        assert_eq!(text, "Title here");
    }

    #[test]
    fn mono_and_other_levels_are_static() {
        let m = Theme::mono();
        let base = h1(&m);
        assert_eq!(h1_sweep(base.clone(), &m, 100), base);
        let t = Theme::dark();
        let h2 = render("## Sub", 40, &t).remove(0);
        assert_eq!(h1_sweep(h2.clone(), &t, 100), h2);
        let plain = render("just **bold**", 40, &t).remove(0);
        assert_eq!(h1_sweep(plain.clone(), &t, 100), plain);
    }
}
