use super::*;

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

    fn draw_graph_tab(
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

    fn draw_inbox_tab(&mut self, f: &mut Frame, left: Rect, right: Option<Rect>, theme: &Theme, now_u: u64) {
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

    fn draw_knowledge_tab(&mut self, f: &mut Frame, left: Rect, right: Option<Rect>, theme: &Theme, _now_u: u64) {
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
