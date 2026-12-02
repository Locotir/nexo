use super::*;

pub(super) fn draw_separator(f: &mut Frame, app: &mut App, area: Rect) {
    if area.height == 0 {
        return;
    }
    // what opened or started since the last frame, to ease it in
    let (now, on) = (app.now(), app.fx_on());
    let open = app.search.is_some();
    if app.fx.search_on != open {
        app.fx.search_on = open;
        app.fx.search_at = on.then_some(now);
    }
    let activity = app.activity();
    let working = activity.is_some();
    if app.fx.working != working {
        app.fx.working = working;
        app.fx.turn_start = (working && on).then_some(now);
    }
    let theme = &app.theme;
    let w = area.width as usize;
    let mut line = match &app.search {
        Some(s) => {
            let n = s.matches.len() + s.race_matches.len();
            let pos = if n == 0 { "no match".to_string() } else { format!("{}/{n}", s.current + 1) };
            let race = s
                .current
                .checked_sub(s.matches.len())
                .and_then(|i| s.race_matches.get(i))
                .and_then(|&i| app.race_search_label(i));
            let label = if let Some(race) = race {
                format!(" search: {} {pos} · {race} · Enter ", s.query)
            } else if s.focused {
                format!(" search: {}▏ {pos} ", s.query)
            } else {
                format!(" search: {} {pos} · n/N · Esc ", s.query)
            };
            let rest = w.saturating_sub(width(&label) + 2);
            // the label comes up out of the rule
            let hl = theme.highlight();
            let label_style = if on {
                let k = crate::anim::progress(app.fx.search_at, now, crate::motion::MODE_MS) as f32;
                let k = crate::anim::ease_out(k as f64) as f32;
                let from = |c: Option<ratatui::style::Color>, to: ratatui::style::Color| {
                    crate::motion::fade(theme, theme.border, c.unwrap_or(to), k)
                };
                hl.fg(from(hl.fg, theme.fg)).bg(from(hl.bg, theme.bg))
            } else {
                hl
            };
            Line::from(vec![
                Span::styled("─ ", theme.style(theme.border)),
                Span::styled(label, label_style),
                Span::styled(" ".to_string() + &"─".repeat(rest), theme.style(theme.border)),
            ])
        }
        // a sub-agent's conversation names itself where the mode is named
        None if app.in_sub() => sub_rule(app, w),
        None => match activity {
            Some(ref verb) => {
                let line = activity_line(app, &super::activity::phrase(app, verb), w);
                // a turn starting: the line comes up out of the plain rule
                if on && crate::motion::within(app.fx.turn_start, now, crate::motion::MODE_MS) {
                    let k = crate::anim::progress(app.fx.turn_start, now, crate::motion::MODE_MS);
                    rise_from_rule(line, theme, crate::anim::ease_out(k) as f32)
                } else {
                    line
                }
            }
            None if mode_tint(theme, app.permission_mode).is_some()
                || crate::motion::within(app.fx.mode_at, app.now(), crate::motion::MODE_MS) =>
            {
                mode_rule(app, w)
            }
            None => match app.fx.turn_done.filter(|t| {
                app.opts.animations && !theme.mono && crate::motion::within(Some(*t), app.now(), crate::motion::GLOW_MS)
            }) {
                Some(t) => Line::from(crate::motion::sweep(theme, w, t, app.now())),
                // search closed: the rule glows back from the left, as at the end of a turn
                None if on && crate::motion::within(app.fx.search_at, now, crate::motion::GLOW_MS) => {
                    Line::from(crate::motion::sweep(theme, w, app.fx.search_at.unwrap_or(now), now))
                }
                None => mode_rule(app, w),
            },
        },
    };
    // the jobs that run beside the agent: chips at the right end of the rule (the search and a sub-agent's
    // conversation keep their own rule)
    let mut chips_hit = None;
    if app.search.is_none() && !app.in_sub() {
        (line, chips_hit) = super::work_chips::overlay(app, line, w, !working);
    }
    app.fx.chips_shown = chips_hit.is_some();
    if let Some((x, cw)) = chips_hit {
        app.hint_hits.push((Rect::new(area.x + x as u16, area.y, cw as u16, 1), HintHit::Jobs));
    }
    f.render_widget(Paragraph::new(line), area);
    // the chips are the jobs piece of the keys row: underlined under the pointer
    if app.hover == Hover::Hint(HintHit::Jobs) && app.fx.chips_shown {
        if let Some((r, _)) = app.hint_hits.iter().rev().find(|(_, h)| *h == HintHit::Jobs) {
            for x in r.x..r.x + r.width {
                f.buffer_mut()[(x, r.y)].modifier.insert(Modifier::UNDERLINED);
            }
        }
    }
    if on {
        app.fx.pulses.paint(f.buffer_mut(), area, &app.theme, now);
    }
    // the curator let context go: a light carries it out of the map, down the panel's border and along the
    // rule to the curator's label (or the rule's end when the bar has no room for it); colour only
    if let Some(ms) = app.condense_ms().filter(|_| area.width > 0) {
        let to = app.fx.cut_col.get().unwrap_or(area.right() - 1).clamp(area.x, area.right() - 1);
        let path = crate::fx_condense::light_path(app.fx.cut_spot.get(), app.files_area.x, area.y, area.x, to);
        crate::fx_condense::paint(f.buffer_mut(), &app.theme, &path, ms);
    }
    // a rejected draft flashes the rule once (colour only)
    let k = if on { crate::motion::hump(app.fx.reject_at, now, crate::fx_chrome::REJECT_MS) } else { 0.0 };
    if k > 0.0 {
        let theme = &app.theme;
        for x in area.x..area.right() {
            if let Some(c) = f.buffer_mut().cell_mut((x, area.y)) {
                if c.symbol() == "─" {
                    c.fg = crate::motion::fade(theme, c.fg, theme.error, k);
                }
            }
        }
    }
}

/// The colour and the name a permission mode wears on the rule over the draft; none for the
/// default (ask), which keeps the plain rule.
pub(crate) fn mode_tint(theme: &Theme, mode: PermissionMode) -> Option<(ratatui::style::Color, &'static str)> {
    match mode {
        PermissionMode::Ask => None,
        PermissionMode::AcceptEdits => Some((theme.warn, "✎ accept edits")),
        PermissionMode::Auto => Some((theme.error, "▲ YOLO · never asks")),
        PermissionMode::ReadOnly => Some((theme.info, "◉ read-only")),
        PermissionMode::Plan => Some((theme.accent2, "◇ plan · reads, then a plan to approve")),
    }
}

/// The colour of the rule's line in `mode`: a tint of the mode's colour, the border otherwise.
fn rule_colour(theme: &Theme, mode: PermissionMode) -> ratatui::style::Color {
    match mode_tint(theme, mode) {
        Some((c, _)) => crate::motion::fade(theme, theme.border, c, 0.55),
        None => theme.border,
    }
}

/// The rule over the draft in a sub-agent's conversation: `─ sub · title ────`, the title cut to fit, `· ended`
/// when the run is over.
fn sub_rule(app: &App, w: usize) -> Line<'static> {
    let theme = &app.theme;
    let (mut title, ended) = app.sub_label().unwrap_or_default();
    if let Some(info) =
        app.sub_view.as_ref().and_then(|v| app.sub_runs.iter().find(|r| r.info.id == v.id)).map(|r| &r.info)
    {
        if let Some(target) = crate::app::sub::target_label(info) {
            // Put the target first so it remains visible with long task titles.
            title = format!("{target} · {title}");
        }
    }
    let (head, tail) = ("sub · ", if ended { " · ended" } else { "" });
    // the rule keeps a dash and a space on each side, and room for the short way back (" esc ") when it can: the
    // title is cut before the hint goes
    let with_esc = w.saturating_sub(3 + width(" esc ") + 2);
    let room = if with_esc >= width(head) + width(tail) + 2 { with_esc } else { w.saturating_sub(4) };
    let budget = room.saturating_sub(width(head) + width(tail));
    let label = if budget >= 2 || title.is_empty() {
        format!("{head}{}{tail}", truncate(&title, budget))
    } else {
        truncate(&format!("{head}{title}{tail}"), room)
    };
    let line = theme.style(rule_colour(theme, app.permission_mode));
    if room == 0 {
        return Line::from(Span::styled("─".repeat(w), line));
    }
    let dashes = w.saturating_sub(3 + width(&label));
    // the way back, dim at the right end, when the rule has room for it beside the title
    let back = if dashes >= width(" esc back ") + 4 { " esc back " } else { " esc " };
    if dashes >= width(back) + 2 {
        return Line::from(vec![
            Span::styled("─ ", line),
            Span::styled(label, theme.bold(theme.accent)),
            Span::styled(format!(" {}", "─".repeat(dashes - width(back) - 1)), line),
            Span::styled(back, theme.dim()),
            Span::styled("─", line),
        ]);
    }
    Line::from(vec![
        Span::styled("─ ", line),
        Span::styled(label, theme.bold(theme.accent)),
        Span::styled(format!(" {}", "─".repeat(dashes)), line),
    ])
}

/// The rule over the draft in `mode`, one styled cell per column: `─ ◇ plan ─────`.
fn mode_cells(theme: &Theme, mode: PermissionMode, w: usize) -> Vec<(char, Style)> {
    let line = theme.style(rule_colour(theme, mode));
    let mut out = Vec::with_capacity(w);
    // ask has no tint, but the rule still names it (dim), so a quiet mode is told from a hidden one
    let named = mode_tint(theme, mode).or(Some((theme.dim, "ask")));
    if let Some((c, label)) = named.filter(|(_, l)| w > width(l) + 8) {
        out.push(('─', line));
        out.push((' ', line));
        out.extend(label.chars().map(|ch| (ch, theme.bold(c))));
        out.push((' ', line));
    }
    while out.len() < w {
        out.push(('─', line));
    }
    out.truncate(w);
    out
}

/// The rule over the draft at rest, or, just after a change of mode, wiping from the old mode to
/// the new one, a bright edge leading.
fn mode_rule(app: &App, w: usize) -> Line<'static> {
    let theme = &app.theme;
    let now = app.now();
    let new = mode_cells(theme, app.permission_mode, w);
    let moving =
        app.opts.animations && !theme.mono && crate::motion::within(app.fx.mode_at, now, crate::motion::MODE_MS);
    let cells: Vec<(char, Style)> = match (moving, app.fx.mode_from) {
        (true, Some(from)) => {
            let old = mode_cells(theme, from, w);
            let p = crate::anim::ease_out(crate::anim::progress(app.fx.mode_at, now, crate::motion::MODE_MS));
            let head = (p * (w as f64 + 6.0)) as usize;
            let edge = mode_tint(theme, app.permission_mode).map_or(theme.accent, |t| t.0);
            new.into_iter()
                .zip(old)
                .enumerate()
                .map(|(x, (n, o))| {
                    if x + 6 < head {
                        n
                    } else if x < head {
                        // the edge: the new cell lit up, brightest at the front
                        let glow = 1.0 - (head - x) as f32 / 6.0;
                        let c = crate::motion::fade(theme, edge, theme.fg, glow * 0.7);
                        (n.0, theme.bold(c))
                    } else {
                        o
                    }
                })
                .collect()
        }
        _ => new,
    };
    let mut spans: Vec<Span<'static>> = Vec::new();
    for (ch, st) in cells {
        match spans.last_mut() {
            Some(last) if last.style == st => last.content.to_mut().push(ch),
            _ => spans.push(Span::styled(ch.to_string(), st)),
        }
    }
    Line::from(spans)
}

/// `line` with every colour eased from the rule's own (`k` 0..1).
fn rise_from_rule(line: Line<'static>, theme: &Theme, k: f32) -> Line<'static> {
    let spans = line
        .spans
        .into_iter()
        .map(|s| {
            let fg = s.style.fg.unwrap_or(theme.fg);
            let style = s.style.fg(crate::motion::fade(theme, theme.border, fg, k));
            Span::styled(s.content, style)
        })
        .collect::<Vec<_>>();
    Line::from(spans).style(line.style)
}

/// The still mark in front of the wait verb.
pub(crate) const WAIT_GLYPH: &str = "•";

/// `─ • Thinking… 3.7s · ↓ 120 tok · Esc interrupt ───`: what the agent is doing. Nothing on it moves; only the
/// clock and the token count change their text.
/// Spinner beats (83 ms each) per step of the working dots: about half a second.
pub(crate) const DOT_BEATS: usize = 6;

pub fn activity_line(app: &App, verb: &str, w: usize) -> Line<'static> {
    let theme = &app.theme;
    // the mode keeps its colour while the agent works
    let border = theme.style(rule_colour(theme, app.permission_mode));
    // Leave the tag untouched, even when the activity itself is longer than the available row.
    let room = rule_tag(app, w.min(u16::MAX as usize) as u16).map_or(w, |(x, _)| (x as usize).saturating_sub(1));
    let mut spans = if room >= 6 {
        vec![Span::styled("─ ", border), Span::styled(WAIT_GLYPH.to_string(), theme.bold(theme.accent)), Span::raw(" ")]
    } else {
        Vec::new()
    };
    let prefix: usize = spans.iter().map(|s| width(&s.content)).sum();
    let verb = crate::render::wrap::clean(verb);
    // the dots count 1, 2, 3 on the spinner beat (a step every `DOT_BEATS`); their width is always three, so
    // nothing after them moves. With the animations off they stand still at three.
    let dots = if app.fx_on_motion() { 1 + (app.spinner / DOT_BEATS) % 3 } else { 3 };
    let mut word = format!("{verb}{}{}", ".".repeat(dots), " ".repeat(3 - dots));
    let word_room = room.saturating_sub(prefix);
    if width(&word) > word_room {
        word = truncate(&word, word_room);
    }
    // one fixed style: nothing about the verb loops, so nothing pulls the eye while the agent works
    spans.push(Span::styled(word.clone(), theme.bold(theme.accent)));
    let secs = app.turn_started.map(|t| app.now().saturating_duration_since(t).as_millis() as u64).unwrap_or(0);
    // Keep the complete activity first, then the interrupt hint, clock and token count.
    // Display the retained segments in their usual order, without partial hints or separators.
    let time = crate::render::blocks::fmt_secs(secs / 1000);
    let toks = (app.streamed_chars > 0).then(|| format!("↓ {} tok", fmt_k((app.streamed_chars / 4) as u64)));
    let mut left = room.saturating_sub(prefix + width(&word));
    let mut gap = 2; // outer spaces for the first segment; " · " between subsequent segments
    let mut keep = |label: &str| {
        let need = gap + width(label);
        if need > left {
            return false;
        }
        left -= need;
        gap = 3;
        true
    };
    let hint = keep("Esc interrupt").then_some("Esc interrupt");
    let clock = keep(&time).then_some(time.as_str());
    let count = toks.as_deref().filter(|s| keep(s));
    // the plan's progress is the status bar's to-do chip, not this line's
    let parts: Vec<_> = [clock, count, hint].into_iter().flatten().collect();
    if !parts.is_empty() {
        let rest = format!(" {} ", parts.join(" · "));
        spans.push(Span::styled(rest, theme.dim()));
    }
    let used: usize = spans.iter().map(|s| width(&s.content)).sum();
    let tail = w.saturating_sub(used);
    // the rest of the rule stays plain: no crest, no breathing
    spans.push(Span::styled("─".repeat(tail), border));
    Line::from(spans)
}

/// The draft counter on the rule above the box, when it fits whole.
pub(super) fn rule_tag(app: &App, width: u16) -> Option<(u16, String)> {
    let label = format!(" {} ", crate::input::counter(&app.input)?);
    let w = crate::render::wrap::width(&label) as u16;
    (width > w + 6).then(|| (width - w - 1, label))
}
