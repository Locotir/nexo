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

#[derive(Debug, Clone, PartialEq, Eq)]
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
    /// The store this picker follows while open (`/project`); see [`Picker::following`].
    feed: Option<Box<project_feed::ProjectFeed>>,
    /// Rows that changed by themselves since the person last pressed a key (a dim hint by the filter).
    pub fresh: usize,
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
            feed: None,
            fresh: 0,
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

/// Whether a key is itself, not a shortcut made with it: no Ctrl, no Alt, and Enter without Shift.
pub(crate) fn plain(k: &KeyEvent) -> bool {
    !k.modifiers.intersects(KeyModifiers::CONTROL | KeyModifiers::ALT)
        && !(k.code == KeyCode::Enter && k.modifiers.contains(KeyModifiers::SHIFT))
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

    /// Whether letters go into one's own answer.
    pub fn writing(&self) -> bool {
        self.typing || self.on_other()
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
        if !plain(&key) && (!self.typing || key.code == KeyCode::Enter) {
            return ModalOut::Nothing;
        }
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
    /// Text for the draft; the modal stays.
    Keep(String),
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
            SetupOut::Keep(t) => ModalOut::Keep(t),
            SetupOut::Send(c) => ModalOut::Send(c),
            SetupOut::SendAndClose(c) => ModalOut::SendAndClose(c),
            SetupOut::Copy(t) => ModalOut::Copy(t),
        }
    }
}

/// Rows one PageUp or PageDown moves the help.
const HELP_PAGE: usize = 8;

mod help;
pub use help::{help_rows, HELP};

mod interaction;
mod project_feed;
pub(crate) use project_feed::project_items;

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
