//! The window of `/context`, `/usage` and the session: a small window over
//! the transcript, with tabs, a close button and figures that fill in.

use std::time::Instant;

use ratatui::layout::Rect;
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};

use crate::app::App;
use crate::render::blocks::fmt_k;
use nexo_agent::session_scan::Period;

use crate::render::wrap::truncate;
use crate::theme::{mix, Theme};

pub const TABS: [&str; 3] = ["Context", "Usage", "Session"];
/// The window grows open in this long.
pub const OPEN_MS: u64 = 220;
/// The figures of a tab fill in in this long.
pub const FILL_MS: u64 = 400;
/// Cells of the context grid.
pub const GRID_CELLS: usize = 100;

/// The open window: which tab, where it was drawn (for the mouse).
#[derive(Debug, Clone)]
pub struct Info {
    pub tab: usize,
    pub scroll: usize,
    pub opened: Instant,
    /// When the tab on show came up: its figures fill in from here.
    pub shown: Instant,
    pub window: Rect,
    pub close: Rect,
    pub tabs: Vec<Rect>,
    /// The pointer is on the close button.
    pub hover: bool,
    /// Drawn whole at once, with no opening or filling in (`[ui] animations = false`).
    pub still: bool,
    /// The days the insights of the usage tab cover.
    pub period: Period,
    /// The scan the window's size was last worked out for: a newer one asks for it again.
    pub measured: Option<(Period, u64)>,
}

impl Info {
    pub fn new(tab: usize) -> Info {
        let now = Instant::now();
        Info {
            tab: tab.min(TABS.len() - 1),
            scroll: 0,
            opened: now,
            shown: now,
            window: Rect::default(),
            close: Rect::default(),
            tabs: Vec::new(),
            hover: false,
            still: false,
            period: Period::Week,
            measured: None,
        }
    }

    /// This window, with no motion when `still`.
    pub fn still(mut self, still: bool) -> Info {
        self.still = still;
        self
    }

    pub fn set_tab(&mut self, tab: usize) {
        if tab != self.tab {
            self.tab = tab % TABS.len();
            self.scroll = 0;
            self.shown = Instant::now();
        }
    }

    pub fn next(&mut self, step: isize) {
        let n = TABS.len() as isize;
        self.set_tab(((self.tab as isize + step).rem_euclid(n)) as usize);
    }

    /// 0..1: how far the window has grown open.
    pub fn grow(&self) -> f64 {
        if self.still {
            return 1.0;
        }
        ease(self.opened.elapsed().as_millis() as f64 / OPEN_MS as f64)
    }

    /// 0..1: how far the tab's figures have filled in.
    pub fn fill(&self) -> f64 {
        if self.still {
            return 1.0;
        }
        ease(self.shown.elapsed().as_millis() as f64 / FILL_MS as f64)
    }

    /// Still moving: every frame is drawn.
    pub fn animating(&self) -> bool {
        !self.still
            && (self.opened.elapsed().as_millis() as u64 <= OPEN_MS + 50
                || self.shown.elapsed().as_millis() as u64 <= FILL_MS + 50)
    }
}

/// Ease-out cubic on a clamped 0..1.
pub fn ease(t: f64) -> f64 {
    let t = t.clamp(0.0, 1.0);
    1.0 - (1.0 - t).powi(3)
}

/// The window's rectangle in `area` once fully open, `body` lines tall.
pub fn window_rect(area: Rect, body: usize) -> Rect {
    let w = ((area.width as u32 * 65 / 100) as u16).clamp(44, 100).min(area.width.saturating_sub(2));
    // border, tabs, rule, body, footer, border
    // a short area is used whole: the window needs its six rows
    let margin = if area.height < 10 { 0 } else { 2 };
    let h = (body as u16 + 5).clamp(10, 30).min(area.height.saturating_sub(margin));
    Rect::new(area.x + (area.width - w) / 2, area.y + (area.height - h) / 2, w, h)
}

/// A bar of `cells` cells at `share`, in eighths: (filled, track).
pub fn bar(share: f64, cells: usize) -> (String, String) {
    let (fill, rest) = crate::ui::gauge_cells(share, cells);
    (fill, "░".repeat(rest))
}

/// Four calm, distinct tones for the usage bars: sent, from cache, written, reasoning.
pub fn usage_palette(theme: &Theme) -> [Color; 4] {
    // the first four distinct tones of the theme (some themes share accent and info)
    let cands = [theme.accent, theme.success, theme.h2, theme.info, theme.accent2, theme.warn, theme.error];
    let mut out = [theme.accent; 4];
    let mut n = 0;
    for c in cands {
        if n < 4 && !out[..n].contains(&c) {
            out[n] = c;
            n += 1;
        }
    }
    out
}

/// A bar of `cells` cells filled to `share * t` (`t` already eased): one span per filled cell, each a
/// step of a soft gradient from `base` to a lighter tone, the partial cell a fractional glyph, then
/// the track in `dim2`. Mono: plain spans without colour.
pub fn bar_spans(theme: &Theme, share: f64, cells: usize, base: Color, t: f64) -> Vec<Span<'static>> {
    let (fill, rest) = bar(share * t, cells);
    let track = "░".repeat(rest.chars().count());
    if theme.mono {
        return vec![Span::raw(fill), Span::raw(track)];
    }
    let light = mix(base, theme.strong, 0.35);
    let n = cells.max(1) as f32;
    let mut out: Vec<Span<'static>> = fill
        .chars()
        .enumerate()
        .map(|(i, ch)| Span::styled(ch.to_string(), Style::default().fg(mix(base, light, i as f32 / n))))
        .collect();
    out.push(Span::styled(track, theme.dim2()));
    out
}

/// The lines of tab `tab` at `w` columns; `t` (0..1) is how far its figures have filled in.
pub fn lines(app: &App, tab: usize, w: usize, t: f64, period: Period) -> Vec<Line<'static>> {
    match tab {
        0 => context_lines(app, w, t),
        1 => usage_lines(app, w, t, period),
        _ => session_lines(app, w),
    }
}

/// Distinct icon, label and forced colour for each fitted-request category so neither colours nor
/// shapes repeat across system prompt, tool definitions, MCP, skills and conversation parts.
fn composition_kinds(theme: &Theme) -> [(&'static str, &'static str, Color); 8] {
    let light = theme.is_light();
    let pick = |dark_rgb: (u8, u8, u8), light_rgb: (u8, u8, u8)| {
        let (r, g, b) = if light { light_rgb } else { dark_rgb };
        theme.adapt(Color::Rgb(r, g, b))
    };
    [
        ("◆", "system prompt", pick((56, 189, 248), (2, 132, 199))),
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

fn context_lines(app: &App, w: usize, t: f64) -> Vec<Line<'static>> {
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

/// The curator's meter as `/context` prints it: `curator: 42 masked · 3 recalled (7 %) · 2 re-read`, then, when
/// the model recalled anything, `exec 2/18 · read 1/12` (recalled/masked, only the kinds with recalls).
/// `None` when nothing was masked.
pub fn meter_text(m: &nexo_core::CuratorMeter) -> Option<String> {
    let masked: u64 = m.masked.iter().sum();
    if masked == 0 {
        return None;
    }
    let recalled: u64 = m.recalled.iter().sum();
    let mut line = format!("curator: {masked} masked");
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
fn context_live_key(theme: &Theme, w: usize) -> Vec<Line<'static>> {
    let text = "/context-live keeps the map in the side panel, updating as you work.";
    crate::render::wrap::wrap_plain(text, w.max(1), theme.dim(), &[])
}

#[cfg(test)]
mod context_live_key_tests {
    use super::*;

    #[test]
    fn context_ends_with_one_line_about_context_live_and_no_legend() {
        let theme = Theme::by_name("nexo").unwrap();
        let lines = context_live_key(&theme, 200);
        assert_eq!(lines.len(), 1);
        let text = lines[0].to_string();
        assert!(text.contains("/context-live"));
        for gone in ["map key", "Anchor", "rounded up", "not a health score", "capped at 1%"] {
            assert!(!text.contains(gone), "legend text left: {gone}");
        }
        for w in [28, 80] {
            assert!(context_live_key(&theme, w).iter().all(|l| l.width() <= w));
        }
    }
}

/// Eight levels of a sparkline.
const SPARK: [char; 8] = ['▁', '▂', '▃', '▄', '▅', '▆', '▇', '█'];

/// A sparkline of `values`, the last `w` of them, grown to `t` of their height.
pub fn sparkline(values: &[u64], w: usize, t: f64) -> String {
    let tail = &values[values.len().saturating_sub(w)..];
    let max = tail.iter().copied().max().unwrap_or(0).max(1) as f64;
    tail.iter()
        .map(|&v| {
            let h = (v as f64 / max * t * 7.0).round() as usize;
            SPARK[h.min(7)]
        })
        .collect()
}

/// What is left of the subscription plan: each window with its bar, the share left and when it starts over.
fn plan_lines(app: &App, w: usize, t: f64) -> Vec<Line<'static>> {
    let theme = &app.theme;
    let now = nexo_core::auth::now() as i64;
    let fresh = app.quota.status_line(now).map(|t| Line::from(Span::styled(t, theme.dim())));
    let Some(plan) = &app.plan_usage else {
        // nothing came back for this provider: one line, in the row the figures would have followed
        let mut out =
            vec![Line::from(Span::styled(format!("no plan or rate-limit figure from {}", app.provider), theme.dim()))];
        out.extend(fresh);
        return out;
    };
    let mut out = vec![Line::default()];
    let mut head = plan.detail(now).remove(0);
    if !plan.is_limits() {
        head.push_str(" plan");
    }
    out.push(Line::from(Span::styled(head, theme.bold(theme.fg))));
    out.extend(fresh);
    let cells = w.saturating_sub(40).clamp(8, 24);
    for m in &plan.meters {
        let share = m.left_pct() / 100.0;
        let colour = if m.used_pct >= 100.0 {
            theme.error
        } else if m.used_pct >= 80.0 {
            theme.warn
        } else {
            theme.accent
        };
        let when = match (m.resets_in(now), m.resets_at) {
            (Some(s), _) => format!("resets in {}", nexo_providers::usage::long_span(s)),
            (None, Some(_)) => "has reset since".to_string(),
            (None, None) => String::new(),
        };
        let mut spans = vec![Span::raw(format!("{:<9}", m.label))];
        spans.extend(bar_spans(theme, share, cells, colour, t));
        spans.push(Span::styled(format!(" {:>3.0}% left  ", m.left_pct()), theme.style(colour)));
        spans.push(Span::styled(
            match m.counts {
                Some((u, n)) => format!("{}/{n}  {when}", n.saturating_sub(u)),
                None => when,
            },
            theme.dim(),
        ));
        out.push(Line::from(spans));
    }
    if let Some(c) = &plan.credits {
        out.push(Line::from(Span::styled(format!("credits   {c}"), theme.dim())));
    }
    out
}

fn usage_lines(app: &App, w: usize, t: f64, period: Period) -> Vec<Line<'static>> {
    let theme = &app.theme;
    let u = app.session_usage;
    let mut out = Vec::new();
    if app.on_plan() {
        out.push(Line::from(Span::styled(crate::app::plan_value(app.cost * t), theme.dim())));
        out.push(Line::from(Span::styled("this session".to_string(), theme.dim())));
    } else {
        out.push(Line::from(vec![
            Span::styled(format!("${:.4}", app.cost * t), theme.bold(theme.money)),
            Span::styled("  this session".to_string(), theme.dim()),
        ]));
    }
    out.extend(plan_lines(app, w, t));
    // The provider's own tools are authoritative, not the cached plan reading.
    let login = app.opts.providers.iter().find(|(name, _)| name == &app.provider).and_then(|(_, c)| c.login.as_deref());
    if let Some((guidance, tool)) = match login {
        Some("codex" | "chatgpt") => Some(("Check resets and redemption in:", "Codex CLI: /usage")),
        Some("claude") => Some(("Check usage and reset in:", "https://claude.ai/settings/usage")),
        _ => None,
    } {
        out.push(Line::default());
        out.push(Line::from(Span::styled(guidance, theme.dim())));
        out.push(Line::from(Span::styled(tool, theme.dim())));
        out.push(Line::from(Span::styled("Use the matching provider account.", theme.dim())));
    }
    if app.plan_usage.is_some() {
        out.push(Line::default());
    }
    let input = u.total_input();
    let pal = usage_palette(theme);
    let rows = [
        ("sent", input, pal[0]),
        ("  from cache", u.cache_read, pal[1]),
        ("written", u.output, pal[2]),
        ("  reasoning", u.reasoning, pal[3]),
    ];
    let max = rows.iter().map(|r| r.1).max().unwrap_or(0).max(1) as f64;
    let cells = w.saturating_sub(24).clamp(8, 30);
    for (label, n, c) in rows {
        let mut spans =
            vec![Span::raw(format!("{label:<13}")), Span::styled(format!("{:>7}  ", fmt_k(n)), theme.dim())];
        spans.extend(bar_spans(theme, n as f64 / max, cells, c, t));
        out.push(Line::from(spans));
    }
    if let Some(hit) = (u.cache_read * 100).checked_div(input) {
        out.push(Line::default());
        out.push(Line::from(vec![
            Span::styled("cache hit  ", theme.dim()),
            Span::styled(format!("{hit}%"), theme.bold(theme.level_color(100 - hit.min(100)))),
        ]));
    }
    if !app.call_inputs.is_empty() {
        out.push(Line::default());
        let spark_w = w.saturating_sub(2).min(60);
        out.push(Line::from(Span::styled(
            format!(
                "sent per call · {} call{}",
                app.call_inputs.len(),
                if app.call_inputs.len() == 1 { "" } else { "s" }
            ),
            theme.dim(),
        )));
        out.push(Line::from(Span::styled(sparkline(&app.call_inputs, spark_w, t), theme.style(theme.accent))));
    }
    if let Some((s, d, sl, dl)) = app.budget {
        out.push(Line::default());
        for (label, spent, limit) in [("session", s, sl), ("today", d, dl)] {
            let mut spans = vec![
                Span::raw(format!("{label:<9}")),
                if app.on_plan() {
                    Span::styled(format!("≈${spent:.4} API value"), theme.dim())
                } else {
                    Span::styled(format!("${spent:.4}"), theme.style(theme.money))
                },
            ];
            if let Some(l) = limit.filter(|l| *l > 0.0) {
                let share = (spent / l).min(1.0);
                let c = theme.level_color((share * 100.0) as u64);
                spans.push(Span::styled(format!(" / ${l:.2}  "), theme.dim()));
                spans.extend(bar_spans(theme, share, 12, c, t));
                spans.push(Span::styled(format!(" {}%", (share * 100.0).round()), theme.dim()));
            }
            out.push(Line::from(spans));
        }
    }
    out.push(Line::default());
    out.extend(crate::insights::lines(theme, &app.insights.view(), period, w, t, crate::insights::home().as_deref()));
    out
}

fn session_lines(app: &App, w: usize) -> Vec<Line<'static>> {
    let theme = &app.theme;
    let mut rows: Vec<(&str, String)> = vec![
        ("model", app.model.clone()),
        ("provider", app.provider.clone()),
        ("effort", app.effort.clone().unwrap_or_else(|| "default".into())),
        ("session", app.session_id.clone().unwrap_or_else(|| "new".into())),
    ];
    if !app.session_title.is_empty() {
        rows.push(("title", app.session_title.clone()));
    }
    rows.push(("folder", app.cwd.display().to_string()));
    if let Some(b) = &app.branch {
        rows.push(("branch", b.clone()));
    }
    if let Some(l) = &app.limits {
        if let Some(cw) = l.context_window {
            rows.push(("window", format!("{} tokens", fmt_k(cw as u64))));
        }
        if let Some(mo) = l.max_output {
            rows.push(("max output", format!("{} tokens", fmt_k(mo as u64))));
        }
        if let Some(p) = &l.pricing {
            rows.push(("price / 1M", format!("${} in · ${} out · ${} cached", p.input, p.output, p.cache_read)));
        }
        if !l.source.is_empty() {
            rows.push(("known from", l.source.clone()));
        }
    }
    rows.into_iter()
        .map(|(k, v)| {
            Line::from(vec![
                Span::styled(format!("{k:<11}"), theme.dim()),
                Span::raw(truncate(&v, w.saturating_sub(12))),
            ])
        })
        .collect()
}

/// The tab row: (spans, the columns each tab takes from the row's start).
pub fn tab_row(tab: usize, theme: &Theme) -> (Vec<Span<'static>>, Vec<(u16, u16)>) {
    let mut spans = Vec::new();
    let mut at = Vec::new();
    let mut x = 0u16;
    for (i, name) in TABS.iter().enumerate() {
        let label = format!(" {} {name} ", i + 1);
        let wl = label.chars().count() as u16;
        let style = if i == tab { theme.bold(theme.accent).add_modifier(Modifier::REVERSED) } else { theme.dim() };
        at.push((x, wl));
        spans.push(Span::styled(label, style));
        spans.push(Span::raw(" "));
        x += wl + 1;
    }
    (spans, at)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sparkline_scales_to_the_largest() {
        assert_eq!(sparkline(&[0, 50, 100], 10, 1.0), "▁▅█");
        assert_eq!(sparkline(&[1, 2, 3, 4], 2, 1.0), "▆█", "only the last w values");
        assert_eq!(sparkline(&[100], 5, 0.0), "▁", "grows from the floor");
    }

    #[test]
    fn the_window_keeps_to_its_bounds() {
        let r = window_rect(Rect::new(0, 0, 200, 60), 100);
        assert_eq!((r.width, r.height), (100, 30));
        let r = window_rect(Rect::new(0, 0, 50, 20), 3);
        assert_eq!((r.width, r.height), (44, 10));
        assert_eq!(r.x, 3);
    }

    fn fg_of(sp: &Span) -> Option<Color> {
        sp.style.fg
    }

    fn filled(spans: &[Span]) -> usize {
        spans.iter().filter(|s| !s.content.contains('░') && !s.content.is_empty()).count()
    }

    #[test]
    fn usage_bars_grow_and_settle_at_the_value() {
        let th = Theme::by_name("nexo").unwrap();
        let n = |t| filled(&bar_spans(&th, 0.5, 10, th.accent, t));
        assert_eq!(n(0.0), 0);
        assert!(n(0.5) < n(1.0));
        assert_eq!(n(1.0), 5);
    }

    #[test]
    fn usage_palette_is_four_distinct_colours() {
        for name in crate::theme::NAMES.iter().filter(|n| **n != "mono") {
            let p = usage_palette(&Theme::by_name(name).unwrap());
            for i in 0..4 {
                for j in i + 1..4 {
                    assert_ne!(p[i], p[j], "{name}");
                }
            }
        }
    }

    #[test]
    fn mono_bars_have_no_colour() {
        let th = Theme::mono();
        let b = bar_spans(&th, 0.7, 10, th.accent, 1.0);
        assert!(b.iter().all(|s| fg_of(s).is_none() && s.style == Style::default()));
    }

    #[test]
    fn gradient_bar_is_one_span_per_cell_and_still_equals_full() {
        let th = Theme::by_name("nexo").unwrap();
        let b = bar_spans(&th, 1.0, 8, th.accent, 1.0);
        assert_eq!(b.len(), 9, "8 cells and an empty track");
        assert_ne!(fg_of(&b[0]), fg_of(&b[7]));
        let mut i = Info::new(1);
        i.still = true;
        assert_eq!(i.fill(), 1.0);
        assert!(!i.animating());
    }

    #[test]
    fn info_stops_animating_after_fill_ms() {
        let mut i = Info::new(1);
        let old = Instant::now() - std::time::Duration::from_millis(OPEN_MS.max(FILL_MS) + 200);
        i.opened = old;
        i.shown = old;
        assert!(!i.animating());
    }

    #[test]
    fn tabs_wrap_around() {
        let mut i = Info::new(0);
        i.next(-1);
        assert_eq!(i.tab, 2);
        i.next(1);
        assert_eq!(i.tab, 0);
        assert_eq!(Info::new(9).tab, 2);
    }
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
