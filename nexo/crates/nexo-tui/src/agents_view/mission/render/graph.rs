//! The Graph tab of the mission view.

use super::*;

impl AgentsView {
    pub(super) fn draw_graph_tab(
        &mut self,
        f: &mut Frame,
        left: Rect,
        right: Option<Rect>,
        theme: &Theme,
        spin_idx: usize,
        now_u: u64,
    ) {
        let Some(m) = self.mission.as_mut() else {
            return;
        };
        if m.active_slug.is_none() && (m.goal.is_some() || !m.todo.is_empty()) {
            let mut lines = vec![Line::from(Span::styled(m.goal.as_deref().unwrap_or("To-do"), theme.bold(theme.fg)))];
            for (i, item) in m.todo.iter().enumerate() {
                let (status, label) = match item.status {
                    nexo_core::tool::TodoStatus::Pending => (NodeStatus::Todo, "pending"),
                    nexo_core::tool::TodoStatus::InProgress => (NodeStatus::Working, "in progress"),
                    nexo_core::tool::TodoStatus::Done => (NodeStatus::Done, "done"),
                };
                let branch = if i + 1 == m.todo.len() { "└─" } else { "├─" };
                lines.push(Line::from(vec![
                    Span::styled(format!("{branch} {} ", status.glyph()), theme.style(status_color(theme, status))),
                    Span::raw(item.text.clone()),
                    Span::styled(format!("  · {label}"), theme.dim()),
                ]));
            }
            lines.push(Line::from(Span::styled("Press `n` to create a project.", theme.dim())));
            f.render_widget(Paragraph::new(lines), left);
            return;
        }
        let Some(project) = m.active_project().cloned() else {
            let empty = vec![
                Line::from(Span::styled("No detached projects yet.", theme.bold(theme.fg))),
                Line::default(),
                Line::from(Span::styled(
                    "Projects live outside sessions (nexo-race, stores, mail, personal).",
                    theme.dim(),
                )),
                Line::from(Span::styled(
                    "Press `n` here or run `/project new <slug> [title]` to create one.",
                    theme.style(theme.accent),
                )),
            ];
            f.render_widget(Paragraph::new(empty).wrap(Wrap { trim: false }), left);
            return;
        };

        let sum = project.summary();
        let mounted = m.mounted.contains(&project.slug);
        let proj_head = Line::from(vec![
            Span::styled(
                if mounted { "● " } else { "○ " },
                if mounted { theme.style(theme.accent) } else { theme.dim() },
            ),
            Span::styled(project.title.clone(), theme.bold(theme.fg)),
            Span::styled(format!(" ({})  ", project.slug), theme.dim()),
            Span::styled(format!("{}/{} done", sum.done_nodes, sum.total_nodes), theme.style(theme.success)),
            Span::styled(
                if sum.working_nodes > 0 { format!(" · {} working", sum.working_nodes) } else { String::new() },
                theme.style(theme.accent),
            ),
            Span::styled(
                if sum.waiting_nodes > 0 { format!(" · {} waiting", sum.waiting_nodes) } else { String::new() },
                theme.bold(theme.warn),
            ),
            Span::styled(
                if sum.blocked_nodes > 0 { format!(" · {} blocked", sum.blocked_nodes) } else { String::new() },
                theme.style(theme.error),
            ),
        ]);
        f.render_widget(Paragraph::new(proj_head), Rect { height: 1, ..left });

        let list_area = Rect { y: left.y + 2, height: left.height.saturating_sub(2), ..left };
        let rows = project.tree_rows();
        if rows.is_empty() {
            f.render_widget(
                Paragraph::new(vec![
                    Line::from(Span::styled("Empty progress DAG.", theme.dim())),
                    Line::from(Span::styled("Press `n` to add the first node.", theme.style(theme.accent))),
                ]),
                list_area,
            );
        } else {
            let h = list_area.height as usize;
            if h > 0 {
                if m.graph_sel < m.graph_scroll {
                    m.graph_scroll = m.graph_sel;
                } else if m.graph_sel >= m.graph_scroll + h {
                    m.graph_scroll = m.graph_sel + 1 - h;
                }
            }
            let max_w = list_area.width as usize;
            let mut lines = Vec::with_capacity(h);
            for (row_pos, row) in rows.iter().enumerate().skip(m.graph_scroll).take(h) {
                let n = &project.nodes[row.index];
                let selected = row_pos == m.graph_sel;
                let indent = if row.depth == 0 {
                    String::new()
                } else {
                    let branch = if row.is_last_sibling { "└─ " } else { "├─ " };
                    format!("{}{branch}", "  ".repeat(row.depth - 1))
                };
                let glyph = if n.status == NodeStatus::Working { SPINNER[spin_idx] } else { n.status.glyph() };
                let col = status_color(theme, n.status);
                let mut meta = String::new();
                if let Some(pct) = row.computed_progress {
                    if n.status != NodeStatus::Done {
                        meta.push_str(&format!(" {pct}%"));
                    }
                }
                if n.status == NodeStatus::Working {
                    if let Some(act) = &n.live_activity {
                        let age = n.heartbeat_at.map(|t| format!(" {}", age_short(now_u, t))).unwrap_or_default();
                        meta.push_str(&format!("  · {act}{age}"));
                    }
                } else if !row.unresolved_deps.is_empty() {
                    meta.push_str(&format!("  ← waits: {}", row.unresolved_deps.join(", ")));
                } else if n.status == NodeStatus::Waiting {
                    meta.push_str("  · WAITING");
                }
                let prefix = format!("{indent}{glyph} ");
                let id_tag = format!("{} ", n.id);
                let title_room = max_w.saturating_sub(width(&prefix) + width(&id_tag));
                let shown_title = truncate(&n.title, title_room);
                let shown_meta =
                    truncate(&meta, max_w.saturating_sub(width(&prefix) + width(&id_tag) + width(&shown_title)));

                let base_bg = if selected {
                    theme.selection().bg
                } else if m.hover == Some(Hot::Row(row_pos)) {
                    theme.hover().bg
                } else {
                    None
                };
                let paint = |st: Style| match base_bg {
                    Some(bg) => st.bg(bg),
                    None => st,
                };
                let title_style = if n.status == NodeStatus::Done {
                    paint(theme.dim())
                } else if selected {
                    paint(theme.bold(theme.fg))
                } else {
                    paint(theme.style(theme.fg))
                };
                let meta_style = match n.status {
                    NodeStatus::Working => paint(theme.style(theme.accent)),
                    NodeStatus::Waiting => paint(theme.bold(theme.warn)),
                    NodeStatus::Blocked => paint(theme.style(theme.error)),
                    _ => paint(theme.dim2()),
                };
                lines.push(Line::from(vec![
                    Span::styled(indent, paint(theme.dim2())),
                    Span::styled(format!("{glyph} "), paint(theme.bold(col))),
                    Span::styled(id_tag, paint(theme.dim2())),
                    Span::styled(shown_title, title_style),
                    Span::styled(shown_meta, meta_style),
                ]));
            }
            // a short list on a big screen leaves the pane mostly empty: say what it will hold and the keys to fill it
            if m.graph_scroll == 0 && lines.len() + 4 <= h {
                let key = theme.style(theme.accent);
                let dim = theme.dim2();
                lines.push(Line::default());
                lines.push(Line::from(Span::styled(
                    format!(
                        "{} node{} · agents add more here as they work",
                        rows.len(),
                        if rows.len() == 1 { "" } else { "s" }
                    ),
                    dim,
                )));
                for (k, what) in [
                    ("n", "add a node"),
                    ("d", "mark the selected node done"),
                    ("m", "mount the project in this session"),
                    ("P", "start another project"),
                ] {
                    lines.push(Line::from(vec![Span::styled(format!("{k}  "), key), Span::styled(what, dim)]));
                }
            }
            f.render_widget(Paragraph::new(lines), list_area);
        }

        // Right pane (35%): Clean Node Inspector.
        if let Some(rp) = right {
            let Some(node) = rows.get(m.graph_sel).and_then(|r| project.nodes.get(r.index)) else {
                let mut info = vec![Line::from(Span::styled("Project Overview", theme.bold(theme.fg)))];
                if !project.goal.is_empty() {
                    info.push(Line::default());
                    info.push(Line::from(Span::styled(project.goal.clone(), theme.dim())));
                }
                f.render_widget(Paragraph::new(info).wrap(Wrap { trim: false }), rp);
                return;
            };
            let col = status_color(theme, node.status);
            let mut lines = vec![
                Line::from(vec![
                    Span::styled(
                        format!("{} {} ", node.status.glyph(), node.status.as_str().to_uppercase()),
                        theme.bold(col),
                    ),
                    Span::styled(format!("[{}]", node.id), theme.dim2()),
                ]),
                Line::from(Span::styled(node.title.clone(), theme.bold(theme.fg))),
            ];
            if let Some(owner) = &node.owner_session {
                let lbl = node.owner_label.as_deref().unwrap_or(owner);
                lines.push(Line::from(vec![
                    Span::styled("worker  ", theme.dim2()),
                    Span::styled(lbl.to_string(), theme.style(theme.accent)),
                ]));
            }
            if let Some(act) = &node.live_activity {
                let age = node.heartbeat_at.map(|t| format!(" ({} ago)", age_short(now_u, t))).unwrap_or_default();
                lines.push(Line::from(vec![
                    Span::styled("live    ", theme.dim2()),
                    Span::styled(format!("{act}{age}"), theme.style(theme.accent)),
                ]));
            }
            if !node.summary.is_empty() {
                lines.push(Line::default());
                lines.push(Line::from(Span::styled("Summary", theme.dim2())));
                lines.push(Line::from(Span::styled(node.summary.clone(), theme.style(theme.fg))));
            }
            if let Some(ev) = &node.evidence {
                lines.push(Line::default());
                lines.push(Line::from(vec![
                    Span::styled("evidence  ", theme.dim2()),
                    Span::styled(ev.clone(), theme.style(theme.success)),
                ]));
            }
            if !node.depends_on.is_empty() {
                lines.push(Line::default());
                lines.push(Line::from(Span::styled("Dependencies", theme.dim2())));
                for dep_id in &node.depends_on {
                    if let Some(dep) = project.node(dep_id) {
                        lines.push(Line::from(vec![
                            Span::styled(
                                format!("{} ", dep.status.glyph()),
                                theme.style(status_color(theme, dep.status)),
                            ),
                            Span::styled(format!("[{}] {}", dep.id, dep.title), theme.dim()),
                        ]));
                    }
                }
            }
            if let Some(ask) = &node.waiting_ask {
                if node.status.needs_attention() {
                    lines.push(Line::default());
                    lines.push(Line::from(Span::styled(
                        if node.status == NodeStatus::Waiting {
                            "ACTION REQUIRED (a approve · r reject)"
                        } else {
                            "BLOCKER"
                        },
                        theme.bold(col),
                    )));
                    lines.push(Line::from(Span::styled(ask.clone(), theme.style(theme.fg))));
                }
            }
            f.render_widget(Paragraph::new(lines).wrap(Wrap { trim: false }), rp);
        }
    }
}
