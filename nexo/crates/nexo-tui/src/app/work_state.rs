//! Work runs the interface knows of (planned with the `work` tool): the chip and the `/work` command.

use super::*;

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
            Some(r) => *r = run,
            None => self.work_runs.push(run),
        }
        self.dirty = true;
    }

    /// The board of `slug` changed: read its counts again; a run that is no longer live leaves the chip.
    pub(super) fn refresh_work_run(&mut self, slug: &str, seq: u64) {
        let Some(i) = self.work_runs.iter().position(|r| r.slug == slug) else { return };
        let store = nexo_core::projects::ProjectStore::open_default();
        match store.list_projects(false).into_iter().find(|p| p.slug == slug) {
            Some(p) if p.work.as_ref().is_some_and(|w| w.state.is_live()) => {
                let r = &mut self.work_runs[i];
                r.total = p.nodes.len().min(u16::MAX as usize) as u16;
                r.done = p.nodes.iter().filter(|n| n.status.is_resolved()).count().min(u16::MAX as usize) as u16;
                r.title = p.title.clone();
                r.seq = seq;
            }
            Some(_) | None => {
                self.work_runs.remove(i);
            }
        }
        self.dirty = true;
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
