//! The Knowledge tab of the mission view.

use super::*;

impl AgentsView {
    pub(super) fn draw_knowledge_tab(
        &mut self,
        f: &mut Frame,
        left: Rect,
        right: Option<Rect>,
        theme: &Theme,
        _now_u: u64,
    ) {
        let Some(m) = self.mission.as_mut() else {
            return;
        };
        let Some(project) = m.active_project().cloned() else {
            f.render_widget(
                Paragraph::new(Line::from(Span::styled("No project selected · press `n` to create one.", theme.dim()))),
                left,
            );
            return;
        };
        let filter_label = m.kind_filter.map_or("all", KnowledgeKind::as_str);
        let sup_label = if m.show_superseded { "+superseded" } else { "active+proposed" };
        let head = Line::from(vec![
            Span::styled(format!("{} Vault  ", project.title), theme.bold(theme.fg)),
            Span::styled(format!("filter: {filter_label} · {sup_label}"), theme.dim()),
        ]);
        f.render_widget(Paragraph::new(head), Rect { height: 1, ..left });

        let list_area = Rect { y: left.y + 2, height: left.height.saturating_sub(2), ..left };
        let cards: Vec<KnowledgeEntry> = m.filtered_knowledge().into_iter().cloned().collect();
        if cards.is_empty() {
            f.render_widget(
                Paragraph::new(vec![
                    Line::from(Span::styled("No knowledge cards matching this filter.", theme.dim())),
                    Line::from(Span::styled(
                        "Press `n` to anchor a rule, decision, or ref.",
                        theme.style(theme.accent),
                    )),
                ]),
                list_area,
            );
            return;
        }
        let h = list_area.height as usize;
        if h > 0 {
            if m.knowledge_sel < m.knowledge_scroll {
                m.knowledge_scroll = m.knowledge_sel;
            } else if m.knowledge_sel >= m.knowledge_scroll + h {
                m.knowledge_scroll = m.knowledge_sel + 1 - h;
            }
        }
        let max_w = list_area.width as usize;
        let mut lines = Vec::with_capacity(h);
        for (idx, k) in cards.iter().enumerate().skip(m.knowledge_scroll).take(h) {
            let sel = idx == m.knowledge_sel;
            let bg = if sel {
                theme.selection().bg
            } else if m.hover == Some(Hot::Row(idx)) {
                theme.hover().bg
            } else {
                None
            };
            let paint = |st: Style| match bg {
                Some(b) => st.bg(b),
                None => st,
            };
            let col = knowledge_status_color(theme, k.status);
            let badge = format!("[{:<8}] ", k.kind.as_str());
            let id_s = format!("{} ", k.id);
            let st_s = if k.status == KnowledgeStatus::Proposed {
                " · PROPOSED"
            } else if k.status == KnowledgeStatus::Superseded {
                " · superseded"
            } else {
                ""
            };
            let room = max_w.saturating_sub(width(&badge) + width(&id_s) + width(st_s));
            lines.push(Line::from(vec![
                Span::styled(badge, paint(theme.bold(col))),
                Span::styled(id_s, paint(theme.dim2())),
                Span::styled(
                    truncate(&k.title, room),
                    paint(if k.status == KnowledgeStatus::Superseded {
                        theme.dim()
                    } else if sel {
                        theme.bold(theme.fg)
                    } else {
                        theme.style(theme.fg)
                    }),
                ),
                Span::styled(st_s, paint(theme.style(col))),
            ]));
        }
        f.render_widget(Paragraph::new(lines), list_area);

        if let Some(rp) = right {
            if let Some(k) = cards.get(m.knowledge_sel) {
                let col = knowledge_status_color(theme, k.status);
                let mut ls = vec![
                    Line::from(vec![
                        Span::styled(
                            format!("{} · {} ", k.kind.as_str().to_uppercase(), k.status.as_str()),
                            theme.bold(col),
                        ),
                        Span::styled(format!("[{}]", k.id), theme.dim2()),
                    ]),
                    Line::from(Span::styled(k.title.clone(), theme.bold(theme.fg))),
                    Line::default(),
                    Line::from(Span::styled(k.body.clone(), theme.style(theme.fg))),
                    Line::default(),
                    Line::from(Span::styled(format!("author: {}", k.author), theme.dim2())),
                ];
                if !k.tags.is_empty() {
                    ls.push(Line::from(Span::styled(format!("tags: {}", k.tags.join(", ")), theme.dim2())));
                }
                if let Some(src) = &k.source_node {
                    ls.push(Line::from(Span::styled(format!("from node: [{src}]"), theme.dim2())));
                }
                if let Some(sup) = &k.supersedes {
                    ls.push(Line::from(Span::styled(format!("supersedes: [{sup}]"), theme.style(theme.warn))));
                }
                f.render_widget(Paragraph::new(ls).wrap(Wrap { trim: false }), rp);
            }
        }
    }
}
