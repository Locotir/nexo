//! Append-only ledger of a work run: `<root>/<slug>.ledger.jsonl`, one JSON object per line.
//!
//! It records every plan, claim, report and verdict with the fingerprint of the unit of work, so a
//! closed piece of work is never repeated and the timeline can be drawn without guessing.
//! Writers call [`Ledger::append`] while they hold the store lock; readers need no lock because a
//! line is written with a single `write` in append mode and unreadable lines are skipped.

use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::PathBuf;

use serde::{Deserialize, Serialize};

use super::{clamp_line, now_unix_secs, ProjectStore};

/// Longest `detail` kept on a line.
pub const DETAIL_MAX_CHARS: usize = 300;

/// One line of the ledger.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct LedgerEntry {
    /// Position in the file, starting at 1. Set by [`Ledger::append`].
    #[serde(default)]
    pub seq: u64,
    /// Unix seconds. Set by [`Ledger::append`] when 0.
    #[serde(default)]
    pub at: u64,
    /// Node id; empty for run-level acts (`close`).
    #[serde(default)]
    pub node: String,
    #[serde(default)]
    pub attempt: u8,
    /// `coordinator`, `agent:<run>`, `person` or `system`.
    #[serde(default)]
    pub actor: String,
    /// propose|replan|claim|heartbeat_lost|report|verify_ok|verify_fail|skip|answer|cancel|close|reject
    #[serde(default)]
    pub act: String,
    #[serde(default)]
    pub fingerprint: String,
    #[serde(default)]
    pub detail: String,
}

impl LedgerEntry {
    pub fn new(node: &str, attempt: u8, actor: &str, act: &str, fingerprint: &str, detail: &str) -> Self {
        Self {
            seq: 0,
            at: 0,
            node: node.to_string(),
            attempt,
            actor: actor.to_string(),
            act: act.to_string(),
            fingerprint: fingerprint.to_string(),
            detail: clamp_line(detail, DETAIL_MAX_CHARS),
        }
    }
}

/// Handle to one run's ledger file.
#[derive(Debug, Clone)]
pub struct Ledger {
    path: PathBuf,
}

impl Ledger {
    pub fn open(store: &ProjectStore, slug: &str) -> Self {
        Self { path: store.root().join(format!("{slug}.ledger.jsonl")) }
    }

    pub fn path(&self) -> &std::path::Path {
        &self.path
    }

    /// Append one entry and return it with `seq` and `at` filled in. Errors are returned, but callers
    /// on the hot path may ignore them: the board is the truth, the ledger is its history.
    pub fn append(&self, mut entry: LedgerEntry) -> Result<LedgerEntry, String> {
        if let Some(dir) = self.path.parent() {
            fs::create_dir_all(dir).map_err(|e| format!("could not create ledger dir: {e}"))?;
        }
        entry.seq = self.read().last().map_or(0, |e| e.seq).saturating_add(1);
        if entry.at == 0 {
            entry.at = now_unix_secs();
        }
        let mut line = serde_json::to_string(&entry).map_err(|e| format!("serialize ledger entry: {e}"))?;
        line.push('\n');
        let mut f = OpenOptions::new()
            .create(true)
            .append(true)
            .open(&self.path)
            .map_err(|e| format!("open ledger {}: {e}", self.path.display()))?;
        f.write_all(line.as_bytes()).map_err(|e| format!("write ledger {}: {e}", self.path.display()))?;
        Ok(entry)
    }

    /// Every readable entry, oldest first. A missing file is an empty ledger.
    pub fn read(&self) -> Vec<LedgerEntry> {
        let Ok(raw) = fs::read_to_string(&self.path) else {
            return Vec::new();
        };
        raw.lines().filter_map(|l| serde_json::from_str::<LedgerEntry>(l).ok()).collect()
    }
}
