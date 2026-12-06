//! `/panel` Mission Control: project-centric tabs (`Graph`, `Inbox`, `Knowledge`),
//! with a strict 4-color semantic palette
//! (`ok`=done, `accent`=working, `warn`=waiting, `error`=blocked, `dim`=todo/borders/metadata),
//! a single vertical divider (no nested boxes), and a fixed 1-line contextual footer.
//! It follows the store by itself: a background check of the store's sequence and each project
//! file's size and change time (no file read) every 250 ms, every second once quiet; a change
//! reloads off the interface thread and keeps the cursor and scroll on the same item.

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
    /// Fingerprint of the store the shown data came from (see [`stamp`]).
    pub stamp: u64,
    read: crate::project_read::ProjectRead<MissionData>,
    session: Option<String>,
    last_seq_check: Option<std::time::Instant>,
    /// When the shown data last changed: checks slow down once it has been quiet a while.
    last_change: std::time::Instant,
    /// The read in flight was started by the background check, not by an action of the person.
    live_read: bool,
    /// Items that changed by themselves since the person last pressed a key (shown in the tab bar).
    pub fresh: usize,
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
    stamp: u64,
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
            stamp: 0,
            read: Default::default(),
            session: None,
            last_seq_check: None,
            last_change: std::time::Instant::now(),
            live_read: false,
            fresh: 0,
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

    /// Poll every frame; schedule a background check four times a second, once a second when quiet.
    pub fn sync_if_changed(&mut self) {
        self.poll_read();
        let now = std::time::Instant::now();
        let quiet = now.saturating_duration_since(self.last_change) > std::time::Duration::from_secs(10);
        let gap = std::time::Duration::from_millis(if quiet { 1000 } else { 250 });
        if self.read.pending || self.last_seq_check.is_some_and(|t| now.saturating_duration_since(t) < gap) {
            return;
        }
        self.reload(false);
        self.live_read = true;
    }

    pub fn reload(&mut self, initial: bool) {
        self.last_seq_check = Some(std::time::Instant::now());
        self.live_read = false;
        let store = self.store.clone();
        let previous = (!initial && self.read.loaded).then_some(self.stamp);
        self.read.request(move || {
            let stamp = stamp(&store);
            (Some(stamp) != previous).then(|| MissionData {
                stamp,
                projects: store.list_projects(false),
                inbox: store.inbox_items(),
            })
        });
    }

    fn poll_read(&mut self) {
        let initial = !self.read.loaded;
        let live = self.live_read;
        let Some(data) = self.read.poll() else { return };
        self.last_change = std::time::Instant::now();
        let prev_node = self.selected_node().map(|n| n.id.clone());
        let prev_entry = self.selected_knowledge().map(|k| k.id.clone());
        let prev_inbox = self.inbox.get(self.inbox_sel).map(inbox_key);
        let (graph_at, inbox_at, knowledge_at) = (self.graph_sel, self.inbox_sel, self.knowledge_sel);
        if live && !initial {
            self.fresh += changed_items(&self.projects, &data.projects);
        }
        self.stamp = data.stamp;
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

        // Preserve cursor by ID across live background refreshes, and move the scroll with it so
        // the selected row stays where it was on screen.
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
        if let Some(key) = prev_inbox {
            if let Some(pos) = self.inbox.iter().position(|e| inbox_key(e) == key) {
                self.inbox_sel = pos;
            }
        }
        self.clamp_selections();
        follow(&mut self.graph_scroll, graph_at, self.graph_sel);
        follow(&mut self.inbox_scroll, inbox_at, self.inbox_sel);
        follow(&mut self.knowledge_scroll, knowledge_at, self.knowledge_sel);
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

/// What the board looks like from outside: the store's sequence and each project file's name,
/// size and change time. One directory listing and no file read, so an idle check costs a few stats;
/// it also sees a project file written by hand or by another program, which leaves the sequence alone.
fn stamp(store: &ProjectStore) -> u64 {
    use std::hash::{Hash, Hasher};
    let mut h = std::collections::hash_map::DefaultHasher::new();
    store.latest_seq().hash(&mut h);
    if let Ok(entries) = std::fs::read_dir(store.root()) {
        let mut files: Vec<_> = entries
            .flatten()
            .filter(|e| e.path().extension().is_some_and(|x| x == "json"))
            .map(|e| {
                let meta = e.metadata().ok();
                (e.file_name(), meta.as_ref().map_or(0, |m| m.len()), meta.and_then(|m| m.modified().ok()))
            })
            .collect();
        files.sort();
        files.hash(&mut h);
    }
    h.finish()
}

/// Which inbox row this is, across refreshes.
fn inbox_key(e: &InboxEntry) -> (String, bool, String) {
    match e {
        InboxEntry::Node { project_slug, node, .. } => (project_slug.clone(), false, node.id.clone()),
        InboxEntry::Knowledge { project_slug, entry, .. } => (project_slug.clone(), true, entry.id.clone()),
    }
}

/// Keep the selected row at the same place on screen when it moved in the list.
fn follow(scroll: &mut usize, before: usize, after: usize) {
    *scroll = (*scroll + after).saturating_sub(before);
}

/// Projects, nodes and knowledge cards that were added, removed or changed between two reads.
/// Only projects whose content differs are walked item by item.
fn changed_items(old: &[Project], new: &[Project]) -> usize {
    fn by_id<'a, T: PartialEq>(old: &'a [T], new: &'a [T], id: impl Fn(&T) -> &str) -> usize {
        let gone = old.iter().filter(|o| !new.iter().any(|n| id(n) == id(o))).count();
        gone + new.iter().filter(|n| old.iter().find(|o| id(o) == id(n)) != Some(*n)).count()
    }
    let gone = old.iter().filter(|o| !new.iter().any(|n| n.slug == o.slug)).count();
    gone + new
        .iter()
        .map(|p| match old.iter().find(|o| o.slug == p.slug) {
            None => 1,
            Some(o) if o == p => 0,
            Some(o) => {
                let items = by_id(&o.nodes, &p.nodes, |n| &n.id) + by_id(&o.knowledge, &p.knowledge, |k| &k.id);
                items.max(1)
            }
        })
        .sum::<usize>()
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

mod input;
mod render;
#[cfg(test)]
mod tests;
#[cfg(test)]
use render::fit_hints;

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
        let before = (m.stamp, m.read.loaded);
        m.sync_if_changed();
        before != (m.stamp, m.read.loaded)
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
}
