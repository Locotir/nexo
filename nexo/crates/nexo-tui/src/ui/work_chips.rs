//! The jobs that run beside the main agent, as chips at the right end of the work line:
//! `◐ 1m effort fix  $ 2m cargo build`. The time comes first, where it does not move with the name.
//! A sub-agent wears the job spinner, a shell job a `$`. A job that just ended shows `✓` or `✗` for a
//! moment and leaves. Names stay while the row fits. When it does not, the same one row counts how many
//! are working, how many just failed, and `+N` for the rest. A click, or `/jobs`, opens every one.
//! The chips only use the room the left side leaves.

use super::*;
use nexo_core::jobs::{JobInfo, JobKind};

/// How long an ended job's chip stays, as a mark.
pub(crate) const FLASH_MS: u64 = 2400;
/// The longest name a chip shows.
const NAME_CAP: usize = 16;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Mark {
    /// A sub-agent at work, and the quarter it shows.
    Sub(usize),
    Shell,
    /// A work run, live or resumable.
    Work,
    Done,
    Failed,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Chip {
    pub mark: Mark,
    pub name: String,
    pub secs: Option<u64>,
    /// The first beat of an ended job's mark: bold.
    pub fresh: bool,
}

/// The name a job wears on its chip: a sub-agent's description, or the program a shell job runs and its first word.
pub(crate) fn job_name(j: &JobInfo) -> String {
    let line = j.label.lines().next().unwrap_or("").trim();
    if j.kind == JobKind::Agent {
        return line.split_whitespace().collect::<Vec<_>>().join(" ");
    }
    crate::render::summary::shell_name(line)
}

impl App {
    pub(crate) fn job_title(&self, j: &JobInfo) -> String {
        if j.kind == JobKind::Shell {
            if let Some(title) = self.job_description(j.id, &j.label, self.blocks.len()) {
                return title;
            }
        }
        job_name(j)
    }
}

fn counts(app: &App, j: &JobInfo) -> bool {
    j.status.running() && !j.held && !app.monitor_ids.contains(&j.id)
}

/// Whether anything is on the chips: a job at work or a mark still lit. Drives the once-a-second redraw.
pub(crate) fn live(app: &App) -> bool {
    app.jobs.iter().any(|j| counts(app, j))
        || app.fx.job_flash.iter().any(|f| crate::motion::within(Some(f.2), app.now(), FLASH_MS))
}

/// The chips now, newest first (ended marks lead).
pub(crate) fn chips(app: &App) -> Vec<Chip> {
    let now = app.now();
    let since = app.fx.jobs_at.map_or(0, |t| now.saturating_duration_since(t).as_secs());
    let mut out: Vec<Chip> = Vec::new();
    for (name, ok, at) in app.fx.job_flash.iter().rev() {
        let age = now.saturating_duration_since(*at).as_millis() as u64;
        if age < FLASH_MS {
            out.push(Chip {
                mark: if *ok { Mark::Done } else { Mark::Failed },
                name: name.clone(),
                secs: None,
                fresh: age < FLASH_MS / 2,
            });
        }
    }
    let mut running: Vec<&JobInfo> = app.jobs.iter().filter(|j| counts(app, j)).collect();
    running.sort_by_key(|j| std::cmp::Reverse(j.id));
    for (i, j) in running.into_iter().enumerate() {
        let secs = j.elapsed_ms / 1000 + since;
        let mark = match j.kind {
            JobKind::Agent => Mark::Sub(if app.fx_on() {
                (secs as usize).wrapping_add(i) % crate::fx::spinner::ORBIT.frames.len()
            } else {
                0
            }),
            JobKind::Shell => Mark::Shell,
        };
        out.push(Chip { mark, name: app.job_title(j), secs: Some(secs), fresh: false });
    }
    for r in &app.work_runs {
        out.push(Chip { mark: Mark::Work, name: App::work_chip_text(r), secs: None, fresh: false });
    }
    out
}

/// `45s`, `3m`, `1h05`: short, one unit.
fn short(secs: u64) -> String {
    match secs {
        0..=59 => format!("{secs}s"),
        60..=3599 => format!("{}m", secs / 60),
        _ => format!("{}h{:02}", secs / 3600, (secs % 3600) / 60),
    }
}

/// `s` in at most `cap` columns, cut after a whole word when one ends past half the room: `benchmark the…`, not
/// `benchmark the b…`. A single long word is cut where it must be.
fn cut_name(s: &str, cap: usize) -> String {
    if width(s) <= cap {
        return s.to_string();
    }
    let hard = truncate(s, cap);
    let body = hard.trim_end_matches('…');
    match body.rfind(' ') {
        Some(i) if width(&body[..i]) * 2 >= cap => format!("{}…", body[..i].trim_end()),
        _ => hard,
    }
}

fn glyph(m: Mark) -> &'static str {
    match m {
        Mark::Sub(f) => crate::fx::spinner::JOB.at_step(f, crate::ascii::wanted()),
        Mark::Shell => "$",
        Mark::Work => "▤",
        Mark::Done => "✓",
        Mark::Failed => "✗",
    }
}

fn spans_of(theme: &Theme, c: &Chip, cap: usize) -> Vec<Span<'static>> {
    let (mark_style, name_style) = match c.mark {
        Mark::Sub(_) => (theme.bold(theme.accent2), Style::default().fg(theme.fg)),
        Mark::Shell => (theme.style(theme.info), Style::default().fg(theme.fg)),
        Mark::Work => (theme.bold(theme.accent), Style::default().fg(theme.fg)),
        Mark::Done => (theme.bold(theme.success), theme.dim()),
        Mark::Failed => (theme.bold(theme.error), theme.dim()),
    };
    let mark_style = if matches!(c.mark, Mark::Done | Mark::Failed) && !c.fresh {
        mark_style.remove_modifier(Modifier::BOLD)
    } else {
        mark_style
    };
    let mut v = vec![Span::styled(glyph(c.mark).to_string(), mark_style)];
    if let Some(s) = c.secs {
        v.push(Span::styled(format!(" {}", short(s)), theme.dim()));
    }
    v.push(Span::styled(
        format!(" {}", cut_name(&c.name, if c.mark == Mark::Work { cap * 2 } else { cap })),
        name_style,
    ));
    v
}

fn w_of(spans: &[Span<'static>]) -> usize {
    spans.iter().map(|s| width(&s.content)).sum()
}

/// Column width of one chip at `cap`, without building spans. The name is capped, not word-cut:
/// a word cut only makes the drawn chip shorter, so this is a safe upper bound.
fn chip_cols(c: &Chip, cap: usize) -> usize {
    let name_cap = if c.mark == Mark::Work { cap * 2 } else { cap };
    let mut n = width(glyph(c.mark));
    if let Some(s) = c.secs {
        n += 1 + short_cols(s);
    }
    n + 1 + width(&c.name).min(name_cap)
}

/// Columns of `short`: ascii, so the length is the width. Kept beside `short` so the two cannot drift.
fn short_cols(secs: u64) -> usize {
    match secs {
        0..=9 => 2,
        10..=59 => 3,
        60..=599 => 2,
        600..=3599 => 3,
        _ => {
            let mut digits = 1;
            let mut hours = secs / 3600;
            while hours >= 10 {
                digits += 1;
                hours /= 10;
            }
            digits + 3
        }
    }
}

fn row_cols(chips: &[Chip], cap: usize) -> usize {
    if chips.is_empty() {
        return 0;
    }
    chips.iter().map(|c| chip_cols(c, cap)).sum::<usize>() + 2 * (chips.len() - 1)
}

fn named(theme: &Theme, chips: &[Chip], cap: usize) -> Vec<Span<'static>> {
    let mut spans = Vec::with_capacity(chips.len() * 4);
    for (i, c) in chips.iter().enumerate() {
        if i > 0 {
            spans.push(Span::raw("  "));
        }
        let mut lane = spans_of(theme, c, cap);
        if !theme.mono {
            let tint = lane[0].style.fg.unwrap_or(theme.accent);
            let bg = crate::motion::fade(theme, theme.bg_alt, tint, if c.fresh { 0.16 } else { 0.07 });
            for span in &mut lane {
                span.style = span.style.bg(bg);
            }
        }
        spans.extend(lane);
    }
    spans
}

/// States this strip already has. A running sub-agent, shell or work run is working. A flash still
/// on screen is failed or done. Nothing here is waiting, so that word is not counted.
struct StatusCount {
    working: usize,
    failed: usize,
    done: usize,
}

fn status_count(chips: &[Chip]) -> StatusCount {
    let mut c = StatusCount { working: 0, failed: 0, done: 0 };
    for chip in chips {
        match chip.mark {
            Mark::Failed => c.failed += 1,
            Mark::Done => c.done += 1,
            Mark::Sub(_) | Mark::Shell | Mark::Work => c.working += 1,
        }
    }
    c
}

/// One line of the counts that fit, then `+N` for the chips those counts leave out. `/jobs` is added
/// when the row still has room: that command, and a click, open the full list.
fn status_line(theme: &Theme, chips: &[Chip], room: usize) -> Vec<Span<'static>> {
    let c = status_count(chips);
    let parts = [
        (c.failed, "failed", theme.bold(theme.error)),
        (c.working, "working", theme.bold(theme.accent2)),
        (c.done, "done", theme.style(theme.success)),
    ];
    let mut spans = Vec::new();
    let mut used = 0usize;
    let mut left = c.failed + c.working + c.done;
    for (n, word, style) in parts {
        if n == 0 {
            continue;
        }
        let sep = if spans.is_empty() { "" } else { " · " };
        let text = format!("{sep}{n} {word}");
        let rest = left - n;
        let reserve = if rest == 0 { 0 } else { format!(" +{rest}").len() };
        if used + width(&text) + reserve > room {
            break;
        }
        used += width(&text);
        spans.push(Span::styled(text, style));
        left = rest;
    }
    if left > 0 {
        let sep = if spans.is_empty() { "" } else { " " };
        let text = format!("{sep}+{left}");
        if used + text.len() <= room {
            used += text.len();
            spans.push(Span::styled(text, theme.dim()));
        }
    }
    let hint = " · /jobs";
    if !spans.is_empty() && used + hint.len() <= room {
        spans.push(Span::styled(hint, theme.dim()));
    }
    if spans.is_empty() {
        let bare = format!("+{}", chips.len());
        if bare.len() <= room {
            return vec![Span::styled(bare, theme.dim())];
        }
    }
    spans
}

/// Names and marks while they fit on one row. Otherwise the same row counts the states this strip
/// already shows, plus `+N` for what that count cannot name. Spans are built only for names drawn.
pub(crate) fn fit(theme: &Theme, chips: &[Chip], room: usize) -> Vec<Span<'static>> {
    if chips.is_empty() || room == 0 {
        return Vec::new();
    }
    if row_cols(chips, NAME_CAP) <= room {
        return named(theme, chips, NAME_CAP);
    }
    if chips.len() == 1 {
        for cap in [10, 6] {
            if row_cols(chips, cap) <= room {
                return named(theme, chips, cap);
            }
        }
    }
    status_line(theme, chips, room)
}

/// `line` with the chips over the end of its trailing rule: `── ◐ effort fix 3m  $ build 2m ─`, left of the draft
/// counter when there is one, and with `idle · ` before them when the main agent is not working. The left side of
/// the line is never touched: what does not fit becomes a status count on the same row. Returns the line and the
/// columns the chips took (from the right edge of the line, and their width), for the click.
pub(crate) fn overlay(app: &App, line: Line<'static>, w: usize, idle: bool) -> (Line<'static>, Option<(usize, usize)>) {
    let list = chips(app);
    if list.is_empty() {
        return (line, None);
    }
    let mut cells: Vec<(String, Style)> = Vec::new();
    for s in &line.spans {
        for g in unicode_segmentation::UnicodeSegmentation::graphemes(s.content.as_ref(), true) {
            cells.push((g.to_string(), s.style));
        }
    }
    let dashes = cells.iter().rev().take_while(|(g, _)| g == "─").count();
    // the draft counter is painted over the right end of this row: keep clear of it
    let reserve = rule_tag(app, w.min(u16::MAX as usize) as u16).map_or(0, |(x, _)| w.saturating_sub(x as usize));
    let lead = if idle { width("idle · ") } else { 0 };
    let room = dashes.saturating_sub(reserve + 4 + lead);
    let mut spans = fit(&app.theme, &list, room);
    // Never invent progress. These marks indicate concurrent work, not a percentage.
    if app.fx_on()
        && w >= 120
        && !crate::ascii::wanted()
        && app.modal.is_none()
        && app.palette.is_none()
        && row_cols(&list, NAME_CAP) + 4 <= room
    {
        let mut active = list.iter().filter(|c| matches!(c.mark, Mark::Sub(_) | Mark::Shell));
        if let Some(first) = active.next() {
            let beat = first.secs.unwrap_or(0) as usize % 3;
            for i in 0..3 {
                let c = if i == beat { app.theme.accent } else { app.theme.accent2 };
                spans.push(Span::styled(if i == beat { "▄" } else { "▂" }, app.theme.style(c)));
            }
        }
    }
    if spans.is_empty() {
        return (line, None);
    }
    let cw = w_of(&spans) + lead;
    let end = cells.len() - reserve;
    let start = end - (cw + 3);
    let rule = cells.last().map(|c| c.1).unwrap_or_default();
    let tail: Vec<(String, Style)> = cells.split_off(end);
    cells.truncate(start);
    let mut out: Vec<Span<'static>> = Vec::new();
    let mut push = |text: String, style: Style| match out.last_mut() {
        Some(l) if l.style == style => l.content.to_mut().push_str(&text),
        _ => out.push(Span::styled(text, style)),
    };
    for (g, st) in cells {
        push(g, st);
    }
    push(" ".into(), rule);
    if idle {
        push("idle".into(), app.theme.dim());
        push(" · ".into(), app.theme.style(app.theme.border));
    }
    for s in spans {
        push(s.content.to_string(), s.style);
    }
    push(" ─".into(), rule);
    for (g, st) in tail {
        push(g, st);
    }
    (Line::from(out), Some((start + 1, cw)))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn theme() -> Theme {
        Theme::dark()
    }

    fn chip(mark: Mark, name: &str) -> Chip {
        Chip { mark, name: name.into(), secs: Some(65), fresh: false }
    }

    fn plain(spans: &[Span<'static>]) -> String {
        spans.iter().map(|s| s.content.as_ref()).collect()
    }

    #[test]
    fn short_width_matches_the_drawn_clock() {
        for s in [0, 9, 10, 59, 60, 599, 600, 3599, 3600, 36_000, 360_000] {
            assert_eq!(short_cols(s), short(s).len(), "{s}");
        }
    }

    #[test]
    fn a_wide_row_keeps_each_name_and_its_mark() {
        let chips = vec![chip(Mark::Sub(0), "parser"), chip(Mark::Shell, "cargo build"), chip(Mark::Work, "release")];
        let spans = fit(&theme(), &chips, 80);
        let text = plain(&spans);
        assert!(text.contains("parser") && text.contains("cargo build") && text.contains("release"), "{text}");
        assert!(!text.contains("working") && !text.contains('+'), "{text}");
        assert!(w_of(&spans) <= 80, "{}", w_of(&spans));
    }

    #[test]
    fn a_narrow_row_counts_working_and_failed_and_hides_the_rest() {
        let mut chips: Vec<Chip> = (0..6).map(|i| chip(Mark::Sub(i), &format!("agent {i}"))).collect();
        chips.push(Chip { mark: Mark::Shell, name: "cargo build".into(), secs: Some(65), fresh: false });
        chips.push(Chip { mark: Mark::Failed, name: "boom".into(), secs: None, fresh: true });
        chips.push(Chip { mark: Mark::Done, name: "lint".into(), secs: None, fresh: true });
        let narrow = fit(&theme(), &chips, 24);
        let text = plain(&narrow);
        assert!(!text.contains('\n') && w_of(&narrow) <= 24, "{text} w{}", w_of(&narrow));
        assert!(text.contains("1 failed") && text.contains("7 working") && text.contains("+1"), "{text}");
        assert!(!text.contains("agent") && !text.contains("boom") && !text.contains("shell"), "{text}");
        let counted = fit(&theme(), &chips, 40);
        let full = plain(&counted);
        assert!(
            full.contains("1 failed")
                && full.contains("7 working")
                && full.contains("1 done")
                && full.contains("/jobs"),
            "{full}"
        );
        assert!(!full.contains('+') && !full.contains("agent") && w_of(&counted) <= 40, "{full}");
    }
}
