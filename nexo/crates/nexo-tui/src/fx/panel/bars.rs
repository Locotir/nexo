use super::*;

// ------------------------------------------------------------------------------------------ bars

const EIGHTHS: [&str; 8] = ["", "▏", "▎", "▍", "▌", "▋", "▊", "▉"];

/// A bar of `cells` cells filled to `frac` (0..1) in eighths: the filled part (with its partial cell) and the
/// empty part, so the caller colours them apart.
pub fn eighths(frac: f64, cells: usize) -> (String, String) {
    let total = cells * 8;
    let n = (frac.clamp(0.0, 1.0) * total as f64).round() as usize;
    let (full, part) = (n / 8, n % 8);
    let mut filled = "█".repeat(full.min(cells));
    if full < cells && part > 0 {
        filled.push_str(EIGHTHS[part]);
    }
    let used = width(&filled);
    (filled, "░".repeat(cells.saturating_sub(used)))
}

/// A todo bar as spans: `▕███▌░░▏ 3/7`, the figures `done/total`. Done is green.
pub fn todo_spans(theme: &Theme, shown: f64, done: u16, total: u16, ascii: bool) -> Vec<Span<'static>> {
    let (filled, empty) = eighths(shown, 6);
    let all = total > 0 && done >= total;
    let fill = if all { theme.success } else { theme.accent };
    let mut spans = vec![
        Span::styled("▕", theme.dim2()),
        Span::styled(filled, theme.style(fill)),
        Span::styled(empty, theme.dim2()),
        Span::styled("▏", theme.dim2()),
        Span::styled(format!(" {done}/{total}"), if all { theme.style(theme.success) } else { theme.dim() }),
    ];
    if ascii {
        for s in &mut spans {
            s.content = s.content.chars().map(|c| crate::ascii::fold_char(c).unwrap_or(c)).collect::<String>().into();
        }
    }
    spans
}

/// The width of [`todo_spans`] for these figures.
pub fn todo_width(done: u16, total: u16) -> usize {
    8 + 1 + format!("{done}/{total}").len()
}

/// A one-cell-per-value sparkline scaled to its own maximum. Zero is the lowest bar; no values, nothing.
pub fn spark(values: &[u32], cells: usize) -> String {
    const BARS: [char; 8] = ['▁', '▂', '▃', '▄', '▅', '▆', '▇', '█'];
    let from = values.len().saturating_sub(cells);
    let v = &values[from..];
    let max = v.iter().copied().max().unwrap_or(0);
    if max == 0 {
        return String::new();
    }
    v.iter()
        .map(|&x| if x == 0 { '▁' } else { BARS[((x as f64 / max as f64) * 7.0).round().clamp(0.0, 7.0) as usize] })
        .collect()
}

/// The drain bar of a rate-limit wait: `▰▰▰▱▱`, shrinking as `left` seconds of `total` pass.
pub fn drain(left: u32, total: u32, cells: usize) -> String {
    let total = total.max(left).max(1);
    let on = ((left as f64 / total as f64) * cells as f64).ceil() as usize;
    format!("{}{}", "▰".repeat(on.min(cells)), "▱".repeat(cells - on.min(cells)))
}

// ------------------------------------------------------------------------------------------ squash

/// A line of spans squeezed to its centre: of the `cw` columns the line takes, the middle `cw * (1 - s)` stay,
/// the rest is blank. The colours of what stays are kept.
pub fn squash(spans: Vec<Span<'static>>, cw: usize, s: f32) -> Vec<Span<'static>> {
    if s <= 0.0 || cw == 0 {
        return spans;
    }
    let keep = ((cw as f32) * (1.0 - s.clamp(0.0, 1.0))).round() as usize;
    let lo = (cw - keep.min(cw)) / 2;
    let hi = lo + keep;
    let mut out: Vec<Span<'static>> = Vec::new();
    let mut col = 0usize;
    for sp in spans {
        let mut text = String::new();
        for ch in sp.content.chars() {
            let w = unicode_width::UnicodeWidthChar::width(ch).unwrap_or(0);
            if col >= lo && col + w <= hi {
                text.push(ch);
            } else {
                text.push_str(&" ".repeat(w));
            }
            col += w;
        }
        out.push(Span::styled(text, sp.style));
    }
    out
}

/// How squashed a card is `ms` after a compaction: 0.8 at the peak of a hump, 0 outside.
pub fn squash_level(ms: u64) -> f32 {
    if ms >= SQUASH_MS {
        return 0.0;
    }
    0.8 * (ms as f32 / SQUASH_MS as f32 * std::f32::consts::PI).sin()
}

// ------------------------------------------------------------------------------------------ the letter
