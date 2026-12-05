//! Tables: styled cells wrapped inside their column, aligned, semantically tinted, and cleanly
//! copied as TSV.

use pulldown_cmark::Alignment;
use ratatui::style::Style;
use ratatui::text::{Line, Span};

use super::super::wrap::width;
use super::{Cell, Renderer, TableCtx};
use crate::regions::{Kind, Region};
use crate::theme::Theme;

type StyledLine = Vec<(String, Style)>;

/// Wraps styled runs of a single cell into lines of at most `w` columns, breaking at spaces when
/// possible and preserving each word's inline style (`bold`, `code`, `link`, `emphasis`, swatches).
fn wrap_cell_runs(runs: &[(String, Style)], w: usize, fallback: Style) -> Vec<StyledLine> {
    let w = w.max(1);
    let mut words: Vec<(String, Style)> = Vec::new();
    for (text, style) in runs {
        let mut cur = String::new();
        for ch in text.chars() {
            if ch.is_whitespace() {
                if !cur.is_empty() {
                    words.push((std::mem::take(&mut cur), *style));
                }
            } else {
                cur.push(ch);
            }
        }
        if !cur.is_empty() {
            words.push((cur, *style));
        }
    }
    if words.is_empty() {
        return vec![Vec::new()];
    }

    let mut lines: Vec<StyledLine> = Vec::new();
    let mut cur: StyledLine = Vec::new();
    let mut cur_w = 0usize;
    let push_seg = |target: &mut StyledLine, text: String, st: Style| {
        if text.is_empty() {
            return;
        }
        match target.last_mut() {
            Some(last) if last.1 == st => last.0.push_str(&text),
            _ => target.push((text, st)),
        }
    };

    for (mut word, st) in words {
        while width(&word) > w {
            if !cur.is_empty() {
                lines.push(std::mem::take(&mut cur));
                cur_w = 0;
            }
            let head = truncate_hard(&word, w);
            word = word[head.len()..].to_string();
            lines.push(vec![(head, st)]);
        }
        let ww = width(&word);
        if cur.is_empty() {
            push_seg(&mut cur, word, st);
            cur_w = ww;
        } else if cur_w + 1 + ww <= w {
            push_seg(&mut cur, " ".to_string(), fallback);
            push_seg(&mut cur, word, st);
            cur_w += 1 + ww;
        } else {
            lines.push(std::mem::take(&mut cur));
            push_seg(&mut cur, word, st);
            cur_w = ww;
        }
    }
    if !cur.is_empty() || lines.is_empty() {
        lines.push(cur);
    }
    lines
}

/// The longest start of `s` that fits in `w` columns (at least one char).
fn truncate_hard(s: &str, w: usize) -> String {
    let mut out = String::new();
    for c in s.chars() {
        let mut next = out.clone();
        next.push(c);
        if width(&next) > w && !out.is_empty() {
            break;
        }
        out = next;
    }
    out
}

/// `s` cut to at most `w` columns, with the cut marked by an ellipsis when it is longer.
fn cut_label(s: &str, w: usize) -> String {
    if width(s) <= w {
        return s.to_string();
    }
    let mut out = truncate_hard(s, w.saturating_sub(1).max(1));
    out.push('…');
    out
}

/// Subtle semantic colour for plain unstyled body cells (status tokens, empty placeholders).
fn semantic_cell_style(plain: &str, theme: &Theme) -> Style {
    if theme.mono {
        return Style::default();
    }
    let t = plain.trim();
    if t.is_empty() {
        return Style::default();
    }
    if t.starts_with('✓') || t.starts_with('✔') {
        return theme.style(theme.success);
    }
    if t.starts_with('✗') || t.starts_with('✘') {
        return theme.style(theme.error);
    }
    if t.starts_with('⚠') || t.starts_with('▲') {
        return theme.style(theme.warn);
    }
    match t.to_ascii_lowercase().as_str() {
        "pass" | "passed" | "ok" | "yes" | "done" | "live" | "ready" | "true" | "active" => theme.style(theme.success),
        "fail" | "failed" | "error" | "broken" | "critical" | "no" | "false" | "blocked" => theme.style(theme.error),
        "warn" | "warning" | "partial" | "pending" | "wip" | "beta" | "slow" | "tie" => theme.style(theme.warn),
        "—" | "–" | "-" | "n/a" | "none" | "null" => theme.dim(),
        _ => Style::default(),
    }
}

/// Applies `base` (header or semantic body colour) to unstyled runs of a cell while preserving
/// explicit inline code, links, bold, emphasis, and hex colour swatches.
fn resolved_runs(cell: &Cell, base: Style) -> Vec<(String, Style)> {
    if cell.runs.is_empty() {
        return Vec::new();
    }
    cell.runs
        .iter()
        .map(|(text, st)| {
            let merged = if st.fg.is_none() && st.bg.is_none() { base.patch(*st) } else { *st };
            (text.clone(), merged)
        })
        .collect()
}

fn styled_line_width(line: &StyledLine) -> usize {
    line.iter().map(|(s, _)| width(s)).sum()
}

fn push_padded_cell(
    spans: &mut Vec<Span<'static>>,
    line: &StyledLine,
    col_w: usize,
    align: Option<Alignment>,
    pad_style: Style,
) {
    let used = styled_line_width(line);
    let pad = col_w.saturating_sub(used);
    let (left, right) = match align {
        Some(Alignment::Right) => (pad, 0),
        Some(Alignment::Center) => (pad / 2, pad - pad / 2),
        _ => (0, pad),
    };
    if left > 0 {
        spans.push(Span::styled(" ".repeat(left), pad_style));
    }
    for (text, st) in line {
        spans.push(Span::styled(text.clone(), *st));
    }
    if right > 0 {
        spans.push(Span::styled(" ".repeat(right), pad_style));
    }
}

impl<'t> Renderer<'t> {
    /// A table too wide for `avail` columns, drawn as one record per body row: a `head: value` line for each
    /// column, a dim rule between records. `rows` holds the head row first when `has_head`. A table with a head
    /// and no body is drawn as one record of its head cells, labelled `col N`.
    fn stacked(
        &mut self,
        rows: &[Vec<Cell>],
        has_head: bool,
        cols: usize,
        avail: usize,
        prefix_w: usize,
        rest: &[Span<'static>],
    ) {
        let plain = |r: &Vec<Cell>, ci: usize| r.get(ci).map_or("", |c| c.plain.trim()).to_string();
        let head: Vec<String> = if has_head { (0..cols).map(|ci| plain(&rows[0], ci)).collect() } else { Vec::new() };
        let body: Vec<&Vec<Cell>> = rows.iter().skip(usize::from(has_head)).collect();
        // a head with no body keeps its cells as the one record, so nothing the table held is lost
        let (records, labelled): (Vec<&Vec<Cell>>, bool) =
            if body.is_empty() { (rows.iter().collect(), false) } else { (body, has_head) };
        let labels: Vec<String> = (0..cols)
            .map(|ci| match head.get(ci) {
                Some(h) if labelled && !h.is_empty() => format!("{h}:"),
                _ => format!("col {}:", ci + 1),
            })
            .collect();
        let label_w = labels.iter().map(|l| width(l)).max().unwrap_or(1).min(avail / 2).max(2);
        let labels: Vec<String> = labels.iter().map(|l| cut_label(l, label_w)).collect();
        let value_w = avail.saturating_sub(label_w + 1).max(1);
        let head_style = self.theme.heading(2);
        let first_row = self.out.len();
        let mut tsrc: Vec<String> = Vec::new();
        let mut tskip: Vec<u32> = Vec::new();
        for (ri, row) in records.iter().copied().enumerate() {
            if ri > 0 {
                let mut spans = rest.to_vec();
                spans.push(Span::styled("╌".repeat(avail), self.theme.dim2()));
                self.out.push(Line::from(spans));
                tskip.push((self.out.len() - 1) as u32);
                tsrc.push(String::new());
            }
            for (ci, label) in labels.iter().enumerate() {
                let empty_cell = Cell::default();
                let cell = row.get(ci).unwrap_or(&empty_cell);
                let base = semantic_cell_style(&cell.plain, self.theme);
                let runs = resolved_runs(cell, base);
                let value = wrap_cell_runs(&runs, value_w, base);
                for (li, segs) in value.iter().enumerate() {
                    let mut spans = rest.to_vec();
                    if li == 0 {
                        let pad = label_w.saturating_sub(width(label));
                        spans.push(Span::styled(label.clone(), head_style));
                        if !segs.is_empty() {
                            spans.push(Span::raw(format!("{} ", " ".repeat(pad))));
                            for (text, st) in segs {
                                spans.push(Span::styled(text.clone(), *st));
                            }
                        }
                        if ci == 0 {
                            let tsv = (0..cols).map(|c| plain(row, c)).collect::<Vec<_>>().join("\t");
                            // the first record's copy starts with the head row
                            if ri == 0 && labelled {
                                tsrc.push(format!("{}\n{tsv}", head.join("\t")));
                            } else {
                                tsrc.push(tsv);
                            }
                        } else {
                            tskip.push(self.out.len() as u32);
                            tsrc.push(String::new());
                        }
                    } else {
                        spans.push(Span::raw(" ".repeat(label_w + 1)));
                        for (text, st) in segs {
                            spans.push(Span::styled(text.clone(), *st));
                        }
                        tskip.push(self.out.len() as u32);
                        tsrc.push(String::new());
                    }
                    self.out.push(Line::from(spans));
                }
            }
        }
        if self.out.len() > first_row {
            let mut r = Region::new(Kind::Table, first_row, self.out.len() - 1, prefix_w);
            if tsrc.len() == self.out.len() - first_row {
                r.src = Some(std::sync::Arc::new(tsrc));
                r.skip = tskip;
            }
            self.meta.regions.push(r);
        }
    }

    pub(super) fn table(&mut self, t: TableCtx) {
        self.block_start();
        let (_, rest) = self.prefixes();
        let prefix_w: usize = rest.iter().map(|s| width(&s.content)).sum();
        let avail = self.width.saturating_sub(prefix_w).max(8);
        let mut rows: Vec<Vec<Cell>> = Vec::new();
        if !t.head.is_empty() {
            rows.push(t.head.clone());
        }
        rows.extend(t.rows.iter().cloned());
        let cols = rows.iter().map(Vec::len).max().unwrap_or(0);
        if cols == 0 {
            return;
        }
        let mut widths = vec![1usize; cols];
        for r in &rows {
            for (i, c) in r.iter().enumerate() {
                widths[i] = widths[i].max(width(c.plain.trim()));
            }
        }
        // shrink the widest columns until the table fits
        let sep = 3 * cols.saturating_sub(1);
        while widths.iter().sum::<usize>() + sep > avail {
            let (i, _) = widths.iter().enumerate().max_by_key(|(_, w)| **w).unwrap_or((0, &0));
            if widths[i] <= 3 {
                break;
            }
            widths[i] -= 1;
        }
        let has_head = !t.head.is_empty();
        if widths.iter().sum::<usize>() + sep > avail {
            // even the narrowest columns do not fit: one record per row, one line per column
            self.stacked(&rows, has_head, cols, avail, prefix_w, &rest);
            return;
        }
        let first_row = self.out.len();
        let head_style = self.theme.heading(2);
        let grid_style = if self.theme.mono { self.theme.dim() } else { self.theme.style(self.theme.border) };
        let empty_cell = Cell::default();
        // a long cell wraps inside its column; the row grows to its tallest cell
        let wrapped: Vec<Vec<Vec<StyledLine>>> = rows
            .iter()
            .enumerate()
            .map(|(ri, r)| {
                let is_head = has_head && ri == 0;
                widths
                    .iter()
                    .enumerate()
                    .map(|(ci, w)| {
                        let cell = r.get(ci).unwrap_or(&empty_cell);
                        let base = if is_head { head_style } else { semantic_cell_style(&cell.plain, self.theme) };
                        let runs = resolved_runs(cell, base);
                        wrap_cell_runs(&runs, *w, base)
                    })
                    .collect()
            })
            .collect();
        // once a body row spans lines, a faint rule keeps the rows apart
        let ruled = wrapped.iter().skip(usize::from(has_head)).any(|c| c.iter().any(|l| l.len() > 1));
        let mut tsrc: Vec<String> = Vec::new();
        let mut tskip: Vec<u32> = Vec::new();
        let empty_line: StyledLine = Vec::new();
        for (ri, cells) in wrapped.iter().enumerate() {
            if ruled && ri > usize::from(has_head) {
                let mut spans = rest.clone();
                let line: Vec<String> = widths.iter().map(|w| "╌".repeat(*w)).collect();
                spans.push(Span::styled(line.join("╌┼╌"), self.theme.dim2()));
                self.out.push(Line::from(spans));
                tskip.push((self.out.len() - 1) as u32);
                tsrc.push(String::new());
            }
            let height = cells.iter().map(Vec::len).max().unwrap_or(1);
            let pad_style = if has_head && ri == 0 { head_style } else { Style::default() };
            for li in 0..height {
                let mut spans = rest.clone();
                if li == 0 {
                    let full: Vec<&str> = (0..cols).map(|ci| rows[ri].get(ci).map_or("", |c| c.plain.trim())).collect();
                    tsrc.push(full.join("\t"));
                } else {
                    tskip.push(self.out.len() as u32);
                    tsrc.push(String::new());
                }
                for (ci, w) in widths.iter().enumerate() {
                    let segs = cells[ci].get(li).unwrap_or(&empty_line);
                    push_padded_cell(&mut spans, segs, *w, t.aligns.get(ci).copied(), pad_style);
                    if ci + 1 < cols {
                        spans.push(Span::styled(" │ ", grid_style));
                    }
                }
                self.out.push(Line::from(spans));
            }
            if has_head && ri == 0 {
                let mut spans = rest.clone();
                let line: Vec<String> = widths.iter().map(|w| "─".repeat(*w)).collect();
                spans.push(Span::styled(line.join("─┼─"), grid_style));
                self.out.push(Line::from(spans));
                tskip.push((self.out.len() - 1) as u32);
                tsrc.push(String::new());
            }
        }
        if self.out.len() > first_row {
            let mut r = Region::new(Kind::Table, first_row, self.out.len() - 1, prefix_w);
            if tsrc.len() == self.out.len() - first_row {
                r.src = Some(std::sync::Arc::new(tsrc));
                r.skip = tskip;
            }
            self.meta.regions.push(r);
        }
    }
}
