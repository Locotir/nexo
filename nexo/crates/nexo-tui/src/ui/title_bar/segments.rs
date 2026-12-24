//! The segments of the title bar, and which pieces of the status bar are drawn.

use super::*;

/// A new model or reasoning level settles into its own colour in this long (colour only).
pub const MODEL_FADE_MS: u64 = 350;

/// The segments of the title bar, most important first within the drop
/// order: `(model, mode[, goal], gauge, mem, branch, directory)`; when the
/// bar does not fit, the directory goes first, then the branch, then the
/// memory, then the gauge's counts. A signed Race delta can shorten the model
/// before the label is dropped; otherwise the original drop order remains.
pub fn title_segments(app: &App, avail: usize) -> Vec<Vec<Seg>> {
    with_policy(app, avail, policy_text(app).as_deref())
}

/// Fit against the final label; the rolling digits are painted inside that space.
pub(super) fn with_policy(app: &App, avail: usize, policy: Option<&str>) -> Vec<Vec<Seg>> {
    let mut groups = title_core(app, avail, policy);
    // quiet: `? help` ends the bar, the first piece to go when it is tight
    let help = "? help";
    if app.quiet() && segs_width(app, &groups) + 3 + width(help) <= avail {
        groups.push(vec![Seg { text: help.to_string(), style: app.theme.bar().fg(app.theme.dim) }]);
    }
    groups
}

fn title_core(app: &App, avail: usize, policy: Option<&str>) -> Vec<Vec<Seg>> {
    let theme = &app.theme;
    let lean = app.quiet() && app.opts.status_line.is_empty();
    let base = theme.bar();
    // a piece that just changed is green for a moment, then its own colour (the curator label's highlight)
    let lit = |i: usize, own: Color| {
        let now = app.now();
        let ms = if i < 2 { MODEL_FADE_MS } else { crate::motion::CUT_MS };
        match app.fx.chg_at[i].filter(|t| crate::motion::within(Some(*t), now, ms)) {
            Some(at) => {
                let t = now.saturating_duration_since(at).as_millis() as f32 / ms as f32;
                if i < 2 {
                    // the model and the effort: a dim warm that settles into their own colour
                    let start = crate::motion::fade(theme, theme.dim, theme.warn, 0.35);
                    let e = 1.0 - (1.0 - t.clamp(0.0, 1.0)).powi(2);
                    crate::motion::fade(theme, start, own, e)
                } else {
                    crate::motion::fade(theme, theme.success, own, t)
                }
            }
            None => own,
        }
    };
    let model = |short: bool| Seg {
        text: if short { app.model.clone() } else { format!("{}/{}", app.provider, app.model) },
        style: base.fg(lit(0, theme.accent)).add_modifier(Modifier::BOLD),
    };
    // the same glyph, words and colour as the rule over the draft (mode_tint), minus its explanation
    let mode_color = mode_tint(theme, app.permission_mode).map_or(theme.bar_fg, |(c, _)| c);
    let mode_name = mode_name(app);
    let mode = match app.permission_mode {
        // never asking is said plainly, and loud
        PermissionMode::Auto => {
            Seg { text: mode_name, style: base.fg(lit(2, mode_color)).add_modifier(Modifier::BOLD) }
        }
        _ => Seg { text: mode_name, style: base.fg(lit(2, mode_color)) },
    };
    // the goal and, when it does not run, why: waiting for an answer, paused, met; the to-do count has its own place
    // no round count here: /goal and the side panel carry it, the bar keeps the mark and the state
    let goal = app.goal.as_ref().map(|g| {
        match &g.state {
            GoalState::Active if app.goal_log.until_ms > 0 => {
                let at = crate::views::goal::goes_on_at(&app.goal_log).unwrap_or_default();
                Seg { text: format!("◎ goal: on at {at}"), style: base.fg(theme.dim) }
            }
            GoalState::Active => {
                // a round that just advanced notches the mark: a filled ◉ in the accent, then one colour pass
                let ms = app.fx_on().then(|| app.fx.goal.notch_ms(app.now())).flatten();
                let (mark, pass) = crate::fx_goal::notch(ms);
                let mut style = base.fg(crate::motion::fade(theme, theme.accent2, theme.fg, pass));
                if mark == '◉' {
                    style = base.fg(theme.accent).add_modifier(Modifier::BOLD);
                }
                Seg { text: format!("{mark} goal"), style }
            }
            GoalState::Waiting => Seg { text: "◎ goal: your turn".to_string(), style: base.fg(theme.warn) },
            GoalState::Paused(_) => Seg { text: "◎ goal paused".to_string(), style: base.fg(theme.dim) },
            GoalState::Done => Seg { text: "✓ goal".to_string(), style: base.fg(theme.success) },
        }
    });
    // the to-do list as a count (the strip above the draft is opt-in): all done turns it green until the turn ends
    let todo_chip = app.todo_chip_on().then(|| {
        let (done, total) = todo_counts(&app.todo);
        let colour = if done == total { theme.success } else { theme.accent2 };
        Seg { text: format!("{TODO_MARK} {done}/{total}"), style: base.fg(colour) }
    });
    let gauge = {
        let (num, den, guessed) = app.gauge_view();
        let pct = share(num, den);
        // drawn at the eased share and colour: a new value slides in rather than jumps
        let now = app.now();
        let shown = app.fx.gauge.frac_at(now, (num as f64 / den.max(1) as f64).min(1.0));
        let colour = app.fx.gauge.colour_at(theme, now, theme.level_color(pct));
        let mut cells = if let Some(split) = app.gauge_split().filter(|_| !guessed) {
            let [cached, fresh, out] = app.fx.gauge.parts_at(now, [split.cached, split.fresh, split.out]);
            crate::render::gauge::stacked(
                theme,
                crate::render::gauge::Split { cached, fresh, out },
                den,
                GAUGE_CELLS,
                colour,
            )
        } else {
            gauge_segs(theme, shown, GAUGE_CELLS, colour, pct >= 90 && (app.spinner / 3).is_multiple_of(2))
        };
        // the leading cell lights at a new step; an edge runs over the cells at a higher band
        if app.fx_on() {
            cells = meniscus(theme, cells, app.fx.gauge.step_ms(now), app.fx.gauge.cross_ms(now));
        }
        cells.push(Seg {
            text: if guessed { format!(" ~{pct}%") } else { format!(" {pct}%") },
            style: base.fg(colour).add_modifier(Modifier::BOLD),
        });
        let counts = if guessed { fmt_k(num) } else { format!("{}/{}", fmt_k(num), fmt_k(den)) };
        (cells, Seg { text: counts, style: base.fg(theme.dim) })
    };
    // every token of the stored history (not what a call sends: that is the gauge, so a larger number here is no overrun); "tok" so nobody reads it as RAM
    let history = app
        .context
        .as_ref()
        .map(|c| c.history_tokens)
        .or(app.replay_history_tokens)
        .filter(|&tokens| tokens > 0)
        // the opt-in `history` piece: the default bar leaves the stored history to /context
        .map(|tokens| Seg { text: format!("history {} tok", fmt_k(tokens)), style: base.fg(theme.warn2) });
    // `mem`: a loaded conversation the curator is still counting
    let mem = (app.context.is_none() && app.context_wait)
        .then(|| Seg { text: mem_waiting(app.spinner), style: base.fg(theme.dim) });
    // a glyph every common font has, not an icon font's
    // a new branch or folder is lit like a new model; at rest the branch keeps the bar's own colour
    let lit_if = |i: usize, own: Color, st: Style| {
        let c = lit(i, own);
        if c == own {
            st
        } else {
            st.fg(c)
        }
    };
    let branch = app.branch.as_ref().map(|b| Seg { text: format!("⎇ {b}"), style: lit_if(3, theme.bar_fg, base) });
    let dir = Seg { text: short_path(&app.cwd.to_string_lossy()), style: lit_if(4, theme.dim, base.fg(theme.dim)) };
    // The signed figure is already the final, authoritative event value. Keep its width and sign stable.
    let signed = policy.and_then(crate::fx_condense::delta_sign).is_some();
    let policy_seg = policy.filter(|_| !lean || signed).map(|p| {
        let now = app.now();
        let mut style = base.fg(theme.accent2);
        // A real map cut leaves a warm afterglow as its separate light lands on the figure.
        if let Some((_, at)) = app.fx.cut.filter(|&(_, at)| {
            app.fx.curator_delta.map_cut && app.fx_on() && crate::motion::within(Some(at), now, crate::motion::CUT_MS)
        }) {
            let land = crate::fx_condense::LIGHT_TO_MS;
            let after = (now.saturating_duration_since(at).as_millis() as u64).saturating_sub(land) as f32;
            let warmth =
                (after / crate::motion::POP_MS as f32).min(1.0) * (1.0 - after / (crate::motion::CUT_MS - land) as f32);
            style = style.fg(crate::motion::fade(theme, theme.accent2, theme.success, 0.85 * warmth));
            if app.fx.curator_delta.at.is_none() {
                style = style.add_modifier(Modifier::BOLD);
            }
        }
        Seg { text: p.to_string(), style }
    });
    // a chip only when the cache let the last call down (the share itself is in /context)
    let extra = |k: &Keep| {
        let mut g = Vec::new();
        if let Some((b, ms)) = app.cache_watch.playing(app.now()).filter(|_| k.chip && app.fx_on_motion()) {
            let style = if b.strength() == 0 { base.fg(theme.dim) } else { base.fg(theme.warn) };
            let style = if b.strength() >= 2 { style.add_modifier(Modifier::BOLD) } else { style };
            // the coloured sweep, one segment per cell run, then the label
            for sp in crate::app::cache_break::bar_spans(b, ms, true, theme) {
                g.push(Seg { text: sp.content.to_string(), style: base.patch(sp.style) });
            }
            g.push(Seg { text: format!(" {}", b.label()), style });
            return g;
        }
        if let Some(fresh) = app.cache_miss().filter(|_| k.chip) {
            g.push(Seg {
                text: format!("cache miss · {} full price", fmt_k(fresh).replace(".0k", "k")),
                style: base.fg(theme.warn),
            });
        }
        g
    };

    // what each candidate keeps, from the whole bar down to the model alone
    #[derive(Clone, Copy, PartialEq)]
    struct Keep {
        short_model: bool,
        dir: bool,
        branch: bool,
        mem: bool,
        // the cache miss chip: a warning, so it goes only with the curator label
        chip: bool,
        counts: bool,
        // the curator's label: it outlives the counts
        label: bool,
        goal: bool,
        gauge: bool,
        mode: bool,
        // the `◆ default` hint (no level set): the first piece to go
        hint: bool,
        // the to-do count: goes with the session figure, before the context counts and the model name
        todo: bool,
    }
    let order = status_pieces(&app.opts.status_line);
    let build = |k: &Keep| {
        let mut out: Vec<Vec<Seg>> = Vec::new();
        // the model and its reasoning level share a group when both are on, in the listed order
        let mut model_done = false;
        for piece in &order {
            match *piece {
                "model" | "effort" => {
                    if model_done {
                        continue;
                    }
                    model_done = true;
                    let mut g = Vec::new();
                    // no model yet (the first screen, before the setup): no `/` for a name
                    if order.contains(&"model") && !app.model.is_empty() {
                        g.push(model(k.short_model));
                        if app.fast {
                            g.push(Seg { text: FAST_MARK.to_string(), style: base.fg(theme.warn) });
                        }
                    }
                    if order.contains(&"effort") {
                        if let Some(e) = app.effort.as_deref().filter(|e| !e.is_empty()) {
                            g.push(Seg { text: format!(" ◆ {e}"), style: base.fg(lit(1, theme.accent2)) });
                        } else if k.hint && !app.effort_levels.is_empty() {
                            // no level set, on a model that takes one: the word the picker's first entry uses
                            g.push(Seg { text: " ◆ default".to_string(), style: base.fg(theme.dim) });
                        }
                    }
                    if !g.is_empty() {
                        out.push(g);
                    }
                }
                "dir" if k.dir => out.push(vec![Seg { text: dir.text.clone(), style: dir.style }]),
                "branch" if k.branch => {
                    if let Some(b) = &branch {
                        out.push(vec![Seg { text: b.text.clone(), style: b.style }]);
                    }
                }
                "mode" if k.mode => {
                    let mut m = vec![Seg { text: mode.text.clone(), style: mode.style }];
                    if k.goal {
                        if let Some(g) = &goal {
                            m.push(Seg { text: " │ ".to_string(), style: base.fg(theme.border) });
                            m.push(Seg { text: g.text.clone(), style: g.style });
                        }
                    }
                    // the to-do count sits beside the goal: a click opens the list
                    if k.todo {
                        if let Some(t) = &todo_chip {
                            m.push(Seg { text: " │ ".to_string(), style: base.fg(theme.border) });
                            m.push(Seg { text: t.text.clone(), style: t.style });
                        }
                    }
                    out.push(m);
                }
                "context" if k.gauge => {
                    let (cells, counts) = &gauge;
                    let mut g: Vec<Seg> = cells.iter().map(|c| Seg { text: c.text.clone(), style: c.style }).collect();
                    if k.counts {
                        g.push(Seg { text: format!(" {}", counts.text), style: counts.style });
                    }
                    // the curator policy rides with the gauge when it is listed right after
                    let at = order.iter().position(|p| *p == "context");
                    if k.label && at.is_some_and(|i| order.get(i + 1) == Some(&"curator")) {
                        if let Some(p) = &policy_seg {
                            g.push(Seg { text: format!(" {}", p.text), style: p.style });
                        }
                    }
                    out.push(g);
                }
                "curator" if k.label => {
                    let at = order.iter().position(|p| *p == "context");
                    let joined = k.gauge && at.is_some_and(|i| order.get(i + 1) == Some(&"curator"));
                    if let (false, Some(p)) = (joined, &policy_seg) {
                        out.push(vec![Seg { text: p.text.clone(), style: p.style }]);
                    }
                }
                "mem" if k.mem => {
                    if let Some(m) = &mem {
                        out.push(vec![Seg { text: m.text.clone(), style: m.style }]);
                    }
                }
                "history" if k.mem => {
                    if let Some(m) = &history {
                        out.push(vec![Seg { text: m.text.clone(), style: m.style }]);
                    }
                }
                "cache" => {
                    let g: Vec<Seg> = extra(k).iter().map(|e| Seg { text: e.text.clone(), style: e.style }).collect();
                    if !g.is_empty() {
                        out.push(g);
                    }
                }
                _ => {}
            }
        }
        out
    };
    let all = Keep {
        short_model: false,
        dir: true,
        branch: true,
        mem: true,
        chip: true,
        counts: true,
        label: true,
        goal: true,
        gauge: true,
        mode: true,
        hint: true,
        todo: true,
    };
    // Through this step the gauge and mode stay, so dropped pieces can be restored.
    const LAST_RESTORE_STEP: usize = 6;
    let steps = [
        Keep { ..all },
        Keep { dir: false, hint: false, ..all },
        Keep { dir: false, hint: false, branch: false, ..all },
        Keep { dir: false, hint: false, branch: false, mem: false, todo: false, ..all },
        Keep { dir: false, hint: false, branch: false, mem: false, todo: false, counts: false, ..all },
        // A real signed delta gets a chance to fit with the unqualified model name.
        Keep {
            dir: false,
            hint: false,
            branch: false,
            mem: false,
            todo: false,
            counts: false,
            short_model: true,
            ..all
        },
        Keep {
            dir: false,
            hint: false,
            branch: false,
            mem: false,
            todo: false,
            counts: false,
            label: false,
            chip: false,
            ..all
        },
        Keep {
            dir: false,
            hint: false,
            branch: false,
            mem: false,
            todo: false,
            counts: false,
            label: false,
            chip: false,
            short_model: true,
            ..all
        },
        Keep {
            dir: false,
            hint: false,
            branch: false,
            mem: false,
            todo: false,
            counts: false,
            label: false,
            chip: false,
            short_model: true,
            goal: false,
            ..all
        },
        Keep {
            dir: false,
            hint: false,
            branch: false,
            mem: false,
            todo: false,
            counts: false,
            label: false,
            chip: false,
            short_model: true,
            goal: false,
            gauge: false,
            ..all
        },
        Keep {
            dir: false,
            hint: false,
            branch: false,
            mem: false,
            todo: false,
            counts: false,
            label: false,
            chip: false,
            short_model: true,
            goal: false,
            gauge: false,
            mode: false,
        },
    ];
    for (i, k) in steps.iter().enumerate() {
        if i == 5 && !(signed && order.contains(&"curator")) {
            continue;
        }
        let c = build(k);
        if segs_width(app, &c) <= avail {
            // The steps drop pieces together, so the last one may have left room: while the
            // gauge and mode stay, a piece it took out comes back where it fits, the
            // one that matters most first (the order the steps drop them in, reversed)
            if i > LAST_RESTORE_STEP {
                return c;
            }
            let mut keep = *k;
            let back: [fn(&mut Keep); 8] = [
                |k| k.label = true,
                |k| k.chip = true,
                |k| k.counts = true,
                |k| k.todo = true,
                |k| k.mem = true,
                |k| k.branch = true,
                |k| k.dir = true,
                |k| k.hint = true,
            ];
            let mut out = c;
            for add in back {
                let mut more = keep;
                add(&mut more);
                if more == keep {
                    continue;
                }
                let c = build(&more);
                if segs_width(app, &c) <= avail {
                    keep = more;
                    out = c;
                }
            }
            return out;
        }
    }
    build(&steps[steps.len() - 1])
}

/// Every piece the status bar can draw, in default order. The cache diagnostic and the stored history
/// (`history N tok`, always in /context) are opt-in.
pub const STATUS_PIECES: [&str; 13] = [
    "model", "effort", "dir", "branch", "mode", "context", "curator", "mem", "history", "cache", "plan", "tokens",
    "cost",
];

/// The status bar's pieces in the order they are drawn: the configured list (unknown names and
/// repeats dropped), or the default pieces when empty. `tokens` and `cost` are drawn on the right.
/// Low cache reuse alone cannot distinguish expiry, routing or an intentional prefix rewrite;
/// keep that diagnostic available explicitly without a persistent warning in the default bar.
pub fn status_pieces(cfg: &[String]) -> Vec<&'static str> {
    let mut out: Vec<&'static str> = Vec::new();
    for n in cfg {
        let name = if n.trim().eq_ignore_ascii_case("race") { "curator" } else { n.trim() };
        if let Some(p) = STATUS_PIECES.iter().find(|p| p.eq_ignore_ascii_case(name)) {
            if !out.contains(p) {
                out.push(p);
            }
        }
    }
    if out.is_empty() && cfg.is_empty() {
        out = STATUS_PIECES.iter().copied().filter(|piece| !matches!(*piece, "cache" | "history")).collect();
    }
    out
}

/// The final policy label, used for layout before any animation is painted.
pub(super) fn policy_text(app: &App) -> Option<String> {
    let c = app.context.as_ref()?;
    let p = if c.label.is_empty() { c.policy.clone() } else { c.label.clone() };
    if p.is_empty() {
        return None;
    }
    Some(p)
}
