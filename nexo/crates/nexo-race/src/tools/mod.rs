//! Harness-agnostic classification of tool calls, and the files a shell command writes.

use std::sync::LazyLock;

use serde_json::Value;

use crate::textops::{Caps, Re, I, M, S};

mod debug;
mod read;
#[cfg(test)]
mod tests;
mod write;

pub use debug::*;
pub use read::*;
pub use write::*;

#[derive(Clone, Copy, PartialEq, Eq, Debug, serde::Serialize, serde::Deserialize)]
pub enum Kind {
    Read,
    Write,
    Exec,
    Search,
    Other,
}

const PATH_KEYS: [&str; 7] = ["file_path", "path", "filepath", "filename", "target_file", "file", "notebook_path"];
const CMD_KEYS: [&str; 3] = ["command", "cmd", "script"];

/// The words of a tool name that give its kind, checked in this order. A word counts only as a whole word of
/// the name (split at `_`, `-`, `.`, `:` and case changes), so `get_thread` is not a read nor
/// `list_notifications` a print of a file.
const KIND_WORDS: [(Kind, &[&str]); 4] = [
    (Kind::Write, &["edit", "multiedit", "write", "create", "patch", "replace", "insert", "apply"]),
    (Kind::Read, &["read", "view", "open", "cat", "recall"]),
    (Kind::Search, &["grep", "glob", "search", "find", "list", "ls"]),
    (Kind::Exec, &["bash", "shell", "exec", "execute", "run", "terminal", "command"]),
];
/// What a kind word may be joined to in one word of a name (`readfile`, `listdir`, `runcommand`).
const OBJECT_WORDS: [&str; 11] =
    ["file", "files", "dir", "dirs", "directory", "path", "paths", "command", "cmd", "notebook", "s"];
/// Subcommands of an editor tool that only show a file.
const VIEW_COMMANDS: [&str; 3] = ["view", "read", "show"];

/// The lower-case words of a tool name.
fn name_words(name: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut cur = String::new();
    let mut prev_lower = false;
    for c in name.chars() {
        if !c.is_alphanumeric() {
            out.extend((!cur.is_empty()).then(|| std::mem::take(&mut cur)));
            prev_lower = false;
            continue;
        }
        if c.is_uppercase() && prev_lower {
            out.push(std::mem::take(&mut cur));
        }
        prev_lower = c.is_lowercase() || c.is_ascii_digit();
        cur.extend(c.to_lowercase());
    }
    out.extend((!cur.is_empty()).then_some(cur));
    out
}

/// The kind a tool name gives, or `Other`.
fn name_kind(name: &str) -> Kind {
    let words = name_words(name);
    let has =
        |k: &str| words.iter().any(|w| w == k || w.strip_prefix(k).is_some_and(|rest| OBJECT_WORDS.contains(&rest)));
    // `get_file`, `fetch_file`: a read by its object
    let get_file = words.windows(2).any(|p| matches!(p[0].as_str(), "get" | "fetch") && p[1] == "file");
    for (kind, ws) in KIND_WORDS {
        if ws.iter().any(|w| has(w)) || (kind == Kind::Read && get_file) {
            return kind;
        }
    }
    Kind::Other
}

/// The files a call names: its path, then each entry of a `paths` list, without repeats.
fn files_of(a: &serde_json::Map<String, Value>) -> Vec<String> {
    let one = PATH_KEYS.iter().find_map(|k| a.get(*k).and_then(Value::as_str));
    let many = a.get("paths").and_then(Value::as_array).into_iter().flatten().filter_map(Value::as_str);
    let mut out: Vec<String> = Vec::new();
    for p in one.into_iter().chain(many).filter(|p| !p.is_empty()) {
        if !out.iter().any(|q| q == p) {
            out.push(p.to_string());
        }
    }
    out
}

/// (kind, path, command) of a tool call.
pub fn classify(name: &str, args: Option<&Value>) -> (Kind, Option<String>, Option<String>) {
    let args = args.and_then(Value::as_object);
    let kind = name_kind(name);
    let get = |keys: &[&str]| -> Option<String> {
        let a = args?;
        keys.iter().find_map(|k| a.get(*k).and_then(Value::as_str).map(str::to_string))
    };
    // a call that names several files (`paths`) holds no one file: its output is not any one file's, so it has
    // no path (every file of it would be called stale when one of them is edited)
    let path = match (kind, args.map(files_of).as_deref()) {
        (Kind::Read, Some([_, _, ..])) => None,
        (Kind::Read, Some([one])) => get(&PATH_KEYS).or_else(|| Some(one.clone())),
        _ => get(&PATH_KEYS),
    };
    let command = get(&CMD_KEYS);
    // an editor tool asked to show a file (`{"command": "view", "path": …}`) reads it
    if kind == Kind::Write && command.as_deref().is_some_and(|c| VIEW_COMMANDS.contains(&c)) {
        return (Kind::Read, path, command);
    }
    let kind = if kind == Kind::Other && command.as_deref().is_some_and(|c| !c.is_empty()) { Kind::Exec } else { kind };
    (kind, path, command)
}
