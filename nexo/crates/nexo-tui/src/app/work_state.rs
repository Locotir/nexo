//! Work runs the interface knows of (planned with the `work` tool): the chip and the `/work` command.

use super::*;

pub(super) type WorkInbox = std::sync::Arc<std::sync::Mutex<Vec<(String, u64, Option<nexo_core::projects::Project>)>>>;

/// One work run, as the agent last told it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WorkRun {
    pub slug: String,
    pub title: String,
    pub done: u16,
    pub total: u16,
    /// The board's event sequence at the last change.
    pub seq: u64,
}

/// What `/work <text>` asks for.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum WorkForm {
    /// `resume`, `pause` or `stop`, with the slug when one was given.
    Control(&'static str, Option<String>),
    /// Anything else is the objective of a new run.
    Start(String),
}

/// Reads the text after `/work`: a control word alone or with one slug, else an objective.
pub(crate) fn work_form(text: &str) -> WorkForm {
    let words: Vec<&str> = text.split_whitespace().collect();
    let action = match words.first().map(|w| w.to_ascii_lowercase()).as_deref() {
        Some("resume") => Some("resume"),
        Some("pause") => Some("pause"),
        Some("stop") => Some("stop"),
        _ => None,
    };
    match (action, words.len()) {
        (Some(a), 1) => WorkForm::Control(a, None),
        (Some(a), 2) => WorkForm::Control(a, Some(words[1].to_string())),
        _ => WorkForm::Start(text.trim().to_string()),
    }
}

impl App {
    /// A run the agent offers to resume, or whose numbers changed.
    pub(super) fn note_work_run(&mut self, run: WorkRun) {
        match self.work_runs.iter_mut().find(|r| r.slug == run.slug) {
            Some(r) if run.seq >= r.seq => *r = run,
            Some(_) => return,
            None => self.work_runs.push(run),
        }
        self.dirty = true;
    }

    /// Schedule the changed board's read without blocking the interface.
    pub(super) fn refresh_work_run(&mut self, slug: &str, seq: u64) {
        self.refresh_work_run_from(nexo_core::projects::ProjectStore::open_default(), slug, seq);
    }

    pub(super) fn refresh_work_run_from(&mut self, store: nexo_core::projects::ProjectStore, slug: &str, seq: u64) {
        let Some(run) = self.work_runs.iter_mut().find(|r| r.slug == slug) else { return };
        if seq < run.seq {
            return;
        }
        run.seq = seq;
        let slug = slug.to_string();
        let inbox = self.work_inbox.clone();
        let read = move || {
            let project = store.load(&slug).ok().filter(|p| !p.archived);
            inbox.lock().unwrap_or_else(|e| e.into_inner()).push((slug, seq, project));
        };
        if let Ok(runtime) = tokio::runtime::Handle::try_current() {
            runtime.spawn_blocking(read);
        } else {
            std::thread::spawn(read);
        }
    }

    pub(super) fn poll_work_runs(&mut self) {
        let done = std::mem::take(&mut *self.work_inbox.lock().unwrap_or_else(|e| e.into_inner()));
        for (slug, seq, project) in done {
            let Some(i) = self.work_runs.iter().position(|r| r.slug == slug && r.seq == seq) else { continue };
            match project {
                Some(p) if p.work.as_ref().is_some_and(|w| w.state.is_live()) => {
                    let r = &mut self.work_runs[i];
                    r.total = p.nodes.len().min(u16::MAX as usize) as u16;
                    r.done = p.nodes.iter().filter(|n| n.status.is_resolved()).count().min(u16::MAX as usize) as u16;
                    r.title = p.title;
                }
                _ => {
                    self.work_runs.remove(i);
                }
            }
            self.dirty = true;
        }
    }

    /// The text of the status-line chip of a run: `work <title> done/total`.
    pub(crate) fn work_chip_text(r: &WorkRun) -> String {
        let title = if r.title.is_empty() { r.slug.as_str() } else { r.title.as_str() };
        if r.total == 0 {
            format!("work {title}")
        } else {
            format!("work {title} {}/{}", r.done, r.total)
        }
    }

    /// `/work`: no text opens the graph view; a control word controls a run; anything else starts one.
    pub(super) fn work_command(&mut self, arg: Option<&str>) {
        let Some(text) = arg.map(str::trim).filter(|t| !t.is_empty()) else {
            self.open_work_view();
            return;
        };
        match work_form(text) {
            WorkForm::Start(objective) => self.send(AgentCommand::WorkStart { objective }),
            WorkForm::Control(action, slug) => {
                let slug = match slug {
                    Some(s) => s,
                    None => match self.work_runs.as_slice() {
                        [one] => one.slug.clone(),
                        [] => {
                            self.notice(Level::Warn, format!("work {action}: no run to {action}"));
                            return;
                        }
                        many => {
                            let names: Vec<&str> = many.iter().map(|r| r.slug.as_str()).collect();
                            self.notice(
                                Level::Warn,
                                format!("work {action}: which run? /work {action} <{}>", names.join("|")),
                            );
                            return;
                        }
                    },
                };
                self.send(AgentCommand::WorkControl { slug, action: action.to_string() });
            }
        }
    }
}
