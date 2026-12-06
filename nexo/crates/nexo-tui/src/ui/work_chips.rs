//! The jobs that run beside the main agent, as chips at the right end of the work line:
//! `◐ 3m effort fix  ◓ 13m RE A/B  $ 2m cargo build`: the time comes first, where it does not move with the name. A sub-agent wears a quarter-turn glyph that steps with the
//! seconds of its own clock (phase-shifted per chip, so several look alive; no timer of its own: the line is
//! already redrawn once a second while a job runs), a shell job a `$`. A job that just ended shows `✓` or `✗` for a
//! moment and leaves. What does not fit collapses to `+N`; the chips only use the room the left side leaves.

use super::*;
use nexo_core::jobs::{JobInfo, JobKind};

/// How long an ended job's chip stays, as a mark.
pub(crate) const FLASH_MS: u64 = 2400;
/// The longest name a chip shows.
const NAME_CAP: usize = 16;
const TURN: [&str; 4] = ["◐", "◓", "◑", "◒"];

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
    // `cd dir && cargo build -p x` is the build, not the cd
    let cmd = line.rsplit("&&").next().unwrap_or(line);
    let mut words = cmd.split_whitespace();
    let prog = words.next().map(|p| p.rsplit('/').next().unwrap_or(p)).unwrap_or("");
    match words.next().filter(|w| !w.starts_with('-') && !w.starts_with('/')) {
        Some(w) => format!("{prog} {w}"),
        None => prog.to_string(),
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
            JobKind::Agent => Mark::Sub(if app.fx_on() { ((secs as usize) + i) % TURN.len() } else { 0 }),
            JobKind::Shell => Mark::Shell,
        };
        out.push(Chip { mark, name: job_name(j), secs: Some(secs), fresh: false });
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
        Mark::Sub(f) if crate::ascii::wanted() => ["|", "/", "-", "\\"][f % 4],
        Mark::Sub(f) => TURN[f % TURN.len()],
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

/// The chips that fit `room` columns: as many as fit whole then `+N`; else the first one with a shorter name; else
/// a bare count. Empty when not even that fits.
pub(crate) fn fit(theme: &Theme, chips: &[Chip], room: usize) -> Vec<Span<'static>> {
    let n = chips.len();
    if n == 0 {
        return Vec::new();
    }
    let more_w = |k: usize| -> usize {
        if k < n {
            let rem = n - k;
            format!(" +{rem}").len()
        } else {
            0
        }
    };
    let build = |k: usize, cap: usize| {
        let mut v: Vec<Span<'static>> = Vec::with_capacity(k * 4 + 1);
        for (i, c) in chips.iter().take(k).enumerate() {
            if i > 0 {
                v.push(Span::raw("  "));
            }
            v.extend(spans_of(theme, c, cap));
        }
        if k < n {
            v.push(Span::styled(format!(" +{}", n - k), theme.dim()));
        }
        v
    };
    // Single O(N) prefix-width pass instead of O(N^2) rebuilding spans for every candidate `k`.
    let mut best_k = 0usize;
    let mut used = 0usize;
    for (i, c) in chips.iter().enumerate() {
        let chip_w = w_of(&spans_of(theme, c, NAME_CAP));
        let sep = if i > 0 { 2 } else { 0 };
        used += sep + chip_w;
        let k = i + 1;
        if used + more_w(k) <= room {
            best_k = k;
        } else if used > room {
            break;
        }
    }
    if best_k > 0 {
        return build(best_k, NAME_CAP);
    }
    for cap in [10, 6] {
        let v = build(1, cap);
        if w_of(&v) <= room {
            return v;
        }
    }
    let bare = vec![
        Span::styled(glyph(chips[0].mark).to_string(), spans_of(theme, &chips[0], 1)[0].style),
        Span::styled(format!(" {n}"), theme.dim()),
    ];
    if w_of(&bare) <= room {
        bare
    } else {
        Vec::new()
    }
}

/// `line` with the chips over the end of its trailing rule: `── ◐ effort fix 3m  $ build 2m ─`, left of the draft
/// counter when there is one, and with `idle · ` before them when the main agent is not working. The left side of
/// the line is never touched: what does not fit collapses to `+N`. Returns the line and the columns the chips took
/// (from the right edge of the line, and their width), for the click.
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
    let spans = fit(&app.theme, &list, room);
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
