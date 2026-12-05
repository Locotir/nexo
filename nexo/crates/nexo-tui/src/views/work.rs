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

fn load_runs(store: &ProjectStore, session: &str, mounted: &[String]) -> Vec<WorkRun> {
    // Without a session, mounted slugs are the complete search scope.
    let mut projects = if session.is_empty() {
        mounted.iter().filter_map(|slug| store.load(slug).ok()).filter(|p| !p.archived).collect()
    } else {
        store.list_projects(false)
    };
    projects.sort_by(|a, b| b.updated_at.cmp(&a.updated_at).then_with(|| a.slug.cmp(&b.slug)));
    let mut runs: Vec<WorkRun> =
        projects.into_iter().filter(|p| ours(p, session, mounted)).filter_map(run_of).collect();
    // active (planning, running) before resumable (paused); store order stays inside each group
    runs.sort_by_key(|r| match r.state {
        WorkState::Planning | WorkState::Running => 0,
        WorkState::Paused => 1,
        _ => 2,
    });
    runs
}

fn ours(p: &Project, session: &str, mounted: &[String]) -> bool {
    let live = p.work.as_ref().is_some_and(|w| w.state.is_live());
    if !live {
        return false;
    }
    let mine = !session.is_empty() && p.work.as_ref().is_some_and(|w| w.session == session);
    mine || mounted.iter().any(|s| s == &p.slug)
}

fn run_of(p: Project) -> Option<WorkRun> {
    let work = p.work?;
    if !work.state.is_live() {
        return None;
    }
    Some(WorkRun {
        slug: p.slug,
        title: if p.title.is_empty() { work.objective.clone() } else { p.title },
        state: work.state,
        nodes: order_nodes(&p.nodes),
    })
}

/// Kahn order on `depends_on`. A cycle keeps the leftover nodes in their original order.
pub(crate) fn order_nodes(nodes: &[BoardNode]) -> Vec<WorkNode> {
    let n = nodes.len();
    let id_at: HashMap<&str, usize> = nodes.iter().enumerate().map(|(i, nd)| (nd.id.as_str(), i)).collect();
    let mut indeg = vec![0usize; n];
    let mut children: Vec<Vec<usize>> = vec![Vec::new(); n];
    for (i, nd) in nodes.iter().enumerate() {
        let mut seen = Vec::new();
        for d in &nd.depends_on {
            let Some(&j) = id_at.get(d.as_str()) else { continue };
            if j == i || seen.contains(&j) {
                continue;
            }
            seen.push(j);
            children[j].push(i);
            indeg[i] += 1;
        }
    }
    let mut ready: Vec<usize> = (0..n).filter(|&i| indeg[i] == 0).collect();
    let mut out = Vec::with_capacity(n);
    let mut depth = vec![0usize; n];
    while !ready.is_empty() {
        let i = ready.remove(0);
        out.push(i);
        let mut born = Vec::new();
        for &c in &children[i] {
            depth[c] = depth[c].max(depth[i] + 1);
            indeg[c] = indeg[c].saturating_sub(1);
            if indeg[c] == 0 {
                born.push(c);
            }
        }
        born.sort_unstable();
        ready.extend(born);
    }
    for i in 0..n {
        if !out.contains(&i) {
            out.push(i);
        }
    }
    out.into_iter().map(|i| node_of(&nodes[i], depth[i])).collect()
}

fn node_of(n: &BoardNode, depth: usize) -> WorkNode {
    let (proof, proof_is_error) = proof_of(n);
    WorkNode {
        id: n.id.clone(),
        title: n.title.clone(),
        status: n.status,
        attempt: n.attempt,
        cost_micros: n.cost_micros,
        spec: if n.spec.is_empty() { "-".to_string() } else { n.spec.clone() },
        check: n.check.clone().unwrap_or_else(|| "-".to_string()),
        proof,
        proof_is_error,
        depth,
    }
}

fn proof_of(n: &BoardNode) -> (String, bool) {
    if let Some(text) = n.evidence_items.last().map(|e| e.text.trim()).filter(|t| !t.is_empty()) {
        return (text.to_string(), false);
    }
    if let Some(text) = n.evidence.as_deref().map(str::trim).filter(|t| !t.is_empty()) {
        return (text.to_string(), false);
    }
    if matches!(n.status, NodeStatus::Failed | NodeStatus::Blocked) {
        let summary = n.summary.trim();
        if !summary.is_empty() {
            return (summary.to_string(), true);
        }
    }
    ("none".to_string(), false)
}

fn counts(nodes: &[WorkNode]) -> (usize, usize) {
    (nodes.iter().filter(|n| n.status.is_resolved()).count(), nodes.len())
}

fn run_line(run: &WorkRun, selected: bool, width: usize, theme: &Theme) -> Line<'static> {
    let (done, total) = counts(&run.nodes);
    let mark = if selected { "▸ " } else { "  " };
    let text = cut(&format!("{mark}{} · {} · {done}/{total}", run.title, run.state.as_str()), width);
    let style = if selected { theme.bold(theme.fg) } else { theme.style(theme.fg) };
    Line::from(Span::styled(text, style))
}

fn node_line(node: &WorkNode, selected: bool, width: usize, theme: &Theme) -> Line<'static> {
    let indent = "  ".repeat(node.depth.min(4));
    let mark = if selected { "▸" } else { " " };
    let glyph = node.status.glyph();
    let cost = money(node.cost_micros);
    let tail = format!("  ×{}  {cost}", node.attempt);
    let room = width.saturating_sub(indent.chars().count() + 2 + tail.chars().count() + 1).max(8);
    let title = cut(&node.title, room);
    let style = if selected { theme.bold(theme.fg) } else { theme.style(theme.fg) };
    Line::from(vec![
        Span::styled(format!("{indent}{mark}"), style),
        Span::styled(glyph.to_string(), theme.style(status_color(theme, node.status))),
        Span::styled(format!(" {title}"), style),
        Span::styled(tail, theme.style(theme.money)),
    ])
}

fn status_color(theme: &Theme, status: NodeStatus) -> ratatui::style::Color {
    match status {
        NodeStatus::Done => theme.success,
        NodeStatus::Working | NodeStatus::Review => theme.accent,
        NodeStatus::Waiting => theme.warn,
        NodeStatus::Blocked | NodeStatus::Failed => theme.error,
        NodeStatus::Todo | NodeStatus::Skipped => theme.dim,
    }
}

fn money(micros: u64) -> String {
    if micros == 0 {
        return "$0".to_string();
    }
    let usd = micros as f64 / 1_000_000.0;
    if usd < 0.01 {
        format!("${usd:.4}")
    } else {
        format!("${usd:.2}")
    }
}

fn cut(s: &str, max: usize) -> String {
    if s.chars().count() <= max {
        return s.to_string();
    }
    let keep = max.saturating_sub(1);
    let mut out: String = s.chars().take(keep).collect();
    out.push('.');
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crossterm::event::KeyModifiers;
    use ratatui::backend::TestBackend;
    use ratatui::widgets::Paragraph;
    use ratatui::Terminal;

    fn key(code: KeyCode) -> KeyEvent {
        KeyEvent::new(code, KeyModifiers::NONE)
    }

    fn plain(lines: &[Line]) -> String {
        lines
            .iter()
            .map(|l| l.spans.iter().map(|s| s.content.as_ref()).collect::<String>())
            .collect::<Vec<_>>()
            .join("\n")
    }

    fn board(id: &str, title: &str, status: NodeStatus, deps: &[&str]) -> BoardNode {
        BoardNode {
            id: id.to_string(),
            title: title.to_string(),
            status,
            depends_on: deps.iter().map(|d| (*d).to_string()).collect(),
            spec: format!("spec of {id}"),
            check: Some(format!("check {id}")),
            attempt: 2,
            cost_micros: 12_500,
            evidence: Some(format!("evidence {id}")),
            summary: format!("error {id}"),
            ..Default::default()
        }
    }

    fn wait_for_read(view: &mut WorkView) {
        let deadline = Instant::now() + Duration::from_secs(5);
        while view.read.pending {
            view.poll_read();
            assert!(Instant::now() < deadline, "work read timed out");
            std::thread::sleep(Duration::from_millis(1));
        }
    }

    #[test]
    fn background_work_open_refresh_and_stale_results_preserve_the_graph() {
        let dir = tempfile::tempdir().unwrap();
        let store = ProjectStore::open(dir.path());
        let mut project = store.create_project("board", "Live board", "Goal").unwrap();
        project.work = Some(nexo_core::projects::WorkMeta { state: WorkState::Running, ..Default::default() });
        project.nodes = vec![board("node", "First node", NodeStatus::Todo, &[])];
        std::fs::write(dir.path().join("board.json"), serde_json::to_vec(&project).unwrap()).unwrap();
        let mut view = WorkView::open_from(store.clone(), "", &["board".into()]);
        let (tx, rx) = std::sync::mpsc::channel();
        let source = store.clone();
        view.read.request(move || {
            rx.recv().unwrap();
            Some((source.latest_seq(), load_runs(&source, "", &["board".into()])))
        });
        assert!(plain(&view.modal_body(76, &Theme::dark()).1).contains("loading work…"));
        tx.send(()).unwrap();
        wait_for_read(&mut view);
        assert_eq!(view.runs.len(), 1);
        assert_eq!(view.current_node().unwrap().title, "First node");
        view.detail = true;
        let (tx, rx) = std::sync::mpsc::channel();
        view.read.request(move || {
            rx.recv().unwrap();
            Some((0, vec![]))
        });
        store
            .upsert_node(
                "board",
                nexo_core::projects::store::NodeUpsert {
                    id: Some("node".into()),
                    title: Some("Updated node".into()),
                    ..Default::default()
                },
            )
            .unwrap();
        view.request(store);
        assert_eq!(view.current_node().unwrap().title, "First node", "keep last board while loading");
        wait_for_read(&mut view);
        assert_eq!(view.current_node().unwrap().title, "Updated node");
        assert!(view.detail, "keep the inspector open across refreshes");
        tx.send(()).unwrap();
        // A later poll must not replace the board with the obsolete empty result.
        view.poll_read();
        assert_eq!(view.runs.len(), 1);
    }

    fn all_statuses() -> WorkView {
        let nodes = vec![
            board("write", "write", NodeStatus::Working, &["plan"]),
            board("plan", "plan", NodeStatus::Todo, &[]),
            board("wait", "wait", NodeStatus::Waiting, &["plan"]),
            board("block", "block", NodeStatus::Blocked, &["plan"]),
            board("done", "done", NodeStatus::Done, &["plan"]),
            board("review", "review", NodeStatus::Review, &["plan"]),
            board("fail", "fail", NodeStatus::Failed, &["plan"]),
            board("skip", "skip", NodeStatus::Skipped, &["plan"]),
        ];
        // failed node has no evidence, so the detail shows the error
        let mut nodes = nodes;
        nodes[6].evidence = None;
        WorkView::from_runs(vec![WorkRun {
            slug: "run-a".into(),
            title: "ship it".into(),
            state: WorkState::Running,
            nodes: order_nodes(&nodes),
        }])
    }

    #[test]
    fn renders_every_status_in_dependency_order() {
        let theme = Theme::dark();
        let view = all_statuses();
        let (_, lines, _, _) = view.modal_body(76, &theme);
        let text = plain(&lines);
        assert!(text.contains("ship it · running · 2/8"), "{text}");
        for glyph in ["○", "◐", "◉", "✗", "✓", "◑", "✖", "⊘"] {
            assert!(text.contains(glyph), "missing {glyph} in {text}");
        }
        assert!(text.contains("×2"), "{text}");
        assert!(text.contains("$0.0125") || text.contains("$0.01"), "{text}");
        let plan = text.find("plan").expect("plan");
        let write = text.find("write").expect("write");
        assert!(plan < write, "a dependency must come first:\n{text}");

        let backend = TestBackend::new(80, 24);
        let mut term = Terminal::new(backend).expect("terminal");
        let t = std::time::Instant::now();
        term.draw(|f| {
            let lines = view.modal_body(76, &theme).1;
            f.render_widget(Paragraph::new(ratatui::text::Text::from(lines)), f.area());
        })
        .expect("draw");
        eprintln!("WORK view draw: {} us", t.elapsed().as_micros());
    }

    #[test]
    fn keys_move_and_open_the_detail() {
        let theme = Theme::dark();
        let mut view = all_statuses();
        assert_eq!(view.key(key(KeyCode::Down)), ModalOut::Nothing);
        let text = plain(&view.modal_body(76, &theme).1);
        assert!(text.contains("▸") && text.contains("write"), "{text}");
        assert_eq!(view.key(key(KeyCode::Enter)), ModalOut::Nothing);
        let detail = plain(&view.modal_body(76, &theme).1);
        assert!(detail.contains("spec of write"), "{detail}");
        assert!(detail.contains("check write"), "{detail}");
        assert!(detail.contains("evidence write"), "{detail}");
        assert_eq!(view.key(key(KeyCode::Esc)), ModalOut::Nothing, "Esc leaves the detail");
        assert_eq!(view.key(key(KeyCode::Esc)), ModalOut::Close);
    }

    #[test]
    fn stop_asks_before_it_sends() {
        let theme = Theme::dark();
        let mut view = all_statuses();
        assert_eq!(view.key(key(KeyCode::Char('s'))), ModalOut::Nothing);
        let asked = plain(&view.modal_body(72, &theme).1);
        assert!(asked.contains("stop this run? y/n"), "{asked}");
        assert_eq!(view.key(key(KeyCode::Char('n'))), ModalOut::Nothing);
        assert!(!plain(&view.modal_body(72, &theme).1).contains("y/n"));
        view.key(key(KeyCode::Char('s')));
        assert_eq!(view.key(key(KeyCode::Esc)), ModalOut::Nothing, "Esc declines the stop");
        view.key(key(KeyCode::Char('s')));
        assert_eq!(
            view.key(key(KeyCode::Char('y'))),
            ModalOut::Send(AgentCommand::WorkControl { slug: "run-a".into(), action: "stop".into() })
        );
    }

    #[test]
    fn empty_state_names_the_start_command() {
        let theme = Theme::dark();
        let view = WorkView::from_runs(Vec::new());
        let text = plain(&view.modal_body(60, &theme).1);
        assert_eq!(text, EMPTY);
    }
}
