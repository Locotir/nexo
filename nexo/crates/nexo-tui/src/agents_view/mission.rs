//! `/panel` Mission Control: project-centric tabs (`Graph`, `Inbox`, `Knowledge`),
//! with a strict 4-color semantic palette
//! (`ok`=done, `accent`=working, `warn`=waiting, `error`=blocked, `dim`=todo/borders/metadata),
//! a single vertical divider (no nested boxes), <50ms incremental refresh via `ProjectStore::latest_seq()`,
//! and a fixed 1-line contextual footer.

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use nexo_core::agent::AgentCommand;
use nexo_core::projects::store::NodeUpsert;
use nexo_core::projects::{
    BoardNode, InboxEntry, KnowledgeEntry, KnowledgeKind, KnowledgeStatus, NodeStatus, Project, ProjectStore,
};
use ratatui::layout::Rect;
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block as Box_, BorderType, Borders, Clear, Paragraph, Wrap};
use ratatui::Frame;

use crate::modal::ModalOut;
use crate::render::wrap::{truncate, width};
use crate::theme::Theme;

use super::AgentsView;

const SPINNER: [&str; 4] = ["◐", "◓", "◑", "◒"];

/// Active Mission Control tab in `/panel`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MissionTab {
    Graph,
    Inbox,
    Knowledge,
}

impl MissionTab {
    pub fn next(self) -> Self {
        match self {
            MissionTab::Graph => MissionTab::Inbox,
            MissionTab::Inbox => MissionTab::Knowledge,
            MissionTab::Knowledge => MissionTab::Graph,
        }
    }

    pub fn prev(self) -> Self {
        match self {
            MissionTab::Graph => MissionTab::Knowledge,
            MissionTab::Inbox => MissionTab::Graph,
            MissionTab::Knowledge => MissionTab::Inbox,
        }
    }
}

/// Inline 1-line prompt inside Mission Control (zero nested modal dialogs).
#[derive(Debug, Clone)]
pub(super) enum PromptMode {
    NewProject,
    NewNode { project: String, parent_id: Option<String> },
    RejectNode { project: String, node_id: String },
    NewKnowledge { project: String },
}

#[derive(Debug, Clone)]
pub(super) struct MissionPrompt {
    pub mode: PromptMode,
    pub label: String,
    pub buf: String,
}

#[derive(Debug, Clone)]
pub(super) struct MissionState {
    pub tab: MissionTab,
    pub store: ProjectStore,
    pub mounted: Vec<String>,
    pub projects: Vec<Project>,
    pub active_slug: Option<String>,
    pub inbox: Vec<InboxEntry>,
    pub goal: Option<String>,
    pub todo: Vec<nexo_core::tool::TodoItem>,
    pub last_seq: u64,
    read: crate::project_read::ProjectRead<MissionData>,
    session: Option<String>,
    last_seq_check: Option<std::time::Instant>,
    pub graph_sel: usize,
    pub graph_scroll: usize,
    pub inbox_sel: usize,
    pub inbox_scroll: usize,
    pub knowledge_sel: usize,
    pub knowledge_scroll: usize,
    pub kind_filter: Option<KnowledgeKind>,
    pub show_superseded: bool,
    pub prompt: Option<MissionPrompt>,
    pub flash: Option<String>,
    /// Where each tab of the bar was drawn last, and the row lines of the list in sight (the pointer).
    pub tab_hits: Vec<(Rect, MissionTab)>,
    pub row_hits: Vec<(Rect, usize)>,
    /// What the pointer is over: it lights.
    pub hover: Option<Hot>,
}

/// A thing of the mission control that answers the pointer: a tab (by place in the bar) or a list row.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Hot {
    Tab(usize),
    Row(usize),
}

#[derive(Debug, Clone)]
struct MissionData {
    seq: u64,
    projects: Vec<Project>,
    inbox: Vec<InboxEntry>,
}

impl MissionState {
    pub fn new(store: ProjectStore, mounted: Vec<String>) -> Self {
        let mut st = Self {
            tab: MissionTab::Graph,
            store,
            mounted,
            projects: Vec::new(),
            active_slug: None,
            inbox: Vec::new(),
            goal: None,
            todo: Vec::new(),
            last_seq: u64::MAX,
            read: Default::default(),
            session: None,
            last_seq_check: None,
            graph_sel: 0,
            graph_scroll: 0,
            inbox_sel: 0,
            inbox_scroll: 0,
            knowledge_sel: 0,
            knowledge_scroll: 0,
            kind_filter: None,
            show_superseded: false,
            prompt: None,
            flash: None,
            tab_hits: Vec::new(),
            row_hits: Vec::new(),
            hover: None,
        };
        st.reload(true);
        st
    }

    /// Poll every frame; schedule disk work at most four times a second.
    pub fn sync_if_changed(&mut self) {
        self.poll_read();
        let now = std::time::Instant::now();
        if self.read.pending
            || self
                .last_seq_check
                .is_some_and(|t| now.saturating_duration_since(t) < std::time::Duration::from_millis(250))
        {
            return;
        }
        self.reload(false);
    }

    pub fn reload(&mut self, initial: bool) {
        self.last_seq_check = Some(std::time::Instant::now());
        let store = self.store.clone();
        let previous = if initial { u64::MAX } else { self.last_seq };
        self.read.request(move || {
            let seq = store.latest_seq();
            (seq != previous).then(|| MissionData {
                seq,
                projects: store.list_projects(false),
                inbox: store.inbox_items(),
            })
        });
    }

    fn poll_read(&mut self) {
        let initial = !self.read.loaded;
        let Some(data) = self.read.poll() else { return };
        let prev_node = self.selected_node().map(|n| n.id.clone());
        let prev_entry = self.selected_knowledge().map(|k| k.id.clone());
        self.last_seq = data.seq;
        self.projects = data.projects;
        self.inbox = data.inbox;
        let valid_active = self.active_slug.as_deref().is_some_and(|s| self.projects.iter().any(|p| p.slug == s));
        if !valid_active || initial {
            self.active_slug = self
                .mounted
                .iter()
                .find(|s| self.projects.iter().any(|p| &p.slug == *s))
                .cloned()
                .or_else(|| self.projects.first().map(|p| p.slug.clone()));
        }

        if initial {
            if !self.inbox.is_empty() {
                self.tab = MissionTab::Inbox;
            }
            self.select_session_project();
        }

        // Preserve cursor by ID across live background refreshes.
        if let Some(nid) = prev_node {
            if let Some(p) = self.active_project() {
                if let Some(pos) = p.tree_rows().iter().position(|r| p.nodes[r.index].id == nid) {
                    self.graph_sel = pos;
                }
            }
        }
        if let Some(kid) = prev_entry {
            let list = self.filtered_knowledge();
            if let Some(pos) = list.iter().position(|k| k.id == kid) {
                self.knowledge_sel = pos;
            }
        }
        self.clamp_selections();
    }

    fn select_session_project(&mut self) {
        let Some(session) = self.session.as_deref() else { return };
        if let Some(p) = self.projects.iter().find(|p| {
            p.work.as_ref().is_some_and(|w| {
                w.state.is_live() && ((!session.is_empty() && w.session == session) || self.mounted.contains(&p.slug))
            })
        }) {
            self.active_slug = Some(p.slug.clone());
        } else if self.mounted.is_empty() && (self.goal.is_some() || !self.todo.is_empty()) {
            self.active_slug = None;
        }
    }

    pub fn clamp_selections(&mut self) {
        let g_len = self.active_project().map_or(0, |p| p.tree_rows().len());
        self.graph_sel = if g_len == 0 { 0 } else { self.graph_sel.min(g_len - 1) };
        let i_len = self.inbox.len();
        self.inbox_sel = if i_len == 0 { 0 } else { self.inbox_sel.min(i_len - 1) };
        let k_len = self.filtered_knowledge().len();
        self.knowledge_sel = if k_len == 0 { 0 } else { self.knowledge_sel.min(k_len - 1) };
    }

    pub fn active_project(&self) -> Option<&Project> {
        let slug = self.active_slug.as_deref()?;
        self.projects.iter().find(|p| p.slug == slug)
    }

    pub fn selected_node(&self) -> Option<&BoardNode> {
        let p = self.active_project()?;
        let rows = p.tree_rows();
        let row = rows.get(self.graph_sel)?;
        p.nodes.get(row.index)
    }

    pub fn filtered_knowledge(&self) -> Vec<&KnowledgeEntry> {
        let Some(p) = self.active_project() else {
            return Vec::new();
        };
        p.knowledge
            .iter()
            .filter(|k| self.show_superseded || k.status != KnowledgeStatus::Superseded)
            .filter(|k| self.kind_filter.is_none_or(|kf| k.kind == kf))
            .collect()
    }

    pub fn selected_knowledge(&self) -> Option<&KnowledgeEntry> {
        self.filtered_knowledge().get(self.knowledge_sel).copied()
    }

    pub fn waiting_count(&self) -> usize {
        self.inbox.len()
    }

    pub fn cycle_project(&mut self) {
        if self.projects.is_empty() {
            return;
        }
        let idx = self
            .active_slug
            .as_deref()
            .and_then(|s| self.projects.iter().position(|p| p.slug == s))
            .map_or(0, |i| (i + 1) % self.projects.len());
        self.active_slug = Some(self.projects[idx].slug.clone());
        self.graph_sel = 0;
        self.graph_scroll = 0;
        self.knowledge_sel = 0;
        self.knowledge_scroll = 0;
    }
}

/// The labels of the tab bar: padded with the number of the key in front, or short ones when the room is narrow.
fn tab_labels(m: &MissionState, room: usize) -> Vec<(MissionTab, String)> {
    let wait = m.waiting_count();
    let inbox = if wait > 0 { format!("2 Inbox [{wait} WAITING]") } else { "2 Inbox".to_string() };
    let full = [
        (MissionTab::Graph, "1 Graph".to_string()),
        (MissionTab::Inbox, inbox),
        (MissionTab::Knowledge, "3 Knowledge".to_string()),
    ];
    let padded: Vec<(MissionTab, String)> = full.into_iter().map(|(t, l)| (t, format!(" {l} "))).collect();
    let total: usize = padded.iter().map(|(_, l)| width(l)).sum::<usize>() + 2;
    if total <= room {
        return padded;
    }
    let inbox = if wait > 0 { format!("2 Inbox ({wait})") } else { "2 Inbox".to_string() };
    vec![(MissionTab::Graph, "1 Graph".into()), (MissionTab::Inbox, inbox), (MissionTab::Knowledge, "3 Know".into())]
}

/// Strict 4-color semantic palette for node statuses.
fn status_color(theme: &Theme, status: NodeStatus) -> Color {
    match status {
        NodeStatus::Done => theme.success,
        NodeStatus::Working | NodeStatus::Review => theme.accent,
        NodeStatus::Waiting => theme.warn,
        NodeStatus::Blocked | NodeStatus::Failed => theme.error,
        NodeStatus::Todo | NodeStatus::Skipped => theme.dim,
    }
}

fn knowledge_status_color(theme: &Theme, status: KnowledgeStatus) -> Color {
    match status {
        KnowledgeStatus::Active => theme.success,
        KnowledgeStatus::Proposed => theme.warn,
        KnowledgeStatus::Superseded => theme.dim,
    }
}

fn age_short(now_secs: u64, then_secs: u64) -> String {
    let diff = now_secs.saturating_sub(then_secs);
    if diff < 60 {
        format!("{diff}s")
    } else if diff < 3600 {
        format!("{}m", diff / 60)
    } else if diff < 86_400 {
        format!("{}h", diff / 3600)
    } else {
        format!("{}d", diff / 86_400)
    }
}

impl AgentsView {
    /// Enable the redesigned Mission Control tabs (`Graph` · `Inbox` · `Knowledge`).
    pub fn with_mission_control(mut self, mounted_projects: Vec<String>) -> AgentsView {
        self.mission = Some(MissionState::new(ProjectStore::open_default(), mounted_projects));
        self
    }

    /// Snapshot of the session goal and to-dos, and the session's live work run.
    pub fn with_session_graph(
        mut self,
        goal: Option<String>,
        todo: Vec<nexo_core::tool::TodoItem>,
        session: &str,
    ) -> AgentsView {
        if let Some(m) = self.mission.as_mut() {
            m.goal = goal;
            m.todo = todo;
            m.session = Some(session.to_string());
            m.select_session_project();
        }
        self
    }

    /// Test helper: enable Mission Control backed by an isolated `ProjectStore` root.
    pub fn with_mission_store(mut self, store: ProjectStore, mounted_projects: Vec<String>) -> AgentsView {
        self.mission = Some(MissionState::new(store, mounted_projects));
        self
    }

    pub(crate) fn project_read_pending(&self) -> Option<bool> {
        self.mission.as_ref().map(|m| m.read.pending)
    }

    pub(crate) fn poll_project_read(&mut self) -> bool {
        let Some(m) = self.mission.as_mut() else { return false };
        let before = (m.last_seq, m.read.loaded);
        m.sync_if_changed();
        before != (m.last_seq, m.read.loaded)
    }

    /// Current Mission Control tab (`None` when Mission Control is disabled).
    pub fn mission_tab(&self) -> Option<MissionTab> {
        self.mission.as_ref().map(|m| m.tab)
    }

    /// True when Mission Control is active.
    pub(super) fn showing_mission_tab(&self) -> bool {
        self.mission.is_some()
    }

    pub(super) fn mission_typing(&self) -> bool {
        self.mission.as_ref().is_some_and(|m| m.prompt.is_some())
    }

    /// Handle keys when Mission Control is active on `Graph`, `Inbox`, or `Knowledge`.
    pub(super) fn mission_key(&mut self, key: KeyEvent) -> ModalOut {
        let Some(m) = self.mission.as_mut() else {
            return ModalOut::Nothing;
        };
        m.sync_if_changed();
        m.flash = None;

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
    pub(super) fn set_tab_hits(&mut self, pad: Rect) {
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
    pub(super) fn mission_hot(&self, x: u16, y: u16) -> Option<Hot> {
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
    pub(super) fn mission_click(&mut self, x: u16, y: u16, now: std::time::Instant) -> Option<ModalOut> {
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
                    .is_some_and(|(j, t)| j == i && now.duration_since(t).as_millis() < super::DOUBLE_MS);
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
    pub(super) fn mission_wheel(&mut self, delta: i32) {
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

    pub(super) fn mission_tab_line<'a>(&self, theme: &Theme, width_cols: usize) -> Line<'a> {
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
    pub(super) fn draw_mission(&mut self, f: &mut Frame, area: Rect, theme: &Theme, now: std::time::Instant) {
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
fn fit_hints(base: &[(&str, u8)], ctx: &[(&str, u8)], room: usize) -> String {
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

#[cfg(test)]
mod tests {
    #[test]
    #[ignore = "manual project store latency measurement"]
    fn mission_io_latency() {
        let dir = tempfile::tempdir().unwrap();
        let store = super::ProjectStore::open(dir.path());
        let template = store.create_project("template", "Project", "Goal").unwrap();
        for i in 0..60 {
            let mut project = template.clone();
            project.slug = format!("project-{i}");
            project.nodes = (0..200)
                .map(|n| nexo_core::projects::BoardNode {
                    id: format!("node-{n}"),
                    title: format!("Node {n}"),
                    ..Default::default()
                })
                .collect();
            std::fs::write(dir.path().join(format!("{}.json", project.slug)), serde_json::to_vec(&project).unwrap())
                .unwrap();
        }
        let mut samples = Vec::new();
        for _ in 0..11 {
            let start = std::time::Instant::now();
            let mut state = super::MissionState::new(store.clone(), vec![]);
            samples.push(start.elapsed().as_secs_f64() * 1000.0);
            while state.read.pending {
                state.poll_read();
                std::thread::sleep(std::time::Duration::from_millis(1));
            }
            assert_eq!(state.projects.len(), 61);
        }
        samples.sort_by(f64::total_cmp);
        eprintln!("BENCH mission open: median={:.3}ms max={:.3}ms", samples[5], samples[10]);
    }

    use super::*;
    use ratatui::backend::TestBackend;
    use ratatui::Terminal;

    fn key(code: KeyCode) -> KeyEvent {
        KeyEvent::new(code, KeyModifiers::NONE)
    }

    fn wait_for_read(view: &mut AgentsView) {
        let m = view.mission.as_mut().unwrap();
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        while m.read.pending {
            m.poll_read();
            assert!(std::time::Instant::now() < deadline, "mission read timed out");
            std::thread::sleep(std::time::Duration::from_millis(1));
        }
    }

    fn render_text(view: &mut AgentsView, w: u16, h: u16) -> String {
        let mut term = Terminal::new(TestBackend::new(w, h)).unwrap();
        let theme = Theme::by_name("dark").unwrap();
        let now = std::time::Instant::now();
        term.draw(|f| view.draw(f, Rect::new(0, 0, w, h), &theme, now, false)).unwrap();
        let buf = term.backend().buffer();
        (0..h).map(|y| (0..w).map(|x| buf[(x, y)].symbol()).collect::<String>()).collect::<Vec<_>>().join("\n")
    }

    #[test]
    fn mission_first_open_loads_and_refresh_keeps_the_last_board() {
        let dir = tempfile::tempdir().unwrap();
        let store = ProjectStore::open(dir.path());
        store.create_project("board", "First title", "Goal").unwrap();
        let mut view = AgentsView::new(None, true).with_mission_store(store.clone(), vec![]);
        let (tx, rx) = std::sync::mpsc::channel();
        let source = store.clone();
        let m = view.mission.as_mut().unwrap();
        m.read.request(move || {
            rx.recv().unwrap();
            Some(MissionData {
                seq: source.latest_seq(),
                projects: source.list_projects(false),
                inbox: source.inbox_items(),
            })
        });
        assert!(render_text(&mut view, 100, 24).contains("loading projects…"));
        tx.send(()).unwrap();
        wait_for_read(&mut view);
        assert_eq!(view.mission.as_ref().unwrap().projects[0].title, "First title");
        let m = view.mission.as_mut().unwrap();
        m.read.request(|| Some(MissionData { seq: 0, projects: vec![], inbox: vec![] }));
        m.reload(true);
        assert_eq!(m.projects[0].title, "First title", "refresh retains the last board");
        wait_for_read(&mut view);
        assert_eq!(view.mission.as_ref().unwrap().projects[0].title, "First title");
    }

    #[test]
    fn background_open_selects_the_session_run_and_refresh_preserves_the_cursor() {
        let dir = tempfile::tempdir().unwrap();
        let store = ProjectStore::open(dir.path());
        store.create_project("other", "Other", "Goal").unwrap();
        let mut project = store.create_project("run", "Session run", "Goal").unwrap();
        project.work = Some(nexo_core::projects::WorkMeta {
            state: nexo_core::projects::WorkState::Running,
            session: "session".into(),
            ..Default::default()
        });
        std::fs::write(dir.path().join("run.json"), serde_json::to_vec(&project).unwrap()).unwrap();
        let first = store.upsert_node("run", NodeUpsert { title: Some("First".into()), ..Default::default() }).unwrap();
        let second =
            store.upsert_node("run", NodeUpsert { title: Some("Second".into()), ..Default::default() }).unwrap();
        let mut view = AgentsView::new(None, true).with_mission_store(store.clone(), vec![]).with_session_graph(
            Some("Session goal".into()),
            vec![],
            "session",
        );
        wait_for_read(&mut view);
        let m = view.mission.as_mut().unwrap();
        assert_eq!(m.active_slug.as_deref(), Some("run"));
        m.graph_sel = m
            .active_project()
            .unwrap()
            .tree_rows()
            .iter()
            .position(|row| m.active_project().unwrap().nodes[row.index].id == second.id)
            .unwrap();
        store
            .upsert_node("run", NodeUpsert { id: Some(first.id), status: Some(NodeStatus::Done), ..Default::default() })
            .unwrap();
        m.reload(false);
        wait_for_read(&mut view);
        assert_eq!(view.mission.as_ref().unwrap().selected_node().unwrap().id, second.id);
    }

    #[test]
    fn three_tab_cycle_and_empty_inbox_start() {
        let dir = tempfile::tempdir().unwrap();
        let store = ProjectStore::open(dir.path());
        let mut view = AgentsView::new(None, true).with_mission_store(store, vec![]);
        wait_for_read(&mut view);
        assert_eq!(view.mission_tab(), Some(MissionTab::Graph));
        for tab in [MissionTab::Inbox, MissionTab::Knowledge, MissionTab::Graph] {
            view.key(key(KeyCode::Tab));
            assert_eq!(view.mission_tab(), Some(tab));
        }
        view.key(key(KeyCode::BackTab));
        assert_eq!(view.mission_tab(), Some(MissionTab::Knowledge));
    }

    #[test]
    fn session_goal_and_todos_render_without_project() {
        use nexo_core::tool::{TodoItem, TodoStatus};
        let dir = tempfile::tempdir().unwrap();
        let store = ProjectStore::open(dir.path());
        let todo = vec![
            TodoItem { text: "First".into(), status: TodoStatus::Done },
            TodoItem { text: "Second".into(), status: TodoStatus::InProgress },
            TodoItem { text: "Third".into(), status: TodoStatus::Pending },
        ];
        let mut view = AgentsView::new(None, true).with_mission_store(store, vec![]).with_session_graph(
            Some("Ship it".into()),
            todo,
            "",
        );
        wait_for_read(&mut view);
        let screen = render_text(&mut view, 100, 24);
        for text in ["Ship it", "First", "done", "Second", "in progress", "Third", "pending"] {
            assert!(screen.contains(text), "missing {text}:\n{screen}");
        }
    }

    #[test]
    fn mission_control_renders_graph_inbox_and_knowledge_and_triages_in_place() {
        let dir = tempfile::tempdir().unwrap();
        let store = ProjectStore::open(dir.path());
        store.create_project("stores", "App & MS Store", "Ship store updates").unwrap();
        let n1 = store
            .upsert_node(
                "stores",
                NodeUpsert {
                    title: Some("Submit PDF Pro 1.0.4".into()),
                    status: Some(NodeStatus::Waiting),
                    waiting_ask: Some("Approve Microsoft Partner Center submission?".into()),
                    ..Default::default()
                },
            )
            .unwrap();
        store
            .consolidate_proposals(
                "stores",
                Some(&n1.id),
                "agent:sub-1",
                &[nexo_core::projects::KnowledgeProposal {
                    kind: KnowledgeKind::Rule,
                    title: "Owner approval required".into(),
                    body: "Always ask before sending any package to review.".into(),
                    tags: vec!["store".into()],
                    supersedes: None,
                }],
            )
            .unwrap();

        let mut view = AgentsView::new(None, true).with_mission_store(store.clone(), vec!["stores".into()]);
        wait_for_read(&mut view);
        assert_eq!(view.mission_tab(), Some(MissionTab::Inbox));
        view.key(key(KeyCode::Char('1')));

        // 1. Graph tab shows DAG tree, WAITING badge in header, and Action Required inspector.
        let screen = render_text(&mut view, 120, 28);
        assert!(screen.contains("2 Inbox [2 WAITING]"), "header must highlight waiting count:\n{screen}");
        assert!(screen.contains("Submit PDF Pro 1.0.4"), "DAG node missing:\n{screen}");
        assert!(screen.contains("ACTION REQUIRED"), "inspector must show action required:\n{screen}");

        // 2. Tab -> Inbox shows both the waiting node and proposed rule; `a` approves both cleanly.
        view.key(key(KeyCode::Tab));
        assert_eq!(view.mission_tab(), Some(MissionTab::Inbox));
        let inbox_screen = render_text(&mut view, 120, 28);
        assert!(inbox_screen.contains("[stores]"), "inbox item must show project badge:\n{inbox_screen}");
        view.key(key(KeyCode::Char('a'))); // approves waiting node
        view.key(key(KeyCode::Char('a'))); // approves proposed rule
        assert!(store.inbox_items().is_empty(), "both inbox items must be cleared after two approvals");

        // 3. Tab -> Knowledge shows the newly activated rule; `x` deprecates it.
        view.key(key(KeyCode::Tab));
        assert_eq!(view.mission_tab(), Some(MissionTab::Knowledge));
        wait_for_read(&mut view);
        let kb_screen = render_text(&mut view, 120, 28);
        assert!(kb_screen.contains("Owner approval required"), "activated rule must appear:\n{kb_screen}");
        view.key(key(KeyCode::Char('x')));
        let p = store.load("stores").unwrap();
        assert_eq!(p.knowledge[0].status, KnowledgeStatus::Superseded);

        // 4. Tab returns to Graph.
        view.key(key(KeyCode::Tab));
        assert_eq!(view.mission_tab(), Some(MissionTab::Graph));
    }

    fn seeded(dir: &std::path::Path) -> AgentsView {
        let store = ProjectStore::open(dir);
        store.create_project("stores", "App & MS Store", "Ship store updates").unwrap();
        for (t, st) in [
            ("Write notes", NodeStatus::Todo),
            ("Submit build", NodeStatus::Waiting),
            ("Tag release", NodeStatus::Todo),
        ] {
            store
                .upsert_node(
                    "stores",
                    NodeUpsert {
                        title: Some(t.into()),
                        status: Some(st),
                        waiting_ask: (st == NodeStatus::Waiting).then(|| "Approve it?".to_string()),
                        ..Default::default()
                    },
                )
                .unwrap();
        }
        let mut view = AgentsView::new(None, true).with_mission_store(store, vec!["stores".into()]);
        wait_for_read(&mut view);
        view.key(key(KeyCode::Char('1')));
        view
    }

    fn at(view: &AgentsView, tab: MissionTab) -> (u16, u16) {
        let r = view.mission.as_ref().unwrap().tab_hits.iter().find(|(_, t)| *t == tab).unwrap().0;
        (r.x + 1, r.y)
    }

    #[test]
    fn the_tab_bar_answers_the_mouse_like_the_keys() {
        for w in [40u16, 80, 160] {
            let dir = tempfile::tempdir().unwrap();
            let mut v = seeded(dir.path());
            let screen = render_text(&mut v, w, 24);
            assert!(screen.contains("←→ tabs") || w < 60, "{w}: the hint row lists the keys\n{screen}");
            let now = std::time::Instant::now();
            for tab in [MissionTab::Inbox, MissionTab::Knowledge, MissionTab::Graph] {
                let (x, y) = at(&v, tab);
                assert_eq!(v.click_at(x, y, now), ModalOut::Nothing);
                assert_eq!(v.mission_tab(), Some(tab), "{w}: a click on the tab switches to it");
                render_text(&mut v, w, 24);
            }
            // the tab bar never leaves the window
            for (r, _) in &v.mission.as_ref().unwrap().tab_hits {
                assert!(r.x + r.width <= w, "{w}: {r:?}");
            }
            // ←/→ do the same as Tab
            v.key(key(KeyCode::Right));
            assert_eq!(v.mission_tab(), Some(MissionTab::Inbox));
            v.key(key(KeyCode::Left));
            assert_eq!(v.mission_tab(), Some(MissionTab::Graph));
        }
    }

    #[test]
    fn a_click_selects_a_row_the_second_opens_it_the_wheel_moves_and_outside_closes() {
        let dir = tempfile::tempdir().unwrap();
        let mut v = seeded(dir.path());
        render_text(&mut v, 100, 24);
        let rows = v.mission.as_ref().unwrap().row_hits.clone();
        assert!(rows.len() >= 3, "{rows:?}");
        let (r, i) = rows[1];
        let t0 = std::time::Instant::now();
        v.click_at(r.x + 2, r.y, t0);
        assert_eq!(v.mission.as_ref().unwrap().graph_sel, i, "one click selects");
        // the pointer over another row lights it
        assert!(v.on_hover(rows[2].0.x + 2, rows[2].0.y));
        assert_eq!(v.mission.as_ref().unwrap().hover, Some(Hot::Row(rows[2].1)));
        v.scroll_by(-1);
        assert_eq!(v.mission.as_ref().unwrap().graph_sel, i - 1, "the wheel moves the selection");
        // two clicks on a row with a worker would jump; here Enter does nothing, but it must not close
        v.click_at(r.x + 2, r.y, t0);
        let out = v.click_at(r.x + 2, r.y, t0 + std::time::Duration::from_millis(100));
        assert_eq!(out, ModalOut::Nothing);
        // outside the window is Esc
        render_text(&mut v, 100, 24);
        // a click outside the window closes the panel, exactly as Esc does (also the only way in with the mouse off)
        render_text(&mut v, 100, 24);
        v.window = ratatui::layout::Rect::new(10, 5, 20, 10);
        assert_eq!(v.click_at(0, 0, t0), ModalOut::Close, "outside closes");
        assert_eq!(
            v.key(crossterm::event::KeyEvent::from(crossterm::event::KeyCode::Esc)),
            ModalOut::Close,
            "Esc closes the same"
        );
    }

    #[test]
    fn the_footer_drops_whole_hints_by_priority_and_never_cuts_a_word() {
        let base: &[(&str, u8)] = &[("←→ tabs", 1), ("↑↓ move", 4), ("Enter open", 3), ("Esc close", 0)];
        let ctx: &[(&str, u8)] = &[("n new node", 2), ("d done", 5), ("P new project", 8)];
        let full = fit_hints(base, ctx, 200);
        assert_eq!(full, "←→ tabs · ↑↓ move · Enter open · Esc close  │  n new node · d done · P new project");
        // the new project hint goes first, then done, and so on; the order of the rest stays
        assert_eq!(
            fit_hints(base, ctx, width(&full) - 1),
            "←→ tabs · ↑↓ move · Enter open · Esc close  │  n new node · d done"
        );
        assert_eq!(fit_hints(base, ctx, 44), "←→ tabs · Esc close  │  n new node");
        let tight = fit_hints(base, ctx, 18);
        assert_eq!(tight, "Esc close", "the close key is the last to go");
        for room in 0..120 {
            let t = fit_hints(base, ctx, room);
            assert!(width(&t) <= room || t == "Esc close", "{room}: {t}");
            assert!(!t.contains('…'), "{room}: {t}");
        }
    }

    #[test]
    fn the_panel_footer_keeps_whole_hints_and_a_big_screen_gives_the_empty_pane_a_use() {
        for (w, h) in [(100u16, 30u16), (200, 50)] {
            let dir = tempfile::tempdir().unwrap();
            let mut v = seeded(dir.path());
            let screen = render_text(&mut v, w, h);
            let rows: Vec<&str> = screen.lines().collect();
            let foot = rows.iter().find(|r| r.contains("Esc close")).unwrap_or_else(|| panic!("{w}x{h}\n{screen}"));
            assert!(!foot.contains('…'), "{w}x{h}: no hint is cut: {foot}\n{screen}");
            // the tree has three nodes: the pane says what else it takes and the keys
            assert!(screen.contains("add a node") && screen.contains("start another project"), "{w}x{h}\n{screen}");
            let col = rows
                .iter()
                .find_map(|r| r.chars().position(|c| c == '┬').filter(|_| r.contains("├") || r.contains("┬")));
            let col = col.unwrap_or_else(|| panic!("{w}x{h}: divider\n{screen}"));
            if w >= 200 {
                assert!(
                    col <= usize::from(w) * 55 / 100,
                    "{w}x{h}: the detail pane gets half the width, divider at {col}"
                );
            } else {
                assert!(col > usize::from(w) * 60 / 100, "{w}x{h}: divider at {col}");
            }
        }
    }

    /// `NEXO_SHOW=1 cargo test show_the_panel -- --nocapture` prints the panel as text at 80 and 160 columns.
    #[test]
    fn show_the_panel() {
        if std::env::var_os("NEXO_SHOW").is_none() {
            return;
        }
        for w in [80u16, 160] {
            let dir = tempfile::tempdir().unwrap();
            let mut v = seeded(dir.path());
            println!("--- {w} cols, Graph tab ---\n{}", render_text(&mut v, w, 16));
        }
    }
}
