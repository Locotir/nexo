//! Local goal/todo events projected onto the project board, without a model request.
use std::path::PathBuf;

use nexo_core::projects::store::NodeUpsert;
use nexo_core::projects::{NodeStatus, ProjectStore};
use nexo_core::tool::{TodoItem, TodoStatus};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Binding {
    pub session: String,
    pub started_ms: i64,
    pub goal: String,
    pub project: String,
    pub node: String,
    #[serde(default)]
    pub automatic: bool,
}

#[derive(Clone)]
pub(crate) enum Event {
    Working,
    Waiting(String),
    Paused,
    Done(String),
    Cleared,
    Todo(Vec<TodoItem>),
}

/// The only event-to-board mapping. Empty asks explicitly remove an earlier waiting reason.
fn patch(event: &Event) -> NodeUpsert {
    let mut patch = NodeUpsert::default();
    match event {
        Event::Working => {
            patch.status = Some(NodeStatus::Working);
            patch.waiting_ask = Some(String::new());
        }
        Event::Waiting(ask) => {
            patch.status = Some(NodeStatus::Waiting);
            patch.waiting_ask = Some(ask.clone());
        }
        Event::Paused => {
            patch.status = Some(NodeStatus::Waiting);
            patch.waiting_ask = Some("paused".into());
        }
        Event::Done(text) => {
            patch.status = Some(NodeStatus::Done);
            patch.progress = Some(100);
            patch.summary = Some(line(text, 140));
            patch.waiting_ask = Some(String::new());
        }
        Event::Cleared => {
            patch.status = Some(NodeStatus::Todo);
            patch.waiting_ask = Some(String::new());
        }
        Event::Todo(items) => {
            let done = items.iter().filter(|i| i.status == TodoStatus::Done).count();
            patch.progress = Some(if items.is_empty() { 0 } else { (done * 100 / items.len()) as u8 });
            let active =
                items.iter().find(|i| i.status == TodoStatus::InProgress).map(|i| i.text.as_str()).unwrap_or("");
            patch.summary = Some(line(&format!("{done}/{}: {active}", items.len()), 140));
        }
    }
    patch
}

fn line(text: &str, limit: usize) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ").chars().take(limit).collect()
}

pub(crate) struct Request {
    pub session: String,
    pub started_ms: i64,
    pub goal: String,
    pub cwd: PathBuf,
    pub mounted: Vec<String>,
    pub auto_mount_disabled: bool,
    pub binding: Option<Binding>,
    pub event: Event,
}

impl Request {
    pub fn matches(&self, binding: &Binding) -> bool {
        self.session == binding.session && self.started_ms == binding.started_ms && self.goal == binding.goal
    }
}

/// Runs only on the blocking pool; the caller serializes events so rapid transitions cannot race.
pub(crate) fn apply(
    store: &ProjectStore,
    req: &Request,
    previous: Option<&Binding>,
) -> Result<Option<Binding>, String> {
    let binding = previous.filter(|b| req.matches(b)).or_else(|| req.binding.as_ref().filter(|b| req.matches(b)));
    let project = match req.mounted.first() {
        Some(slug) => slug.clone(),
        None if req.auto_mount_disabled => return Ok(None),
        None => {
            let root = req.cwd.ancestors().find(|p| p.join(".git").exists()).unwrap_or(&req.cwd);
            let name = root.file_name().and_then(|s| s.to_str()).unwrap_or("project");
            let slug: String = name
                .chars()
                .map(|c| if c.is_ascii_alphanumeric() || matches!(c, '-' | '_') { c.to_ascii_lowercase() } else { '-' })
                .take(64)
                .collect();
            let slug = if slug.trim_matches('-').is_empty() { "project".to_string() } else { slug };
            let slug = nexo_core::projects::normalize_slug(&slug)?;
            if store.load(&slug).is_err() {
                // A concurrent session may have created it after our read.
                if let Err(e) = store.create_project(&slug, name, "") {
                    if store.load(&slug).is_err() {
                        return Err(e);
                    }
                }
            }
            slug
        }
    };
    // A goal remains one node even when another project is mounted while it runs.
    let mut update = patch(&req.event);
    let (project, node) = if let Some(binding) = binding {
        update.id = Some(binding.node.clone());
        let node = store.upsert_node(&binding.project, update)?;
        (binding.project.clone(), node)
    } else {
        update.title = Some(req.goal.lines().next().unwrap_or(&req.goal).chars().take(80).collect());
        let node = store.create_goal_node(&project, update)?;
        (project, node)
    };
    Ok(Some(Binding {
        session: req.session.clone(),
        started_ms: req.started_ms,
        goal: req.goal.clone(),
        automatic: binding.map_or_else(
            || req.mounted.is_empty() || req.binding.as_ref().is_some_and(|b| b.automatic && b.project == project),
            |b| b.automatic,
        ),
        project,
        node: node.id,
    }))
}

#[cfg(test)]
mod tests;
