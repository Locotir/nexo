//! What the stub of a failed shell output keeps: its exit code and the first line that looks like the error.
//!
//! Both are read once, when the output is indexed, and stored with it, so the stub is the same text every time it
//! is built and a stub the model has seen never changes (the cache prefix stays put). A successful output keeps
//! the plain stub.

use std::sync::LazyLock;

use regex::Regex;
use serde::{Deserialize, Serialize};

use super::state::{clip_chars, looks_like_failure};
use crate::tools::Kind;

/// The longest error line a stub carries, in characters.
const HEADLINE_CHARS: usize = 100;
/// Lines looked at for the error line.
const SCAN_HEAD: usize = 300;
/// Lines looked at from the end of a long output (a traceback names its error last).
const SCAN_TAIL: usize = 100;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct ShellFail {
    pub(crate) exit: Option<i64>,
    pub(crate) line: Option<String>,
}

impl ShellFail {
    /// The part of the stub after the reason: `: "error[E0433]: failed to resolve"`, or nothing.
    pub(crate) fn describe(&self) -> String {
        self.line.as_ref().map(|l| format!(": \"{l}\"")).unwrap_or_default()
    }
}

/// Where the exit code is written, most specific first. The last match of the first pattern that matches wins.
const EXIT_PATTERNS: [&str; 3] = [
    r"\[exit code:?[ \t]*(-?\d+)\]",
    r"(?i)\(exit status:? (-?\d+)\)|\bexit status:? (-?\d+)|\bexited with (?:exit )?(?:status|code) (-?\d+)",
    r"(?i)\bexit code:? (-?\d+)|\(exit (-?\d+)\)|\bdone \(exit (-?\d+)\)",
];

/// Lines that name the error, best first. The first line of the output that matches the first pattern that
/// matches anywhere is the one kept.
const ERROR_PATTERNS: [&str; 9] = [
    r"^error(\[E\d+\])?:",
    r"^(?:\w+\.)*\w*(?:Error|Exception)\b:?",
    r"panicked at",
    r"\bFAILED\b|\bFAIL\b|^--- FAIL",
    r"(?i)\bfatal:",
    r"(?i)command not found|no such file|permission denied|cannot |could not |not found",
    r"(?i)\berror\b",
    r"(?i)\bfailed\b",
    r"(?i)\bexit status\b",
];

static EXITS: LazyLock<Vec<Regex>> = LazyLock::new(|| EXIT_PATTERNS.iter().map(|p| Regex::new(p).unwrap()).collect());
static ERRORS: LazyLock<Vec<Regex>> = LazyLock::new(|| ERROR_PATTERNS.iter().map(|p| Regex::new(p).unwrap()).collect());

fn exit_code(body: &str) -> Option<i64> {
    // the end of the output first, then the rest, capped so a huge log is not scanned whole
    let tail_from = body.len().saturating_sub(600);
    let mut cut = tail_from;
    while !body.is_char_boundary(cut) {
        cut += 1;
    }
    for hay in [&body[cut..], body] {
        for re in EXITS.iter() {
            if let Some(c) = re.captures_iter(hay).last() {
                if let Some(n) = c.iter().skip(1).flatten().next().and_then(|m| m.as_str().parse().ok()) {
                    return Some(n);
                }
            }
        }
    }
    None
}

fn is_exit_marker(l: &str) -> bool {
    let t = l.trim();
    t.starts_with("[exit code") && t.ends_with(']')
}

fn error_line(body: &str) -> Option<String> {
    let all: Vec<&str> = body.lines().map(str::trim).filter(|l| !l.is_empty() && !is_exit_marker(l)).collect();
    let lines: Vec<&str> = if all.len() > SCAN_HEAD + SCAN_TAIL {
        all[..SCAN_HEAD].iter().chain(&all[all.len() - SCAN_TAIL..]).copied().collect()
    } else {
        all
    };
    for re in ERRORS.iter() {
        if let Some(l) = lines.iter().find(|l| re.is_match(l)) {
            return Some(tidy(l));
        }
    }
    None
}

fn tidy(l: &str) -> String {
    clip_chars(&l.replace('"', "'").split_whitespace().collect::<Vec<_>>().join(" "), HEADLINE_CHARS)
}

/// The exit code and error line of a failed shell output; `None` for any other result and for a success
/// (an exit code of 0 is a success whatever the text says).
pub(crate) fn shell_fail(kind: Kind, is_error: bool, body: &str) -> Option<ShellFail> {
    if kind != Kind::Exec {
        return None;
    }
    let exit = exit_code(body);
    let failed = match exit {
        Some(0) => is_error,
        Some(_) => true,
        None => looks_like_failure(kind, is_error, body),
    };
    failed.then(|| ShellFail { exit: exit.filter(|c| *c != 0), line: error_line(body) })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_failed_build_keeps_its_exit_code_and_first_error() {
        let body = "   Compiling x v0.1.0\nerror[E0433]: failed to resolve: use of undeclared crate `foo`\n --> src/lib.rs:3:5\n\n[exit code 101]";
        let f = shell_fail(Kind::Exec, false, body).unwrap();
        assert_eq!(f.exit, Some(101));
        assert_eq!(f.describe(), ": \"error[E0433]: failed to resolve: use of undeclared crate `foo`\"");
    }

    #[test]
    fn a_traceback_gives_its_error_line_and_a_success_gives_nothing() {
        let body = "Traceback (most recent call last):\n  File \"a.py\", line 1\nValueError: bad \"x\"\n[exit code 1]";
        let f = shell_fail(Kind::Exec, false, body).unwrap();
        assert_eq!((f.exit, f.line.as_deref()), (Some(1), Some("ValueError: bad 'x'")));
        assert!(shell_fail(Kind::Exec, false, "error: this is only text\n[exit code 0]").is_none());
        assert!(shell_fail(Kind::Exec, false, "all good").is_none());
        assert!(shell_fail(Kind::Read, true, "error: x").is_none());
    }

    #[test]
    fn the_line_is_capped_and_the_quote_marks_are_gone() {
        let body = format!("error: {}\n[exit code 2]", "y".repeat(300));
        let f = shell_fail(Kind::Exec, false, &body).unwrap();
        assert!(f.line.as_ref().unwrap().chars().count() <= HEADLINE_CHARS);
        assert_eq!(f.exit, Some(2));
    }
}
