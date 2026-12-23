//! Persistent turn-scoped evidence retrieval for RACE:
//! - Indexes raw history blocks (never squeezed/masked copies) via `crate::index::Index`.
//! - Retains retrieved historical evidence across ALL tool rounds of the active turn
//!   (fixing v1's step-2 amnesia where `!step` dropped evidence immediately on round 2).
//! - Runs pinpoint trigger retrieval on tool-result rounds when a failure or new error/symbol
//!   surfaces, pulling relevant earlier masked/evicted context in the same round.

use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use crate::facts::keys;
use crate::index::{Index, Lines, Post, REL_OUT};
use crate::json::{est_str, is_person};
use crate::msg::{get_str, request_words};
use crate::sorted::FxHashSet;
use crate::tools::{classify, Kind};

use super::state::FileVersionTable;

const PROSE_TOKENS: i64 = 400;
const MAX_PINNED_POSTS: usize = 32;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) enum UnitKind {
    User,
    Assistant,
    ToolResult,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub(crate) struct CallMeta {
    pub(crate) call_msg: usize,
    pub(crate) call_block: usize,
    pub(crate) call_id: String,
    pub(crate) path: Option<String>,
    pub(crate) is_read: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub(crate) struct UnitRef {
    pub(crate) msg: usize,
    pub(crate) block: usize,
    pub(crate) kind: UnitKind,
    pub(crate) tokens: i64,
    pub(crate) turn: usize,
    pub(crate) call: Option<CallMeta>,
}

/// Extract raw source text for an indexed unit directly from the host's original message.
pub(crate) fn unit_source(m: &Value, kind: UnitKind, block: usize) -> Option<&str> {
    let content = m.get("content")?;
    match kind {
        UnitKind::User | UnitKind::Assistant => {
            if kind == UnitKind::User && !is_person(m) {
                return None;
            }
            let text = content.as_str().or_else(|| {
                let b = content.as_array()?.get(block)?;
                (get_str(b, "type") == "text").then(|| b.get("text")?.as_str())?
            })?;
            if kind == UnitKind::User && request_words(text).as_ref() != text {
                return None;
            }
            Some(text)
        }
        UnitKind::ToolResult => {
            let b = content.as_array()?.get(block)?;
            if m["role"] != "user" || b["type"] != "tool_result" || b["is_error"] == true {
                return None;
            }
            let c = b.get("content")?;
            c.as_str().or_else(|| match c.as_array()?.as_slice() {
                [one] if one["type"] == "text" => one["text"].as_str(),
                _ => None,
            })
        }
    }
}

/// The keys of what `ingest_message` indexes of a message, by the place of the block (a text alone is block 0).
pub(crate) fn read_lines(m: &Value) -> Vec<Option<Lines>> {
    let role = get_str(m, "role");
    let lines = |kind, block| unit_source(m, kind, block).map(Lines::of);
    match m.get("content") {
        Some(Value::String(_)) => vec![unit_kind(role, "text").and_then(|kind| lines(kind, 0))],
        Some(Value::Array(arr)) => {
            let kinds = arr.iter().map(|b| unit_kind(role, get_str(b, "type")));
            kinds.enumerate().map(|(bi, kind)| lines(kind?, bi)).collect()
        }
        _ => Vec::new(),
    }
}

/// What a block of a message is to the index; `None` for one that is not indexed.
fn unit_kind(role: &str, block_type: &str) -> Option<UnitKind> {
    match (role, block_type) {
        ("user", "text") => Some(UnitKind::User),
        ("assistant", "text") => Some(UnitKind::Assistant),
        ("user", "tool_result") => Some(UnitKind::ToolResult),
        _ => None,
    }
}

/// Verify a strict 1-to-1 bijection between a `tool_result` block and its call in the immediately
/// preceding assistant batch (same strict provenance contract as v1 `relations.rs`).
pub(crate) fn resolve_call_meta(history: &[Value], msg: usize, block: usize) -> Option<CallMeta> {
    let prev_idx = msg.checked_sub(1)?;
    let prev = history.get(prev_idx)?;
    if prev["role"] != "assistant" {
        return None;
    }
    let batch = history.get(msg)?.get("content")?.as_array()?;
    let id = batch.get(block)?.get("tool_use_id")?.as_str().filter(|s| !s.is_empty())?;
    if batch.iter().filter(|b| b["type"] == "tool_result" && b["tool_use_id"].as_str() == Some(id)).take(2).count() != 1
    {
        return None;
    }
    let mut matches = prev
        .get("content")?
        .as_array()?
        .iter()
        .enumerate()
        .filter(|(_, b)| b["type"] == "tool_use" && b["id"].as_str() == Some(id));
    let (bi, call) = matches.next()?;
    if matches.next().is_some() {
        return None;
    }
    let (kind, path, _) = classify(get_str(call, "name"), call.get("input"));
    Some(CallMeta { call_msg: prev_idx, call_block: bi, call_id: id.to_string(), path, is_read: kind == Kind::Read })
}

/// A pinned evidence post with message-index expiry so long tool loops don't re-pay
/// uncached tail miss tokens forever while preserving step-2 / step-3 continuity.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
struct PinnedPost {
    post: Post,
    expires_msg: usize,
}

/// Persistent turn-scoped retrieval engine & evidence set.
#[derive(Clone, Default, Serialize, Deserialize)]
pub(crate) struct TurnEvidence {
    pub(crate) index: Index,
    pub(crate) units: Vec<UnitRef>,
    /// Turn number for which `pinned` was gathered.
    active_turn: usize,
    /// Evidence posts kept alive across near tool rounds of `active_turn` (newest/highest priority first).
    pinned: Vec<PinnedPost>,
    /// Query keys from the current user prompt + active tool failure triggers (for ledger ranking).
    pub(crate) active_query_keys: Vec<u64>,
    /// Unit id of the latest user request.
    latest_ask_unit: Option<usize>,
}

impl TurnEvidence {
    /// Ingest a single new message, whose lines `read_lines` read, into the raw relation index.
    pub(crate) fn ingest_message(&mut self, history: &[Value], mi: usize, turn: usize, lines: &[Option<Lines>]) {
        let Some(m) = history.get(mi) else { return };
        let lines = |block: usize| lines.get(block).and_then(Option::as_ref);
        let role = get_str(m, "role");
        let content = m.get("content");
        let mut new_ask: Option<(usize, String)> = None;

        if let Some(s) = content.and_then(Value::as_str) {
            let Some(kind) = unit_kind(role, "text") else { return };
            let ui = self.units.len();
            let u = UnitRef { msg: mi, block: 0, kind, tokens: est_str(s), turn, call: None };
            if let Some(lines) = lines(0) {
                self.index.add_lines(ui, lines);
            }
            if kind == UnitKind::User && is_person(m) {
                let q = request_words(s);
                if !q.trim().is_empty() {
                    new_ask = Some((ui, q.into_owned()));
                }
            }
            self.units.push(u);
        } else if let Some(arr) = content.and_then(Value::as_array) {
            for (bi, b) in arr.iter().enumerate() {
                let Some(kind) = unit_kind(role, get_str(b, "type")) else { continue };
                let (text_opt, call) = match kind {
                    UnitKind::User | UnitKind::Assistant => (b.get("text").and_then(Value::as_str), None),
                    UnitKind::ToolResult => {
                        let txt = b.get("content").and_then(|c| {
                            c.as_str().or_else(|| match c.as_array()?.as_slice() {
                                [one] if one["type"] == "text" => one["text"].as_str(),
                                _ => None,
                            })
                        });
                        (txt, resolve_call_meta(history, mi, bi))
                    }
                };
                let tokens = text_opt.map_or(0, est_str);
                let ui = self.units.len();
                let u = UnitRef { msg: mi, block: bi, kind, tokens, turn, call };
                if let Some(lines) = lines(bi) {
                    self.index.add_lines(ui, lines);
                }
                if kind == UnitKind::User && is_person(m) {
                    if let Some(t) = text_opt {
                        let q = request_words(t);
                        if !q.trim().is_empty() {
                            new_ask = Some((ui, q.into_owned()));
                        }
                    }
                }
                self.units.push(u);
            }
        }

        if let Some((ui, query)) = new_ask {
            self.index.want_relation(ui, &query);
            self.latest_ask_unit = Some(ui);
            let mut ks = Vec::new();
            for line in query.lines().take(24) {
                let mut lks = Vec::new();
                keys(line, &mut lks);
                ks.extend(lks);
            }
            ks.sort_unstable();
            ks.dedup();
            self.active_query_keys = ks;
            if turn != self.active_turn {
                self.active_turn = turn;
                self.pinned.clear();
            }
        }
    }

    /// Run a secondary trigger query from a failing tool output (error diagnostic / symbol / path)
    /// without overwriting the user's primary turn query keys.
    pub(crate) fn trigger_from_tool_failure(
        &mut self,
        history: &[Value],
        turn: usize,
        trigger_text: &str,
        masked_units: &FxHashSet<(usize, usize)>,
        evicted_msgs: &FxHashSet<usize>,
    ) {
        if trigger_text.trim().is_empty() || self.index.is_empty() {
            return;
        }
        if turn != self.active_turn {
            self.active_turn = turn;
            self.pinned.clear();
        }
        // Run a temporary query with a synthetic unit id past the end without cloning the posting lists.
        let synthetic_unit = self.units.len() + 1;
        let last = history.len().saturating_sub(1);
        let units = &self.units;
        let picks = self.index.with_query(synthetic_unit, trigger_text, |probe| {
            probe.relation_pick(
                |p| {
                    let mut words = Vec::new();
                    if let Some(line) = Self::original_line_with(probe, history, units, p) {
                        keys(line, &mut words);
                    }
                    words
                },
                |p| {
                    let Some(u) = units.get(p.0 as usize) else { return false };
                    if u.msg >= last {
                        return false;
                    }
                    let hidden = evicted_msgs.contains(&u.msg) || masked_units.contains(&(u.msg, u.block));
                    if !hidden {
                        return false;
                    }
                    let prose = u.kind != UnitKind::ToolResult && u.tokens <= PROSE_TOKENS;
                    prose || probe.grounded_in_query(p) || probe.ultra_rare_id_hit(p, 4)
                },
            )
        });

        let expires_msg = last.saturating_add(2);
        for p in picks.into_iter().take(4) {
            if let Some(existing) = self.pinned.iter_mut().find(|pp| pp.post == p) {
                existing.expires_msg = existing.expires_msg.max(expires_msg);
            } else if self.pinned.len() < MAX_PINNED_POSTS {
                self.pinned.push(PinnedPost { post: p, expires_msg });
            }
        }
    }

    fn original_line_with<'a>(index: &Index, history: &'a [Value], units: &[UnitRef], p: Post) -> Option<&'a str> {
        let u = units.get(p.0 as usize)?;
        index.relation_line(p, unit_source(history.get(u.msg)?, u.kind, u.block)?)
    }

    /// Refresh and render verbatim historical evidence for the current view.
    ///
    /// - On the opening user prompt of a turn (`!is_tool_step`), refreshes `pinned` from `index.relation_pick`
    ///   using strict provenance + pinpoint topic-change grounding.
    /// - On subsequent tool rounds of the SAME turn (`is_tool_step`), retains `pinned` (filtering out
    ///   anything that became visible verbatim again) so evidence never suffers step-2 amnesia!
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn render(
        &mut self,
        history: &[Value],
        turn: usize,
        is_tool_step: bool,
        masked_units: &FxHashSet<(usize, usize)>,
        evicted_msgs: &FxHashSet<usize>,
        files: &FileVersionTable,
        budget_tokens: i64,
    ) -> Vec<String> {
        if budget_tokens <= 40 || self.index.is_empty() {
            return Vec::new();
        }
        if turn != self.active_turn {
            self.active_turn = turn;
            self.pinned.clear();
        }

        let last = history.len().saturating_sub(1);
        let is_hidden = |u: &UnitRef| evicted_msgs.contains(&u.msg) || masked_units.contains(&(u.msg, u.block));

        if !is_tool_step {
            let index = &self.index;
            let units = &self.units;
            let picks = index.relation_pick(
                |p| {
                    let mut words = Vec::new();
                    if let Some(line) = Self::original_line_with(index, history, units, p) {
                        keys(line, &mut words);
                    }
                    words
                },
                |p| {
                    let Some(u) = units.get(p.0 as usize) else { return false };
                    if u.msg >= last || !is_hidden(u) {
                        return false;
                    }
                    // Short user/assistant prose (rules, corrections, decisions) may always be
                    // retrieved; tool outputs require pinpoint multi-key grounding (`joint <= 8`)
                    // across turns to keep coincidental dumps at 0 leaks. Long user pastes stay
                    // gated unless on the same turn.
                    let prose = u.kind != UnitKind::ToolResult && u.tokens <= PROSE_TOKENS;
                    // A single ultra-rare request identifier (df <= 4 and holding a digit, e.g.
                    // `saffron7`) is as pinpoint as a joint multi-key match.
                    let grounded =
                        u.kind == UnitKind::ToolResult && (index.grounded_in_query(p) || index.ultra_rare_id_hit(p, 4));
                    prose || grounded || u.turn == turn
                },
            );
            self.pinned.clear();
            // Keep evidence alive across Step 1 and the immediate follow-up tool step (eliminating
            // step-2 amnesia), then expire promptly so long autonomous loops pay zero tail churn.
            let expires_msg = last.saturating_add(2);
            for p in picks.into_iter().take(MAX_PINNED_POSTS) {
                if !self.pinned.iter().any(|pp| pp.post == p) {
                    self.pinned.push(PinnedPost { post: p, expires_msg });
                }
            }
        } else {
            // Keep pinned evidence alive across the immediate follow-up tool rounds (eliminating
            // step-2 amnesia), then expire so long autonomous loops don't pay full miss price for
            // stale quotes on every subsequent step.
            let units = &self.units;
            self.pinned.retain(|pp| {
                last <= pp.expires_msg && units.get(pp.post.0 as usize).is_some_and(|u| u.msg < last && is_hidden(u))
            });
        }

        let mut rows = Vec::new();
        let mut budget = budget_tokens;
        for &pp in &self.pinned {
            let p = pp.post;
            if rows.len() >= REL_OUT || budget <= 0 {
                break;
            }
            let Some(u) = self.units.get(p.0 as usize) else { continue };
            let Some(line) = Self::original_line_with(&self.index, history, &self.units, p) else { continue };
            let kind = match u.kind {
                UnitKind::ToolResult => "tool",
                UnitKind::User => "person",
                UnitKind::Assistant => "assistant",
            };
            let mut row = json!({
                "kind": kind,
                "message": format!("m{:05}", u.msg + 1),
                "block": u.block + 1,
                "line": p.1 + 1,
                "quote": line,
            });
            if u.kind == UnitKind::ToolResult {
                if let Some(cm) = &u.call {
                    row["call_message"] = json!(format!("m{:05}", cm.call_msg + 1));
                    row["call_block"] = json!(cm.call_block + 1);
                    row["call_id"] = json!(cm.call_id);
                    if let Some(path) = cm.path.as_deref().filter(|_| cm.is_read) {
                        if let Some(edit_m) = files.edited_after(path, u.msg) {
                            row["status"] = json!(format!("possibly superseded by edit in m{:05}", edit_m + 1));
                        }
                        row["path"] = json!(path);
                    }
                }
            }
            let s = row.to_string();
            let cost = est_str(&s) + 2;
            if cost <= budget {
                budget -= cost;
                rows.push(s);
            }
        }
        rows
    }
}
