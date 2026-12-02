//! `/worktree`: the git worktrees of this repository, with their changes, and merge, remove and prune.
//!
//! The view never runs git: it queues a `Job` that the app runs on a thread and answers with
//! `set_rows`, `set_diff` or `set_note`. Every change to the repository asks `y/n` first.

use std::hash::{Hash, Hasher};
use std::path::PathBuf;

use crossterm::event::{KeyCode, KeyEvent};
use nexo_core::worktree::TreeInfo;
use ratatui::text::{Line, Span};

use crate::modal::ModalOut;
use crate::render::wrap::{truncate, width};
use crate::theme::Theme;

/// Work for the app's git thread.
#[derive(Debug, Clone, PartialEq)]
pub enum Job {
    /// Read the list again.
    List,
    /// The changes of a checkout.
    Diff(PathBuf),
    /// Merge a branch into the current one.
    Merge(String),
    /// Remove a clean checkout.
    Remove(PathBuf),
    /// Forget the records of folders that are gone.
    Prune,
}

#[derive(Debug, Clone, PartialEq)]
enum Ask {
    Merge,
    Remove,
    Prune,
}

#[derive(Debug, Clone)]
pub struct WorktreeView {
    rows: Vec<TreeInfo>,
    loaded: bool,
    selected: usize,
    ask: Option<Ask>,
    job: Option<Job>,
    busy: bool,
    diff: Option<String>,
    note: Option<String>,
    pub scroll: usize,
}

impl WorktreeView {
    /// An empty window that asks for the list.
    pub fn open() -> WorktreeView {
        WorktreeView {
            rows: Vec::new(),
            loaded: false,
            selected: 0,
            ask: None,
            job: Some(Job::List),
            busy: true,
            diff: None,
            note: None,
            scroll: 0,
        }
    }

    /// A window with its rows already read.
    pub fn from_rows(rows: Vec<TreeInfo>) -> WorktreeView {
        let mut v = WorktreeView::open();
        v.job = None;
        v.set_rows(rows);
        v
    }

    pub fn set_rows(&mut self, rows: Vec<TreeInfo>) {
        self.rows = rows;
        self.loaded = true;
        self.busy = false;
        self.selected = self.selected.min(self.rows.len().saturating_sub(1));
    }

    pub fn set_diff(&mut self, text: String) {
        self.busy = false;
        self.diff = Some(if text.is_empty() { "no changes".to_string() } else { text });
        self.scroll = 0;
    }

    /// What a job said: shown at the top of the list.
    pub fn set_note(&mut self, text: String) {
        self.busy = false;
        self.note = Some(text);
    }

    /// The work the view asked for, handed over once.
    pub fn take_job(&mut self) -> Option<Job> {
        let job = self.job.take();
        if job.is_some() {
            self.busy = true;
        }
        job
    }

    fn current(&self) -> Option<&TreeInfo> {
        self.rows.get(self.selected)
    }

    pub(crate) fn size_hash(&self, h: &mut impl Hasher) {
        (13u8, self.diff.is_some()).hash(h);
    }

    pub fn key(&mut self, key: KeyEvent) -> ModalOut {
        if let Some(ask) = self.ask.take() {
            if matches!(key.code, KeyCode::Char('y') | KeyCode::Char('Y')) {
                self.job = match ask {
                    Ask::Merge => self.current().map(|t| Job::Merge(t.branch.clone())),
                    Ask::Remove => self.current().map(|t| Job::Remove(t.path.clone())),
                    Ask::Prune => Some(Job::Prune),
                };
            }
            return ModalOut::Nothing;
        }
        if self.diff.is_some() {
            match key.code {
                KeyCode::Esc | KeyCode::Char('q') | KeyCode::Left => self.diff = None,
                KeyCode::Up | KeyCode::Char('k') => self.scroll_by(-1),
                KeyCode::Down | KeyCode::Char('j') => self.scroll_by(1),
                _ => {}
            }
            return ModalOut::Nothing;
        }
        self.note = None;
        match key.code {
            KeyCode::Esc | KeyCode::Char('q') => return ModalOut::Close,
            KeyCode::Up | KeyCode::Char('k') => self.scroll_by(-1),
            KeyCode::Down | KeyCode::Char('j') => self.scroll_by(1),
            KeyCode::Enter => {
                if let Some(t) = self.current() {
                    self.job = Some(Job::Diff(t.path.clone()));
                }
            }
            KeyCode::Char('m') => match self.current() {
                Some(t) if t.main || t.branch.is_empty() => {
                    self.note = Some("the main checkout is already the current branch".to_string())
                }
                Some(t) if !t.dirty.is_empty() => {
                    self.note = Some(
                        "this checkout has uncommitted changes; commit them first, they are not merged".to_string(),
                    )
                }
                Some(_) => self.ask = Some(Ask::Merge),
                None => {}
            },
            KeyCode::Char('d') => match self.current() {
                Some(t) if t.main => self.note = Some("the main checkout is never removed".to_string()),
                Some(t) if !t.dirty.is_empty() => {
                    let files: Vec<String> = t.dirty.iter().map(|l| l.trim().to_string()).collect();
                    self.note = Some(format!(
                        "not removed: {} changed file(s) would be lost ({}). Commit or discard them first",
                        files.len(),
                        files.join(", ")
                    ));
                }
                Some(_) => self.ask = Some(Ask::Remove),
                None => {}
            },
            KeyCode::Char('p') => self.ask = Some(Ask::Prune),
            KeyCode::Char('r') => self.job = Some(Job::List),
            _ => {}
        }
        ModalOut::Nothing
    }

    pub(crate) fn scroll_by(&mut self, delta: i32) {
        if self.diff.is_some() {
            self.scroll = (self.scroll as i32 + delta).max(0) as usize;
        } else if !self.rows.is_empty() {
            self.selected = (self.selected as i32 + delta).rem_euclid(self.rows.len() as i32) as usize;
        }
    }

    /// The title, the lines and the line of the selected row.
    pub(crate) fn modal_body(&self, inner_w: usize, theme: &Theme) -> (String, Vec<Line<'static>>, usize) {
        let w = inner_w.max(20);
        if let Some(diff) = &self.diff {
            let name = self.current().map(|t| t.path.display().to_string()).unwrap_or_default();
            let lines = diff.lines().map(|l| Line::from(truncate(l, w))).collect();
            return (format!(" changes · {} ", truncate(&name, 30)), lines, 0);
        }
        let mut lines = Vec::new();
        if let Some(ask) = &self.ask {
            let what = match (ask, self.current()) {
                (Ask::Merge, Some(t)) => format!("merge {} into the current branch? y/n", t.branch),
                (Ask::Remove, Some(t)) => format!("remove {}? y/n", t.path.display()),
                (Ask::Prune, _) => "forget worktrees whose folder is gone? y/n".to_string(),
                _ => String::new(),
            };
            lines.push(Line::from(Span::styled(truncate(&what, w), theme.bold(theme.warn))));
        } else if let Some(note) = &self.note {
            lines.push(Line::from(Span::styled(truncate(note, w * 3), theme.style(theme.warn))));
        } else if self.busy {
            lines.push(Line::from(Span::styled("working…", theme.dim())));
        }
        let head = lines.len();
        if self.rows.is_empty() {
            let text = if self.loaded { "no worktrees here" } else { "reading worktrees…" };
            lines.push(Line::from(Span::styled(text, theme.dim())));
        }
        for (i, t) in self.rows.iter().enumerate() {
            let state = if t.dirty.is_empty() { "clean".to_string() } else { format!("dirty {}", t.dirty.len()) };
            let sync = if t.main { "main".to_string() } else { format!("↑{} ↓{}", t.ahead, t.behind) };
            let tail = format!("{state} · {sync}");
            let branch = if t.branch.is_empty() { "(detached)" } else { t.branch.as_str() };
            let left = format!(" {branch}  {}", t.path.display());
            let room = w.saturating_sub(width(&tail) + 2);
            let left = truncate(&left, room.max(8));
            let pad = w.saturating_sub(width(&left) + width(&tail) + 1);
            let style = if i == self.selected {
                crate::modal::tone::selected_style(theme)
            } else {
                ratatui::style::Style::default()
            };
            lines.push(Line::from(vec![
                Span::styled(left, style),
                Span::styled(" ".repeat(pad), style),
                Span::styled(format!("{tail} "), style),
            ]));
        }
        lines.push(Line::from(""));
        lines.push(Line::from(Span::styled(
            "Enter changes · m merge · d remove · p prune · r reload · Esc close",
            theme.dim(),
        )));
        (" worktrees ".to_string(), lines, head + self.selected)
    }

    /// Keep the selected row in sight.
    pub(crate) fn modal_scroll(&mut self, at: usize, body_h: usize, body_len: usize) -> usize {
        if self.diff.is_none() && body_h > 0 {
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

#[cfg(test)]
mod tests {
    use super::*;
    use crossterm::event::KeyModifiers;

    fn tree(branch: &str, dirty: usize, main: bool) -> TreeInfo {
        TreeInfo {
            path: PathBuf::from(format!("/r/{branch}")),
            branch: branch.to_string(),
            main,
            dirty: (0..dirty).map(|i| format!(" M f{i}.rs")).collect(),
            ahead: 2,
            behind: 1,
        }
    }

    fn press(v: &mut WorktreeView, c: char) {
        v.key(KeyEvent::new(KeyCode::Char(c), KeyModifiers::NONE));
    }

    fn text(v: &WorktreeView) -> String {
        let (_, lines, _) = v.modal_body(80, &Theme::dark());
        lines
            .iter()
            .map(|l| l.spans.iter().map(|s| s.content.as_ref()).collect::<String>())
            .collect::<Vec<_>>()
            .join("\n")
    }

    fn view() -> WorktreeView {
        WorktreeView::from_rows(vec![tree("main", 0, true), tree("nexo/a", 0, false), tree("nexo/b", 2, false)])
    }

    #[test]
    fn rows_show_state_and_counts() {
        let v = view();
        let t0 = std::time::Instant::now();
        let s = text(&v);
        eprintln!("WORKTREE view draw: {} us", t0.elapsed().as_micros());
        assert!(s.contains("nexo/a") && s.contains("clean") && s.contains("↑2 ↓1"), "{s}");
        assert!(s.contains("dirty 2"), "{s}");
    }

    #[test]
    fn merge_waits_for_yes() {
        let mut v = view();
        v.scroll_by(1);
        press(&mut v, 'm');
        assert!(v.take_job().is_none());
        assert!(text(&v).contains("merge nexo/a"));
        press(&mut v, 'n');
        assert!(v.take_job().is_none());
        press(&mut v, 'm');
        press(&mut v, 'y');
        assert_eq!(v.take_job(), Some(Job::Merge("nexo/a".into())));
    }

    #[test]
    fn remove_asks_then_queues() {
        let mut v = view();
        v.scroll_by(1);
        press(&mut v, 'd');
        press(&mut v, 'y');
        assert_eq!(v.take_job(), Some(Job::Remove(PathBuf::from("/r/nexo/a"))));
    }

    #[test]
    fn a_dirty_tree_is_not_removed() {
        let mut v = view();
        v.scroll_by(2);
        press(&mut v, 'd');
        // Any key clears the note, so it is read before the answer.
        let s = text(&v);
        assert!(s.contains("not removed") && s.contains("f0.rs"), "{s}");
        press(&mut v, 'y');
        assert!(v.take_job().is_none());
    }

    #[test]
    fn the_main_checkout_stays() {
        let mut v = view();
        press(&mut v, 'd');
        assert!(text(&v).contains("never removed"));
        press(&mut v, 'p');
        press(&mut v, 'y');
        assert_eq!(v.take_job(), Some(Job::Prune));
    }

    #[test]
    fn enter_shows_the_changes() {
        let mut v = view();
        v.scroll_by(2);
        v.key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
        assert_eq!(v.take_job(), Some(Job::Diff(PathBuf::from("/r/nexo/b"))));
        v.set_diff("+1 -0 a.rs".into());
        assert!(text(&v).contains("+1 -0 a.rs"));
        v.key(KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE));
        assert!(text(&v).contains("nexo/b"));
    }
}
