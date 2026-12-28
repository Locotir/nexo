//! Deterministic working state for RACE:
//! - [`FileVersionTable`]: tracks reads, writes, edits, and supersession per normalized path.
//! - [`EntityStateLedger`]: tracks versioned constraints, decisions, corrections, and conflicts
//!   with explicit source message coordinates and authority (`user > tool > assistant`).
//! - [`FailureGuard`]: tracks unresolved tool/command failures in the active turn to prevent
//!   blind retry loops (attacking the ~75-80% repeated-error-while-visible attention bottleneck).

use std::sync::LazyLock;

use regex::Regex;
use serde::{Deserialize, Serialize};

use crate::facts::keys;
use crate::json::est_str;
use crate::ledger::ERROR_MARKS;
use crate::sorted::{FxHashMap, FxHashSet};
use crate::tools::Kind;

const MAX_LEDGER_ENTRIES: usize = 160;
/// Live entries from the person that a trim of the ledger keeps whatever else it drops.
const MAX_PINNED_RULES: usize = 160;
const MAX_FAILURES: usize = 12;
const MAX_VALUE_CHARS: usize = 200;
const MAX_HEADLINE_CHARS: usize = 160;

/// Normalize a file path into a stable lookup key.
pub(crate) fn normalize_path(raw: &str) -> String {
    let mut s = raw.trim().trim_matches(|c| matches!(c, '"' | '\'' | '`')).replace('\\', "/");
    while let Some(rest) = s.strip_prefix("./") {
        s = rest.to_string();
    }
    while s.contains("//") {
        s = s.replace("//", "/");
    }
    s.trim_end_matches('/').to_string()
}

/// Status of a historical read of a file relative to later edits and reads.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ReadStatus {
    /// File was written or edited in a later message `edit_msg`.
    SupersededByEdit(usize),
    /// A surgical edit in a later message `edit_msg` changed the file: the read no longer shows it as it is. The
    /// read is masked when a cut happens anyway, but it is not a reason for a cut and nothing protects it.
    StaleByEdit(usize),
    /// A newer full read of the same file exists at `read_msg`.
    SupersededByRead(usize),
    /// Still the current in-session read of this file.
    Current,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
struct FileSlot {
    /// Latest message that edited OR overwrote this file (used for provenance warnings & active-file protection).
    last_write_msg: Option<usize>,
    /// Latest turn in which this file was edited OR overwritten.
    #[serde(default)]
    last_write_turn: Option<usize>,
    /// Latest message that performed a WHOLE-FILE overwrite (not a surgical partial edit).
    last_full_write_msg: Option<usize>,
    last_whole_read: Option<(usize, usize)>,
    last_any_read: Option<(usize, usize)>,
    /// `(msg_idx, block_idx, partial)` in chronological order.
    reads: Vec<(usize, usize, bool)>,
}

/// Unified per-file version tracker replacing overlapping read/stale/pin tables.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub(crate) struct FileVersionTable {
    files: FxHashMap<String, FileSlot>,
}

impl FileVersionTable {
    pub(crate) fn record_read(&mut self, path: &str, msg: usize, block: usize, partial: bool) {
        let key = normalize_path(path);
        if key.is_empty() {
            return;
        }
        let slot = self.files.entry(key).or_default();
        slot.reads.push((msg, block, partial));
        slot.last_any_read = Some((msg, block));
        if !partial {
            slot.last_whole_read = Some((msg, block));
        }
    }

    /// Record a surgical partial edit/patch (e.g. `edit`, `str_replace`, `apply_patch`).
    /// Keeps the latest read protected as an active file while marking retrieved quotes as modified.
    pub(crate) fn record_edit(&mut self, path: &str, msg: usize, turn: usize) {
        let key = normalize_path(path);
        if key.is_empty() {
            return;
        }
        let slot = self.files.entry(key).or_default();
        slot.last_write_msg = Some(slot.last_write_msg.map_or(msg, |prev| prev.max(msg)));
        slot.last_write_turn = Some(slot.last_write_turn.map_or(turn, |prev| prev.max(turn)));
    }

    /// Record a whole-file overwrite (e.g. `write`, `create_file`, shell redirection `> file`).
    pub(crate) fn record_write(&mut self, path: &str, msg: usize, turn: usize) {
        let key = normalize_path(path);
        if key.is_empty() {
            return;
        }
        let slot = self.files.entry(key).or_default();
        slot.last_write_msg = Some(slot.last_write_msg.map_or(msg, |prev| prev.max(msg)));
        slot.last_write_turn = Some(slot.last_write_turn.map_or(turn, |prev| prev.max(turn)));
        slot.last_full_write_msg = Some(slot.last_full_write_msg.map_or(msg, |prev| prev.max(msg)));
    }

    pub(crate) fn status_of(&self, path: &str, msg: usize, block: usize, partial: bool) -> ReadStatus {
        let key = normalize_path(path);
        let Some(slot) = self.files.get(&key) else {
            return ReadStatus::Current;
        };
        if let Some((rm, rb)) = slot.last_whole_read {
            if rm > msg || (rm == msg && rb > block) {
                return ReadStatus::SupersededByRead(rm);
            }
        }
        if let Some(w) = slot.last_full_write_msg.filter(|&w| w > msg) {
            return ReadStatus::SupersededByEdit(w);
        }
        // a surgical edit after the read leaves what the read showed out of date, but most of it still holds
        if let Some(w) = slot.last_write_msg.filter(|&w| w > msg) {
            return ReadStatus::StaleByEdit(w);
        }
        if partial {
            if let Some((rm, rb)) = slot.last_any_read {
                // Only mark a partial read superseded by a later whole read (handled above);
                // distinct partial ranges can complement each other.
                let _ = (rm, rb);
            }
        }
        ReadStatus::Current
    }

    pub(crate) fn edited_after(&self, path: &str, msg: usize) -> Option<usize> {
        let key = normalize_path(path);
        self.files.get(&key).and_then(|s| s.last_write_msg).filter(|&w| w > msg)
    }

    pub(crate) fn is_active_file(&self, path: &str) -> bool {
        let key = normalize_path(path);
        self.files.get(&key).is_some_and(|s| s.last_write_msg.is_some())
    }

    /// Whether `path` was written or edited recently enough to pin its latest read in Tier 3.
    pub(crate) fn is_recently_edited(
        &self,
        path: &str,
        current_turn: usize,
        last_msg: usize,
        within_turns: usize,
        within_msgs: usize,
    ) -> bool {
        let key = normalize_path(path);
        self.files.get(&key).is_some_and(|s| {
            let msg_ok = s.last_write_msg.is_some_and(|wm| last_msg.saturating_sub(wm) <= within_msgs);
            let turn_ok = s.last_write_turn.is_none_or(|wt| current_turn.saturating_sub(wt) <= within_turns);
            msg_ok && turn_ok
        })
    }
}

/// Source authority for versioned entity state: explicit user instructions outrank tool data,
/// which outranks assistant claims.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub(crate) enum Authority {
    Assistant = 0,
    Tool = 1,
    User = 2,
}

impl Authority {
    pub(crate) fn label(self) -> &'static str {
        match self {
            Authority::User => "user",
            Authority::Tool => "tool",
            Authority::Assistant => "assistant",
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub(crate) struct LedgerEntry {
    pub(crate) entity: String,
    pub(crate) value: String,
    pub(crate) msg: usize,
    pub(crate) authority: Authority,
    pub(crate) keys: Vec<u64>,
    pub(crate) superseded_by: Option<usize>,
    pub(crate) supersedes: Option<usize>,
    pub(crate) conflict_with: Option<(usize, Authority, String)>,
    #[serde(default)]
    pub(crate) carried: bool,
    /// Bi-temporal validity window: turn at which this fact became active.
    #[serde(default)]
    pub(crate) valid_from_turn: usize,
    /// Bi-temporal validity window: turn at which a higher/equal authority superseded this fact.
    #[serde(default)]
    pub(crate) valid_until_turn: Option<usize>,
}

/// An entity and the line that says something of it.
pub(crate) type Fact = (String, String);

/// Versioned ledger of constraints, overrides, decisions, and key-value state with conflict tracking.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub(crate) struct EntityStateLedger {
    entries: Vec<LedgerEntry>,
    /// Index of the current winning entry per canonical entity key.
    active: FxHashMap<String, usize>,
}

static KV_ASSIGN: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)^\s*(?:export\s+)?([A-Za-z_][A-Za-z0-9_.-]{1,40})\s*(?:=|:)\s*([^\s;#][^\n]{0,120})").unwrap()
});
static PORT_FACT: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?i)\b([a-z0-9_-]{2,24}\s+)?port\b[^0-9]{0,20}(\d{2,5})\b").unwrap());
static OVERRIDE_CUE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r"(?i)\b(?:never|always|hard rule|must not|don['’]?t|do not|instead of|rather than|not\s+\d+|decision:|rule:|finding:|correction:|nunca|siempre|no uses?|usa siempre|en vez de)\b",
    )
    .unwrap()
});

pub(crate) fn clip_chars(s: &str, max: usize) -> String {
    let trimmed = s.trim();
    if trimmed.chars().count() <= max {
        trimmed.to_string()
    } else {
        let head: String = trimmed.chars().take(max.saturating_sub(1)).collect();
        format!("{head}…")
    }
}

fn canonical_entity(raw: &str) -> String {
    raw.trim()
        .to_lowercase()
        .chars()
        .map(|c| if c.is_alphanumeric() || matches!(c, '_' | '.' | '/' | '-') { c } else { '_' })
        .collect::<String>()
        .trim_matches('_')
        .to_string()
}

fn extract_entity_for_line(line: &str) -> Option<String> {
    if let Some(c) = PORT_FACT.captures(line) {
        let prefix = c.get(1).map(|m| canonical_entity(m.as_str())).unwrap_or_default();
        let entity = if prefix.is_empty() || matches!(prefix.as_str(), "the" | "a" | "on" | "at" | "el" | "la") {
            "port".to_string()
        } else {
            format!("{prefix}_port")
        };
        return Some(entity);
    }
    if let Some(c) = KV_ASSIGN.captures(line) {
        let lhs = canonical_entity(&c[1]);
        if !lhs.is_empty()
            && !matches!(lhs.as_str(), "note" | "http" | "https" | "error" | "warn" | "info" | "debug" | "todo")
        {
            return Some(lhs);
        }
    }
    if OVERRIDE_CUE.is_match(line) {
        // Pick the most distinctive non-trivial word/identifier on the line as the entity bucket.
        let mut best: Option<&str> = None;
        for tok in line.split(|c: char| !(c.is_alphanumeric() || matches!(c, '_' | '-' | '/' | '.'))) {
            let low = tok.to_lowercase();
            if tok.len() < 4
                || matches!(
                    low.as_str(),
                    "never"
                        | "always"
                        | "rule"
                        | "hard"
                        | "decision"
                        | "finding"
                        | "correction"
                        | "instead"
                        | "rather"
                        | "than"
                        | "must"
                        | "should"
                        | "this"
                        | "that"
                        | "with"
                        | "from"
                        | "repo"
                        | "nunca"
                        | "siempre"
                        | "para"
                        | "como"
                        | "pero"
                )
            {
                continue;
            }
            if best.is_none_or(|b| tok.len() > b.len()) {
                best = Some(tok);
            }
        }
        return best.map(canonical_entity).filter(|s| !s.is_empty());
    }
    None
}

impl EntityStateLedger {
    /// Extract versioned facts/constraints/decisions from a message line-by-line.
    pub(crate) fn ingest_text(&mut self, msg: usize, authority: Authority, text: &str) {
        self.ingest_text_at(msg, 0, authority, text);
    }

    pub(crate) fn ingest_text_at(&mut self, msg: usize, turn: usize, authority: Authority, text: &str) {
        self.take_facts(msg, turn, authority, Self::facts(authority, text));
    }

    pub(crate) fn take_facts(&mut self, msg: usize, turn: usize, authority: Authority, facts: Vec<Fact>) {
        for (entity, value) in facts {
            self.record_at(entity, value, msg, turn, authority);
        }
    }

    pub(crate) fn user_rules_truncated(text: &str) -> bool {
        let facts = Self::facts(Authority::User, text);
        text.lines().map(str::trim).any(|line| {
            (OVERRIDE_CUE.is_match(line) || PORT_FACT.is_match(line) || KV_ASSIGN.is_match(line))
                && !facts.iter().any(|(_, value)| value == line)
        })
    }

    /// The facts/constraints/decisions a text states, read without the ledger.
    pub(crate) fn facts(authority: Authority, text: &str) -> Vec<Fact> {
        // Cap work on giant pastes; standing facts and overrides live in concise lines.
        let max_lines = match authority {
            Authority::User => 40,
            Authority::Assistant => 40,
            Authority::Tool => 60,
        };
        let mut found = Vec::new();
        for raw in text.lines().take(max_lines) {
            if found.len() >= 6 {
                break;
            }
            let line = raw.trim();
            if line.len() < 8 || line.len() > 260 {
                continue;
            }
            // For tool outputs, only accept explicit key=value config/env/port lines to avoid log noise.
            let accept = match authority {
                Authority::Tool => KV_ASSIGN.is_match(line) || PORT_FACT.is_match(line),
                Authority::User | Authority::Assistant => {
                    OVERRIDE_CUE.is_match(line) || PORT_FACT.is_match(line) || KV_ASSIGN.is_match(line)
                }
            };
            if !accept {
                continue;
            }
            let Some(entity) = extract_entity_for_line(line) else { continue };
            found.push((entity, clip_chars(line, MAX_VALUE_CHARS)));
        }
        found
    }

    pub(crate) fn record(&mut self, entity: String, value: String, msg: usize, authority: Authority) {
        self.record_at(entity, value, msg, 0, authority);
    }

    pub(crate) fn record_at(&mut self, entity: String, value: String, msg: usize, turn: usize, authority: Authority) {
        let mut ks = Vec::new();
        keys(&value, &mut ks);
        let mut supersedes = None;
        let conflict_with = None;

        if let Some(&prev_idx) = self.active.get(&entity) {
            let prev = &self.entries[prev_idx];
            if prev.value.eq_ignore_ascii_case(&value) {
                // Exact same value restated: no conflict, just refresh message pointer if newer.
                if msg >= prev.msg && authority >= prev.authority {
                    self.entries[prev_idx].msg = msg;
                    self.entries[prev_idx].authority = authority;
                }
                return;
            }
            if authority >= prev.authority {
                let prev_msg = prev.msg;
                self.entries[prev_idx].superseded_by = Some(msg);
                self.entries[prev_idx].valid_until_turn = Some(turn);
                supersedes = Some(prev_msg);
            } else {
                // Lower-authority source contradicts a higher-authority active directive:
                // keep the higher-authority entry active, but record the explicit conflict so the
                // model sees both sources and never silently trusts the stale/weaker claim.
                self.entries[prev_idx].conflict_with = Some((msg, authority, value));
                return;
            }
        }

        let idx = self.entries.len();
        self.entries.push(LedgerEntry {
            entity: entity.clone(),
            value,
            msg,
            authority,
            keys: ks,
            superseded_by: None,
            supersedes,
            conflict_with,
            carried: false,
            valid_from_turn: turn,
            valid_until_turn: None,
        });
        self.active.insert(entity, idx);

        // Bound total memory if a very long session emits hundreds of assignments.
        if self.entries.len() > MAX_LEDGER_ENTRIES * 2 {
            let keep_from = self.entries.len() - MAX_LEDGER_ENTRIES;
            // what the person laid down outlives the tool facts that fill the ledger: their live entries are
            // pinned (the latest `MAX_PINNED_RULES` of them), only the rest ages out
            let mut pinned = MAX_PINNED_RULES;
            let mut keep = vec![false; self.entries.len()];
            for i in (0..self.entries.len()).rev() {
                let e = &self.entries[i];
                if i >= keep_from {
                    keep[i] = true;
                } else if pinned > 0 && e.authority == Authority::User && e.superseded_by.is_none() {
                    keep[i] = true;
                    pinned -= 1;
                }
            }
            let mut i = 0;
            self.entries.retain(|_| {
                i += 1;
                keep[i - 1]
            });
            self.active.clear();
            for (i, e) in self.entries.iter().enumerate() {
                if e.superseded_by.is_none() {
                    self.active.insert(e.entity.clone(), i);
                }
            }
        }
    }

    /// Render the most relevant active constraints, overrides, and conflicts within `budget_tokens`.
    pub(crate) fn render(
        &self,
        query_keys: &FxHashSet<u64>,
        visible_msgs: &FxHashSet<usize>,
        masked_msgs: &FxHashSet<usize>,
        budget_tokens: i64,
    ) -> Vec<String> {
        if budget_tokens <= 20 || self.active.is_empty() {
            return Vec::new();
        }
        // Score each active entry: conflicts always surface; non-conflict entries only surface
        // when their source is no longer visible verbatim (carried across compaction, evicted,
        // or masked) so visible messages are never echoed redundantly into the ephemeral tail.
        let mut ranked: Vec<(i32, usize, &LedgerEntry)> = self
            .active
            .values()
            .filter_map(|&idx| self.entries.get(idx))
            .filter(|e| e.superseded_by.is_none())
            .filter_map(|e| {
                let is_conflict = e.conflict_with.is_some();
                let match_count =
                    if query_keys.is_empty() { 0 } else { e.keys.iter().filter(|k| query_keys.contains(k)).count() };
                let matches_query = match e.authority {
                    Authority::User => match_count >= 1,
                    Authority::Tool | Authority::Assistant => match_count >= 2,
                };
                let hidden = e.carried || !visible_msgs.contains(&e.msg) || masked_msgs.contains(&e.msg);
                let user_override = e.authority == Authority::User
                    && (e.carried || e.supersedes.is_some() || OVERRIDE_CUE.is_match(&e.value));
                let relevant_conflict = is_conflict && (match_count >= 1 || !visible_msgs.contains(&e.msg));
                if !relevant_conflict && !(hidden && (matches_query || user_override)) {
                    return None;
                }
                let prio = if relevant_conflict {
                    300
                } else if matches_query && e.authority == Authority::User {
                    200
                } else if e.carried {
                    180
                } else if matches_query {
                    150
                } else {
                    100
                };
                Some((prio, e.msg, e))
            })
            .collect();
        ranked.sort_by(|a, b| b.0.cmp(&a.0).then(b.1.cmp(&a.1)).then_with(|| a.2.entity.cmp(&b.2.entity)));

        let mut out = Vec::new();
        let mut used = 0i64;
        for (_, _, e) in ranked {
            let line = if let Some((cm, ca, cv)) = &e.conflict_with {
                format!(
                    "- [CONFLICT m{:05} ({}) vs m{:05} ({})] {}: active=\"{}\" | conflicting=\"{}\"",
                    e.msg + 1,
                    e.authority.label(),
                    cm + 1,
                    ca.label(),
                    e.entity,
                    e.value,
                    clip_chars(cv, 90),
                )
            } else if e.carried {
                format!("- [carried before compaction, {}] {}", e.authority.label(), e.value)
            } else if let Some(old) = e.supersedes {
                format!("- [m{:05}, {}, supersedes m{:05}] {}", e.msg + 1, e.authority.label(), old + 1, e.value,)
            } else {
                format!("- [m{:05}, {}] {}", e.msg + 1, e.authority.label(), e.value)
            };
            let cost = est_str(&line) + 2;
            if used + cost > budget_tokens {
                continue;
            }
            used += cost;
            out.push(line);
        }
        out
    }

    /// Render only rules carried over from an explicit compaction (for views ending on an assistant turn).
    pub(crate) fn render_carried(&self, budget_tokens: i64) -> Vec<String> {
        if budget_tokens <= 20 || self.active.is_empty() {
            return Vec::new();
        }
        let mut items: Vec<&LedgerEntry> = self
            .active_entries()
            .filter(|e| e.superseded_by.is_none() && e.carried && e.authority == Authority::User)
            .collect();
        items.sort_by(|a, b| a.entity.cmp(&b.entity));
        let mut out = Vec::new();
        let mut used = 0i64;
        for e in items {
            let line = format!("- [carried before compaction, {}] {}", e.authority.label(), e.value);
            let cost = est_str(&line) + 2;
            if used + cost > budget_tokens {
                continue;
            }
            used += cost;
            out.push(line);
        }
        out
    }

    pub(crate) fn active_entries(&self) -> impl Iterator<Item = &LedgerEntry> {
        self.active.values().filter_map(|&idx| self.entries.get(idx))
    }

    /// Carry active user rules across explicit compaction, marking them as `carried`.
    pub(crate) fn carried(&self) -> EntityStateLedger {
        let mut next = EntityStateLedger::default();
        for e in self.active_entries() {
            if e.superseded_by.is_none() && e.authority == Authority::User {
                next.record(e.entity.clone(), e.value.clone(), 0, e.authority);
                if let Some(&idx) = next.active.get(&e.entity) {
                    next.entries[idx].carried = true;
                }
            }
        }
        next
    }

    /// Preserve only entries already marked as `carried` from a prior compaction.
    pub(crate) fn carried_only(&self) -> EntityStateLedger {
        let mut next = EntityStateLedger::default();
        for e in self.active_entries() {
            if e.superseded_by.is_none() && e.carried && e.authority == Authority::User {
                next.record(e.entity.clone(), e.value.clone(), 0, e.authority);
                if let Some(&idx) = next.active.get(&e.entity) {
                    next.entries[idx].carried = true;
                }
            }
        }
        next
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub(crate) struct FailureRecord {
    pub(crate) signature: String,
    pub(crate) headline: String,
    pub(crate) first_msg: usize,
    pub(crate) last_msg: usize,
    pub(crate) turn: usize,
    pub(crate) attempts: usize,
    pub(crate) resolved: bool,
}

/// Active-turn failure salience and no-progress loop detector to stop models repeating the same
/// broken or zero-delta call while earlier context is still visible.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub(crate) struct FailureGuard {
    records: Vec<FailureRecord>,
    /// Consecutive identical tool call signature without an intervening file write/edit.
    #[serde(default)]
    last_call_sig: Option<String>,
    #[serde(default)]
    last_call_turn: usize,
    #[serde(default)]
    last_call_msg: usize,
    #[serde(default)]
    last_body_hash: u64,
    #[serde(default)]
    no_progress_streak: usize,
}

static EXIT_NONZERO: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r"(?m)(?:(?i:\bexit(?:ed)?\s+(?:with\s+)?(?:status|code)\s+[1-9]\d*)|(?:\bFAILED\b|\bpanicked at\b|Traceback \(most recent call last\)|error\[[A-Za-z0-9_]+\]))",
    )
    .unwrap()
});

pub(crate) fn looks_like_failure(kind: Kind, is_error: bool, body: &str) -> bool {
    if is_error {
        return true;
    }
    if matches!(kind, Kind::Exec | Kind::Write) {
        let mut cut = body.len().min(8192);
        while !body.is_char_boundary(cut) {
            cut -= 1;
        }
        let sample = &body[..cut];
        return EXIT_NONZERO.is_match(sample) || ERROR_MARKS.is_match(sample);
    }
    false
}

pub(crate) fn extract_error_headline(body: &str) -> String {
    for raw in body.lines().take(120) {
        let l = raw.trim();
        if l.is_empty() {
            continue;
        }
        if EXIT_NONZERO.is_match(l) || ERROR_MARKS.is_match(l) {
            return clip_chars(l, MAX_HEADLINE_CHARS);
        }
    }
    body.lines().find(|l| !l.trim().is_empty()).map(|l| clip_chars(l, MAX_HEADLINE_CHARS)).unwrap_or_default()
}

fn call_signature(tool: &str, path: Option<&str>, command: Option<&str>) -> String {
    if let Some(cmd) = command {
        let short = cmd.split_whitespace().take(6).collect::<Vec<_>>().join(" ");
        format!("{tool}: {}", clip_chars(&short, 72))
    } else if let Some(p) = path {
        format!("{tool}: {}", normalize_path(p))
    } else {
        tool.to_string()
    }
}

impl FailureGuard {
    /// Reset no-progress loop streak when a write/edit mutates repository state.
    pub(crate) fn note_progress(&mut self) {
        self.no_progress_streak = 0;
        self.last_call_sig = None;
        self.last_body_hash = 0;
    }

    /// `failure`: the line that names the failure, when the output looks like one. `body_hash`: 0 for an empty output.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn observe(
        &mut self,
        turn: usize,
        msg: usize,
        tool: &str,
        kind: Kind,
        path: Option<&str>,
        command: Option<&str>,
        is_error: bool,
        body_hash: u64,
        failure: Option<String>,
    ) -> (bool, String, usize, String) {
        let sig = call_signature(tool, path, command);
        let failed = failure.is_some();
        let specific_sig = path.is_some() || command.is_some();

        // Track consecutive identical failing or zero-delta calls (same target path/command and
        // either failing or returning identical output) with no intervening write/edit delta.
        if kind == Kind::Write && !is_error {
            self.note_progress();
        } else if specific_sig
            && self.last_call_sig.as_deref() == Some(sig.as_str())
            && self.last_call_turn == turn
            && (failed || (body_hash != 0 && body_hash == self.last_body_hash))
        {
            self.no_progress_streak += 1;
            self.last_call_msg = msg;
        } else if specific_sig {
            self.last_call_sig = Some(sig.clone());
            self.last_call_turn = turn;
            self.last_call_msg = msg;
            self.last_body_hash = body_hash;
            self.no_progress_streak = 1;
        } else {
            self.note_progress();
        }

        let Some(headline) = failure else {
            // A clean pass on the same signature resolves prior failures and counts as progress.
            let mut resolved_any = false;
            for r in &mut self.records {
                if !r.resolved && r.signature == sig {
                    r.resolved = true;
                    resolved_any = true;
                }
            }
            if resolved_any {
                self.note_progress();
            }
            return (false, sig, 0, String::new());
        };
        let attempts = if let Some(existing) = self.records.iter_mut().find(|r| !r.resolved && r.signature == sig) {
            existing.attempts += 1;
            existing.last_msg = msg;
            existing.turn = turn;
            if !headline.is_empty() {
                existing.headline = headline.clone();
            }
            existing.attempts
        } else {
            self.records.push(FailureRecord {
                signature: sig.clone(),
                headline: headline.clone(),
                first_msg: msg,
                last_msg: msg,
                turn,
                attempts: 1,
                resolved: false,
            });
            if self.records.len() > MAX_FAILURES {
                let excess = self.records.len() - MAX_FAILURES;
                self.records.drain(..excess);
            }
            1
        };
        (true, sig, attempts, headline)
    }

    /// Render recent unresolved failures (plus any >=3 no-progress repetition loop) from the active
    /// turn only (zero bleed across topic switches and no stale tail churn long after moving on).
    pub(crate) fn render(&self, current_turn: usize, last_msg: usize, budget_tokens: i64) -> Vec<String> {
        if budget_tokens <= 20 {
            return Vec::new();
        }
        let mut active: Vec<&FailureRecord> = self
            .records
            .iter()
            .filter(|r| {
                !r.resolved
                    && r.turn == current_turn
                    && last_msg.saturating_sub(r.last_msg) <= if r.attempts >= 2 { 8 } else { 4 }
            })
            .collect();
        // Repeated failures first, then most recent.
        active.sort_by(|a, b| b.attempts.cmp(&a.attempts).then(b.last_msg.cmp(&a.last_msg)));
        let mut out = Vec::new();
        let mut used = 0i64;
        for r in active.into_iter().take(5) {
            let count = if r.attempts > 1 { format!(" (failed ×{})", r.attempts) } else { String::new() };
            let line = format!("- [m{:05}{}] {}: {}", r.last_msg + 1, count, r.signature, r.headline);
            let cost = est_str(&line) + 2;
            if used + cost > budget_tokens {
                break;
            }
            used += cost;
            out.push(line);
        }
        if self.no_progress_streak >= 3
            && self.last_call_turn == current_turn
            && last_msg.saturating_sub(self.last_call_msg) <= 2
        {
            if let Some(sig) = &self.last_call_sig {
                let already = out.iter().any(|l| l.contains(sig.as_str()));
                if !already {
                    let line = format!(
                        "- [loop guard ×{}] {} repeated with no intervening edit; pivot approach",
                        self.no_progress_streak, sig
                    );
                    let cost = est_str(&line) + 2;
                    if used + cost <= budget_tokens {
                        out.push(line);
                    }
                }
            }
        }
        out
    }

    pub(crate) fn unresolved_count(&self, current_turn: usize) -> usize {
        let fails = self.records.iter().filter(|r| !r.resolved && r.turn == current_turn).count();
        let loop_warn = usize::from(self.no_progress_streak >= 3 && self.last_call_turn == current_turn);
        fails + loop_warn
    }

    /// Whether message `msg` holds (or is part of) an unresolved failure in `current_turn`.
    pub(crate) fn is_unresolved_msg(&self, msg: usize, current_turn: usize) -> bool {
        self.records.iter().any(|r| !r.resolved && r.turn == current_turn && msg >= r.first_msg && msg <= r.last_msg)
    }
}

/// Combined deterministic working state owned by RACE.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub(crate) struct WorkingState {
    pub(crate) files: FileVersionTable,
    pub(crate) ledger: EntityStateLedger,
    pub(crate) failures: FailureGuard,
    /// Zone 0 immutable pinned rules, obligations, and negative-memory dead ends.
    #[serde(default)]
    pub(crate) pinned: super::frames::PinnedLedger,
    /// Multi-task frame stack & Nemori subtopic boundary detector.
    #[serde(default)]
    pub(crate) frames: super::frames::TaskFrameStack,
}

#[cfg(test)]
mod audit_tests {
    use super::*;

    #[test]
    fn an_edit_leaves_the_earlier_read_superseded() {
        let mut t = FileVersionTable::default();
        t.record_read("src/a.rs", 1, 0, false);
        t.record_edit("src/a.rs", 3, 0);
        assert_eq!(t.status_of("src/a.rs", 1, 0, false), ReadStatus::StaleByEdit(3));
        t.record_write("src/a.rs", 4, 0);
        assert_eq!(t.status_of("src/a.rs", 1, 0, false), ReadStatus::SupersededByEdit(4));
        t.record_read("src/a.rs", 5, 0, false);
        assert_eq!(t.status_of("src/a.rs", 5, 0, false), ReadStatus::Current);
    }

    #[test]
    fn a_rule_of_the_person_survives_tool_facts_filling_the_ledger() {
        let mut l = EntityStateLedger::default();
        l.record("handlers".into(), "never use unwrap in handlers".into(), 0, Authority::User);
        for i in 1..=900 {
            l.record(format!("k{i}"), format!("k{i}=v{i}"), i, Authority::Tool);
        }
        assert!(l.active_entries().any(|e| e.entity == "handlers"), "the rule was dropped");
        assert!(l.entries.len() <= MAX_LEDGER_ENTRIES * 2 + 1);
    }
}
