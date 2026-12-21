use super::*;

#[derive(Debug, Clone)]
enum SeqStep {
    Msg { from: usize, to: usize, label: String, dashed: bool },
    Note { text: String },
}

/// A cell that the wide character to its left covers: a row skips it when it is drawn.
const COVERED: char = '\0';

/// Writes `text` into `row` from column `col`, each character in as many cells as it is wide, so that a row is as
/// wide on screen as it has cells. A character that does not fit whole, and one of no width, is left out.
fn put(row: &mut [(char, Style)], col: usize, text: &str, st: Style) {
    let mut at = col;
    for ch in text.chars() {
        let w = unicode_width::UnicodeWidthChar::width(ch).unwrap_or(0);
        if w == 0 {
            continue;
        }
        if at + w > row.len() {
            break;
        }
        row[at] = (ch, st);
        for cell in &mut row[at + 1..at + w] {
            *cell = (COVERED, st);
        }
        at += w;
    }
}

pub(super) fn render_sequence(src: &str, max_w: usize, theme: &Theme) -> Option<Vec<Line<'static>>> {
    let mut actors: Vec<(String, String)> = Vec::new();
    let mut idx: HashMap<String, usize> = HashMap::new();
    let mut steps: Vec<SeqStep> = Vec::new();

    let mut intern = |id: &str, alias: Option<&str>| -> usize {
        let id = id.trim();
        if let Some(&i) = idx.get(id) {
            if let Some(a) = alias {
                actors[i].1 = clean_label(a);
            }
            return i;
        }
        let i = actors.len();
        let label = alias.map(clean_label).unwrap_or_else(|| id.to_string());
        actors.push((id.to_string(), label));
        idx.insert(id.to_string(), i);
        i
    };

    for raw in src.lines().skip(1) {
        let line = strip_comment(raw).trim();
        if line.is_empty() {
            continue;
        }
        let lower = line.to_ascii_lowercase();
        if let Some(rest) = line.strip_prefix("participant ").or_else(|| line.strip_prefix("actor ")) {
            if let Some((id, alias)) = rest.split_once(" as ") {
                intern(id, Some(alias));
            } else {
                intern(rest, None);
            }
            continue;
        }
        if lower.starts_with("note ") {
            if let Some((_, text)) = line.split_once(':') {
                steps.push(SeqStep::Note { text: text.trim().to_string() });
            }
            continue;
        }
        if lower.starts_with("activate ")
            || lower.starts_with("deactivate ")
            || lower.starts_with("autonumber")
            || lower == "end"
            || lower.starts_with("loop ")
            || lower.starts_with("alt ")
            || lower.starts_with("else")
            || lower.starts_with("opt ")
        {
            if lower.starts_with("loop ") || lower.starts_with("alt ") || lower.starts_with("opt ") {
                steps.push(SeqStep::Note { text: line.to_string() });
            }
            continue;
        }
        for &(op, dashed) in &[
            ("-->>", true),
            ("->>", false),
            ("-->", true),
            ("->", false),
            ("--)", true),
            ("-)", false),
            ("--x", true),
            ("-x", false),
        ] {
            if let Some((lhs, rhs)) = line.split_once(op) {
                let (to_raw, msg) = rhs.split_once(':').unwrap_or((rhs, ""));
                let from_id = lhs.trim().trim_end_matches(['+', '-']);
                let to_id = to_raw.trim().trim_start_matches(['+', '-']);
                if !from_id.is_empty() && !to_id.is_empty() {
                    let from = intern(from_id, None);
                    let to = intern(to_id, None);
                    steps.push(SeqStep::Msg { from, to, label: msg.trim().to_string(), dashed });
                }
                break;
            }
        }
    }

    if actors.is_empty() || steps.is_empty() {
        return None;
    }

    let palette =
        if theme.mono { [Color::Reset; 5] } else { [theme.accent, theme.info, theme.accent2, theme.h1, theme.success] };

    let n = actors.len();
    let min_col = 12usize;
    if n <= 5 && n * min_col <= max_w {
        let col_w = (max_w / n).min(24);
        let centers: Vec<usize> = (0..n).map(|i| i * col_w + col_w / 2).collect();
        let mut out = Vec::new();
        // Participant headers (3 rows).
        let (mut top, mut mid, mut bot) = (Vec::new(), Vec::new(), Vec::new());
        for (i, (_, label)) in actors.iter().enumerate() {
            let color = palette[i % palette.len()];
            let border = if theme.mono { Style::default() } else { theme.style(color) };
            let txt_st = if theme.mono {
                Style::default().add_modifier(Modifier::BOLD)
            } else {
                Style::default().fg(theme.strong).add_modifier(Modifier::BOLD)
            };
            let lbl = truncate(label, col_w.saturating_sub(5).max(3));
            let bw = width(&lbl) + 4;
            let lpad = col_w.saturating_sub(bw) / 2;
            let rpad = col_w.saturating_sub(bw + lpad);
            top.push(Span::raw(" ".repeat(lpad)));
            top.push(Span::styled(format!("╭{}╮", "─".repeat(bw - 2)), border));
            top.push(Span::raw(" ".repeat(rpad)));
            mid.push(Span::raw(" ".repeat(lpad)));
            mid.push(Span::styled("│ ", border));
            mid.push(Span::styled(lbl, txt_st));
            mid.push(Span::styled(" │", border));
            mid.push(Span::raw(" ".repeat(rpad)));
            let stem_l = (bw - 2) / 2;
            let stem_r = (bw - 2).saturating_sub(stem_l + 1);
            bot.push(Span::raw(" ".repeat(lpad)));
            bot.push(Span::styled(format!("╰{}┬{}╯", "─".repeat(stem_l), "─".repeat(stem_r)), border));
            bot.push(Span::raw(" ".repeat(rpad)));
        }
        out.push(Line::from(top));
        out.push(Line::from(mid));
        out.push(Line::from(bot));

        let total_cols = n * col_w;
        let rail_st = if theme.mono { theme.dim() } else { theme.style(theme.border) };
        let draw_lifelines = |buf: &mut Vec<(char, Style)>| {
            for &c in &centers {
                if c < buf.len() {
                    buf[c] = ('│', rail_st);
                }
            }
        };
        let to_line = |buf: Vec<(char, Style)>| -> Line<'static> {
            let mut spans: Vec<Span<'static>> = Vec::new();
            for (ch, st) in buf.into_iter().filter(|&(ch, _)| ch != COVERED) {
                match spans.last_mut() {
                    Some(last) if last.style == st => last.content.to_mut().push(ch),
                    _ => spans.push(Span::styled(ch.to_string(), st)),
                }
            }
            Line::from(spans)
        };

        for step in &steps {
            match step {
                SeqStep::Note { text } => {
                    let mut buf = vec![(' ', Style::default()); total_cols];
                    draw_lifelines(&mut buf);
                    let note = truncate(text, total_cols.saturating_sub(4).max(4));
                    let st = if theme.mono { theme.dim() } else { theme.style(theme.warn) };
                    put(&mut buf, 2, &note, st);
                    out.push(to_line(buf));
                }
                SeqStep::Msg { from, to, label, dashed } => {
                    let a_col = centers[*from];
                    let b_col = centers[*to];
                    let msg_color = if *dashed { theme.success } else { palette[*from % palette.len()] };
                    let arrow_st = if theme.mono { Style::default() } else { theme.style(msg_color) };
                    let lbl_st = if theme.mono { Style::default() } else { theme.style(theme.fg) };
                    if *from == *to {
                        let mut buf = vec![(' ', Style::default()); total_cols];
                        draw_lifelines(&mut buf);
                        let room = total_cols.saturating_sub(a_col + 4).max(3);
                        let lbl = truncate(label, room);
                        put(&mut buf, a_col + 2, &format!("↻ {lbl}"), arrow_st);
                        out.push(to_line(buf));
                        continue;
                    }
                    let (lo, hi) = (a_col.min(b_col), a_col.max(b_col));
                    let span_w = hi.saturating_sub(lo + 1);
                    // Label row above arrow
                    if !label.is_empty() {
                        let mut lbuf = vec![(' ', Style::default()); total_cols];
                        draw_lifelines(&mut lbuf);
                        let lbl = truncate(label, span_w.saturating_sub(1).max(2));
                        let lw = width(&lbl);
                        put(&mut lbuf, lo + 1 + span_w.saturating_sub(lw) / 2, &lbl, lbl_st);
                        out.push(to_line(lbuf));
                    }
                    // Arrow row
                    let mut abuf = vec![(' ', Style::default()); total_cols];
                    draw_lifelines(&mut abuf);
                    let line_ch = if *dashed { '┄' } else { '─' };
                    abuf[lo] = ('├', arrow_st);
                    abuf[hi] = ('┤', arrow_st);
                    for cell in &mut abuf[(lo + 1)..hi] {
                        *cell = (line_ch, arrow_st);
                    }
                    if a_col < b_col && hi > lo + 1 {
                        abuf[hi - 1] = ('▶', arrow_st);
                    } else if b_col < a_col && lo + 1 < hi {
                        abuf[lo + 1] = ('◀', arrow_st);
                    }
                    out.push(to_line(abuf));
                }
            }
        }
        return Some(out);
    }

    // Narrow fallback: aligned step list.
    let mut out = Vec::new();
    for step in &steps {
        match step {
            SeqStep::Note { text } => {
                out.push(Line::from(Span::styled(
                    format!("  · {}", truncate(text, max_w.saturating_sub(4))),
                    theme.style(theme.warn),
                )));
            }
            SeqStep::Msg { from, to, label, dashed } => {
                let arrow = if *dashed { " ┄▶ " } else { " ──▶ " };
                let a = &actors[*from].1;
                let b = &actors[*to].1;
                let head = format!("{a}{arrow}{b}");
                let room = max_w.saturating_sub(width(&head) + 2).max(4);
                out.push(Line::from(vec![
                    Span::styled(a.clone(), theme.style(palette[*from % palette.len()])),
                    Span::styled(arrow, theme.dim()),
                    Span::styled(b.clone(), theme.style(palette[*to % palette.len()])),
                    Span::raw(if label.is_empty() { "" } else { "  " }),
                    Span::styled(truncate(label, room), Style::default().fg(theme.fg)),
                ]));
            }
        }
    }
    Some(out)
}
