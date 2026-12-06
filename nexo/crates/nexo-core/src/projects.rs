//! Detached persistent projects: one live progress DAG (`BoardNode`) plus a lightweight
//! anchored knowledge vault (`KnowledgeEntry`: `rule`, `decision`, `ref`), completely
//! decoupled from ephemeral `nexo` sessions.
//!
//! Sessions mount 0, 1, or N projects via `/project`; sub-agent workers bind to a single
//! `(project, node_id)` with automatic lifecycle transitions, a mandatory completion gate
//! (`node_report`), asynchronous Scribe knowledge consolidation, and RACE-aware bounded
//! context hydration.

pub mod digest;
mod knowledge;
pub mod ledger;
mod node;
mod project;
mod run_meta;
pub mod store;
#[cfg(test)]
mod tests;
pub mod work;
#[cfg(test)]
mod work_tests;

pub use digest::{coordinator_digest, done_before, worker_node_package};
pub use ledger::{Ledger, LedgerEntry};
pub use store::ProjectStore;

pub use knowledge::*;
pub use node::*;
pub use project::*;
pub use run_meta::*;

/// Maximum length of a node summary, short enough for a one-line card.
pub const SUMMARY_MAX_CHARS: usize = 140;
/// Maximum length of a node or project title.
pub const TITLE_MAX_CHARS: usize = 80;
/// Maximum length of a knowledge entry title.
pub const KNOWLEDGE_TITLE_MAX_CHARS: usize = 120;
/// Maximum length of a knowledge entry body.
pub const KNOWLEDGE_BODY_MAX_CHARS: usize = 400;
/// Maximum length of a project goal.
pub const GOAL_MAX_CHARS: usize = 400;

/// Validate a project slug or node ID: 1..=64 ASCII `[a-z0-9_-]` (case-folded to lowercase).
pub fn normalize_slug(raw: &str) -> Result<String, String> {
    let s = raw.trim().to_ascii_lowercase();
    if s.is_empty() || s.len() > 64 {
        return Err("project slug must be 1..=64 characters".into());
    }
    if !s.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-' || b == b'_') {
        return Err(format!("invalid slug {raw:?}: use only letters, digits, '-' or '_'"));
    }
    Ok(s)
}

/// Validate a node or knowledge ID: 1..=64 ASCII `[A-Za-z0-9_.:-]`.
pub fn normalize_id(raw: &str) -> Result<String, String> {
    let s = raw.trim();
    if s.is_empty() || s.len() > 64 {
        return Err("id must be 1..=64 characters".into());
    }
    if !s.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b':')) {
        return Err(format!("invalid id {raw:?}: use only ASCII letters, digits, '-', '_', '.', ':'"));
    }
    Ok(s.to_string())
}

/// Clamp single-line text to `max_chars` cleanly without splitting UTF-8 code points.
pub fn clamp_line(raw: &str, max_chars: usize) -> String {
    let single: String = raw.split_whitespace().collect::<Vec<_>>().join(" ");
    if single.chars().count() <= max_chars {
        single
    } else {
        let head: String = single.chars().take(max_chars.saturating_sub(1)).collect();
        format!("{head}…")
    }
}

/// Clamp multi-line text to `max_chars`.
pub fn clamp_text(raw: &str, max_chars: usize) -> String {
    let trimmed = raw.trim();
    if trimmed.chars().count() <= max_chars {
        trimmed.to_string()
    } else {
        let head: String = trimmed.chars().take(max_chars.saturating_sub(1)).collect();
        format!("{head}…")
    }
}

/// Normalized SHA-256 deduplication key for a knowledge entry (`kind | normalized(title) | normalized(body)`).
pub fn knowledge_dedupe_key(kind: KnowledgeKind, title: &str, body: &str) -> String {
    let norm = |s: &str| s.split_whitespace().map(str::to_ascii_lowercase).collect::<Vec<_>>().join(" ");
    let payload = format!("{}|{}|{}", kind.as_str(), norm(title), norm(body));
    crate::hash::sha256_hex(payload.as_bytes())
}

pub(crate) fn now_unix_secs() -> u64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs())
}
