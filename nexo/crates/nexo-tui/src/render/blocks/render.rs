use super::*;

impl Block {
    pub fn render(&self, w: usize, theme: &Theme, o: RenderOpts) -> Vec<Line<'static>> {
        self.render_meta(w, theme, o).0
    }

    /// The lines of the block and the boxes and wrapped rows among them.
    pub fn render_meta(&self, w: usize, theme: &Theme, o: RenderOpts) -> (Vec<Line<'static>>, Meta) {
        let w = w.max(8);
        let mut meta = Meta::default();
        let lines = match self {
            Block::User { text, .. } if is_job_note(text) => job_card(text, w, theme),
            Block::User { text, at } => {
                let bar = Span::styled("▌ ", theme.style(theme.user));
                let (mut lines, conts) = wrap_plain_ex(text, w, Style::default(), &[bar]);
                meta.conts = conts;
                if let (true, Some(at), Some(first)) = (o.timestamps, at, lines.first_mut()) {
                    stamp_right(first, w, at, theme);
                }
                // the whole message on a band of the person's colour, edge to edge
                let band = theme.user_band();
                for l in &mut lines {
                    l.style = band.patch(l.style);
                    for s in &mut l.spans {
                        s.style = band.patch(s.style);
                    }
                }
                lines
            }
            Block::Pending { text } => {
                let dim = theme.style(theme.dim2);
                let bar = Span::styled("▌ ", dim);
                let (lines, conts) = wrap_plain_ex(text, w, dim, &[bar]);
                meta.conts = conts;
                lines
            }
            Block::Assistant { text, streaming, at, took_ms, .. } => {
                // the loop's `GOAL DONE` / `GOAL WAIT` line is for the agent loop, not the person: it is
                // shown as a badge in the goal's colours instead of the bare words
                let (text, signal) = goal_signal(text, *streaming);
                let (mut lines, m) = markdown::render_as_meta(&text, w.saturating_sub(2), theme, o.interpreted);
                meta = m;
                meta.add_deco(2);
                if lines.is_empty() {
                    lines.push(Line::default());
                }
                // a blinking caret where the next words will land
                if *streaming {
                    let on = (o.spinner / 4).is_multiple_of(2);
                    let caret = if o.fx {
                        crate::fx_stream::caret_style(theme, o.spinner)
                    } else if on {
                        theme.style(theme.accent)
                    } else {
                        theme.style(theme.dim2)
                    };
                    // with motion on, a caret that would not fit on the line is left out: it never wraps
                    if let Some(last) = lines.last_mut() {
                        let used: usize = last.spans.iter().map(|s| width(&s.content)).sum();
                        if !o.fx || used < w.saturating_sub(2) {
                            last.spans.push(Span::styled("▍", caret));
                        }
                    }
                }
                if let Some(sig) = signal {
                    let (icon, label, colour) = match sig.kind {
                        nexo_core::agent::GoalSignalKind::Done => ("✓", "goal met", theme.success),
                        nexo_core::agent::GoalSignalKind::Wait => ("⏸", "waiting for you", theme.warn),
                    };
                    if lines.last().is_some_and(|l| l.spans.iter().any(|s| !s.content.trim().is_empty())) {
                        lines.push(Line::default());
                    }
                    lines.push(Line::from(vec![
                        Span::styled(format!("{icon} "), theme.bold(colour)),
                        Span::styled(
                            match sig.note {
                                Some(note) => format!("{label} · {note}"),
                                None => label.to_string(),
                            },
                            theme.style(colour),
                        ),
                    ]));
                }
                for (i, l) in lines.iter_mut().enumerate() {
                    let marker =
                        if i == 0 { Span::styled("◆ ", theme.style(theme.assistant)) } else { Span::raw("  ") };
                    l.spans.insert(0, marker);
                }
                if let (true, Some(at), Some(first)) = (o.timestamps, at, lines.first_mut()) {
                    let label = match took_ms {
                        Some(ms) => format!("{at} · {}", fmt_ms(*ms)),
                        None => at.clone(),
                    };
                    meta.stamped = stamp_right(first, w, &label, theme);
                }
                lines
            }
            Block::Added { parts, folded } => crate::render::added::lines(parts, *folded, w, theme),
            Block::Started { why, parts, folded } => crate::render::added::started_lines(why, parts, *folded, w, theme),
            Block::Reasoning { text, streaming, started, elapsed_ms, folded } => {
                // a closed block with no text says nothing true (a provider that keeps its reasoning encrypted
                // sends only a paragraph break): no line
                if !o.show_reasoning || (!*streaming && text.trim().is_empty()) {
                    return (Vec::new(), meta);
                }
                let n = text.lines().count();
                let elapsed = match (elapsed_ms, started) {
                    (Some(ms), _) => format!(" · {}", fmt_ms(*ms)),
                    (None, Some(s)) if *streaming => format!(" · {}", fmt_secs(s.elapsed().as_secs())),
                    _ => String::new(),
                };
                let style = theme.dim();
                let head_style =
                    if *streaming && o.fx { theme.style(crate::fx_stream::think_active(theme)) } else { style };
                // quiet: the line count is left out, the time stays
                let lines_said = match o.detail {
                    nexo_core::config::Detail::Quiet => String::new(),
                    nexo_core::config::Detail::Full => format!(" · {}", nexo_core::count(n, "line")),
                };
                let head_text = if *streaming {
                    format!("{} thinking{lines_said}{elapsed}", SPINNER[o.spinner % SPINNER.len()])
                } else if *folded {
                    format!("▸ thinking{lines_said}{elapsed}")
                } else {
                    format!("▾ thinking{lines_said}{elapsed}")
                };
                let mut lines = vec![Line::from(Span::styled(head_text, head_style))];
                if !*folded || *streaming {
                    // folded and streaming, the card shows the last rows of the text, not of its source lines: a
                    // source line wraps into any number of rows, so counting lines made the card change height
                    // with every delta. Far more lines than rows are rendered so the window never starts mid-block.
                    let live = *streaming && *folded;
                    let body = if live { tail(text, LIVE_THINK_ROWS * 8) } else { text.clone() };
                    let guide = [Span::styled(GUIDE, theme.dim2())];
                    let (mut b, mut m) = markdown::md_lines_meta(&body, w, theme, style, true, &guide);
                    if live && b.len() > LIVE_THINK_ROWS {
                        b.drain(..b.len() - LIVE_THINK_ROWS);
                        // the rows moved up: what the wrap noted about the old ones no longer fits
                        m = Meta::default();
                    }
                    if !b.is_empty() {
                        m.shift(1);
                        m.regions.push(Region::new(Kind::Think, 1, b.len(), 2));
                        meta = m;
                    }
                    lines.extend(b);
                }
                close_guide(&mut lines);
                lines
            }
            // what nexo saved for later sessions: a card of its own, not a tool's output
            Block::Tool {
                status: ToolStatus::Done,
                output: Some(ToolOutput { display: ToolDisplay::Remembered { scope, items, path, was }, .. }),
                ..
            } => remembered_card(scope, items, path, was.as_deref(), theme, w),
            Block::Tool { name, .. } if name == "skill" => skill::card(self, w, theme, o, &mut meta),
            Block::Tool { .. } => tool_card::card(self, w, theme, o, &mut meta),
            // drawn by the app, which has the blocks it summarises
            Block::Group { .. } => Vec::new(),
            Block::Notice { level, text } => {
                // quiet: the curator's note on the trimmed context is left out (the gauge shows the load);
                // only this info note, never a warning or an error
                if o.detail == nexo_core::config::Detail::Quiet
                    && matches!(level, Level::Info)
                    && text.starts_with(CURATOR_PREFIX)
                {
                    return (Vec::new(), meta);
                }
                let (icon, style) = match level {
                    Level::Info if is_status_note(text) => ("· ", theme.style(theme.dim)),
                    Level::Info => ("◇ ", theme.style(theme.info)),
                    Level::Warn => ("▲ ", theme.style(theme.warn)),
                    Level::Error => ("✗ ", theme.style(theme.error)),
                };
                // a notice of several lines (`/status`, `/tools`): the icon on the first, the
                // rest indented under it, in the text colour so the facts read as a list
                let text = user_notice(text);
                let mut parts = text.split('\n');
                let head = parts.next().unwrap_or("");
                // the task the main agent gave a sub-agent: its lines are drawn as written, so a `*`, a
                // backtick or a `**` in it stays on the screen
                let task = head == TASK_HEAD;
                // a long first line wraps under its text, not under a second icon
                let first = crate::render::markdown::inline_runs(head, theme, style);
                let mut lines =
                    crate::render::wrap::wrap_runs(&first, w, &[Span::styled(icon, style)], &[Span::raw("  ")]);
                for rest in parts {
                    let fg = Style::default().fg(theme.fg);
                    let runs = if task {
                        vec![(rest.to_string(), fg)]
                    } else {
                        crate::render::markdown::inline_runs(rest, theme, fg)
                    };
                    lines.extend(crate::render::wrap::wrap_runs(&runs, w, &[Span::raw("  ")], &[Span::raw("  ")]));
                }
                lines
            }
            Block::Problem { problem, count, folded } => {
                let (lines, conts) = crate::render::problem::card(problem, *count, !*folded, w, theme);
                meta.conts = conts;
                lines
            }
            Block::Mail { outgoing, peer, text, stage, .. } => {
                let first: String = text.lines().next().unwrap_or("").chars().take(200).collect();
                let arrow = if *outgoing { "->" } else { "<-" };
                let line = format!("✉ {arrow} {peer}: {first}");
                let tail = mail_tail(*outgoing, *stage);
                let mut lines = wrap_plain(&line, w.saturating_sub(tail.chars().count() + 3).max(8), theme.dim(), &[]);
                let color = if *stage == nexo_core::mail::Stage::Read { theme.success } else { theme.dim };
                if let Some(last) = lines.last_mut() {
                    last.spans.push(Span::styled(format!(" · {tail}"), theme.style(color)));
                }
                lines
            }
            Block::Update { behind } => update_card(*behind, theme, w),
            Block::Agent(run) => agent_line(run, o.fx.then_some(o.spinner), theme, w),
            Block::Usage { usage, cost_usd, elapsed_ms, tally, plan, folded } => {
                // quiet: time and cost; the whole line opens with the block's fold
                let line = if *folded && o.detail == nexo_core::config::Detail::Quiet {
                    crate::render::summary::short_line(theme, *cost_usd, *elapsed_ms, *plan, w)
                } else {
                    crate::render::summary::summary_line_for(theme, usage, *cost_usd, *elapsed_ms, tally, w, *plan)
                };
                let text = crate::render::summary::plain(&line);
                if width(&text) <= w {
                    vec![line]
                } else {
                    // narrower than the shortest form: wrap under the first word instead of cutting a figure
                    wrap_plain(text.trim(), w, theme.dim(), &[Span::raw("  ")])
                }
            }
            Block::Model { provider, model, pricing, context_window, max_output, source } => {
                let mut parts = vec![format!("{provider}/{model}")];
                if let Some(c) = context_window {
                    parts.push(format!("{} context", fmt_k(*c as u64)));
                }
                if let Some(m) = max_output {
                    parts.push(format!("{} max reply", fmt_k(*m as u64)));
                }
                match pricing {
                    Some(p) if p.is_known() => {
                        parts.push(format!("${} in", fmt_price(p.input)));
                        parts.push(format!("${} out", fmt_price(p.output)));
                        if p.cache_read > 0.0 {
                            parts.push(format!("${} cached", fmt_price(p.cache_read)));
                        }
                        if p.cache_write > 0.0 {
                            parts.push(format!("${} cache write", fmt_price(p.cache_write)));
                        }
                    }
                    _ => parts.push("no prices known (/pricing in=… out=… cache=…)".to_string()),
                }
                // "from unknown" says nothing: the source is named only when it is known
                if !source.is_empty() && source != "unknown" {
                    parts.push(format!("from {source}"));
                }
                let text = format!("model {}", parts.join(" · "));
                crate::render::wrap::wrap_runs(
                    &[(text, theme.dim())],
                    w,
                    &[Span::styled("◈ ", theme.style(theme.accent))],
                    &[Span::raw("  ")],
                )
            }
            Block::Welcome { provider, model, cwd, branch, permission_mode, last } => {
                let place = match branch {
                    Some(b) => format!("{cwd} · {b}"),
                    None => cwd.clone(),
                };
                welcome(
                    w,
                    theme,
                    (&format!("{provider}/{model}"), &place, permission_mode),
                    o.intro_ms,
                    o.detail,
                    last.as_ref(),
                    Some((0, o.fx)),
                )
            }
            Block::Shell { command, output, exit_code } => {
                let mut lines = vec![Line::from(vec![
                    Span::styled("$ ", theme.style(theme.accent)),
                    Span::styled(command.clone(), Style::default().add_modifier(Modifier::BOLD)),
                    // the code is information; only a command that was not found, not runnable or killed by a
                    // signal is shown as a failure
                    Span::styled(
                        exit_code.filter(|c| *c != 0).map(|c| format!("  exit {c}")).unwrap_or_default(),
                        theme.style(if exit_code.is_some_and(nexo_core::shell::exit_is_failure) {
                            theme.error
                        } else {
                            theme.dim
                        }),
                    ),
                ])];
                let pad = [Span::styled(GUIDE, theme.style(theme.border))];
                let is_diff = command.contains("diff");
                // a command the user ran keeps its first lines and says how many it hides; a
                // block with no exit code (the system prompt) is there to be read whole
                let limit = (exit_code.is_some()).then(|| o.fold_after.max(1) * 2);
                let all: Vec<&str> = output.trim_end_matches('\n').split('\n').collect();
                let shown = limit.map_or(all.len(), |l| all.len().min(l));
                for raw in &all[..shown] {
                    let style = if is_diff { diff_line_style(raw, theme) } else { Style::default() };
                    push_plain(&mut lines, &mut meta, raw, w.saturating_sub(2), style, &pad);
                }
                meta.regions.push(Region::new(Kind::Output, 1, lines.len() - 1, 2));
                keep_source(&mut meta, 1, lines.len(), &all[..shown].join("\n"));
                if shown < all.len() {
                    lines.push(Line::from(vec![
                        Span::styled(GUIDE, theme.style(theme.border)),
                        Span::styled(format!("▸ +{} lines", all.len() - shown), theme.dim()),
                    ]));
                }
                close_guide(&mut lines);
                lines
            }
        };
        (lines, meta)
    }
}
