//! Modals: a permission ask, a picker (model, session, theme, mode), help,
//! the context and usage window.
//! A modal takes every key and click until it closes.

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use nexo_agent::session_scan::Period;
use nexo_core::permission::{PermissionDecision, PermissionRequest, Question};
use nexo_core::tool::ToolDisplay;
use ratatui::layout::Rect;
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};

use crate::fuzzy;

pub mod setup;

use crate::render::diff;
use crate::render::wrap::{truncate, wrap_plain};
use crate::theme::Theme;
pub use setup::{Setup, SetupOut};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PickKind {
    Model,
    Session,
    /// A session whose memory joins this one.
    Memory,
    /// Detached projects mounted on this session (`/project`).
    Project,
    Trash,
    /// `/settings`: the switches, one per row.
    Settings,
    Theme,
    PermissionMode,
    Rewind,
    /// Source lines retrieved by the session explorer.
    Explore,
    /// Where a fork starts.
    Fork,
    /// The tree of sessions.
    Tree,
    Effort,
    History,
    /// The requests queued behind the running turn: picking one edits it.
    Queue,
    /// The memory of other sessions waiting to join the next message (read only).
    Shared,
}

#[derive(Debug, Clone)]
pub struct PickItem {
    pub label: String,
    pub value: String,
    pub hint: String,
}

#[derive(Debug, Clone)]
pub struct Picker {
    pub kind: PickKind,
    pub title: String,
    pub query: String,
    pub items: Vec<PickItem>,
    pub ranked: Vec<usize>,
    pub selected: usize,
    /// The value a first Delete marked; a second Delete on it removes it (sessions only). In the rewind
    /// picker, the message a first Enter marked; a second Enter rewinds to it.
    pub armed: Option<String>,
    /// Space ticks rows and Enter takes all the ticked ones (the row under the cursor when none is ticked).
    pub multi: bool,
    /// The values ticked so far, in the order they were ticked; they stay ticked while the filter changes.
    pub ticked: Vec<String>,
    /// Whether the user explicitly toggled at least one tick (allows submitting an empty set to unmount all).
    pub touched: bool,
}

impl Picker {
    pub fn new(kind: PickKind, title: &str, items: Vec<PickItem>, current: Option<&str>) -> Picker {
        let mut p = Picker {
            kind,
            title: title.to_string(),
            query: String::new(),
            items,
            ranked: Vec::new(),
            selected: 0,
            armed: None,
            multi: false,
            ticked: Vec::new(),
            touched: false,
        };
        p.refilter();
        if let Some(c) = current {
            if let Some(pos) = p.ranked.iter().position(|&i| p.items[i].value == c) {
                p.selected = pos;
            }
        }
        p
    }

    /// A picker whose rows are ticked with Space.
    pub fn multiple(mut self) -> Picker {
        self.multi = true;
        self
    }

    /// Pre-tick values in a multi-select picker (e.g. currently mounted projects).
    pub fn with_ticked(mut self, values: Vec<String>) -> Picker {
        self.ticked = values;
        self
    }

    /// Ticks the row under the cursor, or unticks it.
    pub fn toggle(&mut self) {
        let Some(v) = self.current().map(|it| it.value.clone()) else { return };
        self.touched = true;
        match self.ticked.iter().position(|t| *t == v) {
            Some(at) => {
                self.ticked.remove(at);
            }
            None => self.ticked.push(v),
        }
    }

    /// Takes `value` out of the list, keeping the selection on the row that took its place.
    pub fn remove(&mut self, value: &str) {
        let at = self.selected;
        self.items.retain(|i| i.value != value);
        self.ticked.retain(|t| t != value);
        if self.armed.as_deref() == Some(value) {
            self.armed = None;
        }
        let labels: Vec<String> = self.items.iter().map(|i| self.hay(i)).collect();
        self.ranked = fuzzy::rank(&self.query, &labels);
        self.selected = at.min(self.ranked.len().saturating_sub(1));
    }

    /// Swaps the rows for a fresher list while the picker is open: the filter stays, the cursor stays on its row
    /// when that row is still listed, and a mark or a tick on a row that went is dropped.
    pub fn replace_items(&mut self, items: Vec<PickItem>) {
        let at = self.current().map(|it| it.value.clone());
        self.items = items;
        self.refilter();
        if let Some(pos) = at.and_then(|v| self.ranked.iter().position(|&i| self.items[i].value == v)) {
            self.selected = pos;
        }
        let items = &self.items;
        self.ticked.retain(|t| items.iter().any(|it| it.value == *t));
        if self.armed.as_ref().is_some_and(|a| !items.iter().any(|it| it.value == *a)) {
            self.armed = None;
        }
    }

    pub(crate) fn refilter(&mut self) {
        if self.kind == PickKind::Explore {
            self.ranked = (0..self.items.len()).collect();
        } else {
            let labels: Vec<String> = self.items.iter().map(|i| self.hay(i)).collect();
            self.ranked = fuzzy::rank(&self.query, &labels);
        }
        self.selected = 0;
    }

    /// What a typed filter matches. A session matches its title and its id; the id is not drawn.
    fn hay(&self, item: &PickItem) -> String {
        if matches!(self.kind, PickKind::Session | PickKind::Memory | PickKind::Project) {
            format!("{} {} {}", item.label, item.hint, item.value)
        } else {
            format!("{} {}", item.label, item.hint)
        }
    }

    pub fn current(&self) -> Option<&PickItem> {
        self.ranked.get(self.selected).map(|&i| &self.items[i])
    }

    /// Pasted text into the filter: one line (breaks and tabs become spaces, other control
    /// characters go), at most [`MAX_QUERY`] characters, and ranked once, not once per character.
    pub fn paste(&mut self, text: &str) {
        let room = MAX_QUERY.saturating_sub(self.query.chars().count());
        let line = text.chars().filter(|c| !c.is_control() || matches!(c, '\n' | '\r' | '\t'));
        self.query.extend(line.map(|c| if c.is_control() { ' ' } else { c }).take(room));
        if self.kind == PickKind::Explore {
            self.items.clear();
        }
        self.refilter();
    }
}

/// The longest filter a picker takes from a paste.
const MAX_QUERY: usize = 256;

#[derive(Debug, Clone)]
pub struct Permission {
    pub req: PermissionRequest,
    pub scroll: usize,
    /// Button rectangles from the last draw: (rect, key that the button stands for).
    pub buttons: Vec<(Rect, char)>,
    /// How many of the suggested rules the last draw showed (the digit keys only take those).
    pub rules_shown: usize,
    /// Quiet: the list of rules for "allow always" waits behind the first `a`. Set by the draw (the keys do not know
    /// the detail setting); until then, and in full, `a` allows always at once.
    pub rules_gated: bool,
    /// The first `a` was pressed and the list shows.
    pub rules_open: bool,
    /// The body at the last width and theme, one slot per layout (roomy, compact): a big diff is laid out once,
    /// not on every frame, and the compact retry of a draw does not evict the roomy layout.
    body_cache: [Option<BodyCache>; 2],
}

/// The lines of a permission body for the width and theme they were built at.
#[derive(Debug, Clone)]
struct BodyCache {
    width: usize,
    theme: Theme,
    lines: Vec<Line<'static>>,
}

/// A question from the model (`ask_user`), or a plan waiting for approval (`exit_plan`):
/// the options, then a last row to write an answer of one's own.
#[derive(Debug, Clone)]
pub struct Ask {
    pub q: Question,
    /// The row under the cursor; `q.options.len()` is the row to write one's own answer.
    pub selected: usize,
    /// For a question that takes several options: the ones ticked.
    pub picked: Vec<bool>,
    /// One's own answer, and whether the keys go into it.
    pub other: String,
    pub typing: bool,
    /// The question and the plan above the options scroll.
    pub scroll: usize,
}

impl Ask {
    pub fn new(q: Question) -> Ask {
        let picked = vec![false; q.options.len()];
        Ask { q, selected: 0, picked, other: String::new(), typing: false, scroll: 0 }
    }

    /// The rows: the options and the one for one's own answer.
    pub fn rows(&self) -> usize {
        self.q.options.len() + 1
    }

    fn on_other(&self) -> bool {
        self.selected == self.q.options.len()
    }

    fn answer(&self, answer: Option<String>) -> ModalOut {
        ModalOut::SendAndClose(nexo_core::agent::AgentCommand::Answer { id: self.q.id.clone(), answer })
    }

    /// Enter: the option under the cursor, the ticked ones, or what was written.
    fn choose(&mut self) -> ModalOut {
        let own = self.other.trim().to_string();
        if self.q.multi {
            let mut chosen: Vec<String> =
                self.q.options.iter().zip(&self.picked).filter(|(_, &on)| on).map(|(o, _)| o.label.clone()).collect();
            if !own.is_empty() {
                chosen.push(own);
            }
            if chosen.is_empty() {
                match self.q.options.get(self.selected) {
                    Some(o) => chosen.push(o.label.clone()),
                    None => {
                        self.typing = true;
                        return ModalOut::Nothing;
                    }
                }
            }
            return self.answer(Some(chosen.join(", ")));
        }
        match self.q.options.get(self.selected) {
            Some(o) => self.answer(Some(o.label.clone())),
            None if !own.is_empty() => self.answer(Some(own)),
            None => {
                self.typing = true;
                ModalOut::Nothing
            }
        }
    }

    fn mv(&mut self, delta: i32) {
        let n = self.rows() as i32;
        self.selected = (self.selected as i32 + delta).rem_euclid(n) as usize;
        self.typing = self.on_other() && !self.other.is_empty();
    }

    pub fn key(&mut self, key: KeyEvent) -> ModalOut {
        let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
        if self.typing {
            match key.code {
                KeyCode::Enter => return self.choose(),
                KeyCode::Esc => self.typing = false,
                KeyCode::Backspace => {
                    self.other.pop();
                }
                KeyCode::Char('u') if ctrl => self.other.clear(),
                KeyCode::Up => self.mv(-1),
                KeyCode::Down | KeyCode::Tab => self.mv(1),
                KeyCode::Char(c) if !ctrl => self.other.push(c),
                _ => {}
            }
            return ModalOut::Nothing;
        }
        match key.code {
            KeyCode::Esc => return self.answer(None),
            KeyCode::Enter => return self.choose(),
            KeyCode::Up | KeyCode::Char('k') | KeyCode::BackTab => self.mv(-1),
            KeyCode::Down | KeyCode::Char('j') | KeyCode::Tab => self.mv(1),
            KeyCode::PageUp => self.scroll = self.scroll.saturating_sub(10),
            KeyCode::PageDown => self.scroll += 10,
            KeyCode::Char(' ') if self.q.multi && !self.on_other() => {
                self.picked[self.selected] = !self.picked[self.selected];
            }
            KeyCode::Char(' ') if self.on_other() => self.typing = true,
            KeyCode::Char(c) if c.is_ascii_digit() && c != '0' => {
                let i = c as usize - '1' as usize;
                if i < self.q.options.len() {
                    self.selected = i;
                    if self.q.multi {
                        self.picked[i] = !self.picked[i];
                    } else {
                        return self.choose();
                    }
                } else if i == self.q.options.len() {
                    self.selected = i;
                    self.typing = true;
                }
            }
            // on the last row, writing starts the answer
            KeyCode::Char(c) if self.on_other() && !ctrl => {
                self.typing = true;
                self.other.push(c);
            }
            _ => {}
        }
        ModalOut::Nothing
    }

    /// Text pasted while the row for one's own answer is under the cursor: the answer is one line, so each
    /// run of line breaks and tabs inside it becomes one space, none at the end. Dropped on the option rows.
    pub fn paste(&mut self, pasted: &str) {
        if !self.on_other() {
            return;
        }
        self.typing = true;
        let mut gap = false;
        for c in pasted.chars() {
            if c.is_control() {
                gap = true;
                continue;
            }
            if gap && !self.other.is_empty() {
                self.other.push(' ');
            }
            gap = false;
            self.other.push(c);
        }
    }
}

/// "Do you trust the files in this folder?": asked once, before the first prompt, in a folder with
/// project files that trust gates. Two rows: yes (the first) and no.
#[derive(Debug, Clone, PartialEq)]
pub struct Trust {
    pub path: String,
    /// One short line on what a yes enables.
    pub enables: String,
    /// Set apart when trusting the folder means more than a project (the home folder).
    pub warning: Option<String>,
    /// 0: yes, 1: no.
    pub selected: usize,
}

impl Trust {
    pub const ROWS: [&'static str; 2] = ["Yes, trust this folder", "No, don't trust"];

    pub fn new(path: String, enables: String, warning: Option<String>) -> Trust {
        Trust { path, enables, warning, selected: 0 }
    }

    pub fn key(&mut self, key: KeyEvent) -> ModalOut {
        if key.modifiers.contains(KeyModifiers::CONTROL) {
            return ModalOut::Nothing;
        }
        match key.code {
            KeyCode::Char('y') | KeyCode::Char('Y') => ModalOut::Trust(true),
            KeyCode::Char('n') | KeyCode::Char('N') | KeyCode::Esc => ModalOut::Trust(false),
            KeyCode::Enter => ModalOut::Trust(self.selected == 0),
            KeyCode::Char('1') => ModalOut::Trust(true),
            KeyCode::Char('2') => ModalOut::Trust(false),
            KeyCode::Up | KeyCode::Down | KeyCode::Tab | KeyCode::BackTab | KeyCode::Char('k') | KeyCode::Char('j') => {
                self.selected = 1 - self.selected;
                ModalOut::Nothing
            }
            _ => ModalOut::Nothing,
        }
    }
}

#[derive(Debug, Clone)]
pub enum Modal {
    Permission(Box<Permission>),
    /// The model asks something, or shows a plan to approve.
    Question(Box<Ask>),
    Picker(Picker),
    Help {
        scroll: usize,
        /// What was typed to narrow the list (empty: everything).
        query: String,
    },
    /// `/model`: the guided setup.
    Setup(Box<Setup>),
    /// `/context`, `/usage`: a window with tabs.
    Info(Box<crate::overlay::Info>),
    /// `/panel`: the agent sessions. Enter on another nexo session opens a live view of it, where typed text
    /// goes to that session.
    Agents(Box<crate::agents_view::AgentsView>),
    /// `/jobs`: the background jobs and their output.
    Jobs(Box<crate::jobs_view::JobsView>),
    /// `/todo`: the task list, grouped by state.
    Todo(Box<crate::todo_view::TodoView>),
    /// `/mcp`: the MCP servers, with their state and controls.
    Mcp(Box<crate::mcp_view::McpView>),
    /// `/chrome`: connecting the person's own browser.
    Chrome(Box<crate::chrome_view::ChromeView>),
    /// A click on `◎ goal`: the goal, its stops and a Resume button.
    Goal(Box<crate::goal_view::GoalView>),
    /// `/sent`: a summary of the last prepared request; delivery is not confirmed.
    Sent(Box<crate::sent_view::SentView>),
    /// `/work`: the graph of a work run, with its controls.
    Work(Box<crate::views::work::WorkView>),
    /// `/worktree`: the git worktrees, with diff, merge and remove.
    Worktree(Box<crate::views::worktree::WorktreeView>),
    /// The start in a folder not trusted yet.
    Trust(Trust),
}

/// What a key or click in a modal asks the app to do.
#[derive(Debug, Clone, PartialEq)]
pub enum ModalOut {
    Nothing,
    Close,
    /// Close every window back to the chat (the close box of a window).
    CloseAll,
    Permission {
        id: String,
        decision: PermissionDecision,
    },
    Pick {
        kind: PickKind,
        value: String,
    },
    /// Several rows ticked in a picker that takes many; the modal closes.
    PickMany {
        kind: PickKind,
        values: Vec<String>,
    },
    /// A command for the agent; the modal stays.
    Send(nexo_core::agent::AgentCommand),
    /// A command for the agent, and the modal closes.
    SendAndClose(nexo_core::agent::AgentCommand),
    /// Text for the clipboard; the modal stays.
    Copy(String),
    /// Open the conversation of the sub-agent run with this id; the modal closes.
    OpenSub(String),
    /// Open this session's monitors from the panel.
    OpenMonitors,
    /// Observe a panel row; only the app can resolve it to a local run.
    ObserveAgent {
        key: String,
        nexo: bool,
    },
    /// The answer to the trust question; the modal closes.
    Trust(bool),
    /// A command row of the help was picked: the help closes and the command runs, as from the palette.
    Command(String),
}

impl From<SetupOut> for ModalOut {
    fn from(o: SetupOut) -> ModalOut {
        match o {
            SetupOut::Nothing => ModalOut::Nothing,
            SetupOut::Close => ModalOut::Close,
            SetupOut::Send(c) => ModalOut::Send(c),
            SetupOut::SendAndClose(c) => ModalOut::SendAndClose(c),
            SetupOut::Copy(t) => ModalOut::Copy(t),
        }
    }
}

/// Rows one PageUp or PageDown moves the help.
const HELP_PAGE: usize = 8;

/// The keys, in groups, each line verb first (docs/READABLE-TEXT.md).
pub const HELP: &[(&str, &[(&str, &str)])] = &[
    (
        "Stop",
        &[
            ("Esc", "stop the turn · again: clear the draft or close"),
            ("Ctrl+C", "stop · twice in 2 s: quit"),
            ("Esc Esc", "rewind to an earlier message (files too; empty draft, idle)"),
        ],
    ),
    (
        "Write",
        &[
            ("Enter", "send"),
            ("Ctrl+J / Alt+Enter", "new line"),
            ("→", "complete the word shown in grey"),
            ("↑ / ↓", "go through past requests (kept between runs)"),
            ("Ctrl+R", "search past requests"),
            ("Ctrl+Z / Alt+Z", "undo / redo"),
            ("Ctrl+A / E", "go to line start / end"),
            ("Ctrl+K / W", "delete to the end / the word before"),
            ("Ctrl+U", "cut to the start of the line"),
            ("Alt+B / F", "move one word back / forward"),
            ("Ctrl+V", "paste text, or attach a copied image"),
            ("Ctrl+G", "write in $VISUAL or $EDITOR"),
            ("Click / drag", "place the cursor / select text (copied on release)"),
        ],
    ),
    (
        "Open",
        &[
            ("/", "open commands"),
            ("@", "pick a file"),
            ("!", "run a shell command"),
            ("Ctrl+Space / Alt+P", "open commands over a draft (the draft comes back)"),
            ("Ctrl+B", "show the side panel: goal, todo, changed files"),
            ("F3", "list what the curator added to a model call (again: the call before)"),
            ("F4", "open or close the side diff panel (selected edit, else the latest)"),
            ("?  / F1", "show this help (empty draft)"),
        ],
    ),
    (
        "Read",
        &[
            ("PgUp / PgDn", "scroll"),
            ("Home / End", "go to top / bottom (empty draft)"),
            ("Ctrl+F", "search · Enter: next · Shift+Enter: previous"),
            ("Ctrl+O", "fold or open every tool group, tool card and thinking block"),
            ("Ctrl+T", "show or hide thinking"),
            ("Ctrl+P", "show code as source or as rendered"),
            ("Ctrl+Y", "copy the last reply"),
            ("Drag", "select a code block, output or diff alone; start in prose to cross blocks (copied on release)"),
            ("Double / triple click", "word / whole block or line"),
            ("Alt+Drag / Ctrl+Drag", "select freely, with no box limits"),
            ("Ctrl+Click", "open the link under the pointer in the browser"),
            ("Shift+Drag", "select with the terminal · /settings mouse turns the mouse off"),
            ("Scrollbar", "drag it, or click to jump"),
            ("Ctrl+L", "redraw the screen"),
        ],
    ),
    (
        "Blocks",
        &[
            ("Shift+↑ / Tab", "select the last block (empty draft)"),
            ("↑ / ↓", "select the previous / next block"),
            ("→ / ←", "open / fold the block · Enter: toggle"),
            ("Click", "select a block · on its first line: fold or open"),
            ("Esc", "leave the blocks"),
        ],
    ),
    (
        "Diff viewer (/diff)",
        &[
            ("↑ ↓ / j k", "file in the list · scroll when the diff has focus"),
            ("Enter / Tab", "move focus between the list and the diff"),
            ("n / p", "next / previous hunk"),
            ("z or Space / f", "fold a hunk / fold all"),
            ("s", "side by side (160 columns or more)"),
            ("PgUp PgDn Home End", "scroll the diff · ← → move sideways"),
            ("y", "copy the file's diff"),
            ("q / Esc", "close"),
        ],
    ),
    (
        "Mode",
        &[
            ("Shift+Tab", "switch mode: ask → accept-edits → plan"),
            ("/plan [text]", "plan first: the model reads, you approve, then it writes"),
            ("Status bar", "click the model: switch · the gauge: /context · the cost: /usage · the goal: its window"),
        ],
    ),
];

/// The help rows for this system: the same table, with the macOS terminals' own gestures in place of the ones that
/// do not reach the app there (Ctrl+click is a right click, Shift+drag is not the bypass key of Terminal.app), and
/// a group of notes only a Mac needs.
pub fn help_rows(macos: bool) -> Vec<(&'static str, Vec<(&'static str, &'static str)>)> {
    let mut rows: Vec<(&'static str, Vec<(&'static str, &'static str)>)> =
        HELP.iter().map(|(g, keys)| (*g, keys.to_vec())).collect();
    if !macos {
        return rows;
    }
    for (_, keys) in rows.iter_mut() {
        for row in keys.iter_mut() {
            match row.0 {
                "Ctrl+Click" => *row = ("Option+Click", "open the link under the pointer in the browser"),
                "Shift+Drag" => *row = (
                    "Option+Drag / Fn+Drag",
                    "Option+Drag (iTerm2, VS Code) · Fn+Drag (Terminal.app) · Shift+Drag (kitty, Ghostty, WezTerm): \
                         select with the terminal · /settings mouse turns the mouse off",
                ),
                _ => {}
            }
        }
    }
    rows.push((
        "On a Mac",
        vec![
            ("Cmd+V / Ctrl+V", "Cmd+V pastes text; Ctrl+V attaches an image from the clipboard"),
            (
                "Option+Enter",
                "needs Option as Meta (Terminal.app: Settings > Profiles > Keyboard; iTerm2: Profiles > Keys > Left \
                 Option = Esc+) · Ctrl+J always works",
            ),
            ("F1 F3 F4", "hold Fn for the function keys, or turn on standard function keys in System Settings"),
        ],
    ));
    rows
}

impl Modal {
    pub fn permission(req: PermissionRequest) -> Modal {
        Modal::Permission(Box::new(Permission {
            req,
            scroll: 0,
            buttons: Vec::new(),
            rules_shown: usize::MAX,
            rules_gated: false,
            rules_open: false,
            body_cache: [None, None],
        }))
    }

    pub fn id(&self) -> Option<&str> {
        match self {
            Modal::Permission(p) => Some(&p.req.id),
            Modal::Question(a) => Some(&a.q.id),
            _ => None,
        }
    }

    pub fn question(q: Question) -> Modal {
        Modal::Question(Box::new(Ask::new(q)))
    }

    pub fn key(&mut self, key: KeyEvent) -> ModalOut {
        match self {
            Modal::Question(a) => a.key(key),
            Modal::Permission(p) => {
                let id = p.req.id.clone();
                let rules = p.req.suggested_rules.clone();
                let answer = |decision: PermissionDecision| ModalOut::Permission { id: id.clone(), decision };
                match key.code {
                    KeyCode::Char('y') | KeyCode::Char('Y') | KeyCode::Enter => answer(PermissionDecision::Allow),
                    KeyCode::Char('a') => {
                        // quiet: the first `a` shows the rules, the next `a` (or a digit) picks one
                        if p.rules_gated && !p.rules_open && !rules.is_empty() {
                            p.rules_open = true;
                            return ModalOut::Nothing;
                        }
                        let rule = rules.first().cloned().unwrap_or_else(|| p.req.tool.clone());
                        answer(PermissionDecision::AllowAlways { rule, persist: false })
                    }
                    KeyCode::Char('A') => {
                        let rule = rules.first().cloned().unwrap_or_else(|| p.req.tool.clone());
                        answer(PermissionDecision::AllowAlways { rule, persist: true })
                    }
                    KeyCode::Char('n') | KeyCode::Char('N') | KeyCode::Esc => {
                        answer(PermissionDecision::Deny { reason: None })
                    }
                    KeyCode::Char(c) if c.is_ascii_digit() && c != '0' => {
                        let i = c.to_digit(10).unwrap_or(1) as usize - 1;
                        match rules.get(i).filter(|_| i < p.rules_shown) {
                            Some(rule) => {
                                answer(PermissionDecision::AllowAlways { rule: rule.clone(), persist: false })
                            }
                            None => ModalOut::Nothing,
                        }
                    }
                    KeyCode::Up | KeyCode::Char('k') => {
                        p.scroll = p.scroll.saturating_sub(1);
                        ModalOut::Nothing
                    }
                    KeyCode::Down | KeyCode::Char('j') => {
                        p.scroll += 1;
                        ModalOut::Nothing
                    }
                    KeyCode::PageUp => {
                        p.scroll = p.scroll.saturating_sub(10);
                        ModalOut::Nothing
                    }
                    KeyCode::PageDown => {
                        p.scroll += 10;
                        ModalOut::Nothing
                    }
                    _ => ModalOut::Nothing,
                }
            }
            Modal::Picker(p) => match key.code {
                // a delete asks twice: the first press marks the row, the second removes it
                KeyCode::Delete | KeyCode::Char('d')
                    if p.kind == PickKind::Session
                        && (key.code == KeyCode::Delete || key.modifiers.contains(KeyModifiers::CONTROL)) =>
                {
                    let Some(v) = p.current().map(|it| it.value.clone()) else { return ModalOut::Nothing };
                    if p.armed.as_deref() == Some(v.as_str()) {
                        p.armed = None;
                        p.remove(&v);
                        return ModalOut::Send(nexo_core::agent::AgentCommand::DeleteSession { id: v });
                    }
                    p.armed = Some(v);
                    ModalOut::Nothing
                }
                KeyCode::Esc if p.armed.is_some() => {
                    p.armed = None;
                    ModalOut::Nothing
                }
                KeyCode::Esc => ModalOut::Close,
                KeyCode::Char(' ') if p.multi && !key.modifiers.contains(KeyModifiers::CONTROL) => {
                    p.toggle();
                    ModalOut::Nothing
                }
                KeyCode::Enter | KeyCode::Tab if p.kind == PickKind::Project && p.multi => {
                    if !p.ticked.is_empty() || p.touched {
                        ModalOut::PickMany { kind: p.kind, values: p.ticked.clone() }
                    } else if let Some(v) = p.current().map(|it| it.value.clone()) {
                        ModalOut::PickMany { kind: p.kind, values: vec![v] }
                    } else {
                        ModalOut::Close
                    }
                }
                KeyCode::Enter | KeyCode::Tab if p.multi && !p.ticked.is_empty() => {
                    ModalOut::PickMany { kind: p.kind, values: p.ticked.clone() }
                }
                // rewinding drops the turns after the message: the first Enter asks, the second rewinds
                KeyCode::Enter if p.kind == PickKind::Rewind => {
                    let Some(v) = p.current().map(|it| it.value.clone()) else { return ModalOut::Close };
                    if p.armed.as_deref() == Some(v.as_str()) {
                        return ModalOut::Pick { kind: p.kind, value: v };
                    }
                    p.armed = Some(v);
                    ModalOut::Nothing
                }
                KeyCode::Enter | KeyCode::Tab => match p.current() {
                    Some(it) => ModalOut::Pick { kind: p.kind, value: it.value.clone() },
                    None => ModalOut::Close,
                },
                KeyCode::Up => {
                    if !p.ranked.is_empty() {
                        p.selected = (p.selected + p.ranked.len() - 1) % p.ranked.len();
                    }
                    ModalOut::Nothing
                }
                KeyCode::Down => {
                    if !p.ranked.is_empty() {
                        p.selected = (p.selected + 1) % p.ranked.len();
                    }
                    ModalOut::Nothing
                }
                KeyCode::Backspace => {
                    p.query.pop();
                    if p.kind == PickKind::Explore {
                        p.items.clear();
                    }
                    p.refilter();
                    ModalOut::Nothing
                }
                KeyCode::Char('u') if key.modifiers.contains(KeyModifiers::CONTROL) => {
                    p.query.clear();
                    if p.kind == PickKind::Explore {
                        p.items.clear();
                    }
                    p.refilter();
                    ModalOut::Nothing
                }
                KeyCode::Char(c) if !key.modifiers.contains(KeyModifiers::CONTROL) => {
                    p.query.push(c);
                    if p.kind == PickKind::Explore {
                        p.items.clear();
                    }
                    p.refilter();
                    ModalOut::Nothing
                }
                _ => ModalOut::Nothing,
            },
            Modal::Setup(s) => s.key(key).into(),
            Modal::Agents(a) => a.key(key),
            Modal::Jobs(j) => j.key(key),
            Modal::Todo(t) => t.key(key),
            Modal::Mcp(m) => m.key(key),
            Modal::Chrome(c) => c.key(key, std::time::Instant::now()),
            Modal::Goal(g) => g.key(key),
            Modal::Sent(v) => v.key(key),
            Modal::Work(v) => v.key(key),
            Modal::Worktree(v) => v.key(key),
            Modal::Trust(t) => t.key(key),
            Modal::Info(i) => match key.code {
                KeyCode::Esc | KeyCode::Char('q') => ModalOut::Close,
                KeyCode::Tab | KeyCode::Right | KeyCode::Char('l') => {
                    i.next(1);
                    ModalOut::Nothing
                }
                KeyCode::BackTab | KeyCode::Left | KeyCode::Char('h') => {
                    i.next(-1);
                    ModalOut::Nothing
                }
                KeyCode::Char(c @ '1'..='3') => {
                    i.set_tab(c as usize - '1' as usize);
                    ModalOut::Nothing
                }
                // the days the usage tab's insights cover
                KeyCode::Char(c)
                    if i.tab == 1
                        && !key.modifiers.contains(KeyModifiers::CONTROL)
                        && Period::from_key(c).is_some() =>
                {
                    i.period = Period::from_key(c).unwrap_or(i.period);
                    ModalOut::Nothing
                }
                KeyCode::Up | KeyCode::Char('k') => {
                    i.scroll = i.scroll.saturating_sub(1);
                    ModalOut::Nothing
                }
                KeyCode::Down | KeyCode::Char('j') => {
                    i.scroll += 1;
                    ModalOut::Nothing
                }
                KeyCode::PageUp => {
                    i.scroll = i.scroll.saturating_sub(10);
                    ModalOut::Nothing
                }
                KeyCode::PageDown => {
                    i.scroll += 10;
                    ModalOut::Nothing
                }
                _ => ModalOut::Nothing,
            },
            Modal::Help { scroll, query } => match key.code {
                // the first Esc takes back what was typed, the next one closes
                KeyCode::Esc if !query.is_empty() => {
                    query.clear();
                    *scroll = 0;
                    ModalOut::Nothing
                }
                KeyCode::Esc => ModalOut::Close,
                KeyCode::Char('?') if query.is_empty() => ModalOut::Close,
                KeyCode::Up => {
                    *scroll = scroll.saturating_sub(1);
                    ModalOut::Nothing
                }
                KeyCode::Down => {
                    *scroll += 1;
                    ModalOut::Nothing
                }
                KeyCode::Backspace => {
                    query.pop();
                    *scroll = 0;
                    ModalOut::Nothing
                }
                // anything typed narrows the list: keys and commands whose name or text hold it
                KeyCode::Char(c) if !key.modifiers.contains(KeyModifiers::CONTROL) => {
                    query.push(c);
                    *scroll = 0;
                    ModalOut::Nothing
                }
                KeyCode::PageUp => {
                    *scroll = scroll.saturating_sub(HELP_PAGE);
                    ModalOut::Nothing
                }
                KeyCode::PageDown => {
                    *scroll += HELP_PAGE;
                    ModalOut::Nothing
                }
                KeyCode::Home => {
                    *scroll = 0;
                    ModalOut::Nothing
                }
                // the painter cuts the offset to the end
                KeyCode::End => {
                    *scroll = usize::MAX / 2;
                    ModalOut::Nothing
                }
                _ => ModalOut::Nothing,
            },
        }
    }

    /// A click at (x, y): buttons of a permission dialog, rows of a picker.
    pub fn click(&mut self, x: u16, y: u16, rows: &[(Rect, usize)]) -> ModalOut {
        match self {
            Modal::Permission(p) => {
                let hit = p.buttons.iter().find(|(r, _)| contains(*r, x, y)).map(|(_, k)| *k);
                match hit {
                    Some(k) => self.key(KeyEvent::new(KeyCode::Char(k), KeyModifiers::NONE)),
                    None => ModalOut::Nothing,
                }
            }
            Modal::Question(a) => {
                if let Some((_, i)) = rows.iter().find(|(r, _)| contains(*r, x, y)) {
                    a.selected = *i;
                    if a.q.multi && *i < a.q.options.len() {
                        a.picked[*i] = !a.picked[*i];
                        return ModalOut::Nothing;
                    }
                    return a.key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
                }
                ModalOut::Nothing
            }
            Modal::Picker(p) => {
                if let Some((_, i)) = rows.iter().find(|(r, _)| contains(*r, x, y)) {
                    p.selected = *i;
                    // where many can be ticked, a click ticks the row and Enter takes the ticked ones
                    if p.multi {
                        p.toggle();
                        return ModalOut::Nothing;
                    }
                    return self.key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
                }
                ModalOut::Nothing
            }
            Modal::Setup(s) => match rows.iter().find(|(r, _)| contains(*r, x, y)) {
                Some((_, i)) => s.click_row(*i).into(),
                None => ModalOut::Nothing,
            },
            Modal::Trust(t) => match rows.iter().find(|(r, _)| contains(*r, x, y)) {
                Some((_, i)) => {
                    t.selected = *i;
                    t.key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE))
                }
                None => ModalOut::Nothing,
            },
            // a row of a command runs it (inserts it when it needs an argument); anywhere else closes
            Modal::Help { .. } => match rows.iter().find(|(r, _)| contains(*r, x, y)) {
                Some((_, i)) => ModalOut::Command(crate::commands::COMMANDS[*i].name.to_string()),
                None => ModalOut::Close,
            },
            Modal::Agents(a) => a.click(x, y),
            Modal::Jobs(j) => {
                if let Some((_, i)) = rows.iter().find(|(r, _)| contains(*r, x, y)) {
                    return j.click_row(*i);
                }
                ModalOut::Nothing
            }
            Modal::Todo(t) => match rows.iter().find(|(r, _)| contains(*r, x, y)) {
                Some((_, i)) => t.click_row(*i),
                None => ModalOut::Nothing,
            },
            Modal::Mcp(m) => {
                if let Some((_, i)) = rows.iter().find(|(r, _)| contains(*r, x, y)) {
                    m.click_row(*i);
                }
                ModalOut::Nothing
            }
            // keys only
            Modal::Chrome(_) => ModalOut::Nothing,
            // the Resume button
            Modal::Goal(g) => match rows.iter().find(|(r, _)| contains(*r, x, y)) {
                Some(_) if g.can_resume() => g.resume(),
                _ => ModalOut::Nothing,
            },
            // a read-only window: the wheel and the keys move it
            Modal::Sent(_) => ModalOut::Nothing,
            Modal::Work(v) => match rows.iter().find(|(r, _)| contains(*r, x, y)) {
                Some((_, i)) => v.click_row(*i),
                None => ModalOut::Nothing,
            },
            // keys only
            Modal::Worktree(_) => ModalOut::Nothing,
            Modal::Info(i) => {
                if contains(i.close, x, y) || !contains(i.window, x, y) {
                    return ModalOut::Close;
                }
                if let Some(t) = i.tabs.iter().position(|r| contains(*r, x, y)) {
                    i.set_tab(t);
                }
                ModalOut::Nothing
            }
        }
    }

    /// The pointer moved to (x, y): a button under it lights up. True when that changed.
    pub fn hover(&mut self, x: u16, y: u16) -> bool {
        match self {
            Modal::Agents(a) => a.on_hover(x, y),
            Modal::Info(i) => {
                let on = contains(i.close, x, y);
                std::mem::replace(&mut i.hover, on) != on
            }
            _ => false,
        }
    }

    pub fn scroll_by(&mut self, delta: i32) {
        match self {
            Modal::Permission(p) => p.scroll = (p.scroll as i32 + delta).max(0) as usize,
            Modal::Question(a) => a.scroll = (a.scroll as i32 + delta).max(0) as usize,
            Modal::Help { scroll, .. } => *scroll = (*scroll as i32 + delta).max(0) as usize,
            Modal::Picker(p) => {
                if !p.ranked.is_empty() {
                    p.selected = ((p.selected as i32 + delta).rem_euclid(p.ranked.len() as i32)) as usize;
                }
            }
            Modal::Setup(s) => s.scroll_by(delta),
            Modal::Info(i) => i.scroll = (i.scroll as i32 + delta).max(0) as usize,
            Modal::Agents(a) => a.scroll_by(delta),
            Modal::Jobs(j) => j.scroll_by(delta),
            Modal::Todo(t) => t.scroll_by(delta),
            Modal::Mcp(m) => m.scroll_by(delta),
            Modal::Chrome(c) => c.scroll_by(delta),
            Modal::Goal(g) => g.scroll_by(delta),
            Modal::Sent(v) => v.scroll_by(delta),
            Modal::Work(v) => v.scroll_by(delta),
            Modal::Worktree(v) => v.scroll_by(delta),
            Modal::Trust(_) => {}
        }
    }

    /// Scrolls the body so that its line `off` is the first in sight (a dragged scrollbar).
    /// A list scrolls by its selection, so the selection moves to the row that brings the
    /// view there; `viewport` is the body's height, `first` the body line the list starts at.
    pub fn set_scroll(&mut self, off: usize, viewport: usize, first: usize) {
        fn pick(list: &mut Picker, off: usize, viewport: usize, first: usize) {
            if list.ranked.is_empty() {
                return;
            }
            let row = if off == 0 {
                list.selected.min(viewport.saturating_sub(first + 1))
            } else {
                (off + viewport).saturating_sub(first + 1)
            };
            list.selected = row.min(list.ranked.len() - 1);
        }
        match self {
            Modal::Permission(p) => p.scroll = off,
            Modal::Question(a) => a.scroll = off,
            Modal::Help { scroll, .. } => *scroll = off,
            Modal::Info(i) => i.scroll = off,
            Modal::Agents(a) => a.scroll = off,
            Modal::Jobs(j) => j.scroll = off,
            Modal::Todo(t) => t.scroll_to_line(off),
            Modal::Mcp(m) => m.scroll = off,
            Modal::Chrome(c) => c.scroll = off,
            Modal::Goal(g) => g.scroll = off,
            Modal::Sent(v) => v.scroll = off,
            Modal::Work(v) => v.scroll = off,
            Modal::Worktree(v) => v.scroll = off,
            Modal::Picker(p) => pick(p, off, viewport, first),
            Modal::Setup(s) => pick(&mut s.list, off, viewport, first),
            Modal::Trust(_) => {}
        }
    }
}

pub fn contains(r: Rect, x: u16, y: u16) -> bool {
    // checked: a rect at the edge of the u16 grid must not overflow
    x >= r.x && (x as u32) < r.x as u32 + r.width as u32 && y >= r.y && (y as u32) < r.y as u32 + r.height as u32
}

mod permission_impl;
mod permission_view;
pub mod tone;

pub use permission_view::*;

#[cfg(test)]
mod tests;
