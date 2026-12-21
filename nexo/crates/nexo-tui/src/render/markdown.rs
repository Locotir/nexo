//! Markdown to pre-wrapped styled lines (pulldown-cmark events in, lines out).

use pulldown_cmark::{Alignment, BlockQuoteKind, Event, HeadingLevel, Options, Parser, Tag, TagEnd};
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};

use crate::theme::{contrast_ratio, mix, Theme};

use super::wrap::{width, wrap_runs_ex};
use crate::regions::Meta;

struct ListCtx {
    /// Next number for an ordered list; None for bullets.
    next: Option<u64>,
    /// Whether the current item still waits for its first line (marker pending).
    marker_pending: bool,
    /// Columns of the widest number of the list, so `9.` and `10.` align.
    digits: usize,
    /// A task item: Some(done) once its checkbox was read.
    task: Option<bool>,
}

/// One parsed table cell: plain text for TSV copy plus rich styled inline runs for rendering.
#[derive(Debug, Clone, Default)]
pub(super) struct Cell {
    pub(super) plain: String,
    pub(super) runs: Vec<(String, Style)>,
}

impl Cell {
    pub(super) fn push(&mut self, text: &str, style: Style) {
        if text.is_empty() {
            return;
        }
        self.plain.push_str(text);
        match self.runs.last_mut() {
            Some(last) if last.1 == style => last.0.push_str(text),
            _ => self.runs.push((text.to_string(), style)),
        }
    }
}

struct Renderer<'t> {
    theme: &'t Theme,
    /// The text's lines with their tabs, and a cursor past the fences already taken: set only when
    /// tabs are all the cleaning changed, so a fence copies with the tabs it was written with.
    raw: Option<(Vec<String>, usize)>,
    width: usize,
    out: Vec<Line<'static>>,
    runs: Vec<(String, Style)>,
    bold: u8,
    italic: u8,
    strike: u8,
    link: Option<String>,
    heading: Option<HeadingLevel>,
    lists: Vec<ListCtx>,
    /// Stack of open blockquotes; `Some(kind)` marks a GitHub-style callout (`[!NOTE]`, `[!WARNING]`, …).
    quotes: Vec<Option<BlockQuoteKind>>,
    /// True right after a callout header row so its first body block sits directly underneath.
    callout_just_opened: bool,
    /// Active footnote definition label, if inside `[^label]: ...`.
    footnote: Option<(String, bool)>,
    code: Option<(String, String)>,
    table: Option<TableCtx>,
    cell: Option<Cell>,
    in_paragraph: bool,
    /// Item counts of the lists in document order (a pre-pass), for number alignment.
    list_sizes: std::collections::VecDeque<usize>,
    /// Code blocks shown for what they mean (Markdown rendered, JSON indented, tables).
    interpreted: bool,
    meta: Meta,
}

struct TableCtx {
    rows: Vec<Vec<Cell>>,
    head: Vec<Cell>,
    in_head: bool,
    current: Vec<Cell>,
    aligns: Vec<Alignment>,
}

/// Visual tokens for a GitHub-style callout: `(glyph, label, semantic colour)`.
pub(super) fn callout_look(kind: BlockQuoteKind, theme: &Theme) -> (&'static str, &'static str, Color) {
    match kind {
        BlockQuoteKind::Note => ("◇", "Note", theme.info),
        BlockQuoteKind::Tip => ("✦", "Tip", theme.success),
        BlockQuoteKind::Important => ("◆", "Important", theme.accent2),
        BlockQuoteKind::Warning => ("▲", "Warning", theme.warn),
        BlockQuoteKind::Caution => ("✗", "Caution", theme.error),
    }
}

/// Parses an exact 6-digit hex colour (`#RRGGBB`) for live inline colour swatches.
pub(super) fn parse_hex_rgb(s: &str) -> Option<(u8, u8, u8)> {
    let hex = s.strip_prefix('#')?;
    if hex.len() != 6 || !hex.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    let r = u8::from_str_radix(&hex[0..2], 16).ok()?;
    let g = u8::from_str_radix(&hex[2..4], 16).ok()?;
    let b = u8::from_str_radix(&hex[4..6], 16).ok()?;
    Some((r, g, b))
}

/// Inline code style, upgrading exact `#RRGGBB` literals to a live self-contrasting colour chip.
pub(super) fn inline_code_style(text: &str, base: Style, theme: &Theme) -> Style {
    if !theme.mono {
        if let Some((r, g, b)) = parse_hex_rgb(text) {
            let raw = Color::Rgb(r, g, b);
            let dark = Color::Rgb(16, 20, 28);
            let light = Color::Rgb(245, 248, 253);
            let fg_raw = if contrast_ratio(dark, raw).unwrap_or(0.0) >= contrast_ratio(light, raw).unwrap_or(0.0) {
                dark
            } else {
                light
            };
            return Style::default().fg(theme.adapt(fg_raw)).bg(theme.adapt(raw)).add_modifier(Modifier::BOLD);
        }
    }
    base.patch(theme.code_inline())
}

impl<'t> Renderer<'t> {
    /// Active callout background wash when inside a GFM callout blockquote.
    fn callout_bg(&self) -> Option<Color> {
        let kind = self.quotes.iter().rev().flatten().next().copied()?;
        let (_, _, color) = callout_look(kind, self.theme);
        self.theme.surface_tint(color, 0.09)
    }

    /// True when the innermost list item is a checked task (`- [x]`).
    fn in_done_task(&self) -> bool {
        self.lists.last().is_some_and(|l| l.task == Some(true))
    }

    fn base_style(&self) -> Style {
        let mut s = Style::default();
        if let Some(level) = self.heading {
            let n = match level {
                HeadingLevel::H1 => 1,
                HeadingLevel::H2 => 2,
                _ => 3,
            };
            s = s.patch(self.theme.heading(n));
            match level {
                HeadingLevel::H1 => s = s.add_modifier(Modifier::UNDERLINED),
                HeadingLevel::H4 | HeadingLevel::H5 | HeadingLevel::H6 if !self.theme.mono => {
                    // Lighter typographic step below H3 while keeping `theme.strong` foreground.
                    s.add_modifier.remove(Modifier::BOLD);
                }
                _ => {}
            }
        }
        let plain = self.heading.is_none() && self.link.is_none();
        // Plain prose inside a non-callout blockquote or completed task recedes gently.
        if plain && self.bold == 0 && self.italic == 0 && !self.theme.mono {
            if self.in_done_task() || self.footnote.is_some() {
                s = s.fg(self.theme.dim);
            } else if !self.quotes.is_empty() && self.quotes.iter().all(Option::is_none) {
                s = s.fg(self.theme.adapt(mix(self.theme.fg, self.theme.dim, 0.28)));
            }
        }
        // No italics (hard to read with dyslexia, docs/READABLE-TEXT.md): emphasis is a colour, or
        // bold without colours; strong text is bold in a colour of its own, so it stands out on a scan.
        if self.italic > 0 {
            s = if self.theme.mono {
                s.add_modifier(Modifier::BOLD)
            } else if plain {
                s.fg(self.theme.info)
            } else {
                s
            };
        }
        if self.bold > 0 {
            s = s.add_modifier(Modifier::BOLD);
            if plain && !self.theme.mono {
                s = s.fg(self.theme.strong);
            }
        }
        if self.strike > 0 {
            s = s.add_modifier(Modifier::CROSSED_OUT);
            if plain && !self.theme.mono {
                s = s.fg(self.theme.dim);
            }
        }
        if self.link.is_some() {
            s = s.fg(self.theme.accent).add_modifier(Modifier::UNDERLINED);
        }
        s
    }

    /// Inline style for text inside a table cell (leaves unstyled body text as `Style::default()`
    /// so semantic table cell rules can detect plain cells).
    pub(super) fn cell_inline_style(&self) -> Style {
        let mut s = Style::default();
        if self.italic > 0 {
            s = if self.theme.mono { s.add_modifier(Modifier::BOLD) } else { s.fg(self.theme.info) };
        }
        if self.bold > 0 {
            s = s.add_modifier(Modifier::BOLD);
            if !self.theme.mono {
                s = s.fg(self.theme.strong);
            }
        }
        if self.strike > 0 {
            s = s.add_modifier(Modifier::CROSSED_OUT);
            if !self.theme.mono {
                s = s.fg(self.theme.dim);
            }
        }
        if self.link.is_some() {
            s = s.fg(self.theme.accent).add_modifier(Modifier::UNDERLINED);
        }
        s
    }

    /// Prefixes of the first and following lines of the current block.
    fn prefixes(&mut self) -> (Vec<Span<'static>>, Vec<Span<'static>>) {
        let mut rest: Vec<Span<'static>> = Vec::new();
        for (depth, kind) in self.quotes.iter().enumerate() {
            let rail_style = match kind {
                Some(k) => {
                    let (_, _, color) = callout_look(*k, self.theme);
                    self.theme.style(color)
                }
                None if self.theme.mono => self.theme.dim(),
                None => match depth {
                    0 => self.theme.style(self.theme.adapt(mix(self.theme.border, self.theme.accent, 0.55))),
                    1 => self.theme.style(self.theme.accent2),
                    _ => self.theme.dim(),
                },
            };
            rest.push(Span::styled("▎ ", rail_style));
        }
        let mut first = rest.clone();
        if let Some((label, pending)) = &mut self.footnote {
            let tag = format!("[^{label}] ");
            let pad = " ".repeat(width(&tag));
            if *pending {
                first.push(Span::styled(tag, self.theme.style(self.theme.accent2)));
                *pending = false;
            } else {
                first.push(Span::raw(pad.clone()));
            }
            rest.push(Span::raw(pad));
        }
        let depth = self.lists.len();
        for (i, l) in self.lists.iter_mut().enumerate() {
            let last = i + 1 == depth;
            let (marker, marker_style) = match (l.task.filter(|_| last), l.next) {
                (Some(true), _) => ("☑ ".to_string(), self.theme.style(self.theme.success)),
                (Some(false), _) => ("☐ ".to_string(), self.theme.style(self.theme.accent)),
                (None, Some(n)) => (format!("{n:>w$}. ", w = l.digits), self.theme.style(self.theme.h1)),
                (None, None) => {
                    let (glyph, color) = match i % 3 {
                        0 => ("• ", self.theme.accent),
                        1 => ("◦ ", self.theme.accent2),
                        _ => ("– ", self.theme.dim),
                    };
                    (glyph.to_string(), self.theme.style(color))
                }
            };
            let pad = " ".repeat(width(&marker));
            if last && l.marker_pending {
                first.push(Span::styled(marker, marker_style));
                l.marker_pending = false;
                if let Some(n) = l.next.as_mut() {
                    *n += 1;
                }
            } else {
                first.push(Span::raw(pad.clone()));
            }
            rest.push(Span::raw(pad));
        }
        (first, rest)
    }

    fn blank(&mut self) {
        if let Some(last) = self.out.last() {
            if !last.spans.is_empty() {
                if let Some(bg) = self.callout_bg() {
                    // Keep callout rail continuous across internal blank lines.
                    let (_, rest) = self.prefixes();
                    self.out.push(self.paint_callout_line(Line::from(rest), bg));
                } else {
                    self.out.push(Line::default());
                }
            }
        }
    }

    /// Paints a whisper-subtle tinted background across a callout row up to `self.width`.
    pub(super) fn paint_callout_line(&self, mut line: Line<'static>, bg: Color) -> Line<'static> {
        let wash = Style::default().bg(bg);
        let mut used = 0usize;
        for s in &mut line.spans {
            used += width(&s.content);
            if s.style.bg.is_none() {
                s.style = s.style.patch(wash);
            }
        }
        if used < self.width {
            line.spans.push(Span::styled(" ".repeat(self.width - used), wash));
        }
        line
    }

    /// Starts a block: a blank line between blocks, unless the block is the first line of a list item
    /// or directly follows a callout banner.
    fn block_start(&mut self) {
        if self.callout_just_opened {
            self.callout_just_opened = false;
            return;
        }
        let pending =
            self.lists.last().is_some_and(|l| l.marker_pending) || self.footnote.as_ref().is_some_and(|(_, p)| *p);
        if !pending {
            self.blank();
        }
    }

    fn flush(&mut self) {
        if self.runs.is_empty() {
            return;
        }
        let runs = std::mem::take(&mut self.runs);
        let (first, rest) = self.prefixes();
        let (mut lines, conts) = wrap_runs_ex(&runs, self.width, &first, &rest);
        if let Some(bg) = self.callout_bg() {
            lines = lines.into_iter().map(|l| self.paint_callout_line(l, bg)).collect();
        }
        let base = self.out.len() as u32;
        self.meta.conts.extend(conts.into_iter().map(|c| crate::regions::Cont { line: c.line + base, ..c }));
        self.out.extend(lines);
    }

    fn push_text(&mut self, text: &str) {
        if self.cell.is_some() {
            let style = self.cell_inline_style();
            if let Some(c) = &mut self.cell {
                c.push(text, style);
            }
            return;
        }
        if let Some((_, buf)) = &mut self.code {
            buf.push_str(text);
            return;
        }
        let style = self.base_style();
        self.runs.push((text.to_string(), style));
    }
}

/// `md` rendered at `width` columns.
pub fn render(md: &str, width: usize, theme: &Theme) -> Vec<Line<'static>> {
    render_as(md, width, theme, false)
}

/// `md` rendered at `width` columns, its code blocks interpreted when `interpreted`.
pub fn render_as(md: &str, width: usize, theme: &Theme, interpreted: bool) -> Vec<Line<'static>> {
    render_as_meta(md, width, theme, interpreted).0
}

/// [`render_as`] and the boxes and wrapped rows of its lines. A reply that keeps growing is not parsed again
/// from its first byte: see [`stream`].
pub fn render_as_meta(md: &str, width: usize, theme: &Theme, interpreted: bool) -> (Vec<Line<'static>>, Meta) {
    crate::terminal::contained(|| stream::render(md, width, theme, interpreted, stream::MIN_LEN)).unwrap_or_else(|| {
        // a bug in drawing this text: it is shown as it was written, wrapped, and the rest of the screen lives on
        let style = ratatui::style::Style::default().fg(theme.fg);
        (crate::render::wrap::wrap_plain(md, width.max(8), style, &[]), Meta::default())
    })
}

/// The whole of `md`, from its first byte.
fn render_whole(md: &str, width: usize, theme: &Theme, interpreted: bool) -> (Vec<Line<'static>>, Meta) {
    // escapes cleaned before parsing: the parser splits "\x1b[31m" at the bracket, and a span
    // cleaned on its own would leave "[31m" behind
    let raw_md = md;
    let md = &*crate::render::wrap::clean(md);
    let raw = (raw_md.contains('\t') && raw_md.replace('\t', "    ") == md)
        .then(|| (raw_md.split('\n').map(str::to_string).collect::<Vec<_>>(), 0));
    let width = width.max(8);
    let mut r = Renderer {
        theme,
        raw,
        width,
        out: Vec::new(),
        runs: Vec::new(),
        bold: 0,
        italic: 0,
        strike: 0,
        link: None,
        heading: None,
        lists: Vec::new(),
        quotes: Vec::new(),
        callout_just_opened: false,
        footnote: None,
        code: None,
        table: None,
        cell: None,
        in_paragraph: false,
        list_sizes: Default::default(),
        interpreted,
        meta: Meta::default(),
    };
    let opts = Options::ENABLE_TABLES
        | Options::ENABLE_STRIKETHROUGH
        | Options::ENABLE_TASKLISTS
        | Options::ENABLE_GFM
        | Options::ENABLE_FOOTNOTES
        | Options::ENABLE_MATH;
    r.list_sizes = list_sizes(md, opts);
    for ev in Parser::new_ext(md, opts) {
        r.event(ev);
    }
    r.flush();
    if let Some((lang, text)) = r.code.take() {
        r.code_block(&lang, &text);
    }
    (r.out, r.meta)
}

/// How many items each list has, in document order (nested lists included, by their start).
fn list_sizes(md: &str, opts: Options) -> std::collections::VecDeque<usize> {
    let mut stack: Vec<(usize, usize)> = Vec::new(); // (position in `out`, items so far)
    let mut out: Vec<usize> = Vec::new();
    for ev in Parser::new_ext(md, opts) {
        match ev {
            Event::Start(Tag::List(_)) => {
                stack.push((out.len(), 0));
                out.push(0);
            }
            Event::Start(Tag::Item) => {
                if let Some(top) = stack.last_mut() {
                    top.1 += 1;
                }
            }
            Event::End(TagEnd::List(_)) => {
                if let Some((pos, n)) = stack.pop() {
                    out[pos] = n;
                }
            }
            _ => {}
        }
    }
    out.into_iter().collect()
}

mod code_block;
mod events;
mod inline;
pub(crate) mod math;
pub(crate) mod mermaid;
mod stream;
mod table;
pub(crate) mod visuals;

#[cfg(test)]
pub(crate) mod stream_tests;

pub use inline::*;

#[cfg(test)]
mod tests;

mod sweep;
pub use sweep::{h1_sweep, SWEEP_MS};
