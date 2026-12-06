use super::*;

impl AgentsView {
    /// Handle keys when Mission Control is active on `Graph`, `Inbox`, or `Knowledge`.
    pub(in crate::agents_view) fn mission_key(&mut self, key: KeyEvent) -> ModalOut {
        let Some(m) = self.mission.as_mut() else {
            return ModalOut::Nothing;
        };
        m.sync_if_changed();
        m.flash = None;
        m.fresh = 0;

        // Inline 1-line prompt handling.
        if m.prompt.is_some() {
            return self.mission_prompt_key(key);
        }

        // Global Mission Control navigation.
        match key.code {
            KeyCode::Esc | KeyCode::Char('q') => return ModalOut::Close,
            KeyCode::Tab => {
                m.tab = m.tab.next();
                return ModalOut::Nothing;
            }
            KeyCode::BackTab | KeyCode::Left => {
                m.tab = m.tab.prev();
                return ModalOut::Nothing;
            }
            KeyCode::Right => {
                m.tab = m.tab.next();
                return ModalOut::Nothing;
            }
            KeyCode::Char('1') => {
                m.tab = MissionTab::Graph;
                return ModalOut::Nothing;
            }
            KeyCode::Char('2') => {
                m.tab = MissionTab::Inbox;
                return ModalOut::Nothing;
            }
            KeyCode::Char('3') => {
                m.tab = MissionTab::Knowledge;
                return ModalOut::Nothing;
            }
            _ => {}
        }

        match m.tab {
            MissionTab::Graph => self.graph_key(key),
            MissionTab::Inbox => self.inbox_key(key),
            MissionTab::Knowledge => self.knowledge_key(key),
        }
    }

    fn mission_prompt_key(&mut self, key: KeyEvent) -> ModalOut {
        let Some(m) = self.mission.as_mut() else {
            return ModalOut::Nothing;
        };
        let Some(prompt) = m.prompt.as_mut() else {
            return ModalOut::Nothing;
        };
        match key.code {
            KeyCode::Esc => {
                m.prompt = None;
                ModalOut::Nothing
            }
            KeyCode::Backspace => {
                prompt.buf.pop();
                ModalOut::Nothing
            }
            KeyCode::Char(c) if !key.modifiers.contains(KeyModifiers::CONTROL) => {
                if prompt.buf.chars().count() < 260 {
                    prompt.buf.push(c);
                }
                ModalOut::Nothing
            }
            KeyCode::Enter => {
                let prompt = m.prompt.take().expect("checked");
                let text = prompt.buf.trim().to_string();
                match prompt.mode {
                    PromptMode::NewProject => {
                        if text.is_empty() {
                            return ModalOut::Nothing;
                        }
                        let (slug, tail) =
                            text.split_once(char::is_whitespace).map_or((text.as_str(), ""), |(a, b)| (a, b.trim()));
                        let (title, goal) = match tail.split_once("::") {
                            Some((t, g)) => (t.trim(), g.trim()),
                            None => (tail, ""),
                        };
                        match m.store.create_project(slug, if title.is_empty() { slug } else { title }, goal) {
                            Ok(created) => {
                                if !m.mounted.contains(&created.slug) {
                                    m.mounted.push(created.slug.clone());
                                }
                                m.active_slug = Some(created.slug.clone());
                                m.reload(false);
                                m.flash = Some(format!("created & mounted `{}`", created.slug));
                                return ModalOut::Send(AgentCommand::MountProjects { slugs: m.mounted.clone() });
                            }
                            Err(e) => m.flash = Some(e),
                        }
                    }
                    PromptMode::NewNode { project, parent_id } => {
                        if text.is_empty() {
                            return ModalOut::Nothing;
                        }
                        let (parent, title) = match text.split_once(':') {
                            Some((pid, rest)) if pid.trim().eq_ignore_ascii_case("root") || pid.trim() == "/" => {
                                (None, rest.trim().to_string())
                            }
                            Some((pid, rest))
                                if !pid.contains(' ')
                                    && m.active_project().is_some_and(|p| p.node(pid.trim()).is_some()) =>
                            {
                                (Some(pid.trim().to_string()), rest.trim().to_string())
                            }
                            _ => (parent_id, text),
                        };
                        match m.store.upsert_node(
                            &project,
                            NodeUpsert { parent_id: parent, title: Some(title), ..Default::default() },
                        ) {
                            Ok(n) => {
                                m.reload(false);
                                m.flash = Some(format!("added node [{}] {}", n.id, n.title));
                            }
                            Err(e) => m.flash = Some(e),
                        }
                    }
                    PromptMode::RejectNode { project, node_id } => {
                        match m.store.reject_node(&project, &node_id, &text) {
                            Ok(n) => {
                                m.reload(false);
                                m.flash = Some(format!("rejected [{}] -> blocked", n.id));
                            }
                            Err(e) => m.flash = Some(e),
                        }
                    }
                    PromptMode::NewKnowledge { project } => {
                        if text.is_empty() {
                            return ModalOut::Nothing;
                        }
                        // Parse optional `rule:|decision:|ref:` prefix and optional `title | body` split.
                        let (kind, rest) = if let Some(r) = text.strip_prefix("rule:") {
                            (KnowledgeKind::Rule, r.trim())
                        } else if let Some(r) = text.strip_prefix("decision:") {
                            (KnowledgeKind::Decision, r.trim())
                        } else if let Some(r) = text.strip_prefix("ref:") {
                            (KnowledgeKind::Ref, r.trim())
                        } else {
                            (KnowledgeKind::Rule, text.as_str())
                        };
                        let (title, body) = match rest.split_once('|') {
                            Some((t, b)) => (t.trim(), b.trim()),
                            None => (rest, rest),
                        };
                        match m.store.add_human_knowledge(&project, kind, title, body, Vec::new(), None) {
                            Ok(k) => {
                                m.reload(false);
                                m.flash = Some(format!("added active [{} {}] {}", k.kind.as_str(), k.id, k.title));
                            }
                            Err(e) => m.flash = Some(e),
                        }
                    }
                }
                ModalOut::Nothing
            }
            _ => ModalOut::Nothing,
        }
    }

    fn graph_key(&mut self, key: KeyEvent) -> ModalOut {
        let Some(m) = self.mission.as_mut() else {
            return ModalOut::Nothing;
        };
        let len = m.active_project().map_or(0, |p| p.tree_rows().len());
        match key.code {
            KeyCode::Up | KeyCode::Char('k') => {
                m.graph_sel = m.graph_sel.saturating_sub(1);
            }
            KeyCode::Down | KeyCode::Char('j') => {
                if len > 0 {
                    m.graph_sel = (m.graph_sel + 1).min(len - 1);
                }
            }
            KeyCode::Char('p') => {
                m.cycle_project();
            }
            KeyCode::Char('m') => {
                if let Some(slug) = m.active_slug.clone() {
                    if let Some(pos) = m.mounted.iter().position(|s| s == &slug) {
                        m.mounted.remove(pos);
                        m.flash = Some(format!("unmounted `{slug}` from session"));
                    } else {
                        m.mounted.push(slug.clone());
                        m.flash = Some(format!("mounted `{slug}` on session"));
                    }
                    return ModalOut::Send(AgentCommand::MountProjects { slugs: m.mounted.clone() });
                }
            }
            KeyCode::Char('P') => {
                m.prompt = Some(MissionPrompt {
                    mode: PromptMode::NewProject,
                    label: "New project (<slug> [title] [:: goal]): ".into(),
                    buf: String::new(),
                });
            }
            KeyCode::Char('n') => {
                if let Some(slug) = m.active_slug.clone() {
                    let parent = m.selected_node().map(|n| n.id.clone());
                    let hint = parent
                        .as_deref()
                        .map(|p| format!("New child under {p} (or `root: title`): "))
                        .unwrap_or_else(|| "New node title: ".into());
                    m.prompt = Some(MissionPrompt {
                        mode: PromptMode::NewNode { project: slug, parent_id: parent },
                        label: hint,
                        buf: String::new(),
                    });
                } else {
                    m.prompt = Some(MissionPrompt {
                        mode: PromptMode::NewProject,
                        label: "New project (<slug> [title] [:: goal]): ".into(),
                        buf: String::new(),
                    });
                }
            }
            KeyCode::Char('N') => {
                if let Some(slug) = m.active_slug.clone() {
                    m.prompt = Some(MissionPrompt {
                        mode: PromptMode::NewNode { project: slug, parent_id: None },
                        label: "New root node title: ".into(),
                        buf: String::new(),
                    });
                }
            }
            KeyCode::Char('a') => {
                if let (Some(slug), Some(node)) = (m.active_slug.clone(), m.selected_node().cloned()) {
                    if node.status.needs_attention() {
                        match m.store.approve_node(&slug, &node.id, None, false) {
                            Ok(n) => {
                                m.reload(false);
                                m.flash = Some(format!("approved [{}] -> {}", n.id, n.status.as_str()));
                            }
                            Err(e) => m.flash = Some(e),
                        }
                    }
                }
            }
            KeyCode::Char('r') => {
                if let (Some(slug), Some(node)) = (m.active_slug.clone(), m.selected_node().cloned()) {
                    m.prompt = Some(MissionPrompt {
                        mode: PromptMode::RejectNode { project: slug, node_id: node.id.clone() },
                        label: format!("Reject [{}] reason: ", node.id),
                        buf: String::new(),
                    });
                }
            }
            KeyCode::Char('d') => {
                if let (Some(slug), Some(node)) = (m.active_slug.clone(), m.selected_node().cloned()) {
                    let next = if node.status == NodeStatus::Done { NodeStatus::Todo } else { NodeStatus::Done };
                    match m.store.upsert_node(
                        &slug,
                        NodeUpsert { id: Some(node.id.clone()), status: Some(next), ..Default::default() },
                    ) {
                        Ok(n) => {
                            m.reload(false);
                            m.flash = Some(format!("[{}] -> {}", n.id, n.status.as_str()));
                        }
                        Err(e) => m.flash = Some(e),
                    }
                }
            }
            KeyCode::Enter => {
                // Open the worker in the team view.
                let owner = m.selected_node().and_then(|n| n.owner_session.clone());
                if let Some(owner_id) = owner {
                    self.mission = None;
                    let target_pos = self.items().iter().position(|it| {
                        it.row().is_some_and(|r| r.key.contains(&owner_id) || r.name.contains(&owner_id))
                    });
                    if let Some(pos) = target_pos {
                        self.selected = pos;
                        self.follow = true;
                    }
                }
            }
            _ => {}
        }
        ModalOut::Nothing
    }

    fn inbox_key(&mut self, key: KeyEvent) -> ModalOut {
        let Some(m) = self.mission.as_mut() else {
            return ModalOut::Nothing;
        };
        let len = m.inbox.len();
        match key.code {
            KeyCode::Up | KeyCode::Char('k') => {
                m.inbox_sel = m.inbox_sel.saturating_sub(1);
            }
            KeyCode::Down | KeyCode::Char('j') => {
                if len > 0 {
                    m.inbox_sel = (m.inbox_sel + 1).min(len - 1);
                }
            }
            KeyCode::Char('a') => {
                if let Some(item) = m.inbox.get(m.inbox_sel).cloned() {
                    match item {
                        InboxEntry::Node { project_slug, node, .. } => {
                            match m.store.approve_node(&project_slug, &node.id, None, false) {
                                Ok(n) => {
                                    m.inbox.remove(m.inbox_sel);
                                    m.clamp_selections();
                                    m.reload(false);
                                    m.flash = Some(format!("approved {project_slug}/[{}]", n.id));
                                }
                                Err(e) => m.flash = Some(e),
                            }
                        }
                        InboxEntry::Knowledge { project_slug, entry, .. } => {
                            match m.store.approve_knowledge(&project_slug, &entry.id) {
                                Ok(k) => {
                                    m.inbox.remove(m.inbox_sel);
                                    m.clamp_selections();
                                    m.reload(false);
                                    m.flash = Some(format!("activated {project_slug}/[{} {}]", k.kind.as_str(), k.id));
                                }
                                Err(e) => m.flash = Some(e),
                            }
                        }
                    }
                }
            }
            KeyCode::Char('r') => {
                if let Some(item) = m.inbox.get(m.inbox_sel).cloned() {
                    match item {
                        InboxEntry::Node { project_slug, node, .. } => {
                            m.prompt = Some(MissionPrompt {
                                mode: PromptMode::RejectNode { project: project_slug, node_id: node.id.clone() },
                                label: format!("Reject [{}] reason: ", node.id),
                                buf: String::new(),
                            });
                        }
                        InboxEntry::Knowledge { project_slug, entry, .. } => {
                            match m.store.deprecate_knowledge(&project_slug, &entry.id) {
                                Ok(k) => {
                                    m.reload(false);
                                    m.flash = Some(format!("dismissed proposal [{}]", k.id));
                                }
                                Err(e) => m.flash = Some(e),
                            }
                        }
                    }
                }
            }
            KeyCode::Enter => {
                if let Some(item) = m.inbox.get(m.inbox_sel).cloned() {
                    match item {
                        InboxEntry::Node { project_slug, node, .. } => {
                            m.active_slug = Some(project_slug);
                            m.tab = MissionTab::Graph;
                            if let Some(p) = m.active_project() {
                                if let Some(pos) = p.tree_rows().iter().position(|r| p.nodes[r.index].id == node.id) {
                                    m.graph_sel = pos;
                                }
                            }
                        }
                        InboxEntry::Knowledge { project_slug, entry, .. } => {
                            m.active_slug = Some(project_slug);
                            m.tab = MissionTab::Knowledge;
                            m.kind_filter = None;
                            let list = m.filtered_knowledge();
                            if let Some(pos) = list.iter().position(|k| k.id == entry.id) {
                                m.knowledge_sel = pos;
                            }
                        }
                    }
                }
            }
            _ => {}
        }
        ModalOut::Nothing
    }

    fn knowledge_key(&mut self, key: KeyEvent) -> ModalOut {
        let Some(m) = self.mission.as_mut() else {
            return ModalOut::Nothing;
        };
        let len = m.filtered_knowledge().len();
        match key.code {
            KeyCode::Up | KeyCode::Char('k') => {
                m.knowledge_sel = m.knowledge_sel.saturating_sub(1);
            }
            KeyCode::Down | KeyCode::Char('j') => {
                if len > 0 {
                    m.knowledge_sel = (m.knowledge_sel + 1).min(len - 1);
                }
            }
            KeyCode::Char('p') => m.cycle_project(),
            KeyCode::Char('f') => {
                m.kind_filter = match m.kind_filter {
                    None => Some(KnowledgeKind::Rule),
                    Some(KnowledgeKind::Rule) => Some(KnowledgeKind::Decision),
                    Some(KnowledgeKind::Decision) => Some(KnowledgeKind::Ref),
                    Some(KnowledgeKind::Ref) => None,
                };
                m.knowledge_sel = 0;
            }
            KeyCode::Char('s') => {
                m.show_superseded = !m.show_superseded;
                m.clamp_selections();
            }
            KeyCode::Char('a') => {
                if let (Some(slug), Some(entry)) = (m.active_slug.clone(), m.selected_knowledge().cloned()) {
                    if entry.status == KnowledgeStatus::Proposed {
                        match m.store.approve_knowledge(&slug, &entry.id) {
                            Ok(k) => {
                                m.reload(false);
                                m.flash = Some(format!("approved [{} {}]", k.kind.as_str(), k.id));
                            }
                            Err(e) => m.flash = Some(e),
                        }
                    }
                }
            }
            KeyCode::Char('x') => {
                if let (Some(slug), Some(entry)) = (m.active_slug.clone(), m.selected_knowledge().cloned()) {
                    if entry.status != KnowledgeStatus::Superseded {
                        match m.store.deprecate_knowledge(&slug, &entry.id) {
                            Ok(k) => {
                                m.reload(false);
                                m.flash = Some(format!("superseded [{}]", k.id));
                            }
                            Err(e) => m.flash = Some(e),
                        }
                    }
                }
            }
            KeyCode::Char('n') => {
                if let Some(slug) = m.active_slug.clone() {
                    m.prompt = Some(MissionPrompt {
                        mode: PromptMode::NewKnowledge { project: slug },
                        label: "Add card (`rule:|decision:|ref:` title | body): ".into(),
                        buf: String::new(),
                    });
                } else {
                    m.prompt = Some(MissionPrompt {
                        mode: PromptMode::NewProject,
                        label: "New project (<slug> [title]): ".into(),
                        buf: String::new(),
                    });
                }
            }
            _ => {}
        }
        ModalOut::Nothing
    }

    /// Render the Mission Control tab bar on row 1 (shared by `Graph`, `Inbox`, `Knowledge`, and
    /// the team view when Mission Control is disabled).
    /// Records where each tab of the bar sits, for the pointer; `pad` is the line the bar was drawn on.
    pub(in crate::agents_view) fn set_tab_hits(&mut self, pad: Rect) {
        let Some(m) = self.mission.as_mut() else {
            return;
        };
        let mut x = pad.x;
        let mut hits = Vec::new();
        for (tab, label) in tab_labels(m, pad.width as usize) {
            let w = width(&label) as u16;
            hits.push((Rect::new(x, pad.y, w, 1), tab));
            x = x.saturating_add(w + 1);
        }
        m.tab_hits = hits;
    }

    /// What the pointer is over in the mission control, if anything.
    pub(in crate::agents_view) fn mission_hot(&self, x: u16, y: u16) -> Option<Hot> {
        let m = self.mission.as_ref()?;
        let at = |r: &Rect| x >= r.x && x < r.x + r.width && y >= r.y && y < r.y + r.height;
        if let Some(i) = m.tab_hits.iter().position(|(r, _)| at(r)) {
            return Some(Hot::Tab(i));
        }
        if self.showing_mission_tab() {
            return m.row_hits.iter().find(|(r, _)| at(r)).map(|(_, i)| Hot::Row(*i));
        }
        None
    }

    /// A click on a tab switches to it; on a list row selects it and a second one soon after is Enter. `None`
    /// when the click is not for Mission Control.
    pub(in crate::agents_view) fn mission_click(
        &mut self,
        x: u16,
        y: u16,
        now: std::time::Instant,
    ) -> Option<ModalOut> {
        let showing = self.showing_mission_tab();
        let typing = self.mission.as_ref()?.prompt.is_some();
        if typing {
            return showing.then_some(ModalOut::Nothing);
        }
        let hot = self.mission_hot(x, y);
        let m = self.mission.as_mut()?;
        match hot {
            Some(Hot::Tab(i)) => {
                if let Some((_, tab)) = m.tab_hits.get(i) {
                    m.tab = *tab;
                }
                m.flash = None;
                Some(ModalOut::Nothing)
            }
            Some(Hot::Row(i)) => {
                match m.tab {
                    MissionTab::Graph => m.graph_sel = i,
                    MissionTab::Inbox => m.inbox_sel = i,
                    MissionTab::Knowledge => m.knowledge_sel = i,
                }
                let double = self
                    .last_click
                    .is_some_and(|(j, t)| j == i && now.duration_since(t).as_millis() < super::super::DOUBLE_MS);
                if double {
                    self.last_click = None;
                    return Some(self.key(KeyEvent::from(KeyCode::Enter)));
                }
                self.last_click = Some((i, now));
                Some(ModalOut::Nothing)
            }
            None => showing.then_some(ModalOut::Nothing),
        }
    }

    /// The wheel over a mission list moves the selection (the list follows it).
    pub(in crate::agents_view) fn mission_wheel(&mut self, delta: i32) {
        let Some(m) = self.mission.as_mut() else {
            return;
        };
        let step = |sel: usize, len: usize| {
            if len == 0 {
                0
            } else {
                (sel as i64 + delta as i64).clamp(0, len as i64 - 1) as usize
            }
        };
        match m.tab {
            MissionTab::Graph => {
                let len = m.active_project().map_or(0, |p| p.tree_rows().len());
                m.graph_sel = step(m.graph_sel, len);
            }
            MissionTab::Inbox => m.inbox_sel = step(m.inbox_sel, m.inbox.len()),
            MissionTab::Knowledge => {
                let len = m.filtered_knowledge().len();
                m.knowledge_sel = step(m.knowledge_sel, len);
            }
        }
    }
}
