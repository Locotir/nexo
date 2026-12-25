use super::*;
use crate::render::blocks::Block;

/// How long the copy glow lasts, and how long the "new" pill takes to slide in.
pub const COPY_GLOW_MS: u64 = 500;
pub const PILL_IN_MS: u64 = 250;

pub(super) fn draw_transcript(f: &mut Frame, app: &mut App, area: Rect) {
    app.transcript_area = area;
    if area.height == 0 || area.width == 0 {
        return;
    }
    // Reserve a real gutter: block content often starts with an icon, not a space.
    // Keeping it separate also leaves copy, links and hit testing aligned with the text.
    let gutter = (area.width >= 3).then_some(area.x);
    let area = if gutter.is_some() { Rect::new(area.x + 1, area.y, area.width - 1, area.height) } else { area };
    app.transcript_area = area;
    let text_w = area.width.saturating_sub(1).max(1) as usize;
    let height = area.height as usize;
    if height != app.last_height {
        app.last_height = height;
        app.invalidate_opened_tools();
    }
    let t = crate::trace::span("layout");
    app.layout(text_w);
    drop(t);
    app.settle(height);
    app.reveal_step();
    let scroll = app.glide(height);
    // The content can move under a stationary pointer throughout the glide.
    if app.modal.is_none() && app.palette.is_none() {
        if let Some((x, y)) = app.pointer_pos {
            // Other regions' hit boxes are rebuilt later in the frame; don't
            // replace their hover using incomplete geometry here.
            if crate::modal::contains(area, x, y) {
                let ptr_key = (x, y, scroll, app.total_lines, app.blocks.len(), app.layout_ver);
                if app.last_pointer_key != Some(ptr_key) {
                    app.last_pointer_key = Some(ptr_key);
                    app.pointer_moved(x, y);
                }
            } else {
                app.last_pointer_key = None;
            }
        } else {
            app.last_pointer_key = None;
        }
    } else {
        app.last_pointer_key = None;
    }
    let theme = app.theme.clone();
    let hovered_head = match app.hover {
        Hover::Head(i) => Some(i),
        Hover::Link { y, .. } if y >= area.y && y < area.bottom() => app.block_at_line(scroll + (y - area.y) as usize),
        _ => None,
    };
    let hovered_link = match app.hover {
        Hover::Link { y, from, to } if y >= area.y => Some(((y - area.y) as usize, from, to)),
        _ => None,
    };
    let query = app.search.as_ref().filter(|s| !s.query.is_empty()).map(|s| s.query.to_lowercase());
    let current_match = app.search.as_ref().and_then(|s| s.matches.get(s.current).copied());
    let selected = app.selected;
    let (now, on) = (app.now(), app.fx_on() && app.modal.is_none() && app.palette.is_none());
    app.fx.block_sel.note(selected, now, on);
    let glide = app.fx.block_sel;
    let selection = app.selection.clone();
    let now_fx = app.now();
    let mut out: Vec<Line<'static>> = Vec::with_capacity(height);
    let mut brackets = Vec::new();
    let mut line = scroll;
    let end = (scroll + height).min(app.total_lines);
    let mut bi = match app.offsets.binary_search(&scroll) {
        Ok(i) => i,
        Err(i) => i.saturating_sub(1),
    };
    while line < end && bi < app.blocks.len() {
        let off = app.offsets[bi];
        let next = app.offsets.get(bi + 1).copied().unwrap_or(app.total_lines);
        if line >= next {
            bi += 1;
            continue;
        }
        if app.modal.is_some() && matches!(app.blocks[bi], Block::Update { .. }) {
            out.push(Line::default());
            line += 1;
            continue;
        }
        let n = app.shown(bi, text_w);
        let j = line - off;
        let mut l = if j < n { app.lines(bi, text_w)[j].clone() } else { Line::default() };
        // A receipt in sight takes over from the temporary alert, whichever event arrived first.
        if !app.toasts.is_empty()
            && (line == scroll || j == 0)
            && app.follow
            && app.quiet()
            && !app.in_sub()
            && app.modal.is_none()
            && app.palette.is_none()
        {
            app.show_receipt(bi, j..n.min(j + end - line));
        }
        // the first line in sight of a card whose head scrolled away shows the head instead
        let sticky_head = line == scroll && j > 0 && j + 1 < n && sticky(&app.blocks[bi]);
        if sticky_head {
            l = app.lines(bi, text_w)[0].clone().patch_style(Style::default().bg(theme.bg_alt));
        }
        let mut t = app.fade(bi);
        if on && j < n {
            if area.width >= 64 && matches!(app.blocks[bi], Block::Tool { .. } | Block::Group { .. }) {
                if let Some(k) = app.fold_light(bi, j, n, now).filter(|v| *v > 0.0) {
                    if let Some(rail) = l.spans.iter_mut().find(|s| !s.content.trim().is_empty()) {
                        let base = rail.style.fg.unwrap_or(theme.fg);
                        rail.style = rail.style.fg(crate::motion::fade(&theme, base, theme.accent, k * 0.65));
                    }
                }
            }
            if j == 0 || sticky_head {
                if let Some((position, colour)) = app.handoff(bi, now) {
                    // Travel between the chat margin and the agent's target, never through a badge.
                    let x = position * l.width().min(26) as f32;
                    let mut col = 0;
                    for span in &mut l.spans {
                        let start = col;
                        col += span.width();
                        if span.style.bg.is_none() && start as f32 <= x + 2.0 && col as f32 >= x - 2.0 {
                            span.style = span.style.fg(colour);
                        }
                    }
                }
            } else {
                t = t.min(app.output_fade(bi, now));
            }
        }
        if t < 1.0 && !theme.mono {
            l = fade_in(l, &theme, t);
            if on && matches!(app.blocks[bi], crate::render::blocks::Block::User { .. }) {
                l = crate::fx_stream::band_in(l, &theme, t);
            }
        }
        if let Some(ms) =
            app.sweep_ms(bi).filter(|_| matches!(app.blocks[bi], crate::render::blocks::Block::Assistant { .. }))
        {
            l = crate::render::markdown::h1_sweep(l, &theme, ms);
        }
        // The bracket occupies its own gutter, even on icon and empty rows.
        let lvl = glide.level(bi, now);
        if lvl > 0.0 && j < n {
            let bar = crate::motion::fade(&theme, theme.border, theme.accent, lvl);
            brackets.push((line - scroll, bracket_part(j, n), theme.style(bar).add_modifier(Modifier::BOLD)));
            if j == 0 {
                l = l.patch_style(if lvl >= 1.0 {
                    theme.selection()
                } else {
                    crate::motion::lit_style(&theme, Style::default(), lvl)
                });
            }
        }
        if hovered_head == Some(bi) && j < n && app.block_hoverable(bi) && !(lvl > 0.0 && j == 0) {
            let end = text_end(&l);
            l = style_cols(l, 0, end, theme.hover());
        }
        // the link under the pointer lights up
        if let Some((row, from, to)) = hovered_link.filter(|(row, ..)| *row == line - scroll) {
            let _ = row;
            l = style_cols(
                l,
                (from - area.x) as usize,
                (to - area.x) as usize,
                theme.hover().add_modifier(if theme.mono {
                    Modifier::UNDERLINED | Modifier::BOLD
                } else {
                    Modifier::UNDERLINED
                }),
            );
        }
        // Search and selection must keep their background even over a hovered link.
        if let Some(q) = &query {
            l = highlight(l, q, theme.highlight(), current_match == Some(line));
        }
        if let Some((from, to)) = selection.as_ref().and_then(|s| s.covers(line)) {
            let end = text_end(&l);
            if from < end {
                l = style_cols(l, from, to.min(end), theme.highlight());
            }
        }
        if let Some((s, at)) = &app.copy_glow {
            if let Some((from, to)) = s.covers(line).filter(|_| crate::motion::within(Some(*at), now_fx, COPY_GLOW_MS))
            {
                let end = text_end(&l);
                if from < end {
                    let p = now_fx.saturating_duration_since(*at).as_millis() as f32 / COPY_GLOW_MS as f32;
                    // the amber between the theme's two warm colours
                    let amber = crate::theme::mix(theme.warn, theme.warn2, 0.5);
                    let warm = crate::motion::fade(&theme, amber, theme.accent, 0.3);
                    // over the terminal's own ink, which nobody knows, the glow brings one that reads
                    let own = theme.fg == Color::Reset && !theme.mono;
                    let text = [theme.fg, theme.dim];
                    let c = theme.wash(theme.ground(), warm, 1.0 - p, if own { &[] } else { &text });
                    let glow = Style::default().bg(c);
                    let glow = if own && c != Color::Reset { glow.fg(theme.ink_on(c)) } else { glow };
                    l = style_cols(l, from, to.min(end), glow);
                }
            }
        }
        // the person's message: its band is filled to the edge here, on screen only, so copying
        // its text never picks up the padding
        if j < n
            && matches!(&app.blocks[bi], crate::render::blocks::Block::User { text, .. } if !crate::render::blocks::is_job_note(text))
        {
            let used = l.width();
            if used < text_w {
                l.spans.push(Span::styled(" ".repeat(text_w - used), l.style));
            }
        }
        out.push(l);
        line += 1;
    }
    f.render_widget(Paragraph::new(Text::from(out)), Rect { width: text_w as u16, ..area });
    if let Some(x) = gutter {
        for (row, symbol, style) in brackets {
            f.buffer_mut()[(x, area.y + row as u16)].set_symbol(symbol).set_style(style);
        }
    }
    app.transcript_bar = None;
    let now = std::time::Instant::now();
    let mut pulse = anim::pulse(app.unseen_at, now);
    // the thumb is lit while the view scrolls, then fades back
    if app.fx_on() {
        let at = app.now();
        app.note_bar(at);
        pulse = pulse.max(crate::fx_chrome::fade_out(app.fx.bar_lit, at, crate::fx_chrome::BAR_MS));
    }
    if app.total_lines > height && area.width > 1 {
        let bar = Bar {
            target: Target::Transcript,
            x: area.x + area.width - 1,
            y: area.y,
            len: area.height,
            content: app.total_lines,
            viewport: height,
            offset: scroll,
        };
        let (top, size) = bar.thumb();
        if on && area.width > 40 {
            if let Some((old, len)) = app.fx.thumb {
                if old != top && pulse > 0.0 {
                    app.fx.wake = Some((if old < top { top - 1 } else { top + size }, now_fx));
                } else if len != size {
                    app.fx.wake = None;
                }
            }
            app.fx.thumb = Some((top, size));
        } else {
            app.fx.thumb = None;
            app.fx.wake = None;
        }
        let look = scrollbar::Look { hot: app.bar_hot(Target::Transcript), pulse, track: true };
        scrollbar::draw(f.buffer_mut(), &bar, &theme, look);
        if let Some((row, at)) =
            app.fx.wake.filter(|(row, at)| *row < bar.len && crate::motion::within(Some(*at), now_fx, 100))
        {
            let k = crate::fx_chrome::fade_out(Some(at), now_fx, 100);
            f.buffer_mut()[(bar.x, bar.y + row)].set_fg(crate::motion::fade(&theme, theme.border, theme.accent2, k));
        }
        app.transcript_bar = Some(bar);
    }
    app.pill = Rect::default();
    let unseen = app.unseen();
    if unseen > 0 && area.height > 1 {
        let pill = format!(" ↓ {unseen} new ");
        let w = width(&pill) as u16;
        if area.width > w + 2 {
            let p = match app.pill_in.filter(|_| app.fx_on()) {
                Some(at) => anim::ease_out(
                    (app.now().saturating_duration_since(at).as_millis() as f64 / PILL_IN_MS as f64).min(1.0),
                ),
                None => 1.0,
            };
            // it slides in a few columns from the left, always visible; `app.pill` is what is drawn
            let home = Rect::new(area.x + area.width - w - 2, area.y + area.height - 1, w, 1);
            let room = home.x.saturating_sub(area.x).min(4) as f64;
            let shift = ((1.0 - p) * room).round() as u16;
            let r = Rect { x: home.x - shift, ..home };
            clear_bg(f, r, &theme);
            f.render_widget(Paragraph::new(Span::styled(pill, pill_style(&theme, app.hover == Hover::Pill, pulse))), r);
            app.pill = r;
        }
    }
    app.evict_far(scroll, height);
}

/// Last non-whitespace column, excluding layout padding in code and message rows.
fn text_end(line: &Line<'_>) -> usize {
    let mut end = line.width();
    for span in line.spans.iter().rev() {
        let trimmed = span.content.trim_end_matches(char::is_whitespace);
        end -= width(&span.content[trimmed.len()..]);
        if !trimmed.is_empty() {
            break;
        }
    }
    end
}

/// The "new below" pill: lit under the pointer, beating while news arrives.
fn pill_style(theme: &Theme, hot: bool, pulse: f32) -> Style {
    let s = theme.bar().add_modifier(Modifier::BOLD);
    if theme.mono {
        return if hot { s.add_modifier(Modifier::UNDERLINED) } else { s };
    }
    if hot {
        return s.bg(theme.accent).fg(theme.ink_on(theme.accent));
    }
    if pulse <= 0.0 {
        return s;
    }
    let from = theme.under(theme.bar_bg);
    s.bg(theme.wash(from, mix(from, theme.accent, pulse * 0.6), 1.0, &[theme.bar_fg]))
}

/// Use the block's actual endpoints, not the viewport's, when it is scrolled.
fn bracket_part(row: usize, height: usize) -> &'static str {
    if height <= 1 {
        "┃"
    } else if row == 0 {
        "┏"
    } else if row + 1 == height {
        "┗"
    } else {
        "┃"
    }
}

/// Blocks whose first line names them, kept in sight while the rest scrolls past.
fn sticky(b: &crate::render::blocks::Block) -> bool {
    use crate::render::blocks::Block;
    matches!(b, Block::Tool { .. } | Block::Reasoning { .. } | Block::Shell { .. })
}

/// Already readable on arrival, then up to full ink. Preserve badge foregrounds and
/// backgrounds as a pair. No text is sliced, moved or rewrapped for the effect.
pub(super) fn fade_in(mut line: Line<'static>, theme: &Theme, t: f32) -> Line<'static> {
    if !theme.mono && t < 1.0 {
        let k = crate::motion::ARRIVE.level(t);
        for span in &mut line.spans {
            if span.style.bg.is_none() {
                let fg = span.style.fg.or(line.style.fg).unwrap_or(theme.fg);
                span.style = span.style.fg(crate::motion::fade(theme, theme.dim, fg, k));
            }
        }
    }
    line
}

/// Marks every occurrence of `q` (lower-case) in the line.
pub(super) fn highlight(line: Line<'static>, q: &str, style: Style, current: bool) -> Line<'static> {
    let mut spans = Vec::new();
    for s in line.spans {
        let text = s.content.to_string();
        let lower = text.to_lowercase();
        // offsets found in `lower` cut `text` only where both have the same character boundaries
        let aligned = lower.len() == text.len() && lower.char_indices().all(|(i, _)| text.is_char_boundary(i));
        if !aligned || !lower.contains(q) {
            if lower.contains(q) {
                spans.push(Span::styled(text, s.style.patch(style)));
            } else {
                spans.push(s);
            }
            continue;
        }
        let mut pos = 0;
        while let Some(i) = lower[pos..].find(q) {
            let start = pos + i;
            if start > pos {
                spans.push(Span::styled(text[pos..start].to_string(), s.style));
            }
            let st = if current { style.add_modifier(Modifier::BOLD | Modifier::UNDERLINED) } else { style };
            spans.push(Span::styled(text[start..start + q.len()].to_string(), st));
            pos = start + q.len();
        }
        if pos < text.len() {
            spans.push(Span::styled(text[pos..].to_string(), s.style));
        }
    }
    Line::from(spans).style(line.style)
}

#[cfg(test)]
mod bracket_tests {
    use super::{bracket_part, style_cols, text_end};
    use ratatui::{
        style::{Color, Style},
        text::{Line, Span},
    };

    #[test]
    fn highlight_stops_before_padding_across_spans_and_wide_text() {
        let line = Line::from(vec![Span::raw("  界x"), Span::raw("  "), Span::raw("   ")]);
        assert_eq!(text_end(&line), 5);
        let highlighted = style_cols(line, 0, 5, Style::default().bg(Color::Red));
        assert_eq!(highlighted.spans[0].style.bg, Some(Color::Red));
        assert!(highlighted.spans[1..].iter().all(|s| s.style.bg != Some(Color::Red)));
        assert_eq!(text_end(&Line::from("   ")), 0);
    }

    #[test]
    fn bracket_marks_block_endpoints_not_viewport_endpoints() {
        assert_eq!(bracket_part(0, 1), "┃");
        assert_eq!((bracket_part(0, 4), bracket_part(1, 4), bracket_part(3, 4)), ("┏", "┃", "┗"));
        assert_eq!(bracket_part(2, 4), "┃");
    }
}
