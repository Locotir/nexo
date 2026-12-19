use super::*;

pub(super) fn card(block: &Block, w: usize, theme: &Theme, o: RenderOpts, meta: &mut Meta) -> Vec<Line<'static>> {
    let Block::Tool { name, summary, status, progress, output, started, elapsed_ms, folded, args, .. } = block else {
        unreachable!()
    };
    let (icon, istyle) = match status {
        ToolStatus::Pending => ("○", theme.dim()),
        ToolStatus::Running => {
            (crate::fx::spinner::CALL.on_beat(o.spinner, crate::ascii::wanted()), theme.style(theme.accent))
        }
        done => {
            let tests = name == "bash" && matches!(output, Some(o) if crate::render::summary::tests_passed(&o.content));
            crate::render::summary::end_mark(name, *done, theme, tests)
        }
    };
    let elapsed = match (elapsed_ms, started, status) {
        (Some(ms), _, _) => fmt_ms(*ms),
        (None, Some(s), ToolStatus::Running) => fmt_secs(s.elapsed().as_secs()),
        _ => String::new(),
    };
    let rail_color = match status {
        ToolStatus::Pending => theme.dim2,
        ToolStatus::Running => theme.accent,
        ToolStatus::Done => theme.border,
        ToolStatus::Failed => theme.error,
        ToolStatus::Denied => theme.warn,
        ToolStatus::Skipped => theme.dim2,
    };
    let body_w = w.saturating_sub(2);
    let pad: Vec<Span<'static>> = vec![Span::styled("│ ", theme.style(rail_color))];
    let running = matches!(status, ToolStatus::Running | ToolStatus::Pending);
    // folded, a card says only what matters: failures and edits show their start,
    // a list of tasks shows itself, anything else is its head line alone
    let preview = if running || !*folded {
        usize::MAX
    } else {
        match (status, output.as_ref().map(|o| &o.display)) {
            (ToolStatus::Failed | ToolStatus::Denied, _) => o.fold_after.clamp(1, FAILED_PREVIEW),
            (_, Some(ToolDisplay::Diff { .. })) => o.fold_after.max(1),
            // an update says what changed in its head; the list is one click away
            (_, Some(ToolDisplay::Todo { .. })) => 0,
            // the answer to a question is short and is the point of the card
            _ if name == "ask_user" => usize::MAX,
            _ => 0,
        }
    };
    // Skip full syntax highlighting / diffing / wrapping when the folded card hides its body
    // and its header stat already reads raw fields directly (`File`, `Todo`, non-zero exit).
    let skip_body = preview == 0
        && name != "exit_plan"
        && (matches!(output, Some(ToolOutput { display: ToolDisplay::File { .. } | ToolDisplay::Todo { .. }, .. }))
            || matches!(
                output,
                Some(ToolOutput { display: ToolDisplay::Shell { exit_code: Some(c), .. }, .. }) if *c != 0
            ));
    let skipped_has_body = skip_body
        && match output {
            Some(ToolOutput { display: ToolDisplay::File { text, .. }, .. }) => !text.trim_end_matches('\n').is_empty(),
            Some(ToolOutput { display: ToolDisplay::Todo { items }, .. }) => !items.is_empty(),
            Some(ToolOutput { display: ToolDisplay::Shell { stdout, stderr, .. }, .. }) => {
                !stdout.trim_end_matches('\n').is_empty() || !stderr.trim_end_matches('\n').is_empty()
            }
            _ => false,
        };
    let mut body_meta = Meta::default();
    let body: Vec<Line<'static>> = match (status, output) {
        (ToolStatus::Running | ToolStatus::Pending, _) => {
            // open, a running command shows itself whole above its output
            let mut lines = Vec::new();
            if !*folded {
                if let Some(c) = args.get("command").and_then(Value::as_str) {
                    lines.extend(command_lines(c, body_w, theme, &pad));
                }
            }
            let keep = if *folded { progress.len().min(o.fold_after.clamp(1, LIVE_TAIL)) } else { progress.len() };
            let first = lines.len();
            for l in &progress[progress.len() - keep..] {
                push_plain(&mut lines, &mut body_meta, l, body_w, theme.dim(), &pad);
            }
            if lines.len() > first {
                body_meta.regions.push(Region::new(Kind::Output, first, lines.len() - 1, 2));
            }
            lines
        }
        (_, Some(_)) if skip_body => Vec::new(),
        (_, Some(out)) => render_output(out, name, args, body_w, theme, &pad, o.interpreted, !*folded, &mut body_meta),
        (_, None) => Vec::new(),
    };
    // opened, a long output keeps its ends and its failures; a second → shows it whole
    let (body, mut body_meta) = match output.as_ref().map(|o| &o.display) {
        Some(
            d @ (ToolDisplay::Shell { .. } | ToolDisplay::Plain | ToolDisplay::File { .. } | ToolDisplay::List { .. }),
        ) if !*folded && !running && name != "exit_plan" => {
            let shell = matches!(d, ToolDisplay::Shell { .. });
            let errors = shell || matches!(d, ToolDisplay::Plain);
            bounded(body, body_meta, o.open_cap, shell, errors, theme.style(rail_color), theme)
        }
        _ => (body, body_meta),
    };
    let stat = match (status, output) {
        (ToolStatus::Denied, _) => " · denied".to_string(),
        (ToolStatus::Skipped, _) => " · not run".to_string(),
        (_, Some(ToolOutput { display: ToolDisplay::File { text, .. }, .. })) => {
            format!(" · {}", nexo_core::count(text.lines().count(), "line"))
        }
        (_, Some(ToolOutput { display: ToolDisplay::Diff { old, new, .. }, .. })) => {
            let (a, d) = diff::stats(old, new);
            format!(" · +{a} −{d}")
        }
        (_, Some(ToolOutput { display: ToolDisplay::Todo { items }, .. })) => {
            let (done, total) = todo_counts(items);
            format!(" · {done}/{total} done")
        }
        (_, Some(ToolOutput { display: ToolDisplay::Shell { exit_code: Some(c), .. }, .. })) if *c != 0 => {
            format!(" · exit {c}")
        }
        (_, Some(_)) if preview == 0 && !body.is_empty() => {
            format!(" · {}", nexo_core::count(body.len(), "line"))
        }
        _ => String::new(),
    };
    // a summary that already says it (`todo: 1/3 done`) is not repeated. The exit code is exempt: a
    // shell summary is the command text, and a command such as `sh -c "exit 3"` must not hide the chip
    let exit_chip =
        matches!(output, Some(ToolOutput { display: ToolDisplay::Shell { exit_code: Some(c), .. }, .. }) if *c != 0);
    let stat = if !exit_chip && !stat.is_empty() && summary.contains(stat.trim_start_matches(" · ")) {
        String::new()
    } else {
        stat
    };
    // the summary usually starts with the tool's name (`read a.rs`, `bash: ls`): then the
    // name is shown once, bold, and the rest follows it
    let rest =
        summary.strip_prefix(name.as_str()).map(|r| r.trim_start_matches(':').trim_start()).unwrap_or(summary.as_str());
    // a call that says what it does shows that as its head, and the command under it; a call
    // not yet approved shows the command itself
    let what = if matches!(status, ToolStatus::Pending) { None } else { what_of(args) };
    let rest = what.as_deref().unwrap_or(rest);
    // folded and finished, a known kind says it in plain words (`Asked you: ...`, `Plan 2/5`)
    let said = if *folded && matches!(status, ToolStatus::Done) && what.is_none() {
        crate::render::summary::headline(name, args)
    } else {
        None
    };
    let rest = said.as_deref().unwrap_or(rest);
    // a summary that only repeats the tool's name (`goal Goal`) adds nothing: the name is shown once
    let flat = |s: &str| s.chars().filter(|c| c.is_alphanumeric()).flat_map(char::to_lowercase).collect::<String>();
    let rest = if flat(rest) == flat(name) { "" } else { rest };
    // a chevron says there is more behind the card, and which way it folds
    let chevron = if running {
        ""
    } else if body.len() > preview || skipped_has_body {
        " ▸"
    } else if !*folded && body.len() > o.fold_after.min(FAILED_PREVIEW) {
        " ▾"
    } else {
        ""
    };
    // folded and finished, a known kind's icon stands for its name (`⌕ rust`, `▸ ls`; in nerd mode a
    // shell command's program is its glyph too); the opened card and the copied text keep everything
    let original = rest;
    let is_command = name == "bash" && what.is_none();
    let lead = if *folded && matches!(status, ToolStatus::Done) && !rest.is_empty() {
        crate::render::summary::folded_lead(name, icon, rest, is_command, o.icons)
    } else {
        None
    };
    let lead_text;
    let (icon, rest) = match &lead {
        Some((glyph, text)) => {
            lead_text = text.clone();
            (*glyph, lead_text.as_str())
        }
        None => (icon, rest),
    };
    let mut head = vec![Span::styled(format!("{icon} "), istyle)];
    // a sub-agent shows as a small robot (plain ASCII, any terminal) that blinks while it works
    // the shell tool goes by the shell that really runs it (`sh`, `bash`, `pwsh`)
    let shell;
    let label;
    let shown = if lead.is_some() {
        ""
    } else if name == "task" {
        head.push(Span::styled(format!("{} ", robot(running, o.spinner)), theme.style(theme.accent2)));
        "agent"
    } else if name == "bash" {
        shell = nexo_core::shell::shell().label();
        shell.as_str()
    } else {
        label = crate::replay::tool_label(name);
        label.as_str()
    };
    if !shown.is_empty() {
        head.push(Span::styled(shown.to_string(), Style::default().add_modifier(Modifier::BOLD)));
        head.push(Span::raw(" "));
    }
    let used: usize =
        head.iter().map(|s| width(&s.content)).sum::<usize>() + width(&elapsed) + width(&stat) + width(chevron) + 2;
    head.push(Span::raw(truncate(rest, w.saturating_sub(used).max(4))));
    if !stat.is_empty() {
        head.push(Span::styled(stat, theme.dim()));
    }
    if !elapsed.is_empty() {
        head.push(Span::styled(format!("  {elapsed}"), theme.dim()));
    }
    if !chevron.is_empty() {
        head.push(Span::styled(chevron, theme.dim()));
    }
    let mut lines = vec![Line::from(head)];
    // a copy of the head gets the words the icon and the cut stand for, never the glyph
    if lead.is_some() {
        meta.swaps.extend(crate::render::summary::lead_swaps(&lines[0], original, is_command));
    }
    // the command goes dim under the description unless the body already shows it whole
    if what.is_some() {
        let shows = if running {
            !*folded
        } else {
            matches!(output, Some(ToolOutput { display: ToolDisplay::Shell { .. }, .. })) && (!*folded || preview > 0)
        };
        // the command is for the expanded card; folded, the head says what the call does
        if !shows && !*folded {
            let cmd = summary.lines().next().unwrap_or("");
            let cmd = cmd.strip_prefix(name.as_str()).map(|r| r.trim_start_matches(':').trim_start()).unwrap_or(cmd);
            let cmd = if name == "bash" { format!("$ {cmd}") } else { cmd.to_string() };
            lines.push(Line::from(vec![
                Span::styled("│ ", theme.style(rail_color)),
                Span::styled(truncate(&cmd, w.saturating_sub(2).max(4)), theme.dim()),
            ]));
        }
    }
    if body.len() > preview {
        if preview > 0 {
            // Keep the original preview (including any errors already there), or a whole
            // diagnostic from further down the log. Never copy the row it replaced.
            let mut shown = 0..preview;
            if o.detail == nexo_core::config::Detail::Quiet
                && matches!(status, ToolStatus::Failed)
                && matches!(output, Some(o) if matches!(o.display, ToolDisplay::Shell { .. }))
            {
                if let Some(rows) = diagnostic(&body, &body_meta, preview) {
                    shown = rows;
                }
            }
            let hidden = body.len() - shown.len();
            if shown.start != 0 {
                body_meta.drop_front(shown.start);
                if let Some(region) = body_meta.regions.first_mut() {
                    region.src =
                        region.src.as_ref().and_then(|s| s.get(shown.clone())).map(|s| std::sync::Arc::new(s.to_vec()));
                }
            }
            body_meta.truncate(shown.len());
            meta.append(body_meta, 1);
            lines.extend(body.into_iter().skip(shown.start).take(shown.len()));
            lines.push(Line::from(vec![
                Span::styled("│ ", theme.style(rail_color)),
                Span::styled(format!("▸ {hidden} more {}", if hidden == 1 { "line" } else { "lines" }), theme.dim()),
            ]));
        }
    } else {
        meta.append(body_meta, 1);
        lines.extend(body);
    }
    close_guide(&mut lines);
    lines
}

/// Find a complete error within the folded row budget, not an isolated wrap fragment.
fn diagnostic(body: &[Line<'_>], meta: &Meta, limit: usize) -> Option<std::ops::Range<usize>> {
    let mut checked = None;
    let mut text = String::new();
    let mut i = 0;
    while i < body.len() {
        let start = i;
        i += 1;
        while meta.cont_of(i).is_some() {
            i += 1;
        }
        let rows = &body[start..i];
        if checked == Some(rows) {
            continue;
        }
        checked = Some(rows);
        text.clear();
        for row in rows {
            for span in row.spans.iter().skip(1) {
                text.push_str(&span.content);
            }
        }
        text.make_ascii_lowercase();
        if text.starts_with("test result: ok.") {
            continue;
        }
        if has_error_word(&text) {
            if start < limit {
                return None;
            }
            if rows.len() <= limit {
                return Some(start..i);
            }
        }
    }
    None
}
