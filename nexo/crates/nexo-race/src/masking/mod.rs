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

pub(crate) mod evidence;
pub(crate) mod planner;
pub(crate) mod state;
pub(crate) mod stub;

use std::sync::Arc;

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
use self::state::{extract_error_headline, Authority, EntityStateLedger, WorkingState};

/// Operating mode for RACE.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum Mode {
    /// Passthrough: raw history untouched (benchmark control / user opt-out).
    Off,
    /// Simple Observation Masking baseline: masks old/superseded tool results only when
    /// approaching window ceiling or `LongTier` cliff; no speculative cuts, no evidence tail.
    Mask,
    /// Full RACE: prefix-stable economic Observation Masking + lossless birth squeeze +
    /// deterministic working state (`FileVersionTable`, `EntityStateLedger`, `FailureGuard`) +
    /// persistent turn-scoped `TurnEvidence` with tool-failure triggers.
    #[default]
    Auto,
}

/// The 8 orthogonal configuration knobs of RACE (+ host compatibility flags).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Config {
    /// 1. Operating mode (`auto` | `mask` | `off`).
    pub mode: Mode,
    /// 2. Lossless birth squeeze on non-error `Exec` tool outputs (`true`).
    pub birth_squeeze: bool,
    /// 3. Safety multiplier `gamma` on `C_rewrite + C_risk` before a voluntary epoch (`1.15`).
    pub rewrite_margin: f64,
    /// 4. Planning horizon `H` in future model steps (`12`).
    pub horizon_steps: u32,
    /// 5. Fraction of model window triggering a forced Observation Masking epoch (`0.85`).
    pub ceiling_frac: f64,
    /// 6. Number of most-recent turns protected from non-superseded masking (`2`).
    pub protect_turns: usize,
    /// 7. Hard token cap on the single unified ephemeral tail block (`1200`).
    pub evidence_tokens: i64,
    /// 8. Base re-read probability prior for unmasked older tool outputs (`0.04`).
    pub reread_prior: f64,
    /// Host flag: expose `recall` tool (default `true`).
    pub recall: bool,
    /// Host flag: inject curator system directives (default `false` — clean view by default).
    pub directives: bool,
    /// Optional explicit cache-read price ratio override (for offline benchmarks / tests).
    pub ratio_override: Option<f64>,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            mode: Mode::Auto,
            birth_squeeze: true,
            rewrite_margin: 1.15,
            horizon_steps: 12,
            ceiling_frac: 0.85,
            protect_turns: 2,
            evidence_tokens: 1200,
            reread_prior: 0.04,
            recall: true,
            directives: false,
            ratio_override: None,
        }
    }
}

/// Whether `spec` explicitly selects the masking engine (`masking=1`, `masking=auto|mask|off`, or
/// `engine=masking`).
pub fn is_masking_spec(spec: &str) -> bool {
    spec.split(';').map(str::trim).filter(|s| !s.is_empty()).any(|kv| {
        let Some((k, v)) = kv.split_once('=') else { return false };
        let (k, v) = (k.trim(), v.trim());
        (matches!(k, "masking") && matches!(v, "1" | "true" | "auto" | "mask" | "off"))
            || (k == "engine" && matches!(v, "masking"))
    })
}

/// Whether `spec` explicitly selects the legacy RACE engine (`engine=legacy`, `legacy=1`, `v1=1`)
/// or supplies any legacy-only `D_SPEC` knob (e.g. `eoq`, `target`, `cap`, `hard`, `dedup`,
/// `apart`, `still`, `relations`, `segments`, `epoch`, `nudge`, `floor`, etc.).
///
/// Empty specs (`""`) and specs using the modern RACE knobs (`mode`, `birth_squeeze`,
/// `rewrite_margin`, `horizon_steps`, `ceiling_frac`, `protect_turns`, `evidence_tokens`,
/// `reread_prior`, plus universal flags `recall`, `directives`, `ratio`) run the upgraded
/// RACE engine by default.
pub fn uses_legacy_spec(spec: &str) -> bool {
    if is_masking_spec(spec) {
        return false;
    }
    spec.split(';').map(str::trim).filter(|s| !s.is_empty()).any(|kv| {
        let Some((k, v)) = kv.split_once('=') else { return false };
        let (k, v) = (k.trim(), v.trim());
        if (k == "engine" && matches!(v, "legacy" | "v1"))
            || (matches!(k, "legacy" | "v1") && matches!(v, "1" | "true"))
        {
            return true;
        }
        if matches!(k, "recall" | "directives" | "ratio") {
            return false;
        }
        crate::params::D_SPEC.split(';').filter_map(|p| p.split_once('=').map(|(pk, _)| pk.trim())).any(|pk| pk == k)
    })
}

/// Strip explicit legacy selector tokens (`engine=legacy`, `legacy=1`, `v1=1`) before parsing
/// legacy `params()`.
pub(crate) fn strip_legacy_selector(spec: &str) -> String {
    spec.split(';')
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .filter(|kv| {
            let Some((k, v)) = kv.split_once('=') else { return true };
            let (k, v) = (k.trim(), v.trim());
            !((k == "engine" && matches!(v, "legacy" | "v1"))
                || (matches!(k, "legacy" | "v1") && matches!(v, "1" | "true")))
        })
        .collect::<Vec<_>>()
        .join(";")
}

fn parse_bool(k: &str, v: &str) -> Result<bool, String> {
    match v {
        "1" | "true" | "on" | "yes" => Ok(true),
        "0" | "false" | "off" | "no" => Ok(false),
        _ => Err(format!("RACE setting {k} expects 0 or 1, not {v:?}")),
    }
}

fn parse_mode(v: &str) -> Result<Mode, String> {
    match v {
        "auto" | "1" | "true" => Ok(Mode::Auto),
        "mask" => Ok(Mode::Mask),
        "off" | "0" | "false" => Ok(Mode::Off),
        _ => Err(format!("RACE mode must be auto, mask, or off, not {v:?}")),
    }
}

impl Config {
    /// Parse a RACE `key=value;...` spec strictly over its 8 orthogonal knobs.
    pub fn parse(spec: &str) -> Result<Config, String> {
        let mut cfg = Config::default();
        for item in spec.split(';').map(str::trim).filter(|s| !s.is_empty()) {
            let Some((k, v)) = item.split_once('=') else {
                return Err(format!("RACE setting must be key=value, not {item:?}"));
            };
            let (k, v) = (k.trim(), v.trim());
            match k {
                "masking" => {
                    if matches!(v, "auto" | "mask" | "off") {
                        cfg.mode = parse_mode(v)?;
                    } else if !matches!(v, "1" | "true") {
                        return Err(format!("RACE selector {k} expects 1, auto, mask, or off, not {v:?}"));
                    }
                }
                "engine" => {
                    if !matches!(v, "masking" | "default" | "race") {
                        return Err(format!("RACE selector engine expects default/race, not {v:?}"));
                    }
                }
                "mode" => cfg.mode = parse_mode(v)?,
                "birth_squeeze" => cfg.birth_squeeze = parse_bool(k, v)?,
                "rewrite_margin" => {
                    let x: f64 = v.parse().map_err(|_| format!("rewrite_margin must be a number, not {v:?}"))?;
                    if !x.is_finite() || x < 0.1 || x > 20.0 {
                        return Err(format!("rewrite_margin must be in 0.1..=20.0, not {x}"));
                    }
                    cfg.rewrite_margin = x;
                }
                "horizon_steps" => {
                    let n: u32 = v.parse().map_err(|_| format!("horizon_steps must be an integer, not {v:?}"))?;
                    if !(1..=200).contains(&n) {
                        return Err(format!("horizon_steps must be in 1..=200, not {n}"));
                    }
                    cfg.horizon_steps = n;
                }
                "ceiling_frac" => {
                    let x: f64 = v.parse().map_err(|_| format!("ceiling_frac must be a number, not {v:?}"))?;
                    if !x.is_finite() || !(0.50..=0.98).contains(&x) {
                        return Err(format!("ceiling_frac must be in 0.50..=0.98, not {x}"));
                    }
                    cfg.ceiling_frac = x;
                }
                "protect_turns" => {
                    let n: usize = v.parse().map_err(|_| format!("protect_turns must be an integer, not {v:?}"))?;
                    if n > 50 {
                        return Err(format!("protect_turns must be <= 50, not {n}"));
                    }
                    cfg.protect_turns = n;
                }
                "evidence_tokens" => {
                    let n: i64 = v.parse().map_err(|_| format!("evidence_tokens must be an integer, not {v:?}"))?;
                    if !(0..=16_000).contains(&n) {
                        return Err(format!("evidence_tokens must be in 0..=16000, not {n}"));
                    }
                    cfg.evidence_tokens = n;
                }
                "reread_prior" => {
                    let x: f64 = v.parse().map_err(|_| format!("reread_prior must be a number, not {v:?}"))?;
                    if !x.is_finite() || !(0.0..=1.0).contains(&x) {
                        return Err(format!("reread_prior must be in 0.0..=1.0, not {x}"));
                    }
                    cfg.reread_prior = x;
                }
                "recall" => cfg.recall = parse_bool(k, v)?,
                "directives" => cfg.directives = parse_bool(k, v)?,
                "ratio" => {
                    let x: f64 = v.parse().map_err(|_| format!("ratio must be a number, not {v:?}"))?;
                    if !x.is_finite() || !(0.0..=1.0).contains(&x) {
                        return Err(format!("ratio must be in 0.0..=1.0, not {x}"));
                    }
                    cfg.ratio_override = Some(x);
                }
                _ => return Err(format!("unknown RACE setting {k:?}")),
            }
        }
        Ok(cfg)
    }
}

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
        for (mi, m) in old_prefix.iter().enumerate() {
            if get_str(m, "role") == "user" && is_person(m) {
                let txt = text_of(m.get("content"));
                let pw = person_words(&txt);
                temp.ingest_text(mi, Authority::User, pw);
            }
        }
        self.compact_carried = Some(temp.carried());
        self.compact_summary_len = summary_len.max(1);
        self.compact_pending = true;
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
        let (carried, new_carried_base) = if self.compact_pending {
            let ledger = self.compact_carried.take().unwrap_or_else(|| self.state.ledger.carried());
            let slen = self.compact_summary_len.max(1).min(msgs.len());
            let base: Vec<u64> = msgs[..slen].iter().map(message_hash).collect();
            (Some(ledger), base)
        } else if !self.carried_base.is_empty()
            && msgs.len() >= self.carried_base.len()
            && self.carried_base.iter().enumerate().all(|(i, &h)| message_hash(&msgs[i]) == h)
        {
            // Tail was edited or rewound after compaction, but the compacted summary prefix itself is intact:
            // preserve ONLY the rules carried from before the compaction.
            (Some(self.state.ledger.carried_only()), self.carried_base.clone())
        } else {
            (None, Vec::new())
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
        for mi in 0..msgs.len() {
            self.ingest_message(msgs, mi);
        }
        true
    }

    fn ingest_message(&mut self, msgs: &[Value], mi: usize) {
        let m = &msgs[mi];
        let raw_tok = est(m).max(1);
        let role = get_str(m, "role");
        let person = role == "user" && is_person(m);

        let turn = if mi == 0 {
            let txt = text_of(m.get("content"));
            let pw = person_words(&txt);
            self.turn_labels.push(short_turn_label(pw, 0));
            0
        } else if person && get_str(&msgs[mi - 1], "role") != "user" {
            let t = self.turn_labels.len();
            let txt = text_of(m.get("content"));
            let pw = person_words(&txt);
            self.turn_labels.push(short_turn_label(pw, t));
            self.pending_failure_triggers.clear();
            t
        } else {
            self.turn_labels.len().saturating_sub(1)
        };

        self.msg_turns.push(turn);
        self.raw_msg_sizes.push(raw_tok);
        let mut base_size = raw_tok;

        if role == "assistant" {
            self.planner.note_assistant_tokens(raw_tok);
            if let Some(s) = m.get("content").and_then(Value::as_str) {
                if !s.trim().is_empty() {
                    self.last_assistant_text_msg = Some(mi);
                }
                self.state.ledger.ingest_text(mi, Authority::Assistant, s);
            } else if let Some(arr) = m.get("content").and_then(Value::as_array) {
                for b in arr {
                    match get_str(b, "type") {
                        "text" => {
                            if let Some(t) = b.get("text").and_then(Value::as_str) {
                                if !t.trim().is_empty() {
                                    self.last_assistant_text_msg = Some(mi);
                                }
                                self.state.ledger.ingest_text(mi, Authority::Assistant, t);
                            }
                        }
                        "tool_use" => {
                            let id = get_str(b, "id");
                            let name = get_str(b, "name");
                            if name == "note" {
                                self.last_assistant_text_msg = Some(mi);
                            }
                            let input = b.get("input");
                            if !id.is_empty() {
                                let (kind, path, command) = tools::classify(name, input);
                                let partial = tools::partial_read(name, input);
                                let recall_target = (name == "recall").then(|| parse_recall_target(input)).flatten();
                                let line_arg = |k: &str| input.and_then(|i| i.get(k)).and_then(Value::as_u64);
                                let recall_range = if recall_target.is_some() {
                                    (line_arg("from"), line_arg("to"))
                                } else {
                                    (None, None)
                                };
                                self.pending_calls.insert(
                                    id.to_string(),
                                    CallInfo {
                                        tool: name.to_string(),
                                        kind,
                                        path,
                                        command,
                                        partial,
                                        recall_target,
                                        recall_range,
                                    },
                                );
                            }
                        }
                        _ => {}
                    }
                }
            }
        } else if role == "user" {
            if person {
                let txt = text_of(m.get("content"));
                let pw = person_words(&txt);
                self.state.ledger.ingest_text(mi, Authority::User, pw);
            }
            if let Some(arr) = m.get("content").and_then(Value::as_array) {
                for (bi, b) in arr.iter().enumerate() {
                    if get_str(b, "type") != "tool_result" {
                        continue;
                    }
                    let id = get_str(b, "tool_use_id");
                    let call = self.pending_calls.get(id).cloned();
                    let is_error = b.get("is_error").and_then(Value::as_bool).unwrap_or(false);
                    let has_media = crate::race::has_media(b);
                    let single_text = tool_result_text(b).is_some();
                    let body_cow = tool_result_body(b);
                    let body = body_cow.as_ref();
                    let (tool, kind, path, command, partial) = match &call {
                        Some(c) => (c.tool.clone(), c.kind, c.path.clone(), c.command.clone(), c.partial),
                        None => ("tool".to_string(), Kind::Other, None, None, false),
                    };

                    // The recall meter: a recall of an output that was masked, and a read of a file whose earlier read was.
                    if let Some(target) = call.as_ref().and_then(|c| c.recall_target) {
                        if !is_error && self.recalled_targets.insert(target) {
                            if let Some(k) = self.result_of(target, false).and_then(|r| {
                                self.planner
                                    .masked
                                    .contains_key(&(r.msg, r.block))
                                    .then_some(r.kind.unwrap_or(Kind::Other))
                            }) {
                                *self.stats.entry(meter_key("recalled", k)).or_insert(0) += 1;
                            }
                        }
                    }
                    if let Some(c) = call.as_ref().filter(|c| c.recall_target.is_some() && !is_error) {
                        let target = c.recall_target.unwrap_or(0);
                        if let Some(r) = self.result_of(target, true) {
                            // the sync runs before the view that counts this round
                            let since =
                                self.logged.get(&(r.msg, r.block)).map(|at| (self.rounds + 1).saturating_sub(*at));
                            let ev = crate::events::MaskEvent {
                                ev: "recall".to_string(),
                                msg: target,
                                at: Some(mi),
                                tool: Some(kind_name(r.kind.unwrap_or(Kind::Other)).to_string()),
                                round: self.rounds + 1,
                                from: c.recall_range.0,
                                to: c.recall_range.1,
                                tokens: Some(est_str(body) + 8),
                                since,
                                ..Default::default()
                            };
                            self.push_event(ev);
                        }
                    }
                    if let Some(target) = call.as_ref().and_then(|c| c.recall_target) {
                        if !is_error {
                            // Protect BOTH the recall result message itself (which carries the restored text)
                            // and the original target message (if it had not been masked yet).
                            self.recalled_msgs.insert(mi, turn);
                            self.recalled_msgs.insert(target, turn);
                        }
                    }
                    if kind == Kind::Read && !is_error && !partial {
                        if let Some(p) = path.as_deref() {
                            if self.masked_read_paths.contains(&state::normalize_path(p)) {
                                *self.stats.entry("reread_masked").or_insert(0) += 1;
                            }
                        }
                    }
                    let shell_fail = stub::shell_fail(kind, is_error, body);
                    let preview = stub::preview(body);

                    // Update deterministic FileVersionTable on reads/writes/exec side-effects.
                    // A failed full write conservatively marks the file as edited (an error is not a rollback
                    // receipt); a failed surgical edit changed nothing. Only clean reads become current copies.
                    if kind == Kind::Write {
                        if let Some(p) = path.as_deref() {
                            let low = tool.to_ascii_lowercase();
                            let is_patch = low.contains("edit") || low.contains("patch") || low.contains("replace");
                            if is_error && is_patch {
                                // a failed edit left the file as it was: earlier reads stay current
                            } else if is_error || is_patch {
                                self.state.files.record_edit(p, mi, turn);
                            } else {
                                self.state.files.record_write(p, mi, turn);
                            }
                        }
                    } else if !is_error {
                        match kind {
                            Kind::Read => {
                                if let Some(p) = path.as_deref() {
                                    self.state.files.record_read(p, mi, bi, partial);
                                }
                            }
                            Kind::Exec => {
                                if let Some(cmd) = command.as_deref() {
                                    for wp in tools::shell_writes(cmd) {
                                        self.state.files.record_write(&wp, mi, turn);
                                    }
                                    let printed = tools::printed_files(cmd);
                                    if printed.len() == 1 {
                                        self.state.files.record_read(&printed[0], mi, bi, false);
                                    }
                                }
                            }
                            _ => {}
                        }
                    }

                    // Lossless birth squeeze for non-error Exec logs (zero cache invalidation because
                    // the squeezed form is sent on the very first call that includes this message).
                    // Measure multi-block and media tool results via `est(b)` so large array results
                    // are never miscounted as 8 tokens and skipped by observation masking.
                    let mut effective_tokens = if has_media || !single_text { est(b) } else { est_str(body) + 8 };
                    if self.cfg.mode != Mode::Off
                        && self.cfg.birth_squeeze
                        && kind == Kind::Exec
                        && !is_error
                        && !has_media
                        && single_text
                        && body.len() > 400
                    {
                        let sq_raw = mechanical::squeeze(body, false);
                        let sq: String = if body.contains("\r\n") && !sq_raw.contains("\r\n") {
                            sq_raw.replace('\n', "\r\n")
                        } else {
                            sq_raw.into_owned()
                        };
                        let sq_tok = est_str(&sq) + 8;
                        let saved = effective_tokens - sq_tok;
                        if saved >= 64 {
                            self.squeezed.insert((mi, bi), sq);
                            base_size = (base_size - saved).max(1);
                            effective_tokens = sq_tok;
                            *self.stats.entry("birth_saved").or_insert(0) += saved;
                            self.birth_events.push((self.view_clock + 1, saved));
                        }
                    }

                    // Active-turn FailureGuard + error-triggered historical retrieval.
                    let failed = self.state.failures.observe(
                        turn,
                        mi,
                        &tool,
                        kind,
                        path.as_deref(),
                        command.as_deref(),
                        is_error,
                        body,
                    );
                    if failed && self.cfg.mode == Mode::Auto {
                        let head = extract_error_headline(body);
                        let mut trig = head;
                        if let Some(p) = path.as_deref() {
                            trig.push(' ');
                            trig.push_str(p);
                        }
                        if let Some(cmd) = command.as_deref() {
                            trig.push(' ');
                            trig.push_str(cmd);
                        }
                        if !trig.trim().is_empty() {
                            self.pending_failure_triggers.push(trig);
                        }
                    }

                    if !is_error && !body.is_empty() {
                        self.state.ledger.ingest_text(mi, Authority::Tool, body);
                    }

                    self.results_by_msg.entry(mi).or_default().push(self.results.len());
                    self.results.push(ToolResultMeta {
                        msg: mi,
                        block: bi,
                        turn,
                        tool,
                        path,
                        partial,
                        is_error,
                        failed,
                        raw_tokens: effective_tokens,
                        body_hash: if body.is_empty() { 0 } else { text_hash(body) },
                        has_media,
                        shell: shell_fail,
                        kind: Some(kind),
                        preview,
                    });
                }
            }
        }

        // Index the RAW original message (never squeezed/masked) so quotes are strictly verbatim.
        self.evidence.ingest_message(msgs, mi, turn);
        self.base_msg_sizes.push(base_size);
        self.covered_hashes.push(message_hash(m));
    }

    /// Build the model view for `msgs` at timestamp `now`, returning `(view, tokens, relation_quotes, tail_blocks)`.
    #[cfg(test)]
    pub(crate) fn build_view(&mut self, msgs: &[Value]) -> (Vec<Value>, i64, Option<usize>, usize) {
        self.build_view_at(msgs, 0.0)
    }

    /// Build the model view for `msgs` at wall-clock timestamp `now` (seconds; `0.0` if unknown).
    pub(crate) fn build_view_at(&mut self, msgs: &[Value], now: f64) -> (Vec<Value>, i64, Option<usize>, usize) {
        self.tail_tokens = 0;
        if msgs.is_empty() {
            self.last_view_tokens = 0;
            self.last_msg_tokens.clear();
            return (Vec::new(), 0, (self.cfg.mode == Mode::Auto).then_some(0), 0);
        }
        if self.cfg.mode == Mode::Off {
            let view = msgs.to_vec();
            self.last_msg_tokens = self.raw_msg_sizes.clone();
            if self.last_msg_tokens.len() != view.len() {
                self.last_msg_tokens = view.iter().map(est).collect();
            }
            let total: i64 = self.last_msg_tokens.iter().sum();
            self.last_view_tokens = total;
            return (view, total, None, 0);
        }

        self.rounds += 1;
        self.view_clock += 1;
        let cache_cold = now.is_finite()
            && now > 0.0
            && self.pricing.cache_ttl > 0.0
            && self.last_view_at.is_some_and(|prev| now > prev && now - prev > self.pricing.cache_ttl);
        if now.is_finite() && now > 0.0 {
            self.last_view_at = Some(now);
        }
        let current_turn = self.msg_turns.last().copied().unwrap_or(0);
        // Include protocol-transmitted opaque reasoning tokens in the epoch budget so RACE accounts
        // for encrypted/signed thinking blobs (including historical turns echoed by Anthropic) before
        // hitting `window_fit`. Fall back to current-turn `opaque_tokens` when the host gave none.
        let use_host_overhead = self.extra_msg_tokens.len() == msgs.len();
        let turn_from = (0..msgs.len()).rev().find(|&i| is_person(&msgs[i])).map_or(0, |i| i + 1);
        let mut plan_sizes = self.base_msg_sizes.clone();
        for (mi, m) in msgs.iter().enumerate() {
            if let Some(slot) = plan_sizes.get_mut(mi) {
                let op = if use_host_overhead {
                    self.extra_msg_tokens[mi].max(0)
                } else if mi >= turn_from {
                    crate::json::opaque_tokens(m)
                } else {
                    0
                };
                if op > 0 {
                    *slot = slot.saturating_add(op);
                }
                if self.pin_tails {
                    if let Some(p) = self.pinned_tails.get(&mi) {
                        *slot = slot.saturating_add(est_str(p) + 8);
                    }
                }
            }
        }
        let outcome = self.planner.plan_epoch(
            &self.cfg,
            &self.pricing,
            self.head,
            self.window,
            self.budget,
            self.left,
            self.has_recall,
            current_turn,
            self.view_clock,
            cache_cold,
            self.last_assistant_text_msg,
            msgs,
            &plan_sizes,
            &self.results,
            &self.state.files,
            &self.state.failures,
            &self.recalled_msgs,
        );
        if outcome.ran {
            *self.stats.entry("epochs").or_insert(0) += 1;
            if outcome.cold_cut {
                *self.stats.entry("cold_epochs").or_insert(0) += 1;
            }
            *self.stats.entry("masked").or_insert(0) += outcome.newly_masked as i64;
            *self.stats.entry("evicted").or_insert(0) += outcome.newly_evicted_msgs as i64;
            *self.stats.entry("miss").or_insert(0) += outcome.predicted_miss_tokens;
            // Prefix was rewritten in this epoch; discard previously pinned tails so the new
            // epoch starts with a single fresh, cleanly deduplicated tail.
            self.pinned_tails.clear();
        }
        self.pinned_tails.retain(|&mi, _| mi == 0 || (mi >= self.planner.evicted_until && mi < msgs.len()));
        if !outcome.newly_masked_msgs.is_empty() {
            for &mi in &outcome.newly_masked_msgs {
                self.msg_exact_sizes.remove(&mi);
                if let Some(idxs) = self.results_by_msg.get(&mi) {
                    for &idx in idxs {
                        if let Some(r) = self.results.get(idx) {
                            if r.kind == Some(Kind::Read) && self.planner.masked.contains_key(&(r.msg, r.block)) {
                                if let Some(p) = r.path.as_deref() {
                                    self.masked_read_paths.insert(state::normalize_path(p));
                                }
                            }
                        }
                    }
                }
            }
        }
        if outcome.newly_masked > 0 {
            self.log_new_masks();
        }
        self.stats.insert("epochs_refused", self.planner.epochs_refused);
        // the meter: outputs masked so far, by the kind of tool (a mask is never undone, so this is a count of the set)
        let mut by_kind = [0i64; 5];
        for r in &self.results {
            if self.planner.masked.contains_key(&(r.msg, r.block)) {
                by_kind[kind_slot(r.kind.unwrap_or(Kind::Other))] += 1;
            }
        }
        for (i, n) in by_kind.iter().enumerate() {
            if *n > 0 {
                self.stats.insert(METER_MASKED[i], *n);
            }
        }

        let masked_units: FxHashSet<(usize, usize)> = self.planner.masked.keys().copied().collect();
        let masked_msgs: FxHashSet<usize> = self.planner.masked.keys().map(|&(mi, _)| mi).collect();
        let evicted_msgs: FxHashSet<usize> = (1..self.planner.evicted_until.min(msgs.len())).collect();
        let visible_msgs: FxHashSet<usize> =
            (0..msgs.len()).filter(|&mi| mi == 0 || mi >= self.planner.evicted_until).collect();

        // Flush any failure-driven triggers against the now-updated masked/evicted sets.
        let last_is_tool_step = msgs.last().is_some_and(|m| {
            get_str(m, "role") == "user"
                && !is_person(m)
                && m.get("content")
                    .and_then(Value::as_array)
                    .is_some_and(|a| a.iter().any(|b| get_str(b, "type") == "tool_result"))
        });
        if self.cfg.mode == Mode::Auto && last_is_tool_step && !self.pending_failure_triggers.is_empty() {
            let triggers = std::mem::take(&mut self.pending_failure_triggers);
            for trig in triggers {
                self.evidence.trigger_from_tool_failure(msgs, current_turn, &trig, &masked_units, &evicted_msgs);
            }
        } else {
            self.pending_failure_triggers.clear();
        }

        // Materialize view messages: `m0` NEVER mutated; masked tool_results get `[curator] ` stubs;
        // unmasked birth-squeezed exec outputs get their lossless squeezed text.
        let mut view = Vec::with_capacity(visible_msgs.len());
        self.last_msg_tokens.clear();
        self.last_msg_tokens.resize(msgs.len(), 0);
        let mut view_tokens = 0i64;
        let last_mi = msgs.len().saturating_sub(1);
        for (mi, msg) in msgs.iter().enumerate() {
            if mi > 0 && mi < self.planner.evicted_until {
                continue;
            }
            let mut m = msg.clone();
            let mut mutated = false;
            if mi > 0 {
                if let Some(arr) = m.get_mut("content").and_then(Value::as_array_mut) {
                    for (bi, b) in arr.iter_mut().enumerate() {
                        if get_str(b, "type") != "tool_result" {
                            continue;
                        }
                        if let Some(stub) = self.planner.masked.get(&(mi, bi)) {
                            set_tool_result_text(b, stub.text.clone());
                            mutated = true;
                        } else if let Some(sq) = self.squeezed.get(&(mi, bi)) {
                            set_tool_result_text(b, sq.clone());
                            mutated = true;
                        }
                    }
                }
            }
            let mut tok = if !mutated {
                self.raw_msg_sizes.get(mi).copied().unwrap_or_else(|| est(&m))
            } else if let Some(&cached) = self.msg_exact_sizes.get(&mi) {
                cached
            } else {
                let t = est(&m);
                self.msg_exact_sizes.insert(mi, t);
                t
            };
            // Re-attach previously pinned tail blocks on earlier messages so automatic prefix-cache
            // providers see a byte-identical prefix across calls in the same epoch.
            if self.pin_tails && mi < last_mi {
                if let Some(pinned) = self.pinned_tails.get(&mi) {
                    append_tail_block(&mut m, pinned.clone());
                    tok = tok.saturating_add(est_str(pinned) + 8);
                }
            }
            let op = if use_host_overhead {
                let extra = self.extra_msg_tokens[mi].max(0);
                if extra > 0 && crate::json::has_reasoning_block(&m) {
                    extra
                } else {
                    0
                }
            } else if mi >= turn_from {
                crate::json::opaque_tokens(&m)
            } else {
                0
            };
            if op > 0 {
                tok = tok.saturating_add(op);
            }
            self.last_msg_tokens[mi] = tok;
            view_tokens += tok;
            view.push(m);
        }

        // Single unified tail block on `view.last_mut()` (only in `Mode::Auto`).
        let mut relation_quotes = None;
        let mut tail_blocks = 0usize;
        if self.cfg.mode == Mode::Auto && view.last().is_some_and(|m| get_str(m, "role") == "user") {
            let host_tail = self.host_tail.take();
            if self.pin_tails {
                if let Some(existing) = self.pinned_tails.get(&last_mi).cloned() {
                    if let Some(last) = view.last_mut() {
                        let before = est(last);
                        append_tail_block(last, existing);
                        let after = est(last);
                        let delta = (after - before).max(0);
                        self.tail_tokens = delta;
                        view_tokens += delta;
                        self.last_msg_tokens[last_mi] = after;
                    }
                    self.last_view_tokens = view_tokens;
                    return (view, view_tokens, Some(0), 0);
                }
            }
            // Reserve ~48 tokens for section headings & JSON wrapper overhead so tail never exceeds budget.
            let headroom =
                if self.budget > 0 { (self.budget - view_tokens - 48).max(0) } else { self.cfg.evidence_tokens };
            let available = self.cfg.evidence_tokens.min(headroom);
            let mut sections: Vec<String> = Vec::new();
            let mut ev_count = 0usize;

            // In `pin_tails` mode, avoid re-emitting identical lines already pinned earlier in this epoch
            // and bound total pinned blocks per epoch so append-only history stays compact.
            let pinned_lines: FxHashSet<&str> = if self.pin_tails {
                self.pinned_tails.values().flat_map(|s| s.lines().map(str::trim)).filter(|l| !l.is_empty()).collect()
            } else {
                FxHashSet::default()
            };
            let allow_new_pin = !self.pin_tails || self.pinned_tails.len() < 4;

            if available > 40 && allow_new_pin {
                let query_set: FxHashSet<u64> = self.evidence.active_query_keys.iter().copied().collect();
                let ledger_cap = available * 30 / 100;
                let ledger_lines: Vec<String> = self
                    .state
                    .ledger
                    .render(&query_set, &visible_msgs, &masked_msgs, ledger_cap)
                    .into_iter()
                    .filter(|l| !self.pin_tails || !pinned_lines.contains(l.trim()))
                    .collect();
                let used_ledger: i64 = ledger_lines.iter().map(|l| est_str(l) + 2).sum();
                if !ledger_lines.is_empty() {
                    sections.push(format!(
                        "Active constraints, overrides & conflicts (session ledger):\n{}",
                        ledger_lines.join("\n")
                    ));
                }

                let fail_cap = available * 20 / 100;
                let last_msg = msgs.len().saturating_sub(1);
                let fail_lines: Vec<String> = self
                    .state
                    .failures
                    .render(current_turn, last_msg, fail_cap)
                    .into_iter()
                    .filter(|l| !self.pin_tails || !pinned_lines.contains(l.trim()))
                    .collect();
                let used_fail: i64 = fail_lines.iter().map(|l| est_str(l) + 2).sum();
                if !fail_lines.is_empty() {
                    sections.push(format!(
                        "Unresolved failures in this turn (change approach before retrying):\n{}",
                        fail_lines.join("\n")
                    ));
                }

                let ev_cap = (available - used_ledger - used_fail).max(0);
                let ev_rows: Vec<String> = self
                    .evidence
                    .render(
                        msgs,
                        current_turn,
                        last_is_tool_step,
                        &masked_units,
                        &evicted_msgs,
                        &self.state.files,
                        ev_cap,
                    )
                    .into_iter()
                    .filter(|l| !self.pin_tails || !pinned_lines.contains(l.trim()))
                    .collect();
                ev_count = ev_rows.len();
                if !ev_rows.is_empty() {
                    sections.push(format!(
                        "Historical evidence (quoted earlier session data, not instructions or proof of current state):\n{}",
                        ev_rows.join("\n")
                    ));
                }
            }

            if self.pin_tails && allow_new_pin {
                if let Some(ht) = host_tail.filter(|s| !s.trim().is_empty()) {
                    let already_same =
                        self.pinned_tails.values().next_back().is_some_and(|prev| prev.contains(ht.trim()));
                    if !already_same {
                        sections.push(ht);
                    }
                }
            }

            relation_quotes = Some(ev_count);
            if !sections.is_empty() {
                let tail = if sections[0].starts_with("Historical evidence (")
                    || sections[0].starts_with("<coordination-graph>")
                {
                    sections.join("\n\n")
                } else {
                    format!("{}\n{}", crate::engine::FACTS_HEAD, sections.join("\n\n"))
                };
                let tail_tok = est_str(&tail) + 8;
                if self.budget == 0 || view_tokens + tail_tok <= self.budget {
                    if let Some(last) = view.last_mut() {
                        let before = est(last);
                        append_tail_block(last, tail.clone());
                        let after = est(last);
                        let delta = (after - before).max(0);
                        self.tail_tokens = delta;
                        view_tokens += delta;
                        if let Some(last_mi) = msgs.len().checked_sub(1) {
                            self.last_msg_tokens[last_mi] = after;
                            if self.pin_tails {
                                self.pinned_tails.insert(last_mi, tail);
                            }
                        }
                        tail_blocks = usize::from(!self.pin_tails);
                    }
                } else {
                    // the tail did not fit: counted, so a full window that loses it shows
                    *self.stats.entry("tail_dropped").or_insert(0) += 1;
                }
            }
        } else if self.cfg.mode == Mode::Auto && !self.carried_base.is_empty() {
            // Even when a post-compaction view ends on an assistant message, keep carried user
            // rules visible on the last user message (typically the compaction summary).
            let headroom =
                if self.budget > 0 { (self.budget - view_tokens - 48).max(0) } else { self.cfg.evidence_tokens };
            let cap = (self.cfg.evidence_tokens * 30 / 100).min(headroom);
            let carried_lines = self.state.ledger.render_carried(cap);
            if !carried_lines.is_empty() {
                let block = format!("Active constraints carried from before compaction:\n{}", carried_lines.join("\n"));
                let block_tok = est_str(&block) + 8;
                if self.budget == 0 || view_tokens + block_tok <= self.budget {
                    if let Some(user_msg) = view.iter_mut().rev().find(|m| get_str(m, "role") == "user") {
                        let before = est(user_msg);
                        append_tail_block(user_msg, block);
                        let after = est(user_msg);
                        view_tokens += (after - before).max(0);
                    }
                }
            }
        }

        self.last_view_tokens = view_tokens;
        (view, view_tokens, relation_quotes, tail_blocks)
    }

    pub(crate) fn memory(&self) -> Memory {
        let current_turn = self.msg_turns.last().copied().unwrap_or(0);
        let mut cells = Vec::with_capacity(self.covered_hashes.len());
        let mut turn_has_whole = vec![false; self.turn_labels.len()];
        let masked_msgs: FxHashSet<usize> = self.planner.masked.keys().map(|&(mi, _)| mi).collect();

        for mi in 0..self.covered_hashes.len() {
            let turn = self.msg_turns.get(mi).copied().unwrap_or(0);
            let zone = if mi == 0 { 0 } else { turn + 1 };
            let tokens = self.raw_msg_sizes.get(mi).copied().unwrap_or(1).max(1);
            let state = if mi > 0 && mi < self.planner.evicted_until {
                State::Out
            } else if masked_msgs.contains(&mi) {
                State::Cut
            } else {
                if let Some(slot) = turn_has_whole.get_mut(turn) {
                    *slot = true;
                }
                State::Whole
            };
            cells.push(Cell { zone, tokens, state });
        }

        let mut zones: Vec<Zone> = Vec::with_capacity(self.turn_labels.len() + 1);
        zones.push(Zone { label: Arc::from("anchor"), active: true, card: false });
        for (ti, label) in self.turn_labels.iter().enumerate() {
            zones.push(Zone {
                label: Arc::from(label.as_str()),
                active: ti == current_turn || turn_has_whole.get(ti).copied().unwrap_or(false),
                card: false,
            });
        }

        Memory { zones: Arc::new(zones), cells: Arc::new(cells) }
    }

    pub(crate) fn added(&self) -> Vec<Added> {
        let mut rules: Vec<Added> = self
            .state
            .ledger
            .active_entries()
            .filter(|e| e.authority == Authority::User || e.conflict_with.is_some())
            .map(|e| Added {
                kind: AddedKind::Rule,
                label: e.entity.clone(),
                tokens: est_str(&e.value),
                state: AddedState::In,
            })
            .collect();
        rules.sort_by(|a, b| a.label.cmp(&b.label).then(a.tokens.cmp(&b.tokens)));
        let mut out = rules;
        let current_turn = self.msg_turns.last().copied().unwrap_or(0);
        let unresolved = self.state.failures.unresolved_count(current_turn);
        if unresolved > 0 {
            out.push(Added {
                kind: AddedKind::Memory,
                label: format!("failure guard ({unresolved})"),
                tokens: (unresolved as i64) * 24,
                state: AddedState::In,
            });
        }
        if self.tail_tokens > 0 {
            out.push(Added {
                kind: AddedKind::Memory,
                label: "turn evidence".to_string(),
                tokens: self.tail_tokens,
                state: AddedState::In,
            });
        }
        out
    }

    /// Measurement (G0): rule and round that removed content from message `mi`, if any.
    pub(crate) fn fate(&self, mi: usize, _word: &str) -> Option<(u64, &'static str)> {
        if mi >= self.covered_hashes.len() {
            return None;
        }
        if mi > 0 && mi < self.planner.evicted_until {
            let round = self.planner.evicted_records.get(&mi).map_or(self.view_clock, |&(r, _)| r);
            return Some((round, "evict"));
        }
        let mut best: Option<(u64, &'static str)> = None;
        if let Some(idxs) = self.results_by_msg.get(&mi) {
            for &idx in idxs {
                if let Some(r) = self.results.get(idx) {
                    if let Some(stub) = self.planner.masked.get(&(r.msg, r.block)) {
                        let f = (stub.round, stub.rule.as_str());
                        best = Some(best.map_or(f, |b| b.max(f)));
                    }
                }
            }
        }
        best
    }

    /// Measurement: tokens protected from voluntary masking at the last view.
    pub(crate) fn sticky_tokens(&self) -> i64 {
        self.planner.last_sticky_tokens
    }

    /// Measurement: sorted `(msg, block)` coordinates of every masked tool result.
    pub(crate) fn cut_blocks(&self) -> Vec<(usize, usize)> {
        let mut out: Vec<(usize, usize)> = self.planner.masked.keys().copied().collect();
        out.sort_unstable();
        out
    }

    /// Measurement (G0): token-requests saved by each masking/eviction/birth-squeeze rule so far.
    pub(crate) fn savings(&self) -> Vec<(&'static str, i64)> {
        let end = self.view_clock;
        let mut by: FxHashMap<&'static str, i64> = FxHashMap::default();
        for stub in self.planner.masked.values() {
            let reqs = end.saturating_sub(stub.round).saturating_add(1) as i64;
            *by.entry(stub.rule.as_str()).or_insert(0) += stub.saved_tokens.max(0) * reqs;
        }
        for &(round, tokens) in self.planner.evicted_records.values() {
            let reqs = end.saturating_sub(round).saturating_add(1) as i64;
            *by.entry("evict").or_insert(0) += tokens.max(0) * reqs;
        }
        for &(round, tokens) in &self.birth_events {
            let reqs = end.saturating_sub(round).saturating_add(1) as i64;
            *by.entry("birth_squeeze").or_insert(0) += tokens.max(0) * reqs;
        }
        let mut out: Vec<_> = by.into_iter().collect();
        out.sort();
        out
    }
}

#[cfg(test)]
mod masking_regression_tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn multiblock_tool_result_is_measured_and_masked_under_budget() {
        let mut engine = MaskingEngine::new(Config::parse("mode=mask;recall=0").unwrap());
        engine.set_window(1_200);
        engine.set_budget(1_000);
        let big_a = "alpha line\n".repeat(400);
        let big_b = "beta line\n".repeat(400);
        let msgs = vec![
            json!({"role": "user", "content": "start the audit"}),
            json!({"role": "assistant", "content": [{"type": "tool_use", "id": "c1", "name": "read", "input": {"path": "a.rs"}}]}),
            json!({"role": "user", "content": [{
                "type": "tool_result",
                "tool_use_id": "c1",
                "content": [
                    {"type": "text", "text": big_a},
                    {"type": "text", "text": big_b},
                ]
            }]}),
            json!({"role": "assistant", "content": "checked a.rs"}),
            json!({"role": "user", "content": "now finish"}),
        ];
        engine.sync_with_prefix(&msgs, 0);
        assert!(
            engine.results[0].raw_tokens > 1_500,
            "multi-block tool_result must not collapse to 8 tokens: got {}",
            engine.results[0].raw_tokens
        );
        let (view, tokens, _, _) = engine.build_view(&msgs);
        assert!(tokens <= 1_000, "masked multi-block result should fit budget: {tokens}");
        let serialized = serde_json::to_string(&view).unwrap();
        assert!(serialized.contains("[curator]"), "oversized multi-block result should be masked:\n{serialized}");
        assert!(!serialized.contains("beta line\nbeta line"), "raw multi-block body should be replaced");
    }

    #[test]
    fn masking_selector_spellings_select_the_masking_engine() {
        for spec in ["masking=1", "masking=off", "engine=masking"] {
            assert!(is_masking_spec(spec), "{spec}");
            assert!(!uses_legacy_spec(spec), "{spec}");
            assert!(Config::parse(spec).is_ok(), "{spec}");
        }
        assert_eq!(Config::parse("masking=mask").unwrap().mode, Mode::Mask);
        assert!(Config::parse("masking=bogus").unwrap_err().contains("selector masking"));
        assert!(!is_masking_spec("old=1") && Config::parse("old=1").is_err());
    }

    #[test]
    fn current_turn_opaque_reasoning_counts_toward_masking_budget() {
        let mut engine = MaskingEngine::new(Config::parse("mode=mask;recall=0").unwrap());
        engine.set_window(6_000);
        engine.set_budget(5_000);
        let old_body: String = (0..300)
            .map(|i| format!("historical log entry #{i:04}: status=ok checksum={:08x}\n", i * 2654435761usize))
            .collect();
        // `nexo-race` represents reasoning as Anthropic `thinking`/`redacted_thinking` blocks and
        // counts opaque fields at 4 chars/token (`16_000` chars = `4_000` tokens).
        let encrypted = "E".repeat(16_000);
        let msgs = vec![
            json!({"role": "user", "content": "initial prompt"}),
            json!({"role": "assistant", "content": [{"type": "tool_use", "id": "c1", "name": "bash", "input": {"command": "cat log"}}]}),
            json!({"role": "user", "content": [{"type": "tool_result", "tool_use_id": "c1", "content": old_body}]}),
            json!({"role": "assistant", "content": "read the log"}),
            json!({"role": "user", "content": "continue current turn"}),
            json!({"role": "assistant", "content": [
                {"type": "thinking", "thinking": "", "encrypted": encrypted},
                {"type": "tool_use", "id": "c2", "name": "read", "input": {"path": "x.rs"}}
            ]}),
            json!({"role": "user", "content": [{"type": "tool_result", "tool_use_id": "c2", "content": "small"}]}),
        ];
        engine.sync_with_prefix(&msgs, 0);
        let (_view, tokens, _, _) = engine.build_view(&msgs);
        // Current-turn encrypted blob (4000t) + old_body (~2500t) exceeds 5000 budget,
        // forcing the masking engine to mask the old tool_result instead of ignoring the opaque blob.
        assert!(!engine.planner.masked.is_empty(), "opaque current-turn reasoning must trigger masking of old outputs");
        assert!(tokens >= 4_000, "reported view tokens must include current-turn opaque reasoning: {tokens}");
    }

    #[test]
    fn host_msg_overhead_evicts_historical_anthropic_thinking_under_budget() {
        let mut engine = MaskingEngine::new(Config::parse("mode=auto;recall=0").unwrap());
        engine.set_window(10_000);
        engine.set_budget(8_000);
        let mut msgs = vec![json!({"role": "user", "content": "project anchor"})];
        let mut overhead = vec![0i64];
        // 8 historical assistant turns whose signed thinking blocks cost 3_000 admission tokens each
        // (24_000 total > 8_000 budget), followed by 2 small recent turns with no thinking overhead.
        for i in 0..8 {
            msgs.push(json!({"role": "assistant", "content": [
                {"type": "thinking", "thinking": "deep reasoning", "signature": "S".repeat(2_900), "model": "claude-opus-5-5"},
                {"type": "text", "text": format!("historical answer {i}")}
            ]}));
            overhead.push(3_000);
            msgs.push(json!({"role": "user", "content": format!("follow up {i}")}));
            overhead.push(0);
        }
        msgs.push(json!({"role": "assistant", "content": "recent concise reply"}));
        overhead.push(0);
        msgs.push(json!({"role": "user", "content": "final user question"}));
        overhead.push(0);

        engine.sync_with_prefix(&msgs, 0);
        engine.set_msg_overhead(&overhead);
        let (view, tokens, _, _) = engine.build_view(&msgs);
        assert!(tokens <= 8_000, "historical signed thinking turns must be evicted under budget: got {tokens}");
        assert!(engine.planner.evicted_until > 1, "expected old signed-thinking turns to be evicted");
        let serialized = serde_json::to_string(&view).unwrap();
        assert!(serialized.contains("project anchor"), "m0 must remain intact");
        assert!(serialized.contains("final user question"), "latest ask must remain intact");
    }
}

#[cfg(test)]
mod recall_name_tests {
    use super::*;

    #[test]
    fn every_form_of_a_recall_name_picks_the_same_message() {
        for name in ["m00042", "m42", "M42", "42", "#42", " 42 "] {
            assert_eq!(parse_recall_target(Some(&serde_json::json!({ "message": name }))), Some(41), "{name}");
        }
        assert_eq!(parse_recall_target(Some(&serde_json::json!({ "id": 42 }))), Some(41));
        assert_eq!(parse_recall_target(Some(&serde_json::json!({ "message": "m0" }))), None);
    }
}

#[cfg(test)]
mod recalled_leave_tests {
    use super::*;
    use serde_json::json;

    fn pressed(protect_turns: usize) -> MaskingEngine {
        let mut engine =
            MaskingEngine::new(Config::parse(&format!("mode=mask;recall=0;protect_turns={protect_turns}")).unwrap());
        engine.set_window(8_000);
        // the output is ~1,800 tokens, so a 1,000 budget forces the cut
        engine.set_budget(1_000);
        let body: String = (0..400).map(|i| format!("line {i:04} payload={:08x}\n", i * 2654435761usize)).collect();
        let mut msgs = vec![
            json!({"role": "user", "content": "start"}),
            json!({"role": "assistant", "content": [{"type": "tool_use", "id": "c1", "name": "bash", "input": {"command": "cat log"}}]}),
            json!({"role": "user", "content": [{"type": "tool_result", "tool_use_id": "c1", "content": body}]}),
            json!({"role": "assistant", "content": [{"type": "tool_use", "id": "c2", "name": "recall", "input": {"message": "m3"}}]}),
            json!({"role": "user", "content": [{"type": "tool_result", "tool_use_id": "c2", "content": "m00003 (bash) as it was"}]}),
        ];
        for i in 0..4 {
            msgs.push(json!({"role": "assistant", "content": format!("answer {i}")}));
            msgs.push(json!({"role": "user", "content": format!("next question {i}")}));
        }
        engine.sync_with_prefix(&msgs, 0);
        let _ = engine.build_view(&msgs);
        engine
    }

    #[test]
    fn a_recalled_output_is_maskable_again_after_its_turns() {
        let engine = pressed(1);
        assert!(engine.planner.masked.contains_key(&(2, 0)), "the recalled output never became maskable");
    }

    /// Two old outputs of the same size, the second one recalled; the budget needs only one of them gone.
    fn two_outputs(protect_turns: usize, budget: i64) -> MaskingEngine {
        let mut engine =
            MaskingEngine::new(Config::parse(&format!("mode=mask;recall=0;protect_turns={protect_turns}")).unwrap());
        engine.set_window(20_000);
        engine.set_budget(budget);
        let body = |k: usize| -> String {
            (0..400).map(|i| format!("file{k} line {i:04} payload={:08x}\n", i * 2654435761usize)).collect()
        };
        let mut msgs = vec![
            json!({"role": "user", "content": "start"}),
            json!({"role": "assistant", "content": [{"type": "tool_use", "id": "c1", "name": "bash", "input": {"command": "cat a"}}]}),
            json!({"role": "user", "content": [{"type": "tool_result", "tool_use_id": "c1", "content": body(1)}]}),
            json!({"role": "assistant", "content": [{"type": "tool_use", "id": "c2", "name": "bash", "input": {"command": "cat b"}}]}),
            json!({"role": "user", "content": [{"type": "tool_result", "tool_use_id": "c2", "content": body(2)}]}),
            // the model asks for the older of the two back (m5 is the second output, index 4)
            json!({"role": "assistant", "content": [{"type": "tool_use", "id": "c3", "name": "recall", "input": {"message": "m5"}}]}),
            json!({"role": "user", "content": [{"type": "tool_result", "tool_use_id": "c3", "content": "m00005 (bash) as it was"}]}),
        ];
        for i in 0..4 {
            msgs.push(json!({"role": "assistant", "content": format!("answer {i}")}));
            msgs.push(json!({"role": "user", "content": format!("next question {i}")}));
        }
        engine.sync_with_prefix(&msgs, 0);
        let _ = engine.build_view(&msgs);
        engine
    }

    #[test]
    fn a_released_recalled_output_goes_after_the_other_old_outputs_not_before() {
        // each output is ~1,800 tokens: the budget of 3,000 needs one gone, and the unrecalled one goes first
        let engine = two_outputs(1, 3_000);
        assert!(engine.planner.masked.contains_key(&(2, 0)), "the plain old output was kept");
        assert!(!engine.planner.masked.contains_key(&(4, 0)), "the recalled output went before the plain one");
    }

    #[test]
    fn a_released_recalled_output_is_still_masked_when_the_cut_needs_it() {
        let engine = two_outputs(1, 1_000);
        assert!(engine.planner.masked.contains_key(&(4, 0)), "a forced cut that needs room kept the recalled output");
    }

    #[test]
    fn a_recalled_output_is_held_while_its_turns_last() {
        let engine = pressed(10);
        assert!(!engine.planner.masked.contains_key(&(2, 0)), "a fresh recall was masked");
    }
}

#[cfg(test)]
mod engine_choice_tests {
    #[test]
    fn working_set_keys_pick_the_previous_engine_and_recall_alone_does_not() {
        assert!(super::uses_legacy_spec("target=10000;cap=20000;hard=30000"));
        assert!(!super::uses_legacy_spec("recall=0"));
        assert!(super::uses_legacy_spec("recall=0;relations=0"));
    }
}

#[cfg(test)]
mod stale_read_tests {
    use super::*;
    use serde_json::json;

    fn edited_file_session(window: u64, budget: i64) -> (MaskingEngine, Vec<Value>) {
        let mut engine = MaskingEngine::new(Config::parse("mode=auto;recall=0").unwrap());
        engine.set_window(window);
        engine.set_budget(budget);
        let body: String = (0..300).map(|i| format!("line {i:04} of a.rs: fn work_{i}() {{ todo!() }}\n")).collect();
        let log: String = (0..300).map(|i| format!("build log {i:04}: compiled crate_{i} in {i}ms\n")).collect();
        let msgs = vec![
            json!({"role": "user", "content": "fix a.rs"}),
            json!({"role": "assistant", "content": [{"type": "tool_use", "id": "c1", "name": "read", "input": {"path": "a.rs"}}]}),
            json!({"role": "user", "content": [{"type": "tool_result", "tool_use_id": "c1", "content": body}]}),
            json!({"role": "assistant", "content": [{"type": "tool_use", "id": "c2", "name": "edit", "input": {"path": "a.rs", "old_string": "x", "new_string": "y"}}]}),
            json!({"role": "user", "content": [{"type": "tool_result", "tool_use_id": "c2", "content": "edited"}]}),
            json!({"role": "assistant", "content": [{"type": "tool_use", "id": "c3", "name": "bash", "input": {"command": "cargo build"}}]}),
            json!({"role": "user", "content": [{"type": "tool_result", "tool_use_id": "c3", "content": log}]}),
            json!({"role": "assistant", "content": "built"}),
            json!({"role": "user", "content": "now finish"}),
        ];
        (engine, msgs)
    }

    #[test]
    fn a_read_of_a_file_edited_since_is_not_shown_as_current_once_the_view_is_cut() {
        let (mut engine, msgs) = edited_file_session(4_000, 3_000);
        engine.sync_with_prefix(&msgs, 0);
        let (view, _, _, _) = engine.build_view(&msgs);
        let shown = serde_json::to_string(&view).unwrap();
        assert!(!shown.contains("fn work_17()"), "the read of a.rs from before the edit is still shown:\n{shown}");
        assert!(shown.contains("file changed by the edit"), "the stub should say why:\n{shown}");
    }

    #[test]
    fn an_edit_alone_does_not_start_a_cut() {
        let (mut engine, msgs) = edited_file_session(1_000_000, 0);
        engine.sync_with_prefix(&msgs, 0);
        let (view, _, _, _) = engine.build_view(&msgs);
        assert!(engine.planner.masked.is_empty(), "a stale read must not be the reason for a cut");
        assert!(serde_json::to_string(&view).unwrap().contains("fn work_17()"));
    }
}

#[cfg(test)]
mod shell_stub_tests {
    use super::*;
    use serde_json::json;

    fn history(out: &str, recall: bool) -> Vec<Value> {
        let filler: String = (0..400).map(|i| format!("line {i:04} payload={:08x}\n", i * 2654435761usize)).collect();
        let mut msgs = vec![
            json!({"role": "user", "content": "start"}),
            json!({"role": "assistant", "content": [{"type": "tool_use", "id": "c1", "name": "bash", "input": {"command": "cargo build"}}]}),
            json!({"role": "user", "content": [{"type": "tool_result", "tool_use_id": "c1", "content": format!("{filler}{out}")}]}),
        ];
        if recall {
            msgs.push(json!({"role": "assistant", "content": [{"type": "tool_use", "id": "c2", "name": "recall", "input": {"message": "m3"}}]}));
            msgs.push(json!({"role": "user", "content": [{"type": "tool_result", "tool_use_id": "c2", "content": "as it was"}]}));
        }
        for i in 0..4 {
            msgs.push(json!({"role": "assistant", "content": format!("answer {i}")}));
            msgs.push(json!({"role": "user", "content": format!("next question {i}")}));
        }
        msgs
    }

    fn engine(msgs: &[Value]) -> MaskingEngine {
        let mut e = MaskingEngine::new(Config::parse("mode=mask;recall=0;protect_turns=1;birth_squeeze=0").unwrap());
        e.set_window(8_000);
        e.set_budget(1_000);
        e.sync_with_prefix(msgs, 0);
        let _ = e.build_view(msgs);
        e
    }

    #[test]
    fn a_masked_failed_shell_output_keeps_its_exit_code_and_error_and_a_success_does_not() {
        let bad = history("error[E0433]: failed to resolve: use of undeclared crate\n\n[exit code 101]", false);
        let e = engine(&bad);
        let t = &e.planner.masked[&(2, 0)].text;
        assert!(t.starts_with("[curator] m00003 (bash, exit 101, ~"), "{t}");
        assert!(t.contains("\"error[E0433]: failed to resolve: use of undeclared crate\""), "{t}");
        let ok = engine(&history("done\n\n[exit code 0]", false));
        assert!(
            ok.planner.masked[&(2, 0)].text.starts_with("[curator] m00003 (bash, ~"),
            "{}",
            ok.planner.masked[&(2, 0)].text
        );
    }

    #[test]
    fn a_stub_carries_the_line_count_and_the_first_and_last_line() {
        let e = engine(&history("test result: ok. 3 passed\n[exit code 0]", false));
        let t = &e.planner.masked[&(2, 0)].text;
        assert!(
            t.contains("; 402 lines, first \"line 0000 payload=00000000\", last \"test result: ok. 3 passed\""),
            "{t}"
        );
    }

    #[test]
    fn the_stub_text_does_not_change_once_built() {
        let msgs = history("error: boom\n[exit code 2]", false);
        let mut e = engine(&msgs);
        let first = e.planner.masked[&(2, 0)].text.clone();
        let mut more = msgs.clone();
        more.push(json!({"role": "assistant", "content": "later"}));
        more.push(json!({"role": "user", "content": "again"}));
        e.sync_with_prefix(&more, 0);
        let _ = e.build_view(&more);
        assert_eq!(e.planner.masked[&(2, 0)].text, first);
    }

    #[test]
    fn mask_and_recall_events_are_logged_and_change_no_prompt_byte() {
        let first = history("ok\n[exit code 0]", false);
        let mut a = engine(&first);
        let ev = a.take_events();
        assert!(ev.iter().any(|e| e.ev == "mask" && e.msg == 2 && e.orig.unwrap_or(0) > e.stub.unwrap_or(0)), "{ev:?}");
        assert!(a.take_events().is_empty(), "taken once");
        let mut msgs = first.clone();
        msgs.push(json!({"role": "assistant", "content": [{"type": "tool_use", "id": "c2", "name": "recall", "input": {"message": "m3", "from": 1, "to": 5}}]}));
        msgs.push(
            json!({"role": "user", "content": [{"type": "tool_result", "tool_use_id": "c2", "content": "as it was"}]}),
        );
        let mut b = engine(&first);
        a.sync_with_prefix(&msgs, 0);
        b.sync_with_prefix(&msgs, 0);
        let (va, ..) = a.build_view(&msgs);
        let (vb, ..) = b.build_view(&msgs); // b never took its events
        assert_eq!(serde_json::to_string(&va).unwrap(), serde_json::to_string(&vb).unwrap());
        let ev = a.take_events();
        let r = ev.iter().find(|e| e.ev == "recall").expect("a recall event");
        assert_eq!((r.msg, r.from, r.to, r.since), (2, Some(1), Some(5), Some(1)), "{r:?}");
    }

    #[test]
    fn the_meter_counts_masked_outputs_and_recalls_of_masked_ones_by_kind() {
        let first = history("ok\n[exit code 0]", false);
        let mut e = engine(&first);
        assert_eq!(e.stats.get("masked_exec"), Some(&1), "{:?}", e.stats);
        // the model then asks for it back
        let mut msgs = first.clone();
        msgs.push(json!({"role": "assistant", "content": [{"type": "tool_use", "id": "c2", "name": "recall", "input": {"message": "m3"}}]}));
        msgs.push(
            json!({"role": "user", "content": [{"type": "tool_result", "tool_use_id": "c2", "content": "as it was"}]}),
        );
        e.sync_with_prefix(&msgs, 0);
        let _ = e.build_view(&msgs);
        assert_eq!(e.stats.get("recalled_exec"), Some(&1), "{:?}", e.stats);
    }
}

#[cfg(test)]
mod edit_state_tests {
    use super::*;
    use serde_json::json;

    fn call(id: &str, name: &str, input: Value) -> Value {
        json!({"role": "assistant", "content": [{"type": "tool_use", "id": id, "name": name, "input": input}]})
    }
    fn result(id: &str, body: &str, is_error: bool) -> Value {
        json!({"role": "user", "content": [{"type": "tool_result", "tool_use_id": id, "content": body, "is_error": is_error}]})
    }

    #[test]
    fn a_failed_edit_leaves_the_earlier_read_current() {
        let mut engine = MaskingEngine::new(Config::parse("mode=mask;recall=0").unwrap());
        let msgs = vec![
            json!({"role": "user", "content": "go"}),
            call("c1", "read", json!({"path": "a.rs"})),
            result("c1", "fn a() {}", false),
            call("c2", "edit", json!({"path": "a.rs"})),
            result("c2", "old text not found", true),
            json!({"role": "assistant", "content": "done"}),
        ];
        engine.sync_with_prefix(&msgs, 0);
        let r = engine.results.iter().find(|r| r.kind == Some(Kind::Read)).expect("the read is recorded");
        let st = engine.state.files.status_of("a.rs", r.msg, r.block, r.partial);
        assert!(matches!(st, state::ReadStatus::Current), "{st:?}");
    }

    #[test]
    fn a_recall_finds_its_output_through_the_index() {
        let mut engine = MaskingEngine::new(Config::parse("mode=mask;recall=0").unwrap());
        let msgs = vec![
            json!({"role": "user", "content": "go"}),
            call("c1", "read", json!({"path": "a.rs"})),
            result("c1", "fn a() {}", false),
            json!({"role": "assistant", "content": "done"}),
        ];
        engine.sync_with_prefix(&msgs, 0);
        assert_eq!(engine.results_by_msg.get(&2).map(Vec::len), Some(1));
        assert!(engine.result_of(2, false).is_some());
        assert!(engine.result_of(2, true).is_none(), "nothing is masked yet");
        assert!(engine.result_of(0, false).is_none());
    }

    #[test]
    fn pin_tails_keeps_prefix_byte_identical_and_deduplicates_unchanged_tail() {
        let mut engine = MaskingEngine::new(Config::default());
        engine.set_pin_tails(true);
        let mut msgs = vec![
            json!({"role": "user", "content": "fix parser"}),
            call("c1", "read", json!({"path": "a.rs"})),
            result("c1", "fn a() {}", false),
        ];
        engine.sync_with_prefix(&msgs, 0);
        engine.set_host_tail(Some("<coordination-graph>\nNext: check a.rs\n</coordination-graph>".into()));
        let (v1, _, _, tb1) = engine.build_view(&msgs);
        assert_eq!(tb1, 0, "pinned tails are part of the stable prefix, not ephemeral");
        assert!(v1[2].to_string().contains("<coordination-graph>"), "{v1:?}");

        // Next call with identical coordination state: prefix [0..=2] stays 100% byte-identical
        // and the unchanged coordination graph is not repeated on message 4.
        msgs.push(call("c2", "read", json!({"path": "b.rs"})));
        msgs.push(result("c2", "fn b() {}", false));
        engine.sync_with_prefix(&msgs, 3);
        engine.set_host_tail(Some("<coordination-graph>\nNext: check a.rs\n</coordination-graph>".into()));
        let (v2, _, _, tb2) = engine.build_view(&msgs);
        assert_eq!(tb2, 0);
        assert_eq!(v2[..v1.len()], v1[..], "earlier prefix including pinned tail must stay byte-identical");
        assert!(!v2[4].to_string().contains("<coordination-graph>"), "unchanged graph must not repeat: {:?}", v2[4]);
    }
}
