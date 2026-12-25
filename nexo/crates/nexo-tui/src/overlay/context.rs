//! The `/context` tab: what fills the window, the curator meter and the cache block.

use super::*;

/// Distinct icon, label and forced colour for each fitted-request category so neither colours nor
/// shapes repeat across system prompt, tool definitions, MCP, skills and conversation parts.
pub(super) fn composition_kinds(theme: &Theme) -> [(&'static str, &'static str, Color); 9] {
    let light = theme.is_light();
    let pick = |dark_rgb: (u8, u8, u8), light_rgb: (u8, u8, u8)| {
        let (r, g, b) = if light { light_rgb } else { dark_rgb };
        theme.readable(Color::Rgb(r, g, b))
    };
    [
        ("◆", "built-in prompt", pick((56, 189, 248), (2, 132, 199))),
        ("◉", "your instructions", pick((163, 230, 53), (101, 163, 13))),
        ("■", "tool definitions", pick((167, 139, 250), (124, 58, 237))),
        ("▲", "MCP", pick((244, 114, 182), (219, 39, 119))),
        ("★", "skills", pick((251, 146, 60), (234, 88, 12))),
        ("●", "user messages", pick((45, 212, 191), (13, 148, 136))),
        ("◈", "assistant replies", pick((251, 113, 133), (225, 29, 72))),
        ("▼", "tool calls", pick((250, 204, 21), (161, 98, 7))),
        ("▣", "tool outputs", pick((74, 222, 128), (22, 163, 74))),
    ]
}

/// Gauge total as (glyph, label, tokens, colour). With the fitted request's local estimates the total is split
/// by their shares, so each kind of content gets its own shape and colour; the parts always add up to the gauge total.
pub fn context_parts(app: &App, theme: &Theme) -> Vec<(&'static str, &'static str, u64, Color)> {
    let (num, _, _) = app.gauge_view();
    // Map sizes are original estimates, not the payload by kind: only the fitted request
    // composition (system, tools, MCP, skills, messages as sent) can split the gauge.
    let Some(counts) = app.request_composition.filter(|c| c.iter().sum::<u64>() > 0 && num > 0) else {
        return vec![("◆", "in use (composition unknown)", num, theme.dim)];
    };
    let kinds = composition_kinds(theme);
    let total: u64 = counts.iter().sum();
    let mut left = num;
    let mut parts = Vec::new();
    for (k, ((glyph, label, colour), n)) in kinds.into_iter().zip(counts).enumerate() {
        let last = counts[k + 1..].iter().all(|&m| m == 0);
        let share = if last { left } else { ((num as u128 * n as u128) / total as u128) as u64 };
        left = left.saturating_sub(share);
        if n > 0 {
            parts.push((glyph, label, share, colour));
        }
    }
    parts
}

pub(super) fn context_lines(app: &App, w: usize, t: f64) -> Vec<Line<'static>> {
    let theme = &app.theme;
    let (num, den, guessed) = app.gauge_view();
    let share = num as f64 / den.max(1) as f64;
    let parts = context_parts(app, theme);
    let mut out = Vec::new();
    // the grid: one cell per hundredth of the window, glyphs apart
    let cols = if w >= 41 { 20 } else { 10 };
    let mut cells: Vec<(&str, Color)> = Vec::with_capacity(GRID_CELLS);
    for (g, _, n, c) in &parts {
        let k = ((*n as f64 / den.max(1) as f64) * GRID_CELLS as f64).round() as usize;
        let k = if *n > 0 { k.max(1) } else { 0 };
        for _ in 0..k {
            if cells.len() < GRID_CELLS {
                cells.push((g, *c));
            }
        }
    }
    let lit = (t * GRID_CELLS as f64).ceil() as usize;
    let mut grid = Vec::new();
    for row in 0..GRID_CELLS / cols {
        let mut spans = Vec::new();
        for col in 0..cols {
            let i = row * cols + col;
            let (g, style) = match cells.get(i) {
                // a cell comes in bright and settles to its colour
                Some((g, c)) if i < lit => {
                    let age = (lit - i) as f32 / 12.0;
                    (*g, Style::default().fg(mix(theme.fg, *c, age)))
                }
                _ => ("◇", theme.dim2()),
            };
            spans.push(Span::styled(g.to_string(), style));
            if col + 1 < cols {
                spans.push(Span::raw(" "));
            }
        }
        grid.push(Line::from(spans));
    }
    let pct = (share * 100.0 * t).round() as u64;
    let shown = (num as f64 * t) as u64;
    let level = theme.level_color((share * 100.0) as u64);
    let mut side = vec![
        Line::from(vec![
            Span::styled(format!("{}{pct}%", if guessed { "~" } else { "" }), theme.bold(level)),
            Span::styled(format!("  {} / {} tokens", fmt_k(shown), fmt_k(den)), theme.dim()),
        ]),
        Line::default(),
    ];
    let label_w = parts.iter().map(|p| p.1.len()).max().unwrap_or(0).max(4);
    for (g, l, n, c) in &parts {
        side.push(Line::from(vec![
            Span::styled(format!("{g} "), Style::default().fg(*c)),
            Span::raw(format!("{l:<label_w$}  ")),
            Span::styled(format!("{:>6}", fmt_k(*n)), theme.dim()),
        ]));
    }
    side.push(Line::from(vec![
        Span::styled("◇ ", theme.dim2()),
        Span::raw(format!("{:<label_w$}  ", "free")),
        Span::styled(format!("{:>6}", fmt_k(den.saturating_sub(num))), theme.dim()),
    ]));
    if guessed {
        side.push(Line::from(Span::styled("window not known yet", theme.dim2())));
    }
    let grid_w = cols * 2 - 1;
    let side_w = side.iter().map(Line::width).max().unwrap_or(0);
    if num == 0 {
        // nothing sent yet: a grid of empty cells says nothing
        let window = if guessed { String::new() } else { format!(" · window {} tokens", fmt_k(den)) };
        out.push(Line::from(Span::styled(format!("Nothing sent yet{window}"), theme.dim())));
    } else if w >= grid_w + 4 + side_w {
        // wide: the legend beside the grid
        let n = grid.len().max(side.len());
        for i in 0..n {
            let mut l = grid.get(i).cloned().unwrap_or_else(|| Line::from(" ".repeat(grid_w)));
            if let Some(sl) = side.get(i) {
                l.spans.push(Span::raw("    "));
                l.spans.extend(sl.spans.iter().cloned());
            }
            out.push(l);
        }
    } else {
        out.extend(grid);
        out.push(Line::default());
        out.extend(side);
    }
    // These estimates describe the fitted request, unlike the history map below.
    // Do not scale them to the gauge: provider accounting and the local estimator
    // need not agree, and the gauge can still describe the preceding call.
    if let Some(counts) = app.request_composition {
        out.push(Line::default());
        out.push(Line::from(Span::styled("Fitted request · local estimates", theme.dim())));
        for ((glyph, label, colour), n) in composition_kinds(theme).into_iter().zip(counts) {
            out.push(Line::from(vec![
                Span::styled(format!("{glyph} "), Style::default().fg(colour)),
                Span::raw(format!("{label:<18} ~{} tok", fmt_k(n))),
            ]));
        }
        out.push(Line::from(Span::styled("Not provider token counts", theme.dim2())));
    }
    // The map describes original history messages, not the fitted request. Keep this
    // inventory separate from the gauge: shrunk and recalled sizes are not known.
    if !app.map.is_empty() {
        use nexo_core::CellKind;
        let mut totals = [0u64; 4];
        for cell in &app.map {
            let i = match cell.kind {
                CellKind::Request => 0,
                CellKind::Reply => 1,
                CellKind::Call => 2,
                CellKind::Output => 3,
            };
            totals[i] = totals[i].saturating_add(cell.tokens);
        }
        out.push(Line::default());
        out.push(Line::from(Span::styled("History originals · estimates, not sent", theme.dim())));
        for (label, n) in ["user messages", "assistant replies", "tool calls", "tool outputs"].into_iter().zip(totals) {
            out.push(Line::from(format!("{label:<20} ~{} tok", fmt_k(n))));
        }
        out.push(Line::from(Span::styled("Mixed messages counted by map kind", theme.dim2())));
        out.push(Line::from(Span::styled("System, tools, MCP and skills: see Fitted request or /sent", theme.dim2())));
    }
    if let Some(c) = &app.context {
        out.push(Line::default());
        out.push(Line::from(vec![
            Span::styled("memory  ", theme.dim()),
            Span::raw(format!("{} tok · {} messages", fmt_k(c.history_tokens), c.messages_total)),
        ]));
        out.push(Line::from(vec![
            Span::styled("sent    ", theme.dim()),
            Span::raw(format!("{} tok · {} messages", fmt_k(c.view_tokens), c.messages_in_view)),
        ]));
        let name = if c.label.is_empty() { c.policy.clone() } else { c.label.clone() };
        let mut policy =
            vec![Span::styled("policy  ", theme.dim()), Span::styled(name.clone(), theme.style(theme.accent))];
        if let Some(n) = &c.note {
            policy.push(Span::styled(format!(" · {}", truncate(n, w.saturating_sub(name.len() + 12))), theme.dim()));
        }
        out.push(Line::from(policy));
        // why the policy does what it does: idle, off, or how much it saves
        if let Some(d) = &c.detail {
            out.extend(crate::render::wrap::wrap_plain(d, w.max(20), theme.dim(), &[Span::raw("        ")]));
        }
        // what the curator masked and what the model asked back: absent until something is masked
        if let Some(text) = app.curator_meter.as_ref().and_then(meter_text) {
            out.extend(crate::render::wrap::wrap_plain(&text, w.max(20), theme.dim(), &[Span::raw("  ")]));
        }
    }
    out.extend(cache_block(app, w));
    // what the status bar leaves out unless the cache lets a call down: the share served from it, session and last
    // call; wrapped under its label when the window is narrow
    if let Some(share) = (app.session_usage.cache_read * 100).checked_div(app.session_usage.total_input()) {
        let cached = app.last_call_cached.min(app.last_call_input);
        let k = |n: u64| fmt_k(n).replace(".0k", "k");
        // after a resume or a rewind no call of this run has been made yet: the session share alone
        let text = if app.last_call_input == 0 {
            format!("{share}% of session")
        } else {
            format!(
                "{share}% of session · last call {} cached, {} full price",
                k(cached),
                k(app.last_call_input - cached)
            )
        };
        out.push(Line::default());
        let mut lines = crate::render::wrap::wrap_plain(&text, w.max(20), theme.dim(), &[Span::raw("        ")]);
        if let Some(label) = lines.first_mut().and_then(|l| l.spans.first_mut()) {
            *label = Span::styled("cache   ", theme.dim());
        }
        out.extend(lines);
    }
    // Source-level recovery evidence, separate from payload and pre-fit item sizes.
    if !app.map.is_empty() {
        out.push(Line::default());
        out.extend(crate::curated::recovery_lines(theme, &app.map, &app.map_zones, w));
    }
    // Race's most recent selection, before the final request fit.
    if let Some(items) = app.curated.first() {
        out.push(Line::default());
        out.extend(crate::curated::lines(theme, items, w, "RACE selection (before fit)"));
    }
    // Reference help follows live figures and selection, so it never pushes the
    // current call's inventory out of the initial viewport. It remains scrollable.
    out.push(Line::default());
    out.extend(context_live_key(theme, w));
    out
}

/// The curator's meter as `/context` prints it: `race: 42 masked · 3 recalled (7 %) · 2 re-read`, then, when
/// the model recalled anything, `exec 2/18 · read 1/12` (recalled/masked, only the kinds with recalls).
/// `None` when nothing was masked.
pub fn meter_text(m: &nexo_core::CuratorMeter) -> Option<String> {
    let masked: u64 = m.masked.iter().sum();
    if masked == 0 {
        return None;
    }
    let recalled: u64 = m.recalled.iter().sum();
    let mut line = format!("race: {masked} masked");
    if recalled > 0 {
        // rounded to the nearest percent, never shown as 0 once something was recalled
        let pct = ((recalled * 100 + masked / 2) / masked).max(1);
        line.push_str(&format!(" · {recalled} recalled ({pct} %)"));
    }
    if m.reread > 0 {
        line.push_str(&format!(" · {} re-read", m.reread));
    }
    if recalled > 0 {
        let by_kind: Vec<String> = ["read", "write", "exec", "search", "other"]
            .iter()
            .enumerate()
            .filter(|(i, _)| m.recalled[*i] > 0)
            .map(|(i, k)| format!("{k} {}/{}", m.recalled[i], m.masked[i]))
            .collect();
        line.push('\n');
        line.push_str(&by_kind.join(" · "));
    }
    Some(line)
}

/// The one line `/context` ends with: where the live map is.
pub(super) fn context_live_key(theme: &Theme, w: usize) -> Vec<Line<'static>> {
    let text = "/context-live keeps the map in the side panel, updating as you work.";
    crate::render::wrap::wrap_plain(text, w.max(1), theme.dim(), &[])
}

/// The cache block of `/context`: the last request's hit rate and the last breaks, each with a bar of what was
/// kept against what was rebuilt. Empty until a request was served from the cache.
pub fn cache_block(app: &App, w: usize) -> Vec<Line<'static>> {
    let theme = &app.theme;
    let watch = &app.cache_watch;
    let (true, Some(rate)) = (watch.any_cached, watch.last_rate) else { return Vec::new() };
    let mut out = vec![Line::default()];
    out.push(Line::from(vec![
        Span::styled("cache   ", theme.dim()),
        Span::raw(format!("last request {rate}% served from cache")),
    ]));
    if watch.breaks.is_empty() {
        return out;
    }
    let now = app.now();
    let bar_w = if w >= 60 { 12 } else { 6 };
    for b in watch.breaks.iter().rev() {
        let ago = nexo_providers::usage::short_span(now.saturating_duration_since(b.at).as_secs() as i64);
        let total = (b.kept + b.rebuilt).max(1);
        let kept = ((b.kept * bar_w as u64).div_ceil(total) as usize).min(bar_w);
        let colour = if b.expiry() { theme.dim } else { theme.warn };
        let cost = b.cost.map(|c| format!(" · +${c:.2}")).unwrap_or_default();
        out.push(Line::from(vec![
            Span::raw("        "),
            Span::styled("█".repeat(kept), theme.style(theme.success)),
            Span::styled("░".repeat(bar_w - kept), Style::default().fg(colour)),
            Span::raw(format!(
                " {ago} ago · {} · {} rebuilt{cost}",
                b.cause.word(),
                fmt_k(b.rebuilt).replace(".0k", "k")
            )),
        ]));
    }
    out
}
