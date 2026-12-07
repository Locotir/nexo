//! The work-run graph: nodes in dependency order, with status, attempts and cost.
//! Opened from the work chip and from `/work`. Keys stay in this view; the app only
//! sends `WorkControl` when the person resumes, pauses or confirms a stop.

use std::collections::HashMap;
use std::hash::{Hash, Hasher};
use std::time::{Duration, Instant};

use crossterm::event::{KeyCode, KeyEvent};
use nexo_core::agent::AgentCommand;
use nexo_core::projects::{BoardNode, NodeStatus, Project, ProjectStore, WorkState};
use ratatui::text::{Line, Span};

use crate::modal::ModalOut;
use crate::theme::Theme;

mod lines;
mod load;
#[cfg(test)]
mod tests;

use lines::*;
use load::load_runs;
#[cfg(test)]
use load::order_nodes;

const REFRESH: Duration = Duration::from_millis(250);
const EMPTY: &str = "no work run · /work <objective> starts one";

/// One node, already placed in dependency order.
#[derive(Debug, Clone)]
pub struct WorkNode {
    pub id: String,
    pub title: String,
    pub status: NodeStatus,
    pub attempt: u8,
    pub cost_micros: u64,
    pub spec: String,
    pub check: String,
    /// Last evidence text, or the error when there is none.
    pub proof: String,
    pub proof_is_error: bool,
    pub depth: usize,
}

/// One live run the view can show.
#[derive(Debug, Clone)]
pub struct WorkRun {
    pub slug: String,
    pub title: String,
    pub state: WorkState,
    pub nodes: Vec<WorkNode>,
}

/// The graph, or a short list when several runs are live.
#[derive(Debug, Clone)]
pub struct WorkView {
    store: Option<ProjectStore>,
    session: String,
    mounted: Vec<String>,
    runs: Vec<WorkRun>,
    /// Set once a run was picked from a list of several. One run skips the list.
    open: Option<usize>,
    selected: usize,
    pub(crate) detail: bool,
    confirm_stop: bool,
    pub scroll: usize,
    last_seq: u64,
    last_seq_check: Option<Instant>,
    /// False in tests: drawing must not replace the fake run from the real store.
    live: bool,
    read: crate::project_read::ProjectRead<(u64, Vec<WorkRun>)>,
}

impl WorkView {
    /// Load this session's run, else a mounted project's, active before paused.
    pub fn open(session: &str, mounted: &[String]) -> WorkView {
        Self::open_from(ProjectStore::open_default(), session, mounted)
    }

    pub(crate) fn open_from(store: ProjectStore, session: &str, mounted: &[String]) -> WorkView {
        let mut view = WorkView {
            store: Some(store.clone()),
            session: session.to_string(),
            mounted: mounted.to_vec(),
            runs: Vec::new(),
            open: None,
            selected: 0,
            detail: false,
            confirm_stop: false,
            scroll: 0,
            last_seq: 0,
            last_seq_check: Some(Instant::now()),
            live: true,
            read: Default::default(),
        };
        view.request(store);
        view
    }

    /// A view that never reads the store. Tests build the run here.
    pub fn from_runs(runs: Vec<WorkRun>) -> WorkView {
        WorkView {
            store: None,
            session: String::new(),
            mounted: Vec::new(),
            runs,
            open: None,
            selected: 0,
            detail: false,
            confirm_stop: false,
            scroll: 0,
            last_seq: 0,
            last_seq_check: None,
            live: false,
            read: Default::default(),
        }
    }

    /// Poll every draw; all seq checks and board reads happen in the worker.
    pub fn sync_if_changed(&mut self) {
        if !self.live {
            return;
        }
        self.poll_read();
        let now = Instant::now();
        if self.read.pending || self.last_seq_check.is_some_and(|t| now.saturating_duration_since(t) < REFRESH) {
            return;
        }
        if let Some(store) = self.store.clone() {
            self.request(store);
        }
    }

    pub(crate) fn project_read_pending(&self) -> bool {
        self.read.pending
    }

    pub(crate) fn poll_project_read(&mut self) -> bool {
        let before = (self.last_seq, self.read.loaded);
        self.sync_if_changed();
        before != (self.last_seq, self.read.loaded)
    }

    fn request(&mut self, store: ProjectStore) {
        self.last_seq_check = Some(Instant::now());
        let previous = self.read.loaded.then_some(self.last_seq);
        let session = self.session.clone();
        let mounted = self.mounted.clone();
        self.read.request(move || {
            let seq = store.latest_seq();
            (Some(seq) != previous).then(|| (seq, load_runs(&store, &session, &mounted)))
        });
    }

    fn poll_read(&mut self) {
        let Some((seq, runs)) = self.read.poll() else { return };
        self.last_seq = seq;
        let keep_slug = self.current_slug();
        let keep_node = self.current_node().map(|n| n.id.clone());
        let was_graph = self.graph_index().is_some();
        self.runs = runs;
        self.open = None;
        if was_graph {
            if let Some(slug) = keep_slug {
                self.open = self.runs.iter().position(|r| r.slug == slug);
            }
        }
        if let Some(id) = keep_node {
            if let Some(i) = self.nodes().iter().position(|n| n.id == id) {
                self.selected = i;
            }
        }
        if self.runs.is_empty() {
            self.detail = false;
            self.confirm_stop = false;
            self.selected = 0;
        } else {
            self.selected = self.selected.min(self.len().saturating_sub(1));
        }
    }

    fn showing_list(&self) -> bool {
        self.open.is_none() && self.runs.len() > 1
    }

    fn graph_index(&self) -> Option<usize> {
        if let Some(i) = self.open {
            return (i < self.runs.len()).then_some(i);
        }
        (self.runs.len() == 1).then_some(0)
    }

    fn nodes(&self) -> &[WorkNode] {
        self.graph_index().and_then(|i| self.runs.get(i)).map(|r| r.nodes.as_slice()).unwrap_or(&[])
    }

    fn current_node(&self) -> Option<&WorkNode> {
        if self.showing_list() {
            return None;
        }
        self.nodes().get(self.selected)
    }

    fn current_slug(&self) -> Option<String> {
        if self.showing_list() {
            return self.runs.get(self.selected).map(|r| r.slug.clone());
        }
        self.graph_index().and_then(|i| self.runs.get(i)).map(|r| r.slug.clone())
    }

    fn len(&self) -> usize {
        if self.showing_list() {
            self.runs.len()
        } else {
            self.nodes().len()
        }
    }

    pub(crate) fn natural_width(&self) -> usize {
        72
    }

    pub(crate) fn size_hash(&self, h: &mut impl Hasher) {
        let slug = self.graph_index().and_then(|i| self.runs.get(i)).map(|r| r.slug.as_str());
        (11u8, self.runs.len(), slug, self.showing_list()).hash(h);
    }

    pub fn key(&mut self, key: KeyEvent) -> ModalOut {
        if self.confirm_stop {
            return match key.code {
                KeyCode::Char('y') | KeyCode::Char('Y') => {
                    self.confirm_stop = false;
                    self.control("stop")
                }
                KeyCode::Char('n') | KeyCode::Char('N') | KeyCode::Esc => {
                    self.confirm_stop = false;
                    ModalOut::Nothing
                }
                _ => ModalOut::Nothing,
            };
        }
        if self.detail {
            return match key.code {
                // leave the detail; the next Esc closes the window
                KeyCode::Esc | KeyCode::Backspace | KeyCode::Left | KeyCode::Char('q') => {
                    self.detail = false;
                    self.scroll = 0;
                    ModalOut::Nothing
                }
                KeyCode::Up => {
                    self.scroll = self.scroll.saturating_sub(1);
                    ModalOut::Nothing
                }
                KeyCode::Down => {
                    self.scroll = self.scroll.saturating_add(1);
                    ModalOut::Nothing
                }
                _ => ModalOut::Nothing,
            };
        }
        match key.code {
            KeyCode::Esc | KeyCode::Char('q') => {
                // a picked run among several goes back to the short list; otherwise the window closes
                if self.open.is_some() && self.runs.len() > 1 {
                    self.open = None;
                    self.selected = 0;
                    self.scroll = 0;
                    ModalOut::Nothing
                } else {
                    ModalOut::Close
                }
            }
            KeyCode::Up | KeyCode::Char('k') => {
                self.move_sel(-1);
                ModalOut::Nothing
            }
            KeyCode::Down | KeyCode::Char('j') => {
                self.move_sel(1);
                ModalOut::Nothing
            }
            KeyCode::Enter => {
                if self.showing_list() {
                    if !self.runs.is_empty() {
                        self.open = Some(self.selected.min(self.runs.len() - 1));
                        self.selected = 0;
                        self.scroll = 0;
                    }
                    ModalOut::Nothing
                } else if self.current_node().is_some() {
                    self.detail = true;
                    self.scroll = 0;
                    ModalOut::Nothing
                } else {
                    ModalOut::Nothing
                }
            }
            KeyCode::Char('r') => self.control("resume"),
            KeyCode::Char('p') => self.control("pause"),
            KeyCode::Char('s') => {
                if self.current_slug().is_some() {
                    self.confirm_stop = true;
                }
                ModalOut::Nothing
            }
            _ => ModalOut::Nothing,
        }
    }

    pub(crate) fn click_row(&mut self, i: usize) -> ModalOut {
        if self.detail || self.confirm_stop {
            return ModalOut::Nothing;
        }
        self.selected = i.min(self.len().saturating_sub(1));
        self.key(KeyEvent::new(KeyCode::Enter, crossterm::event::KeyModifiers::NONE))
    }

    pub(crate) fn scroll_by(&mut self, delta: i32) {
        if self.detail {
            self.scroll = (self.scroll as i32 + delta).max(0) as usize;
        } else {
            self.move_sel(delta.signum());
        }
    }

    fn move_sel(&mut self, delta: i32) {
        let n = self.len();
        if n == 0 {
            return;
        }
        let next = self.selected as i32 + delta;
        self.selected = next.clamp(0, n as i32 - 1) as usize;
    }

    fn control(&self, action: &str) -> ModalOut {
        let Some(slug) = self.current_slug() else {
            return ModalOut::Nothing;
        };
        ModalOut::Send(AgentCommand::WorkControl { slug, action: action.to_string() })
    }

    pub(crate) fn modal_body(&self, inner_w: usize, theme: &Theme) -> (String, Vec<Line<'static>>, Vec<usize>, usize) {
        let width = inner_w.max(20);
        if self.confirm_stop {
            let (title, mut lines, rows, at) = self.body(width, theme);
            lines.insert(0, Line::from(Span::styled("stop this run? y/n", theme.bold(theme.warn))));
            let rows = rows.into_iter().map(|r| r + 1).collect();
            return (title, lines, rows, at + 1);
        }
        self.body(width, theme)
    }

    fn body(&self, width: usize, theme: &Theme) -> (String, Vec<Line<'static>>, Vec<usize>, usize) {
        if self.runs.is_empty() {
            let text = if self.live && !self.read.loaded { "loading work…" } else { EMPTY };
            return (" work ".to_string(), vec![Line::from(Span::styled(text, theme.dim()))], Vec::new(), 0);
        }
        if self.showing_list() {
            return self.list_body(width, theme);
        }
        let Some(run) = self.graph_index().and_then(|i| self.runs.get(i)) else {
            return (" work ".to_string(), vec![Line::from(Span::styled(EMPTY, theme.dim()))], Vec::new(), 0);
        };
        if self.detail {
            return self.detail_body(run, width, theme);
        }
        self.graph_body(run, width, theme)
    }

    fn list_body(&self, width: usize, theme: &Theme) -> (String, Vec<Line<'static>>, Vec<usize>, usize) {
        let mut lines = vec![Line::from(Span::styled("pick a run", theme.dim()))];
        let mut rows = Vec::new();
        let mut at = 1;
        for (i, run) in self.runs.iter().enumerate() {
            if i == self.selected {
                at = lines.len();
            }
            rows.push(lines.len());
            lines.push(run_line(run, i == self.selected, width, theme));
        }
        (" work ".to_string(), lines, rows, at)
    }

    fn graph_body(
        &self,
        run: &WorkRun,
        width: usize,
        theme: &Theme,
    ) -> (String, Vec<Line<'static>>, Vec<usize>, usize) {
        let (done, total) = counts(&run.nodes);
        let mut lines = vec![Line::from(Span::styled(
            cut(&format!("{} · {} · {done}/{total}", run.title, run.state.as_str()), width),
            theme.bold(theme.fg),
        ))];
        let mut rows = Vec::new();
        let mut at = 1;
        for (i, node) in run.nodes.iter().enumerate() {
            if i == self.selected {
                at = lines.len();
            }
            rows.push(lines.len());
            lines.push(node_line(node, i == self.selected, width, theme));
        }
        (format!(" work · {} ", cut(&run.title, 24)), lines, rows, at)
    }

    fn detail_body(
        &self,
        run: &WorkRun,
        width: usize,
        theme: &Theme,
    ) -> (String, Vec<Line<'static>>, Vec<usize>, usize) {
        let Some(node) = run.nodes.get(self.selected) else {
            return self.graph_body(run, width, theme);
        };
        let label = if node.proof_is_error { "error" } else { "evidence" };
        let lines = vec![
            Line::from(Span::styled(cut(&node.title, width), theme.bold(theme.fg))),
            Line::from(Span::styled("spec", theme.dim())),
            Line::from(Span::raw(cut(&node.spec, width))),
            Line::from(Span::styled("check", theme.dim())),
            Line::from(Span::raw(cut(&node.check, width))),
            Line::from(Span::styled(label, theme.dim())),
            Line::from(Span::styled(
                cut(&node.proof, width),
                if node.proof_is_error { theme.style(theme.error) } else { theme.style(theme.fg) },
            )),
        ];
        (format!(" work · {} ", cut(&node.title, 24)), lines, Vec::new(), 0)
    }

    /// Keep the selected row in sight.
    pub(crate) fn modal_scroll(&mut self, at: usize, body_h: usize, body_len: usize) -> usize {
        if !self.detail && body_h > 0 {
            let end = at + 1;
            if end > self.scroll + body_h {
                self.scroll = end - body_h;
            }
            if at < self.scroll {
                self.scroll = at;
            }
        }
        self.scroll = self.scroll.min(body_len.saturating_sub(body_h));
        self.scroll
    }
}
