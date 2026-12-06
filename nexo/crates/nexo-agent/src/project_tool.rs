//! Tools for detached projects:
//! - `project_board`: coordinator tool to inspect/add/update/approve/reject DAG nodes on mounted projects.
//! - `project_knowledge`: coordinator tool to list/search/propose anchored knowledge cards (`rule`, `decision`, `ref`).
//! - `node_report`: mandatory completion-gate tool given ONLY to sub-agent workers bound to a `(project, node_id)`.

use std::sync::{Arc, Mutex};

use nexo_core::projects::{KnowledgeKind, KnowledgeProposal};
use serde_json::Value;

mod board;
mod knowledge;
mod node_report;
#[cfg(test)]
mod tests;

pub use board::ProjectBoardTool;
pub use knowledge::ProjectKnowledgeTool;
pub use node_report::NodeReportTool;

/// Shared mirror of the session's currently mounted project slugs.
pub type MountedProjects = Arc<Mutex<Vec<String>>>;

fn resolve_project(args: &Value, mounted: &MountedProjects) -> Result<String, String> {
    if let Some(slug) = args.get("project").and_then(Value::as_str).map(str::trim).filter(|s| !s.is_empty()) {
        return nexo_core::projects::normalize_slug(slug);
    }
    let list = mounted.lock().unwrap_or_else(|e| e.into_inner()).clone();
    match list.as_slice() {
        [only] => Ok(only.clone()),
        [] => Err("no project mounted; mount one with `/project` or pass `project`".into()),
        many => Err(format!("multiple projects mounted ({}); specify `project`", many.join(", "))),
    }
}

fn parse_proposals(args: &Value) -> Result<Vec<KnowledgeProposal>, String> {
    let Some(val) = args.get("knowledge_proposals") else {
        return Ok(Vec::new());
    };
    let Some(arr) = val.as_array() else {
        return Err("`knowledge_proposals` must be an array".into());
    };
    let mut out = Vec::with_capacity(arr.len());
    for item in arr {
        let kind_str = item.get("kind").and_then(Value::as_str).unwrap_or("ref");
        let kind = KnowledgeKind::parse(kind_str)
            .ok_or_else(|| format!("invalid knowledge kind {kind_str:?}: expected rule, decision, or ref"))?;
        let title = item.get("title").and_then(Value::as_str).unwrap_or("").trim().to_string();
        let body = item.get("body").and_then(Value::as_str).unwrap_or("").trim().to_string();
        if title.is_empty() || body.is_empty() {
            return Err("each knowledge proposal requires non-empty `title` and `body`".into());
        }
        let tags = item
            .get("tags")
            .and_then(Value::as_array)
            .map(|a| a.iter().filter_map(|v| v.as_str().map(str::to_string)).collect())
            .unwrap_or_default();
        let supersedes =
            item.get("supersedes").and_then(Value::as_str).map(str::trim).filter(|s| !s.is_empty()).map(str::to_string);
        out.push(KnowledgeProposal { kind, title, body, tags, supersedes });
    }
    Ok(out)
}
