//! The contracts of nexo. Every other crate is written against what is in
//! here and nothing else: the providers produce [`stream::StreamEvent`]s from
//! a [`provider::ModelRequest`], the tools implement [`tool::Tool`], the
//! agent turns [`agent::AgentCommand`]s into [`agent::AgentEvent`]s, and the
//! user interface only ever sees those events. A crate that needs another
//! crate's *implementation* is wired together in the binary, never here.
//!
//! The one representation of a conversation is [`message::Message`]: the
//! messages-API shape (`role` + `content` blocks) that the context curator
//! in this repository reads and writes, so a curated view travels unchanged
//! to any provider.

pub mod agent;
pub mod auth;
pub mod claims;
pub mod clock;
pub mod compat;
pub mod config;
pub mod env;
pub mod error;
pub mod fast;
pub mod fsmode;
pub mod hash;
pub mod jobs;
pub mod leak;
pub mod mail;
pub mod mailbox;
pub mod managed;
pub mod mcp_json;
pub mod message;
pub mod model_client;
pub mod paths;
pub mod permission;
pub mod plugins;
pub mod pricing;
pub mod problem;
pub mod proc;
pub mod projects;
pub mod provider;
pub mod reach;
pub mod redact;
pub mod secrets;
pub mod seen;
pub mod shell;
pub mod signals;
pub mod skills;
pub mod stream;
pub mod subs;
pub mod team;
pub mod todo;
pub mod tool;
pub mod trust;
pub mod version;
pub mod walk;
pub mod worktree;

/// Edits between two texts in characters: insert, delete or change one character (Levenshtein).
pub fn edit_distance(a: &str, b: &str) -> usize {
    let b: Vec<char> = b.chars().collect();
    let mut row: Vec<usize> = (0..=b.len()).collect();
    for (i, ca) in a.chars().enumerate() {
        let mut prev = row[0];
        row[0] = i + 1;
        for (j, cb) in b.iter().enumerate() {
            let cur = row[j + 1];
            row[j + 1] = (prev + usize::from(ca != *cb)).min(row[j] + 1).min(cur + 1);
            prev = cur;
        }
    }
    row[b.len()]
}

/// `n` and the word, plural unless `n` is one: `count(1, "line")` is "1 line".
pub fn count(n: usize, word: &str) -> String {
    match (n, word.strip_suffix('y')) {
        (1, _) => format!("1 {word}"),
        (_, Some(stem)) => format!("{n} {stem}ies"),
        _ if word.ends_with("ch") || word.ends_with('s') => format!("{n} {word}es"),
        _ => format!("{n} {word}s"),
    }
}

/// True for invisible format, bidirectional override/isolate, and Unicode tag characters commonly
/// abused to hide prompt instructions inside files, skills, or web text. Preserves ZWJ (`U+200D`)
/// so compound emoji remain intact.
pub fn is_invisible_or_bidi(c: char) -> bool {
    matches!(
        c,
        '\u{061C}'
            | '\u{200B}'..='\u{200C}'
            | '\u{200E}'..='\u{200F}'
            | '\u{202A}'..='\u{202E}'
            | '\u{2060}'..='\u{2069}'
            | '\u{FEFF}'
            | '\u{E0000}'..='\u{E007F}'
    )
}

/// Removes invisible format, bidirectional override/isolate, and Unicode tag characters from `text`.
/// Returns `Cow::Borrowed` without allocating when none are present.
pub fn strip_invisible_unicode(text: &str) -> std::borrow::Cow<'_, str> {
    if !text.chars().any(is_invisible_or_bidi) {
        return std::borrow::Cow::Borrowed(text);
    }
    std::borrow::Cow::Owned(text.chars().filter(|&c| !is_invisible_or_bidi(c)).collect())
}

pub use agent::{
    AgentCommand, AgentEvent, CallMark, CellKind, CellState, CommandRx, CommandTx, ContextCell, ContextZone,
    CuratedItem, CuratedKind, CuratedState, CuratorMeter, EventRx, EventTx, GoalState, Level, TurnEnd,
};
pub use config::{Config, ProviderConfig, WebConfig};
pub use error::{is_context_error, ErrorKind, ProviderError};
pub use jobs::{JobInfo, JobKind, JobStatus, Jobs};
pub use message::{ImageSource, Message, Part, Role};
pub use permission::{PermissionDecision, PermissionGate, PermissionMode, PermissionRequest, Question, QuestionOption};
pub use pricing::{LongTier, Pricing};
pub use problem::{says_no_credit, Problem, ProblemCtx};
pub use provider::{
    Effort, EventStream, ModelCheck, ModelInfo, ModelRequest, Protocol, ReasoningConfig, ServerProbe, ToolSpec,
};
pub use stream::{Collector, FinishReason, StreamEvent, Usage};
pub use tool::{
    Compact, ResultRoom, TodoItem, TodoStatus, Tool, ToolContext, ToolDisplay, ToolKind, ToolOutput, ToolProgress,
    ToolSet,
};

#[cfg(test)]
mod count_tests {
    #[test]
    fn plurals() {
        assert_eq!(super::count(1, "line"), "1 line");
        assert_eq!(super::count(0, "line"), "0 lines");
        assert_eq!(super::count(2, "match"), "2 matches");
        assert_eq!(super::count(3, "entry"), "3 entries");
    }

    #[test]
    fn edit_distance_counts_character_edits() {
        use super::edit_distance as d;
        assert_eq!(d("", ""), 0);
        assert_eq!(d("", "abc"), 3);
        assert_eq!(d("abc", ""), 3);
        assert_eq!(d("kitten", "sitting"), 3);
        assert_eq!(d("ab", "ba"), 2);
        assert_eq!(d("héllo", "hello"), 1);
        assert_eq!(d("日本語", "日本"), 1);
    }
}
