use super::*;

mod graph;
mod inbox;
mod knowledge;

impl AgentsView {
    pub(in crate::agents_view) fn mission_tab_line<'a>(&self, theme: &Theme, width_cols: usize) -> Line<'a> {
        let Some(m) = &self.mission else {
            return Line::default();
        };
        let wait = m.waiting_count();
        let mut spans: Vec<Span<'a>> = Vec::new();
        for (i, (tab, label)) in tab_labels(m, width_cols).into_iter().enumerate() {
            if i > 0 {
                spans.push(Span::raw(" "));
            }
            let active = m.tab == tab;
            let hot = m.hover == Some(Hot::Tab(i));
            let urgent = tab == MissionTab::Inbox && wait > 0;
            let style = if active {
                theme.bold(if urgent { theme.warn } else { theme.accent }).add_modifier(Modifier::REVERSED)
            } else if urgent {
                theme.bold(theme.warn)
            } else if hot {
                theme.style(theme.fg).patch(theme.hover())
            } else {
                theme.dim()
            };
            spans.push(Span::styled(label, style));
        }
        // what changed by itself since the last key: one quiet mark, gone at the next key
        if m.fresh > 0 {
            spans.push(Span::styled(format!("  ↻ {} updated", m.fresh), theme.dim()));
        }

        let right = if !m.mounted.is_empty() {
            format!("◈ {}", m.mounted.join(", "))
        } else if let Some(slug) = &m.active_slug {
            format!("○ {slug} (unmounted)")
        } else {
            "no projects · n new".into()
        };
        let used: usize = spans.iter().map(|s| width(&s.content)).sum();
        let rw = width(&right);
        if width_cols > used + rw + 2 {
            spans.push(Span::raw(" ".repeat(width_cols - used - rw)));
            let style = if m.mounted.is_empty() { theme.dim2() } else { theme.style(theme.accent) };
            spans.push(Span::styled(right, style));
        }
        Line::from(spans)
    }

    /// Render Mission Control (`Graph`, `Inbox`, or `Knowledge` tab).
    pub(in crate::agents_view) fn draw_mission(
        &mut self,
        f: &mut Frame,
        area: Rect,
        theme: &Theme,
        now: std::time::Instant,
    ) {
        if area.width < 36 || area.height < 8 {
            let msg = truncate("make the window larger for /panel", area.width as usize);
            f.render_widget(
                Paragraph::new(Line::from(Span::styled(msg, theme.style(theme.warn)))),
                Rect::new(area.x, area.y + area.height / 2, area.width, 1),
            );
            self.window = Rect::default();
            return;
        }
        let Some(m) = self.mission.as_mut() else {
            return;
        };
        m.sync_if_changed();
        let tab = m.tab;
        let waiting = m.waiting_count();

        f.render_widget(Clear, area);
        let title =
            if waiting > 0 { format!(" mission control · {waiting} waiting ") } else { " mission control ".into() };
        let block = Box_::default()
            .borders(Borders::ALL)
            .border_type(BorderType::Rounded)
            .border_style(theme.style(theme.border))
            .title(Span::styled(title, theme.bold(if waiting > 0 { theme.warn } else { theme.accent })))
            .style(Style::default().bg(theme.modal_bg));
        let inner = block.inner(area);
        f.render_widget(block, area);
        self.window = area;
        self.close = Rect::new(area.x + area.width.saturating_sub(6), area.y, 3, 1);
        let close_style =
            if self.hover { theme.bold(theme.error).add_modifier(Modifier::REVERSED) } else { theme.dim() };
        f.render_widget(Paragraph::new(Span::styled(if self.ascii { "[x]" } else { "[✗]" }, close_style)), self.close);

        let pad = Rect::new(inner.x + 1, inner.y, inner.width.saturating_sub(2), inner.height);
        let top_rule = inner.y + 1;
        let foot_rule = inner.y + inner.height.saturating_sub(2);
        let foot = Rect::new(pad.x, inner.y + inner.height.saturating_sub(1), pad.width, 1);
        let body_y = top_rule + 1;
        let body_h = foot_rule.saturating_sub(body_y);

        // Single vertical divider at 65% width (wide layout).
        let wide = inner.width >= 84;
        let split = wide.then(|| {
            // a big screen splits evenly: a detail pane of 70 columns beside a list of two rows wastes the width
            let share = if inner.width >= 150 { 0.5 } else { 0.65 };
            let lw = ((inner.width as f32) * share) as u16;
            inner.x + lw.clamp(36, inner.width.saturating_sub(28))
        });

        // Header line (1-line fixed tab bar).
        let tab_line = self.mission_tab_line(theme, pad.width as usize);
        f.render_widget(Paragraph::new(tab_line), Rect { height: 1, ..pad });
        self.set_tab_hits(Rect { height: 1, ..pad });

        if self.mission.as_ref().is_some_and(|m| !m.read.loaded) {
            f.render_widget(
                Paragraph::new(Span::styled("loading projects…", theme.dim())),
                Rect::new(pad.x, body_y, pad.width, 1),
            );
            return;
        }

        // Clean horizontal & vertical dividers (zero nested boxes).
        self.rule(f, area, top_rule, split, '┬', theme);
        self.rule(f, area, foot_rule, split, '┴', theme);
        if let Some(sx) = split {
            let st = theme.style(theme.border);
            for y in body_y..foot_rule {
                f.render_widget(Paragraph::new(Span::styled("│", st)), Rect::new(sx, y, 1, 1));
            }
        }

        let left = match split {
            Some(sx) => Rect::new(pad.x, body_y, sx.saturating_sub(pad.x + 1), body_h),
            None => Rect::new(pad.x, body_y, pad.width, body_h),
        };
        let right = split.map(|sx| Rect::new(sx + 2, body_y, (inner.x + inner.width).saturating_sub(sx + 3), body_h));

        let spin_idx = if self.still { 0 } else { (now.elapsed().as_millis() / 160) as usize % SPINNER.len() };
        let now_u = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs());

        match tab {
            MissionTab::Graph => self.draw_graph_tab(f, left, right, theme, spin_idx, now_u),
            MissionTab::Inbox => self.draw_inbox_tab(f, left, right, theme, now_u),
            MissionTab::Knowledge => self.draw_knowledge_tab(f, left, right, theme, now_u),
        }
        if let Some(m) = self.mission.as_mut() {
            let h = left.height.saturating_sub(2) as usize;
            let (len, scroll) = match tab {
                MissionTab::Graph => (m.active_project().map_or(0, |p| p.tree_rows().len()), m.graph_scroll),
                MissionTab::Inbox => (m.inbox.len(), m.inbox_scroll),
                MissionTab::Knowledge => (m.filtered_knowledge().len(), m.knowledge_scroll),
            };
            let n = len.saturating_sub(scroll).min(h);
            m.row_hits =
                (0..n).map(|k| (Rect::new(left.x, left.y + 2 + k as u16, left.width, 1), scroll + k)).collect();
        }

        // Fixed 1-line contextual footer (or inline 1-line prompt).
        self.draw_mission_footer(f, foot, theme);
    }

    fn draw_mission_footer(&self, f: &mut Frame, foot: Rect, theme: &Theme) {
        let Some(m) = &self.mission else {
            return;
        };
        if let Some(prompt) = &m.prompt {
            let line = Line::from(vec![
                Span::styled(prompt.label.clone(), theme.bold(theme.accent)),
                Span::styled(prompt.buf.clone(), theme.style(theme.fg)),
                Span::styled("▌", theme.style(theme.accent)),
            ]);
            f.render_widget(Paragraph::new(line), foot);
            return;
        }
        if let Some(flash) = &m.flash {
            f.render_widget(
                Paragraph::new(Line::from(Span::styled(
                    truncate(flash, foot.width as usize),
                    theme.style(theme.accent),
                ))),
                foot,
            );
            return;
        }
        let base: &[(&str, u8)] = &[("←→ tabs", 1), ("↑↓ move", 4), ("Enter open", 3), ("Esc close", 0)];
        let ctx: &[(&str, u8)] = match m.tab {
            MissionTab::Graph => {
                if m.selected_node().is_some_and(|n| n.status.needs_attention()) {
                    &[
                        ("a approve", 2),
                        ("r reject", 2),
                        ("d done", 5),
                        ("p project", 6),
                        ("m mount", 7),
                        ("n node", 8),
                        ("P new project", 9),
                    ]
                } else {
                    &[("n new node", 2), ("d done", 5), ("p project", 6), ("m mount", 7), ("P new project", 8)]
                }
            }
            MissionTab::Inbox => &[("a approve", 2), ("r reject", 2)],
            MissionTab::Knowledge => &[
                ("n add card", 2),
                ("a approve", 3),
                ("x deprecate", 5),
                ("f filter", 6),
                ("s superseded", 7),
                ("p project", 8),
            ],
        };
        let hint = fit_hints(base, ctx, foot.width as usize);
        f.render_widget(
            Paragraph::new(Line::from(Span::styled(truncate(&hint, foot.width as usize), theme.dim2()))),
            foot,
        );
    }
}

/// The key hints of the footer that fit in `room` cells: whole hints only, the least useful dropped first
/// (the highest number), so a narrow window shows fewer hints and never half of one. `base` hints are the
/// ones of every tab, `ctx` the ones of the tab in sight; they are shown in the order given.
pub(super) fn fit_hints(base: &[(&str, u8)], ctx: &[(&str, u8)], room: usize) -> String {
    let mut keep_b = vec![true; base.len()];
    let mut keep_c = vec![true; ctx.len()];
    let build = |kb: &[bool], kc: &[bool]| {
        let join = |items: &[(&str, u8)], keep: &[bool]| {
            items.iter().zip(keep).filter(|(_, k)| **k).map(|((t, _), _)| *t).collect::<Vec<_>>().join(" · ")
        };
        let (b, c) = (join(base, kb), join(ctx, kc));
        if c.is_empty() {
            b
        } else if b.is_empty() {
            c
        } else {
            format!("{b}  │  {c}")
        }
    };
    loop {
        let text = build(&keep_b, &keep_c);
        if width(&text) <= room {
            return text;
        }
        // the kept hint with the highest number goes; the last of equals first
        let mut worst: Option<(u8, bool, usize)> = None;
        for (i, (_, p)) in base.iter().enumerate().filter(|(i, _)| keep_b[*i]) {
            if *p > 0 && worst.is_none_or(|(w, _, _)| *p >= w) {
                worst = Some((*p, true, i));
            }
        }
        for (i, (_, p)) in ctx.iter().enumerate().filter(|(i, _)| keep_c[*i]) {
            if *p > 0 && worst.is_none_or(|(w, _, _)| *p >= w) {
                worst = Some((*p, false, i));
            }
        }
        match worst {
            Some((_, true, i)) => keep_b[i] = false,
            Some((_, false, i)) => keep_c[i] = false,
            None => return text,
        }
    }
}
