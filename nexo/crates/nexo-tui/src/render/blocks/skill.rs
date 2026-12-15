//! A skill load is an instruction hand-off, not an ordinary command. Keep its
//! body behind an explicit unfold, including on replay and on failures.
use super::*;

pub(super) fn card(b: &Block, w: usize, theme: &Theme, o: RenderOpts, meta: &mut Meta) -> Vec<Line<'static>> {
    let Block::Tool { args, status, output, started, folded, .. } = b else { return Vec::new() };
    let (label, icon, colour) = match status {
        ToolStatus::Pending => ("queued", "◇", theme.dim2),
        ToolStatus::Running => ("loading", "✦", theme.accent),
        ToolStatus::Done => ("loaded", "✦", theme.success),
        ToolStatus::Failed => ("error", "✗", theme.error),
        ToolStatus::Denied => ("error · denied", "⊘", theme.warn),
        ToolStatus::Skipped => ("not run", "–", theme.dim2),
    };
    // loaded and folded, the skill's mark is its kind's icon in the configured mode (`*` in ascii), as a
    // folded tool row's is; the other states keep their status glyph
    let icon = match crate::render::summary::kind_of("skill") {
        Some(k) if *folded && *status == ToolStatus::Done => {
            crate::render::summary::icon(k, crate::icons::resolve_from(o.icons, false))
        }
        _ => icon,
    };
    let name = args.get("name").and_then(Value::as_str).unwrap_or("Unknown");
    // Do not let a tool argument create extra transcript rows or terminal controls.
    let name: String = name.chars().filter(|c| !c.is_control()).take(160).collect();
    // What entered the context: the whole text the `skill` tool returned (body, arguments and any
    // reveal note), at the context estimate's four characters a token. Only for a real load.
    let size = match (status, output) {
        (ToolStatus::Done, Some(out)) if !out.is_error => {
            format!(" · ~{} tok", fmt_k(out.content.chars().count() as u64 / 4))
        }
        _ => String::new(),
    };
    let suffix = format!(" | {label}{size}");
    let prefix = format!("{} {icon} Skill · ", if *folded { "▸" } else { "▾" });
    let room = w.saturating_sub(width(&prefix) + width(&suffix));
    let name = truncate(&name, room);
    let mut spans = vec![Span::styled(prefix, theme.style(colour).add_modifier(Modifier::BOLD))];
    // A comet crosses the name, leaving a soft trail. Reuse the existing live-card
    // beat/cache invalidation: no timer, retained animation state, or idle work.
    let animate = o.fx && *status == ToolStatus::Running && started.is_some();
    let count = name.chars().count();
    let head = o.spinner % (count + 5);
    for (i, c) in name.chars().enumerate() {
        let distance = head.abs_diff(i);
        let glow = if animate { (1.0 - distance as f32 / 4.0).max(0.0) } else { 0.0 };
        let style = theme.style(mix(theme.fg, theme.accent, glow));
        spans.push(Span::styled(c.to_string(), if glow > 0.7 { style.add_modifier(Modifier::BOLD) } else { style }));
    }
    spans.push(Span::styled(suffix, theme.style(colour)));
    let mut lines = vec![Line::from(spans)];
    // A very narrow pane still has a bounded, single-line header.
    if width(&markdown::text_of(&lines[0])) > w {
        lines[0] = Line::from(Span::styled(truncate(&markdown::text_of(&lines[0]), w), theme.style(colour)));
    }
    if !*folded {
        if let Some(out) = output {
            let pad = [Span::styled("│ ", theme.dim2())];
            let mut body_meta = Meta::default();
            let body = render_output(
                out,
                "skill",
                args,
                w.saturating_sub(2),
                theme,
                &pad,
                o.interpreted,
                true,
                &mut body_meta,
            );
            body_meta.shift(1);
            *meta = body_meta;
            lines.extend(body);
            close_guide(&mut lines);
        }
    }
    lines
}

#[cfg(test)]
mod tests {
    use super::*;

    fn opts() -> RenderOpts {
        RenderOpts {
            show_reasoning: true,
            fold_after: 3,
            spinner: 0,
            intro_ms: None,
            interpreted: false,
            timestamps: true,
            fx: false,
            detail: nexo_core::config::Detail::Full,
            open_cap: 0,
            icons: nexo_core::config::IconMode::Unicode,
        }
    }

    fn skill(status: ToolStatus) -> Block {
        Block::Tool {
            id: "s".into(),
            name: "skill".into(),
            summary: "private summary".into(),
            args: serde_json::json!({"name":"Verify", "arguments":"private arguments"}),
            status,
            progress: vec!["private progress".into()],
            output: Some(ToolOutput::ok("PRIVATE BODY\n".repeat(10000))),
            started: Some(Instant::now()),
            elapsed_ms: None,
            folded: true,
        }
    }

    #[test]
    fn skill_states_are_real_and_body_is_always_opt_in() {
        let theme = Theme::dark();
        for (status, label) in [
            (ToolStatus::Pending, "queued"),
            (ToolStatus::Running, "loading"),
            (ToolStatus::Done, "loaded"),
            (ToolStatus::Failed, "error"),
            (ToolStatus::Denied, "error · denied"),
        ] {
            let mut b = skill(status);
            let rows = b.render(80, &theme, opts());
            assert_eq!(rows.len(), 1);
            let text = markdown::text_of(&rows[0]);
            assert!(text.contains(&format!("Skill · Verify | {label}")), "{text}");
            assert!(!text.to_lowercase().contains("private"));
            if let Block::Tool { folded, .. } = &mut b {
                *folded = false;
            }
            assert!(b.render(80, &theme, opts()).len() > 1);
        }
    }

    #[test]
    fn a_loaded_folded_skill_wears_its_icon_in_each_mode() {
        use nexo_core::config::IconMode as M;
        let theme = Theme::dark();
        let row =
            |status, icons| markdown::text_of(&skill(status).render(80, &theme, RenderOpts { icons, ..opts() })[0]);
        assert!(
            row(ToolStatus::Done, M::Ascii).starts_with("▸ * Skill · Verify"),
            "{}",
            row(ToolStatus::Done, M::Ascii)
        );
        assert!(row(ToolStatus::Done, M::Unicode).starts_with("▸ ✦ Skill"));
        assert!(row(ToolStatus::Done, M::Nerd).starts_with("▸ \u{f0d0} Skill"));
        // the other states keep their status glyph
        assert!(row(ToolStatus::Failed, M::Ascii).starts_with("▸ ✗ Skill"));
        assert!(row(ToolStatus::Running, M::Ascii).starts_with("▸ ✦ Skill"));
    }

    #[test]
    fn loaded_skill_shows_its_context_size_only_when_loaded() {
        let theme = Theme::dark();
        let row = |status, out: Option<ToolOutput>| {
            let mut b = skill(status);
            if let Block::Tool { output, .. } = &mut b {
                *output = out;
            }
            markdown::text_of(&b.render(80, &theme, opts())[0])
        };
        // 4800 characters at four a token: the whole delivered text, counted once
        let text = row(ToolStatus::Done, Some(ToolOutput::ok("x".repeat(4800))));
        assert!(text.contains("Skill · Verify | loaded · ~1.2k tok"), "{text}");
        assert!(row(ToolStatus::Done, Some(ToolOutput::ok("abcdefgh"))).ends_with("| loaded · ~2 tok"));
        for (status, out) in [
            (ToolStatus::Pending, None),
            (ToolStatus::Running, None),
            (ToolStatus::Done, None),
            (ToolStatus::Done, Some(ToolOutput::error("x".repeat(4800)))),
            (ToolStatus::Failed, Some(ToolOutput::error("x".repeat(4800)))),
            (ToolStatus::Skipped, Some(ToolOutput::error("x".repeat(4800)))),
        ] {
            let text = row(status, out);
            assert!(!text.contains("tok"), "{text}");
        }
    }

    #[test]
    fn skill_comet_respects_reduced_motion_and_replay() {
        let mut b = skill(ToolStatus::Running);
        let theme = Theme::dark();
        let options = opts();
        let render = |b: &Block, fx, spinner| b.render(80, &theme, RenderOpts { fx, spinner, ..options });
        assert_eq!(render(&b, false, 0), render(&b, false, 5));
        assert_ne!(render(&b, true, 0), render(&b, true, 5));
        if let Block::Tool { started, .. } = &mut b {
            *started = None;
        }
        assert_eq!(render(&b, true, 0), render(&b, true, 5));
        b = skill(ToolStatus::Done);
        assert_eq!(render(&b, true, 0), render(&b, true, 5));
        for w in 8..90 {
            for line in b.render(w, &theme, options) {
                assert!(width(&markdown::text_of(&line)) <= w);
            }
        }
    }
}
