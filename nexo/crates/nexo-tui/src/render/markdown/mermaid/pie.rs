use super::*;

pub(super) fn render_pie(src: &str, max_w: usize, theme: &Theme) -> Option<Vec<Line<'static>>> {
    let mut title: Option<String> = None;
    let mut items: Vec<(String, f64)> = Vec::new();
    for raw in src.lines() {
        let line = strip_comment(raw).trim();
        if line.is_empty() {
            continue;
        }
        let lower = line.to_ascii_lowercase();
        if lower.starts_with("pie") {
            if let Some(i) = lower.find("title ") {
                title = Some(line[i + 6..].trim().to_string());
            }
            continue;
        }
        if let Some(rest) = line.strip_prefix("title ") {
            title = Some(rest.trim().to_string());
            continue;
        }
        if let Some((lhs, rhs)) = line.split_once(':') {
            let name = clean_label(lhs);
            if let Ok(val) = rhs.trim().parse::<f64>() {
                if !name.is_empty() && val >= 0.0 && val.is_finite() {
                    items.push((name, val));
                }
            }
        }
    }
    let total: f64 = items.iter().map(|(_, v)| *v).sum();
    if items.is_empty() || total <= 0.0 {
        return None;
    }
    let palette = if theme.mono {
        [Color::Reset; 6]
    } else {
        [theme.accent, theme.info, theme.accent2, theme.h1, theme.success, theme.inline]
    };
    let mut out = Vec::new();
    if let Some(t) = title {
        out.push(Line::from(Span::styled(truncate(&t, max_w), theme.heading(3))));
    }
    // Stacked proportional ribbon bar across the top.
    let ribbon_w = max_w.clamp(10, 48);
    let mut ribbon_spans = Vec::new();
    let mut filled = 0usize;
    for (i, (_, v)) in items.iter().enumerate() {
        let share = *v / total;
        let cells = if i + 1 == items.len() {
            ribbon_w.saturating_sub(filled)
        } else {
            (share * ribbon_w as f64).round() as usize
        }
        .min(ribbon_w.saturating_sub(filled));
        if cells > 0 {
            let ch = if theme.mono { ["█", "▓", "▒", "░"][i % 4] } else { "█" };
            ribbon_spans.push(Span::styled(ch.repeat(cells), theme.style(palette[i % palette.len()])));
            filled += cells;
        }
    }
    if !ribbon_spans.is_empty() {
        out.push(Line::from(ribbon_spans));
    }
    // Ranked legend rows with proportional micro-bars and percentages.
    let label_w = items.iter().map(|(l, _)| width(l)).max().unwrap_or(4).min(max_w / 3).max(4);
    let bar_w = max_w.saturating_sub(label_w + 18).clamp(6, 24);
    for (i, (label, val)) in items.iter().enumerate() {
        let pct = (*val / total) * 100.0;
        let lbl = truncate(label, label_w);
        let pad = " ".repeat(label_w.saturating_sub(width(&lbl)));
        let color = palette[i % palette.len()];
        let (fill, rest) = crate::ui::gauge_cells(*val / total, bar_w);
        let val_str = if (val - val.round()).abs() < 1e-6 { format!("{:.0}", val) } else { format!("{val:.1}") };
        out.push(Line::from(vec![
            Span::styled("● ", theme.style(color)),
            Span::styled(format!("{lbl}{pad} "), Style::default().fg(theme.fg)),
            Span::styled(fill, theme.style(color)),
            Span::styled("░".repeat(rest), theme.dim2()),
            Span::styled(format!(" {:>5.1}% ({val_str})", pct), theme.dim()),
        ]));
    }
    Some(out)
}
