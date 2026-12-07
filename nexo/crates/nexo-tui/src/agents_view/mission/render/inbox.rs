//! The Inbox tab of the mission view.

use super::*;

impl AgentsView {
    pub(super) fn draw_inbox_tab(&mut self, f: &mut Frame, left: Rect, right: Option<Rect>, theme: &Theme, now_u: u64) {
        let Some(m) = self.mission.as_mut() else {
            return;
        };
        let head = Line::from(vec![
            Span::styled("Cross-project Inbox  ", theme.bold(theme.fg)),
            Span::styled(
                format!("{} item(s) across all active projects", m.inbox.len()),
                if m.inbox.is_empty() { theme.dim() } else { theme.bold(theme.warn) },
            ),
        ]);
        f.render_widget(Paragraph::new(head), Rect { height: 1, ..left });

        let list_area = Rect { y: left.y + 2, height: left.height.saturating_sub(2), ..left };
        if m.inbox.is_empty() {
            f.render_widget(
                Paragraph::new(Line::from(Span::styled(
                    "✓ All clear — no waiting approvals, blockers, or proposed rules.",
                    theme.style(theme.success),
                ))),
                list_area,
            );
            return;
        }
        let h = list_area.height as usize;
        if h > 0 {
            if m.inbox_sel < m.inbox_scroll {
                m.inbox_scroll = m.inbox_sel;
            } else if m.inbox_sel >= m.inbox_scroll + h {
                m.inbox_scroll = m.inbox_sel + 1 - h;
            }
        }
        let max_w = list_area.width as usize;
        let mut lines = Vec::with_capacity(h);
        for (idx, item) in m.inbox.iter().enumerate().skip(m.inbox_scroll).take(h) {
            let sel = idx == m.inbox_sel;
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
            match item {
                InboxEntry::Node { project_slug, node, .. } => {
                    let col = status_color(theme, node.status);
                    let tag = format!("[{project_slug}] ");
                    let prefix = format!("{} ", node.status.glyph());
                    let age = format!(" {}", age_short(now_u, node.updated_at));
                    let room = max_w.saturating_sub(width(&prefix) + width(&tag) + width(&age));
                    lines.push(Line::from(vec![
                        Span::styled(prefix, paint(theme.bold(col))),
                        Span::styled(tag, paint(theme.dim2())),
                        Span::styled(
                            truncate(&node.title, room),
                            paint(if sel { theme.bold(theme.fg) } else { theme.style(theme.fg) }),
                        ),
                        Span::styled(age, paint(theme.dim2())),
                    ]));
                }
                InboxEntry::Knowledge { project_slug, entry, .. } => {
                    let tag = format!("[{project_slug}] ");
                    let prefix = format!("◆ {} ", entry.kind.as_str());
                    let age = format!(" {}", age_short(now_u, entry.updated_at));
                    let room = max_w.saturating_sub(width(&prefix) + width(&tag) + width(&age));
                    lines.push(Line::from(vec![
                        Span::styled(prefix, paint(theme.bold(theme.warn))),
                        Span::styled(tag, paint(theme.dim2())),
                        Span::styled(
                            truncate(&entry.title, room),
                            paint(if sel { theme.bold(theme.fg) } else { theme.style(theme.fg) }),
                        ),
                        Span::styled(age, paint(theme.dim2())),
                    ]));
                }
            }
        }
        f.render_widget(Paragraph::new(lines), list_area);

        if let Some(rp) = right {
            if let Some(item) = m.inbox.get(m.inbox_sel) {
                let lines = match item {
                    InboxEntry::Node { project_slug, project_title, node } => {
                        let col = status_color(theme, node.status);
                        let mut ls = vec![
                            Line::from(Span::styled(
                                format!(
                                    "{} {} · {project_title} ({project_slug})",
                                    node.status.glyph(),
                                    node.status.as_str().to_uppercase()
                                ),
                                theme.bold(col),
                            )),
                            Line::from(Span::styled(format!("[{}] {}", node.id, node.title), theme.bold(theme.fg))),
                            Line::default(),
                        ];
                        if let Some(ask) = &node.waiting_ask {
                            ls.push(Line::from(Span::styled(ask.clone(), theme.style(theme.fg))));
                        } else if !node.summary.is_empty() {
                            ls.push(Line::from(Span::styled(node.summary.clone(), theme.style(theme.fg))));
                        }
                        if let Some(ev) = &node.evidence {
                            ls.push(Line::default());
                            ls.push(Line::from(vec![
                                Span::styled("evidence  ", theme.dim2()),
                                Span::styled(ev.clone(), theme.style(theme.success)),
                            ]));
                        }
                        ls
                    }
                    InboxEntry::Knowledge { project_slug, project_title, entry } => {
                        let mut ls = vec![
                            Line::from(Span::styled(
                                format!(
                                    "PROPOSED {} · {project_title} ({project_slug})",
                                    entry.kind.as_str().to_uppercase()
                                ),
                                theme.bold(theme.warn),
                            )),
                            Line::from(Span::styled(format!("[{}] {}", entry.id, entry.title), theme.bold(theme.fg))),
                            Line::default(),
                            Line::from(Span::styled(entry.body.clone(), theme.style(theme.fg))),
                        ];
                        if let Some(sup) = &entry.supersedes {
                            ls.push(Line::default());
                            ls.push(Line::from(Span::styled(
                                format!("supersedes [{sup}] upon approval"),
                                theme.style(theme.warn),
                            )));
                        }
                        if !entry.author.is_empty() {
                            ls.push(Line::from(Span::styled(format!("author: {}", entry.author), theme.dim2())));
                        }
                        ls
                    }
                };
                f.render_widget(Paragraph::new(lines).wrap(Wrap { trim: false }), rp);
            }
        }
    }
}
