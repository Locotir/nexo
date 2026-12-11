//! Prefix-stable RACE engine: Observation Masking + deterministic working state + persistent
//! turn-scoped evidence retrieval, controlled by 8 orthogonal knobs.
//!
//! Designed to optimize the user's real goals across ALL LLM providers (Anthropic, OpenAI/Codex,
//! DeepSeek, Gemini, xAI, Ollama):
//! 1. Fewest agent steps / fastest wall-clock completion (eliminate step-2 amnesia, stale-read
//!    hallucinations, instruction-conflict drift, and repeated-error retry loops).
//! 2. Maximum subscription & API quota stretch (preserve KV-cache prefixes across epochs via
//!    dry-run economic + step-risk gating, lossless birth squeeze on exec logs, and surgical
//!    Observation Masking that never mutates `m0` or user/assistant prose below hard ceiling).

/// What a token read from the cache costs against a new one when the prices do not say.
pub(crate) const DEFAULT_READ_RATIO: f64 = 0.10;

pub(crate) mod evidence;
pub(crate) mod frames;
pub(crate) mod planner;
pub(crate) mod state;
pub(crate) mod stub;

mod config;
mod ingest;
mod report;
#[cfg(test)]
mod tests;
mod trim;
mod view;

pub(crate) use config::strip_legacy_selector;
pub use config::{is_masking_spec, recommended_active_window, uses_legacy_spec, Config, Mode, WorkArchetype};
pub use frames::{DeadEndEntry, PinnedLedger, PinnedRule};
use std::sync::Arc;
pub use trim::{TrimGoal, TrimReport};

use indexmap::IndexMap;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use crate::engine::{Added, AddedKind, AddedState};
use crate::json::{est, est_str, is_person};
use crate::mechanical;
use crate::memory::{Cell, Memory, State, Zone};
use crate::msg::{get_str, person_words, text_block, text_of};
use crate::snapshot::{message_hash, text_hash};
use crate::sorted::{FxHashMap, FxHashSet};
use crate::tools::{self, Kind};

use self::evidence::TurnEvidence;
use self::planner::{MaskPlanner, PricingModel, ToolResultMeta};
use self::state::{Authority, EntityStateLedger, WorkingState};

#[derive(Clone, Debug, Serialize, Deserialize)]
struct CallInfo {
    tool: String,
    kind: Kind,
    path: Option<String>,
    command: Option<String>,
    partial: bool,
    recall_target: Option<usize>,
    /// The `from` and `to` lines a recall asked for.
    #[serde(default)]
    recall_range: (Option<u64>, Option<u64>),
}

/// The place in the conversation (from 0) a recall names, the way `recall` itself reads it (`m00042`, `m42`, `42`,
/// `#42` all mean the 42nd message), so what the model is told to ask for and what is marked recalled agree.
const METER_MASKED: [&str; 5] = ["masked_read", "masked_write", "masked_exec", "masked_search", "masked_other"];
const METER_RECALLED: [&str; 5] =
    ["recalled_read", "recalled_write", "recalled_exec", "recalled_search", "recalled_other"];

fn kind_slot(k: Kind) -> usize {
    match k {
        Kind::Read => 0,
        Kind::Write => 1,
        Kind::Exec => 2,
        Kind::Search => 3,
        Kind::Other => 4,
    }
}

fn kind_name(k: Kind) -> &'static str {
    ["read", "write", "exec", "search", "other"][kind_slot(k)]
}

fn meter_key(what: &str, k: Kind) -> &'static str {
    if what == "recalled" {
        METER_RECALLED[kind_slot(k)]
    } else {
        METER_MASKED[kind_slot(k)]
    }
}

fn parse_recall_target(args: Option<&Value>) -> Option<usize> {
    let obj = args?.as_object()?;
    for key in ["id", "message", "msg"] {
        if let Some(v) = obj.get(key) {
            if let Some(n) = v.as_u64() {
                return usize::try_from(n).ok()?.checked_sub(1);
            }
            if let Some(s) = v.as_str() {
                let n = s.trim().trim_start_matches(['m', 'M', '#']);
                return n.parse::<usize>().ok().and_then(|k| k.checked_sub(1));
            }
        }
    }
    None
}

fn short_turn_label(text: &str, turn: usize) -> String {
    let first = text.lines().map(str::trim).find(|l| !l.is_empty()).unwrap_or("");
    if first.is_empty() {
        return format!("turn {}", turn + 1);
    }
    if first.chars().count() <= 42 {
        first.to_string()
    } else {
        let head: String = first.chars().take(41).collect();
        format!("{head}…")
    }
}

fn tool_result_text(b: &Value) -> Option<&str> {
    let c = b.get("content")?;
    c.as_str().or_else(|| match c.as_array()?.as_slice() {
        [one] if one["type"] == "text" => one["text"].as_str(),
        _ => None,
    })
}

/// Extract readable text from any `tool_result` content (plain string, single text block, or multi-block array).
fn tool_result_body(b: &Value) -> std::borrow::Cow<'_, str> {
    if let Some(s) = tool_result_text(b) {
        return std::borrow::Cow::Borrowed(s);
    }
    let Some(arr) = b.get("content").and_then(Value::as_array) else {
        return std::borrow::Cow::Borrowed("");
    };
    let mut joined = String::new();
    for item in arr {
        if get_str(item, "type") == "text" {
            if let Some(t) = item.get("text").and_then(Value::as_str) {
                if !joined.is_empty() {
                    joined.push('\n');
                }
                joined.push_str(t);
            }
        }
    }
    std::borrow::Cow::Owned(joined)
}

/// `msg` cloned with the `content` of each block that `swap` names set to the text it gives, without copying the replaced bodies. Whether any block changed.
fn clone_with_results(msg: &Value, swap: impl Fn(usize, &Value) -> Option<String>) -> (Value, bool) {
    let (Some(obj), Some(arr)) = (msg.as_object(), msg.get("content").and_then(Value::as_array)) else {
        return (msg.clone(), false);
    };
    let mut changed = false;
    let mut out = serde_json::Map::with_capacity(obj.len());
    for (k, v) in obj {
        if k != "content" {
            out.insert(k.clone(), v.clone());
            continue;
        }
        let blocks = arr
            .iter()
            .enumerate()
            .map(|(bi, b)| match (swap(bi, b), b.as_object()) {
                (Some(text), Some(bo)) => {
                    changed = true;
                    let mut nb = serde_json::Map::with_capacity(bo.len() + 1);
                    for (bk, bv) in bo {
                        nb.insert(bk.clone(), if bk == "content" { Value::Null } else { bv.clone() });
                    }
                    nb.insert("content".into(), Value::String(text));
                    Value::Object(nb)
                }
                _ => b.clone(),
            })
            .collect();
        out.insert(k.clone(), Value::Array(blocks));
    }
    (Value::Object(out), changed)
}

#[cfg(test)]
fn set_tool_result_text(b: &mut Value, replacement: String) {
    if let Some(obj) = b.as_object_mut() {
        obj.insert("content".into(), Value::String(replacement));
    }
}

fn append_tail_block(msg: &mut Value, tail: String) {
    if let Some(obj) = msg.as_object_mut() {
        match obj.get_mut("content") {
            Some(Value::Array(arr)) => arr.push(text_block(&tail)),
            Some(Value::String(s)) => {
                let orig = std::mem::take(s);
                obj.insert("content".into(), json!([text_block(&orig), text_block(&tail)]));
            }
            _ => {
                obj.insert("content".into(), json!([text_block(&tail)]));
            }
        }
    }
}

/// Complete prefix-stable RACE engine state (100% postcard-serializable without storing `serde_json::Value`).
#[derive(Clone, Serialize, Deserialize)]
pub(crate) struct MaskingEngine {
    pub(crate) cfg: Config,
    pub(crate) pricing: PricingModel,
    pub(crate) state: WorkingState,
    pub(crate) evidence: TurnEvidence,
    pub(crate) planner: MaskPlanner,
    /// Proactive bipartite episode–concept associative memory graph for sealed subtopics.
    #[serde(default)]
    pub(crate) assoc_graph: crate::assoc_graph::AssocGraph,
    /// Normalized file paths permanently pinned for this session after a masked read had to be
    /// re-read or recalled (re-read circuit breaker).
    #[serde(default)]
    pub(crate) pinned_paths: FxHashSet<String>,
    /// Most recent human prompt text (for associative spreading-activation queries).
    #[serde(default)]
    latest_user_query: String,
    covered_hashes: Vec<u64>,
    msg_turns: Vec<usize>,
    turn_labels: Vec<String>,
    base_msg_sizes: Vec<i64>,
    raw_msg_sizes: Vec<i64>,
    squeezed: FxHashMap<(usize, usize), String>,
    results: Vec<ToolResultMeta>,
    /// Positions in `results` of each message's outputs, so a recall does not scan the whole list.
    results_by_msg: FxHashMap<usize, Vec<usize>>,
    /// Messages a `recall` brought back, with the turn it did: they stay as they are for `protect_turns`, then are
    /// maskable like any other output.
    recalled_msgs: FxHashMap<usize, usize>,
    /// Target message indices already counted in the per-kind recall meter.
    #[serde(default)]
    recalled_targets: FxHashSet<usize>,
    /// Normalized paths of `Kind::Read` results that have been masked (for O(1) `reread_masked` checks).
    #[serde(default)]
    masked_read_paths: FxHashSet<String>,
    /// Persisted view counter for `fate()` and `savings()`.
    #[serde(default)]
    view_clock: u64,
    /// `(view_clock, tokens)` saved by lossless birth squeeze (for `savings()`).
    #[serde(default)]
    birth_events: Vec<(u64, i64)>,
    /// Wall-clock timestamp (`now`) of the previous view, for cache-TTL expiry detection.
    #[serde(default)]
    last_view_at: Option<f64>,
    /// Index of the most recent assistant message with text prose or a `note` call (for undigested-read protection).
    #[serde(default)]
    last_assistant_text_msg: Option<usize>,
    pending_calls: FxHashMap<String, CallInfo>,
    #[serde(deserialize_with = "crate::snapshot::names_map")]
    pub(crate) stats: IndexMap<&'static str, i64>,
    has_recall: bool,
    pub(crate) head: i64,
    budget: i64,
    window: i64,
    left: Option<u64>,
    pub(crate) tail_tokens: i64,
    last_view_tokens: i64,
    last_msg_tokens: Vec<i64>,
    compact_carried: Option<EntityStateLedger>,
    #[serde(default)]
    compact_pinned: Option<frames::PinnedLedger>,
    compact_pending: bool,
    #[serde(default)]
    compact_summary_len: usize,
    #[serde(default)]
    carried_base: Vec<u64>,
    pending_failure_triggers: Vec<String>,
    /// Cached exact `est(&m)` for messages whose rendered body differs from raw (squeezed or masked).
    #[serde(skip)]
    msg_exact_sizes: FxHashMap<usize, i64>,
    /// Transient host-supplied per-message admission overhead (e.g. historical signed thinking blocks
    /// echoed by Anthropic and 1-byte/token opaque reserves), indexed by `msgs`. Skipped in snapshots.
    #[serde(skip)]
    extra_msg_tokens: Vec<i64>,
    /// Views built so far, the events' clock. Not saved: it restarts with the curator.
    #[serde(skip)]
    rounds: u64,
    /// The round each masked output was logged at (so a mask is written once).
    #[serde(skip)]
    logged: std::collections::HashMap<(usize, usize), u64>,
    /// Mask and recall events not yet taken by the host (`take_events`); capped, never part of a view.
    #[serde(skip)]
    events: Vec<crate::events::MaskEvent>,
    /// When true (automatic prefix-cache providers without explicit breakpoints, e.g. OpenAI/Codex),
    /// appended tail blocks stay pinned in place until the next prefix epoch rewrite so every call
    /// remains strictly append-only and preserves the provider's KV cache.
    #[serde(skip)]
    pin_tails: bool,
    /// Transient host-supplied coordination digest (`<coordination-graph>`) to merge into the pinned
    /// tail when `pin_tails` is active.
    #[serde(skip)]
    host_tail: Option<String>,
    /// Tail blocks already sent on earlier messages in the current prefix epoch (`msg_index -> text`).
    /// Persisted in snapshots so resumed sessions replay the exact same prefix; cleared on epoch rewrite.
    #[serde(default)]
    pinned_tails: std::collections::BTreeMap<usize, String>,
}

impl MaskingEngine {
    pub(crate) fn new(cfg: Config) -> Self {
        let mut pricing = PricingModel::default();
        if let Some(r) = cfg.ratio_override {
            pricing.read_ratio = r;
        }
        // Never claim a `recall` tool exists until the host registers it via `set_tools` (I7).
        let has_recall = false;
        Self {
            cfg,
            pricing,
            state: WorkingState::default(),
            evidence: TurnEvidence::default(),
            planner: MaskPlanner::default(),
            assoc_graph: crate::assoc_graph::AssocGraph::default(),
            pinned_paths: FxHashSet::default(),
            latest_user_query: String::new(),
            covered_hashes: Vec::new(),
            msg_turns: Vec::new(),
            turn_labels: Vec::new(),
            base_msg_sizes: Vec::new(),
            raw_msg_sizes: Vec::new(),
            squeezed: FxHashMap::default(),
            results: Vec::new(),
            results_by_msg: FxHashMap::default(),
            recalled_msgs: FxHashMap::default(),
            recalled_targets: FxHashSet::default(),
            masked_read_paths: FxHashSet::default(),
            view_clock: 0,
            birth_events: Vec::new(),
            last_view_at: None,
            last_assistant_text_msg: None,
            pending_calls: FxHashMap::default(),
            stats: IndexMap::new(),
            has_recall,
            head: 0,
            budget: 0,
            window: 0,
            left: None,
            tail_tokens: 0,
            last_view_tokens: 0,
            last_msg_tokens: Vec::new(),
            compact_carried: None,
            compact_pinned: None,
            compact_pending: false,
            compact_summary_len: 0,
            carried_base: Vec::new(),
            pending_failure_triggers: Vec::new(),
            msg_exact_sizes: FxHashMap::default(),
            extra_msg_tokens: Vec::new(),
            rounds: 0,
            logged: std::collections::HashMap::new(),
            events: Vec::new(),
            pin_tails: false,
            host_tail: None,
            pinned_tails: std::collections::BTreeMap::new(),
        }
    }

    pub(crate) fn set_msg_overhead(&mut self, extra: &[i64]) {
        self.extra_msg_tokens.clear();
        self.extra_msg_tokens.extend_from_slice(extra);
    }

    fn push_event(&mut self, ev: crate::events::MaskEvent) {
        if self.events.len() < 10_000 {
            self.events.push(ev);
        }
    }

    /// Events written since the last call, oldest first. They are for the session record only.
    /// The first output of message `msg` (the first masked one when `masked`), found through the index.
    fn result_of(&self, msg: usize, masked: bool) -> Option<&ToolResultMeta> {
        self.results_by_msg
            .get(&msg)?
            .iter()
            .filter_map(|&i| self.results.get(i))
            .find(|r| !masked || self.planner.masked.contains_key(&(r.msg, r.block)))
    }

    pub(crate) fn take_events(&mut self) -> Vec<crate::events::MaskEvent> {
        std::mem::take(&mut self.events)
    }

    /// One `mask` event for each output masked since the last time (nothing is cloned when none is).
    fn log_new_masks(&mut self) {
        let mut fresh = Vec::new();
        for r in &self.results {
            let key = (r.msg, r.block);
            if self.logged.contains_key(&key) {
                continue;
            }
            if let Some(stub) = self.planner.masked.get(&key) {
                fresh.push(crate::events::MaskEvent {
                    ev: "mask".to_string(),
                    msg: r.msg,
                    tool: Some(kind_name(r.kind.unwrap_or(Kind::Other)).to_string()),
                    orig: Some(r.raw_tokens),
                    stub: Some(stub.tokens),
                    round: self.rounds,
                    ..Default::default()
                });
                self.logged.insert(key, self.rounds);
            }
        }
        for ev in fresh {
            self.push_event(ev);
        }
    }

    pub(crate) fn reset(&mut self) {
        let cfg = self.cfg.clone();
        let pricing = self.pricing.clone();
        let has_recall = self.has_recall;
        let window = self.window;
        let left = self.left;
        let pin_tails = self.pin_tails;
        *self = Self::new(cfg);
        self.pricing = pricing;
        self.has_recall = has_recall;
        self.window = window;
        self.left = left;
        self.pin_tails = pin_tails;
    }

    pub(crate) fn set_pin_tails(&mut self, on: bool) {
        self.pin_tails = on;
    }

    pub(crate) fn pin_tails(&self) -> bool {
        self.pin_tails
    }

    pub(crate) fn set_host_tail(&mut self, tail: Option<String>) {
        self.host_tail = tail;
    }

    pub(crate) fn host_tail(&self) -> Option<&str> {
        self.host_tail.as_deref()
    }

    pub(crate) fn set_tools(&mut self, names: &[String]) {
        self.has_recall = self.cfg.recall && names.iter().any(|n| n == "recall");
    }

    pub(crate) fn set_window(&mut self, tokens: u64) {
        self.window = tokens.min(i64::MAX as u64) as i64;
    }

    pub(crate) fn set_budget(&mut self, budget: i64) {
        self.budget = budget;
    }

    pub(crate) fn set_left(&mut self, left: Option<u64>) {
        self.left = left;
    }

    pub(crate) fn set_ratio(&mut self, ratio: f64) {
        if self.cfg.ratio_override.is_none() {
            self.pricing.read_ratio = ratio.clamp(0.0, 1.0);
        }
    }

    pub(crate) fn set_write_and_tier(&mut self, write_ratio: f64, long_above: i64) {
        self.pricing.write_ratio = write_ratio.max(1.0);
        self.pricing.long_above = long_above.max(0);
        if !self.pricing.explicit_ttl {
            self.pricing.cache_ttl = if self.pricing.write_ratio >= 1.5 { 3600.0 } else { 300.0 };
        }
    }

    pub(crate) fn set_cache_ttl(&mut self, secs: f64) {
        self.pricing.cache_ttl = if secs.is_finite() && secs > 0.0 { secs } else { 0.0 };
        self.pricing.explicit_ttl = true;
    }

    pub(crate) fn covered(&self) -> usize {
        self.covered_hashes.len()
    }

    pub(crate) fn tokens(&self) -> i64 {
        self.last_view_tokens
    }

    pub(crate) fn tokens_from(&self, from: usize) -> i64 {
        self.last_msg_tokens.get(from..).map_or(0, |s| s.iter().sum())
    }

    pub(crate) fn compacted(&mut self) {
        self.compact_carried = Some(self.state.ledger.carried());
        self.compact_pinned = Some(self.state.pinned.carried_clone());
        self.compact_summary_len = 1;
        self.compact_pending = true;
    }

    /// Carry user rules from ONLY `old_prefix` (plus any already-carried rules bound to a matching
    /// summary prefix) across an explicit compaction replacing `old_prefix` with `summary_len`
    /// replacement messages.
    pub(crate) fn compacted_prefix(&mut self, old_prefix: &[Value], summary_len: usize) {
        let mut temp = if !self.carried_base.is_empty()
            && old_prefix.len() >= self.carried_base.len()
            && self.carried_base.iter().enumerate().all(|(i, &h)| message_hash(&old_prefix[i]) == h)
        {
            self.state.ledger.carried_only()
        } else {
            EntityStateLedger::default()
        };
        let mut pinned = if !self.carried_base.is_empty()
            && old_prefix.len() >= self.carried_base.len()
            && self.carried_base.iter().enumerate().all(|(i, &h)| message_hash(&old_prefix[i]) == h)
        {
            self.state.pinned.carried_clone()
        } else {
            let mut p = frames::PinnedLedger::default();
            p.dead_ends = self.state.pinned.dead_ends.iter().filter(|d| !d.resolved).cloned().collect();
            p
        };
        for (mi, m) in old_prefix.iter().enumerate() {
            if get_str(m, "role") == "user" && is_person(m) {
                let txt = text_of(m.get("content"));
                let pw = person_words(&txt);
                temp.ingest_text(mi, Authority::User, pw);
                pinned.ingest_user_text(mi, 0, pw);
            }
        }
        self.compact_carried = Some(temp.carried());
        self.compact_pinned = Some(pinned.carried_clone());
        self.compact_summary_len = summary_len.max(1);
        self.compact_pending = true;
    }

    /// Render the Zone 0 Pinned Ledger block (goal, literal rules, unresolved dead ends) for
    /// compaction handoff or host inspection.
    pub(crate) fn pinned_ledger_block(&self, max_tokens: i64) -> Option<String> {
        self.state.pinned.render_zone0(max_tokens)
    }

    /// Seal `frame_id`'s message span (`start_msg..=last_msg`) into the associative memory graph.
    pub(super) fn seal_frame_into_assoc(
        &mut self,
        msgs: &[Value],
        frame_id: usize,
        active_in_zone2: bool,
    ) -> Option<usize> {
        let frame = self.state.frames.frames.get(frame_id)?.clone();
        if !frame.episode_ids.is_empty() {
            return frame.episode_ids.last().copied();
        }
        let lo = frame.start_msg.min(msgs.len().saturating_sub(1));
        let hi = frame.last_msg.min(msgs.len().saturating_sub(1));
        if hi < lo || msgs.is_empty() {
            return None;
        }
        let mut owned_texts: Vec<String> = Vec::new();
        for m in &msgs[lo..=hi] {
            let txt = text_of(m.get("content"));
            let trimmed = txt.trim();
            if !trimmed.is_empty() {
                owned_texts.push(trimmed.to_string());
            }
        }
        if owned_texts.is_empty() {
            return None;
        }
        let refs: Vec<&str> = owned_texts.iter().map(String::as_str).collect();
        let ep_id = self.assoc_graph.seal_episode(
            frame.label,
            (lo, hi),
            (frame.opened_turn, frame.last_active_turn),
            &refs,
            Vec::new(),
            frame.last_active_turn,
            active_in_zone2,
        );
        self.state.frames.attach_episode(frame_id, ep_id);
        *self.stats.entry("episodes_sealed").or_insert(0) += 1;
        Some(ep_id)
    }

    /// Explicitly seal and discharge the active subtopic into associative memory (e.g. chapter end).
    pub(crate) fn close_subtopic(&mut self, msgs: &[Value], next_label: Option<&str>) -> Option<usize> {
        let last_msg = msgs.len().saturating_sub(1);
        let current_turn = self.msg_turns.last().copied().unwrap_or(0);
        let closed_id = self.state.frames.close_active(next_label, last_msg, current_turn)?;
        let ep_id = self.seal_frame_into_assoc(msgs, closed_id, false)?;
        self.assoc_graph.mark_discharged(ep_id);
        Some(ep_id)
    }

    /// Associative graph telemetry: `(total_episodes, closed_discharged_episodes)`.
    pub(crate) fn assoc_stats(&self) -> (usize, usize) {
        (self.assoc_graph.episode_count(), self.assoc_graph.closed_episode_count())
    }

    /// Synchronize with `msgs`, trusting `msgs[..verified_prefix]` when it matches `covered()`.
    /// Returns `true` if the engine had to rebuild from scratch (history edited/rewound/compacted).
    pub(crate) fn sync_with_prefix(&mut self, msgs: &[Value], verified_prefix: usize) -> bool {
        let covered = self.covered_hashes.len();
        if !self.compact_pending && verified_prefix == covered && msgs.len() >= covered {
            for mi in covered..msgs.len() {
                self.ingest_message(msgs, mi);
            }
            return false;
        }
        if !self.compact_pending && msgs.len() >= covered {
            let start_check = verified_prefix.min(covered);
            let same = (start_check..covered).all(|i| message_hash(&msgs[i]) == self.covered_hashes[i]);
            if same {
                for mi in covered..msgs.len() {
                    self.ingest_message(msgs, mi);
                }
                return false;
            }
        }
        // History was edited, rewound, or explicitly compacted: rebuild cleanly.
        let (carried, carried_pinned, new_carried_base) = if self.compact_pending {
            let ledger = self.compact_carried.take().unwrap_or_else(|| self.state.ledger.carried());
            let pinned = self.compact_pinned.take().unwrap_or_else(|| self.state.pinned.carried_clone());
            let slen = self.compact_summary_len.max(1).min(msgs.len());
            let base: Vec<u64> = msgs[..slen].iter().map(message_hash).collect();
            (Some(ledger), Some(pinned), base)
        } else if !self.carried_base.is_empty()
            && msgs.len() >= self.carried_base.len()
            && self.carried_base.iter().enumerate().all(|(i, &h)| message_hash(&msgs[i]) == h)
        {
            // Tail was edited or rewound after compaction, but the compacted summary prefix itself is intact:
            // preserve ONLY the rules carried from before the compaction.
            (Some(self.state.ledger.carried_only()), Some(self.state.pinned.carried_clone()), self.carried_base.clone())
        } else {
            (None, None, Vec::new())
        };
        let head = self.head;
        let budget = self.budget;
        self.reset();
        self.head = head;
        self.budget = budget;
        if let Some(ledger) = carried {
            self.state.ledger = ledger;
            self.carried_base = new_carried_base;
        }
        if let Some(pinned) = carried_pinned {
            self.state.pinned = pinned;
        }
        for mi in 0..msgs.len() {
            self.ingest_message(msgs, mi);
        }
        true
    }
}
