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

mod context;
mod session;
#[cfg(test)]
mod tests;
mod usage;

use context::context_lines;
pub use context::{cache_block, context_parts, meter_text};
use session::session_lines;
pub use usage::sparkline;
use usage::usage_lines;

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
