//! The workflow file: phases of steps, as TOML, and everything checked before anything starts.
//!
//! A workflow is data, not a script: phases run in order, the steps of a phase run together, a step with
//! `each` runs once per item of an earlier step's list, and `votes` runs independent copies of a step. A file
//! that fails any check starts nothing; every problem is reported at once, with its line where there is one.

use std::collections::HashMap;
use std::ops::Range;
use std::path::{Path, PathBuf};

use toml_edit::{Document, Table};

mod read;

pub use read::*;

pub const DEFAULT_PARALLEL: usize = 4;
pub const MAX_PARALLEL: usize = 8;
pub const DEFAULT_AGENTS: usize = 12;
pub const MAX_AGENTS: usize = 50;
pub const DEFAULT_TOKENS: u64 = 400_000;
pub const MAX_VOTES: usize = 5;
/// Items of a list that are taken; the rest are counted in the result, never dropped in silence.
pub const MAX_ITEMS: usize = 50;
pub const MAX_PROMPT: usize = 16 * 1024;
/// The most a workflow file (or the inline text of one) may hold.
pub const MAX_FILE: usize = 64 * 1024;
/// Characters of a phase title and of a description; they reach the question the person answers.
pub const MAX_TITLE: usize = 80;
pub const MAX_DESCRIPTION: usize = 200;
/// How many entries `answers` holds, and the characters of each.
pub const MIN_ANSWERS: usize = 2;
pub const MAX_ANSWERS: usize = 5;
pub const MAX_ANSWER: usize = 24;
/// Problems that are written out; the rest are counted.
pub const MAX_PROBLEMS: usize = 20;

const ROOT_KEYS: &[&str] = &["description", "max_parallel", "max_agents", "max_tokens", "phase"];
const PHASE_KEYS: &[&str] = &["title", "step"];
const STEP_KEYS: &[&str] = &["id", "agent", "model", "prompt", "returns", "each", "votes", "answers"];

/// A workflow, checked.
#[derive(Debug, Clone, PartialEq)]
pub struct Workflow {
    pub name: String,
    pub description: String,
    pub max_parallel: usize,
    pub max_agents: usize,
    pub max_tokens: u64,
    pub phases: Vec<Phase>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Phase {
    pub title: String,
    pub steps: Vec<Step>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Step {
    pub id: String,
    /// A kind the `task` tool knows; none: the task tool's default.
    pub agent: Option<String>,
    pub model: Option<String>,
    pub prompt: String,
    /// `returns = "list"`: the report ends with a JSON array of strings.
    pub list: bool,
    /// The step whose list this one runs once per item of.
    pub each: Option<String>,
    pub votes: usize,
    /// The answers a copy may begin its report with (`votes` above 1); empty: no count line.
    pub answers: Vec<String>,
    /// Where the step starts in the file.
    pub line: Option<usize>,
}

/// One thing wrong with a file.
#[derive(Debug, Clone, PartialEq)]
pub struct Problem {
    pub line: Option<usize>,
    pub text: String,
}

impl std::fmt::Display for Problem {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self.line {
            Some(n) => write!(f, "line {n}: {}", self.text),
            None => f.write_str(&self.text),
        }
    }
}

/// How many sub-agents a workflow starts.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Plan {
    /// Those no list can change: the steps without `each`, a copy each.
    pub certain: usize,
    /// The most it may start: a step with `each` counts `MAX_ITEMS` x votes; never above `max_agents`.
    pub at_most: usize,
}

impl Workflow {
    pub fn plan(&self) -> Plan {
        let (mut certain, mut wide) = (0, 0);
        for s in self.phases.iter().flat_map(|p| &p.steps) {
            if s.each.is_some() {
                wide += MAX_ITEMS * s.votes;
            } else {
                certain += s.votes;
            }
        }
        Plan { certain, at_most: (certain + wide).min(self.max_agents) }
    }

    pub fn step(&self, id: &str) -> Option<(usize, &Step)> {
        self.phases.iter().enumerate().find_map(|(i, p)| p.steps.iter().find(|s| s.id == id).map(|s| (i, s)))
    }

    /// Problems with the kinds of sub-agent the steps name (`kinds`: those the task tool has).
    pub fn check_agents(&self, kinds: &[String]) -> Vec<Problem> {
        let mut out = Vec::new();
        for s in self.phases.iter().flat_map(|p| &p.steps) {
            if let Some(a) = s.agent.as_deref().filter(|a| !kinds.iter().any(|k| k == a)) {
                out.push(Problem {
                    line: s.line,
                    text: format!("step `{}`: no sub-agent kind `{a}`; there are: {}", s.id, kinds.join(", ")),
                });
            }
        }
        out
    }
}

/// A prompt cut into text and the three placeholders there are.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Piece<'a> {
    Text(&'a str),
    Args,
    Item,
    Report(&'a str),
}

/// Cuts `prompt` at its `{{ }}` placeholders. Anything else in double braces is an error, so it never reaches a
/// model as text.
pub fn pieces(prompt: &str) -> Result<Vec<Piece<'_>>, String> {
    let mut out = Vec::new();
    let mut rest = prompt;
    while let Some(i) = rest.find("{{") {
        if i > 0 {
            out.push(Piece::Text(&rest[..i]));
        }
        let after = &rest[i + 2..];
        let Some(j) = after.find("}}") else {
            return Err(
                "a `{{` is never closed; the only placeholders are {{args}}, {{item}} and {{steps.<id>.report}}".into(),
            );
        };
        let name = after[..j].trim();
        out.push(match name {
            "args" => Piece::Args,
            "item" => Piece::Item,
            n => match n.strip_prefix("steps.").and_then(|s| s.strip_suffix(".report")).filter(|s| !s.is_empty()) {
                Some(id) => Piece::Report(id),
                None => {
                    return Err(format!(
                        "unknown placeholder `{{{{{n}}}}}`; the only ones are {{{{args}}}}, {{{{item}}}} and {{{{steps.<id>.report}}}}"
                    ))
                }
            },
        });
        rest = &after[j + 2..];
    }
    if !rest.is_empty() {
        out.push(Piece::Text(rest));
    }
    Ok(out)
}

/// Fills the placeholders of `prompt` in one pass: what a placeholder brings in is never read for placeholders
/// again.
pub fn expand(prompt: &str, args: &str, item: Option<&str>, report: &dyn Fn(&str) -> String) -> String {
    let mut out = String::with_capacity(prompt.len());
    for piece in pieces(prompt).unwrap_or_default() {
        match piece {
            Piece::Text(t) => out.push_str(t),
            Piece::Args => out.push_str(args),
            Piece::Item => out.push_str(item.unwrap_or("")),
            Piece::Report(id) => out.push_str(&report(id)),
        }
    }
    out
}

/// A workflow saved as a file.
#[derive(Debug, Clone)]
pub struct Saved {
    pub name: String,
    pub path: PathBuf,
    pub text: String,
}

/// The saved workflows visible from `cwd`: the person's own, then the project's (which replace those of the
/// same name). A project nobody trusted yet (`nexo config trust`) has its workflows left out, as its agents are.
pub fn saved(cwd: &Path) -> Vec<Saved> {
    saved_from(cwd, &nexo_core::paths::config_dir(), &nexo_core::paths::trusted_projects_file())
}

pub fn saved_from(cwd: &Path, config_dir: &Path, trust_file: &Path) -> Vec<Saved> {
    let mut out: Vec<Saved> = Vec::new();
    for s in nexo_core::compat::sources(cwd, config_dir, trust_file, None, "workflows", None, None) {
        let Ok(rd) = std::fs::read_dir(&s.dir) else { continue };
        let mut files: Vec<PathBuf> =
            rd.flatten().map(|e| e.path()).filter(|p| p.extension().is_some_and(|x| x == "toml")).collect();
        files.sort();
        for f in files {
            let Some(name) = f.file_stem().and_then(|n| n.to_str()).filter(|n| valid_id(n)).map(str::to_string) else {
                continue;
            };
            if std::fs::metadata(&f).map_or(true, |m| m.len() as usize > MAX_FILE) {
                continue;
            }
            let Ok(text) = std::fs::read_to_string(&f) else { continue };
            out.retain(|o| o.name != name);
            out.push(Saved { name, path: f, text });
        }
    }
    out
}

/// The text of the lines of `Problem`s, one per line: the first `MAX_PROBLEMS`, then how many more there are.
pub fn problem_lines(list: &[Problem]) -> String {
    let mut lines: Vec<String> = list.iter().take(MAX_PROBLEMS).map(|p| format!("- {p}")).collect();
    if list.len() > MAX_PROBLEMS {
        lines.push(format!("+{} more", list.len() - MAX_PROBLEMS));
    }
    lines.join("\n")
}

/// What a saved workflow is called in a permission rule: its name and the first 16 bytes (32 hex characters) of
/// the SHA-256 of its bytes (`bugs@<32 hex>`). That is long enough that a project file cannot be padded until its
/// start equals the one in a rule. A changed file, or a project file that replaces the person's own, is another
/// subject, so a rule made for one does not cover the other; a rule with the old 8 hex matches nothing.
pub fn subject(name: &str, text: &str) -> String {
    use sha2::{Digest, Sha256};
    let digest = Sha256::digest(text.as_bytes());
    let hex: String = digest.iter().take(16).map(|b| format!("{b:02x}")).collect();
    format!("{name}@{hex}")
}

#[cfg(test)]
mod tests;
