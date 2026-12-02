//! The verb on the work line: what the agent is doing, in a few concrete words taken from the live tool calls
//! (`Running cargo test`, `Reading 3 files`, `Editing tools.rs`, `Waiting on 2 sub-agents`) instead of one
//! generic word. One table maps a tool's role to its phrase.

use super::*;
use crate::render::blocks::{what_of, Block};
use nexo_core::jobs::JobKind;
use nexo_core::tool::catalog::{role, Role};
use serde_json::Value;

/// The longest phrase, dots not counted.
pub(crate) const CAP: usize = 28;

/// The words the activity line may refine: the plain phases. A special message (a question, a cold server) stays.
const PLAIN: [&str; 7] = ["Thinking", "Reading", "Searching", "Editing", "Running", "Writing", "Waiting"];

/// How a role words itself: what one call says, and what several say. `{}` is the target or the count.
struct Say {
    one: fn(&Value) -> Option<String>,
    many: &'static str,
    plain: &'static str,
}

fn path_of(a: &Value) -> Option<String> {
    let p = ["path", "file_path", "file"].iter().find_map(|k| a.get(k)?.as_str())?;
    p.rsplit('/').next().filter(|s| !s.is_empty()).map(str::to_string)
}

/// `cargo test` out of `cd x && cargo test -p y --lib`: the program and its first plain word.
fn command_of(a: &Value) -> Option<String> {
    if let Some(d) = what_of(a) {
        return Some(d);
    }
    let line = a.get("command")?.as_str()?.lines().next()?.trim();
    let cmd = line.rsplit("&&").next().unwrap_or(line);
    let mut words = cmd.split_whitespace();
    let prog = words.next().map(|p| p.rsplit('/').next().unwrap_or(p))?;
    Some(match words.next().filter(|w| !w.starts_with('-') && !w.starts_with('/')) {
        Some(w) => format!("{prog} {w}"),
        None => prog.to_string(),
    })
}

fn say(r: Role) -> Option<(&'static str, Say)> {
    let none = |_: &Value| None;
    Some(match r {
        Role::Shell => ("Running", Say { one: command_of, many: "Running {} commands", plain: "Running" }),
        Role::ReadFile => ("Reading", Say { one: path_of, many: "Reading {} files", plain: "Reading" }),
        Role::Edit => ("Editing", Say { one: path_of, many: "Editing {} files", plain: "Editing" }),
        Role::FindPattern | Role::FindDir => ("Searching", Say { one: none, many: "Searching", plain: "Searching" }),
        Role::ReadPage | Role::FindWeb => ("Browsing", Say { one: none, many: "Browsing", plain: "Browsing" }),
        Role::Agent => ("Waiting", Say { one: none, many: "Waiting on {} sub-agents", plain: "Waiting" }),
        _ => return None,
    })
}

/// `base` (the plain phase) worded from what runs now; `base` itself when nothing says more.
pub(crate) fn phrase(app: &App, base: &str) -> String {
    if !PLAIN.contains(&base) {
        return base.to_string();
    }
    let start = app.live_scan_from.min(app.blocks.len());
    let live: Vec<(&str, &Value)> = app.blocks[start..]
        .iter()
        .filter(|b| b.is_live())
        .filter_map(|b| match b {
            Block::Tool { name, args, .. } => Some((name.as_str(), args)),
            _ => None,
        })
        .collect();
    let Some(&(name, args)) = live.last() else { return base.to_string() };
    let Some((key, s)) = say(role(name)) else { return base.to_string() };
    let mut n = live.iter().filter(|(nm, _)| say(role(nm)).is_some_and(|(k, _)| k == key)).count();
    if key == "Waiting" {
        let jobs = app.jobs.iter().filter(|j| j.kind == JobKind::Agent && j.status.running()).count();
        n = n.max(jobs);
    }
    let text = match n {
        0 | 1 => (s.one)(args).map_or(s.plain.to_string(), |t| format!("{key} {t}")),
        _ => s.many.replace("{}", &n.to_string()),
    };
    truncate(&text, CAP)
}
