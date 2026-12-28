//! The curator of one conversation: the view it returns for each model call.

use indexmap::IndexMap;
use serde_json::{json, Map, Value};

use crate::engine::{Added, Engine};
use crate::mechanical::MARK;
use crate::params::params;
use crate::{json, msg, Memory, State};

/// The share of the view by which a call's recorded miss may pass the engine's own estimate of it before the
/// call counts as one the engine got wrong (`cal_off`).
const CAL_OFF: f64 = 0.1;

fn one_f64() -> f64 {
    1.0
}

/// What one call of the curator returns.
#[derive(Debug, Clone)]
pub struct Reply {
    /// The messages to send.
    pub view: Vec<Value>,
    /// Their tokens (estimated).
    pub tokens: i64,
    /// What the curator did so far, by kind.
    pub stats: IndexMap<&'static str, i64>,
    /// Every message, by zone, and whether the view takes it.
    pub memory: Memory,
    /// Messages this call put in the view: new ones and ones brought back.
    pub added: usize,
    /// Of those, the ones that were in the conversation already and had been left out: what the curator
    /// moved, as against what the conversation itself appended.
    pub back: usize,
    /// Messages this call took out of the view or cut.
    pub removed: usize,
    /// What the view carries beyond the conversation and what it holds back, by name and size.
    pub curated: Vec<Added>,
    /// Complete historical quotes in this view; None when relational retrieval is off.
    pub relation_quotes: Option<usize>,
    /// Number of ephemeral trailing text blocks RACE appended to the final message of `view`.
    pub tail_blocks: usize,
}

/// The curator of one conversation. A copy shares the engine's large parts until one of the two changes them.
#[derive(Clone, serde::Serialize, serde::Deserialize)]
pub struct Race {
    pub(crate) spec: String,
    pub(crate) eng: Engine,
    /// Default prefix-stable RACE engine (`None` only when `spec` selects `engine=legacy` or legacy knobs).
    #[serde(default)]
    pub(crate) masking: Option<Box<crate::masking::MaskingEngine>>,
    pub(crate) head_tokens: u64,
    /// Tokens the model takes in a call, less its reply (0: no limit).
    pub(crate) window: u64,
    /// The model calls left, this one included, when the host knows them (`Race::calls_left`).
    pub(crate) left: Option<u64>,
    /// What a cached input token costs against an uncached one, from the provider's prices (`None`: the
    /// spec's `ratio`).
    pub(crate) price_ratio: Option<f64>,
    /// Cache-write rate divided by uncached input rate (1.0 when writes carry no surcharge).
    #[serde(default = "one_f64")]
    pub(crate) write_ratio: f64,
    /// Provider `LongTier` prompt threshold in estimated tokens (0: none).
    #[serde(default)]
    pub(crate) long_above: i64,
    /// Optional explicit prompt-cache TTL in seconds (`None`: inferred from write ratio).
    #[serde(default)]
    pub(crate) ttl_secs: Option<f64>,
    /// Each message's state in the last view (`whole`, `cut`, `out`).
    pub(crate) last: Vec<State>,
    /// The tools the host offers (their names), when it said.
    pub(crate) tools: Option<Vec<String>>,
    /// For each position of the last view, a hash of the text the window paged there (`None`: not paged).
    pub(crate) paged: Vec<Option<u64>>,
    /// The engine's `miss` count when the host last said what the provider read (`cached`), so the next
    /// call's own predicted miss is the difference (`None`: no call has been answered yet).
    #[serde(default)]
    pub(crate) cal_miss: Option<i64>,
    /// How many messages the last answered call was made from, so the messages after them are the new tail of
    /// the next one.
    #[serde(default)]
    pub(crate) cal_len: usize,
    /// How many messages the last view was made from.
    #[serde(default)]
    pub(crate) cal_seen: usize,
    /// Whether the engine started over since the last answered call (the host rewrote the history).
    #[serde(default)]
    pub(crate) cal_fresh: bool,
    /// Transient host-supplied per-message admission overhead (e.g. historical signed thinking blocks
    /// echoed by Anthropic and 1-byte/token opaque reserves), indexed by `messages`. Skipped in snapshots.
    #[serde(skip)]
    pub(crate) msg_overhead: Vec<i64>,
    /// When true, tight-window paging leaves media blocks (images/documents/audio) intact for hosts
    /// that enforce their own fail-closed media admission policy (e.g. `window_fit`). Default false.
    #[serde(skip)]
    pub(crate) preserve_media: bool,
}

impl Race {
    /// A curator with the settings of ``spec`` (`key=value` pairs separated by `;`).
    ///
    /// Empty specs (`""`) and modern RACE knobs (`mode`, `birth_squeeze`, `rewrite_margin`,
    /// `horizon_steps`, `ceiling_frac`, `protect_turns`, `evidence_tokens`, `reread_prior`,
    /// `recall`, `directives`, `ratio`) run the upgraded prefix-stable RACE engine by default.
    /// Legacy tuning specs (`eoq`, `target`, `cap`, `hard`, `dedup`, `engine=legacy`, etc.)
    /// remain supported transparently for backwards compatibility and ablations.
    pub fn new(spec: &str) -> Result<Race, String> {
        let (eng, masking) = if crate::masking::uses_legacy_spec(spec) {
            let legacy_spec = crate::masking::strip_legacy_selector(spec);
            (Engine::new(params(&legacy_spec)?), None)
        } else {
            let cfg = crate::masking::Config::parse(spec)?;
            (Engine::new(params("").expect("default params")), Some(Box::new(crate::masking::MaskingEngine::new(cfg))))
        };
        Ok(Race {
            spec: spec.to_string(),
            eng,
            masking,
            head_tokens: 0,
            window: 0,
            left: None,
            price_ratio: None,
            write_ratio: 1.0,
            long_above: 0,
            ttl_secs: None,
            last: Vec::new(),
            tools: None,
            paged: Vec::new(),
            cal_miss: None,
            cal_len: 0,
            cal_seen: 0,
            cal_fresh: false,
            msg_overhead: Vec::new(),
            preserve_media: false,
        })
    }

    /// Whether this curator is running the upgraded default RACE backend (false for `engine=legacy`).
    pub fn is_masking(&self) -> bool {
        self.masking.is_some()
    }

    pub fn can_cut(&self) -> bool {
        self.masking.as_ref().is_some_and(|m| m.cfg.mode != crate::masking::Mode::Off)
    }

    /// Whether the host adds the curator's directives to the system prompt (`directives=0`: no, so that
    /// a comparison with another policy measures only what the curator does to the view).
    pub fn directives(&self) -> bool {
        if let Some(masking) = &self.masking {
            return masking.cfg.directives;
        }
        params(&crate::masking::strip_legacy_selector(&self.spec)).is_ok_and(|p| p.directives != 0)
    }

    /// Whether the host offers the model the `recall` tool (`recall=1`, the default): a message the view
    /// left out comes back as it was when the model asks for it, so what a cut guessed wrong is not lost.
    pub fn recall(&self) -> bool {
        if let Some(masking) = &self.masking {
            return masking.cfg.recall;
        }
        params(&crate::masking::strip_legacy_selector(&self.spec)).is_ok_and(|p| p.recall != 0)
    }

    /// Forgets the conversation.
    pub fn reset(&mut self) {
        if let Some(masking) = &mut self.masking {
            masking.reset();
            if let Some(r) = self.price_ratio {
                masking.set_ratio(r);
            }
            masking.set_write_and_tier(self.write_ratio, self.long_above);
            if let Some(ttl) = self.ttl_secs {
                masking.set_cache_ttl(ttl);
            }
            masking.set_window(self.window);
            masking.set_left(self.left);
            if let Some(t) = &self.tools {
                masking.set_tools(t);
            }
            self.last.clear();
            self.paged.clear();
            self.cal_miss = None;
            self.cal_len = 0;
            self.cal_seen = 0;
            self.cal_fresh = false;
            return;
        }
        if let Ok(p) = params(&crate::masking::strip_legacy_selector(&self.spec)) {
            self.eng = Engine::new(p);
            if let Some(r) = self.price_ratio {
                self.eng.set_ratio(r);
            }
            self.eng.set_write_and_tier(self.write_ratio, self.long_above);
            self.last.clear();
            self.paged.clear();
            self.cal_miss = None;
            self.cal_len = 0;
            self.cal_seen = 0;
            self.cal_fresh = false;
            if let Some(t) = &self.tools {
                self.eng.tools(t);
            }
        }
    }

    /// The mask and recall events since the last call, for the session record (empty for the other engines).
    pub fn take_events(&mut self) -> Vec<crate::events::MaskEvent> {
        self.masking.as_mut().map(|m| m.take_events()).unwrap_or_default()
    }

    /// Perform an explicit one-shot trim on `messages` without calling a model or mutating history.
    /// Returns `None` when running the legacy engine (which has no masking planner).
    pub fn force_trim(
        &mut self,
        messages: &[Value],
        goal: crate::masking::TrimGoal,
    ) -> Option<crate::masking::TrimReport> {
        self.force_trim_with_prefix(messages, 0, goal)
    }

    /// Like [`Self::force_trim`], trusting `messages[..verified_prefix]` as [`Self::view_with_prefix`] does.
    pub fn force_trim_with_prefix(
        &mut self,
        messages: &[Value],
        verified_prefix: usize,
        goal: crate::masking::TrimGoal,
    ) -> Option<crate::masking::TrimReport> {
        let masking = self.masking.as_mut()?;
        self.cal_fresh |= masking.sync_with_prefix(messages, verified_prefix);
        masking.set_msg_overhead(&self.msg_overhead);
        let report = masking.force_trim(messages, goal);
        self.cal_seen = messages.len();
        Some(report)
    }

    /// Render the Zone 0 Pinned Ledger block (goal, negative rules, unresolved dead ends) within
    /// `max_tokens` for verbatim compaction handoff or inspection.
    pub fn pinned_ledger_block(&self, max_tokens: i64) -> Option<String> {
        self.masking.as_ref()?.pinned_ledger_block(max_tokens)
    }

    /// Explicitly close and seal the active subtopic into the associative memory graph (`ep_id`),
    /// discharging it from Zone 2 so spreading activation can surface it on future cue hits.
    pub fn close_subtopic(&mut self, messages: &[Value], next_label: Option<&str>) -> Option<usize> {
        let masking = self.masking.as_mut()?;
        self.cal_fresh |= masking.sync_with_prefix(messages, 0);
        masking.close_subtopic(messages, next_label)
    }

    /// Associative memory graph counters: `(total_episodes, closed_discharged_episodes)`.
    pub fn assoc_stats(&self) -> (usize, usize) {
        self.masking.as_ref().map_or((0, 0), |m| m.assoc_stats())
    }

    /// Mark the next history as a compaction, retaining rules and standing facts that its summary omitted.
    /// Ordinary edits and rewinds must not call this method. Call it after each successful compaction,
    /// before the next view (including when the replacement happens to equal the old history).
    pub fn compacted(&mut self) {
        if let Some(masking) = &mut self.masking {
            masking.compacted();
        } else {
            self.eng.compacted();
        }
    }

    /// Notify a compaction with the exact old summarized prefix and the length of its replacement
    /// prefix in the next history. The unchanged tail must not be included in either prefix.
    /// Call before the next view; ordinary edits and rewinds must not call this.
    pub fn compacted_prefix(&mut self, old_prefix: &[Value], summary_len: usize) {
        if let Some(masking) = &mut self.masking {
            masking.compacted_prefix(old_prefix, summary_len);
        } else {
            self.eng.compacted_prefix(old_prefix, summary_len);
        }
    }

    /// How many of the first messages of a replaced prefix [`Self::compacted_prefix`] compares with the ones it has
    /// seen: those the last compaction left, or all of them in the previous engine. Of the others it reads the words.
    pub fn compared(&self) -> usize {
        self.masking.as_ref().map_or(usize::MAX, |m| m.compared())
    }

    /// Prepare a compacted copy without requesting a model view or changing this curator. The caller can
    /// snapshot the returned copy and commit it together with `replacement`, or discard it on failure.
    /// `from` is the first retained message in `old`; the replacement must end in that exact tail.
    pub fn prepare_compaction(&self, old: &[Value], from: usize, replacement: &[Value]) -> Result<Race, String> {
        if from > old.len() || replacement.len() < old.len() - from || !replacement.ends_with(&old[from..]) {
            return Err("compacted history does not retain the specified tail".into());
        }
        let summary_len = replacement.len() - (old.len() - from);
        let mut prepared = self.clone();
        if let Some(masking) = &mut prepared.masking {
            masking.compacted_prefix(&old[..from], summary_len);
            prepared.cal_fresh |= masking.sync_with_prefix(replacement, 0);
        } else {
            prepared.eng.compacted_prefix(&old[..from], summary_len);
            prepared.cal_fresh |= prepared.eng.sync(replacement);
        }
        Ok(prepared)
    }

    /// The tools the host offers the model (their names). The curator asks for notes through the `note`
    /// tool when there is one, and for lines in the reply when there is not.
    pub fn tools(&mut self, names: &[String]) {
        if let Some(masking) = &mut self.masking {
            masking.set_tools(names);
        } else {
            self.eng.tools(names);
        }
        self.tools = Some(names.to_vec());
    }

    /// Pin appended tail blocks in place per prefix epoch (for automatic prefix-cache providers
    /// without explicit breakpoints, such as OpenAI/Codex, where replacing an ephemeral tail
    /// invalidates the cached prefix).
    pub fn pin_tails(&mut self, on: bool) {
        if let Some(masking) = &mut self.masking {
            masking.set_pin_tails(on);
        }
    }

    /// Provide a host-level coordination digest to fold into the pinned tail when `pin_tails` is on.
    pub fn host_tail(&mut self, tail: Option<String>) {
        if let Some(masking) = &mut self.masking {
            masking.set_host_tail(tail);
        }
    }

    /// The tokens of the system prompt and tools last given.
    pub fn head_tokens(&self) -> u64 {
        self.head_tokens
    }

    /// The model's prices per million input tokens: uncached and read from the cache. The view is then
    /// weighed at the ratio of the two when it is under the spec's `ratio` (0.02 for a cache that costs 2 %),
    /// unless the spec sets `ratio`. Replayed over 656 recorded sessions at a 2 % cache: 4.9 % less input
    /// cost and 21 % fewer forgotten words than weighing it at 0.1. A dearer cache (0.25), or none, keeps the
    /// spec's ratio: weighed at its price it cut 2.8 % (13 % with none) of the cost but forgot 6 % (20 %)
    /// more words. No prices (a local model) keep it too.
    ///
    /// The default engine weighs the view at the ratio of the two prices. A cache price of 0 next to an input
    /// price is one the catalogue left out, not a free cache: weighed as free, no cut would ever pay and the
    /// view would grow to the window. It, and no prices, weigh the view at the default ratio again.
    pub fn prices(&mut self, input: f64, cache_read: f64) {
        if let Some(masking) = &mut self.masking {
            let r = (input > 0.0 && cache_read > 0.0).then(|| (cache_read / input).clamp(0.0, 1.0));
            if self.price_ratio != r {
                self.price_ratio = r;
                masking.set_ratio(r.unwrap_or(crate::masking::DEFAULT_READ_RATIO));
            }
            return;
        }
        let Ok(p) = params(&crate::masking::strip_legacy_selector(&self.spec)) else { return };
        let set = self.spec.split(';').any(|kv| kv.split('=').next().is_some_and(|k| k.trim() == "ratio"));
        let cheap =
            (!set && input > 0.0 && cache_read > 0.0).then(|| (cache_read / input).max(0.01)).filter(|r| *r < p.ratio);
        if self.price_ratio != cheap {
            self.price_ratio = cheap;
            self.eng.set_ratio(cheap.unwrap_or(p.ratio));
        }
    }

    /// Full cache pricing from the provider: uncached input, cache read, effective cache write
    /// (5-minute or 1-hour when long-TTL caching is active), and optional `LongTier` prompt
    /// threshold in estimated tokens above which the whole prompt pays a higher rate.
    pub fn cache_pricing(&mut self, input: f64, cache_read: f64, cache_write: f64, long_above: Option<u64>) {
        self.prices(input, cache_read);
        let wr = if input > 0.0 && cache_write > input { (cache_write / input).min(10.0) } else { 1.0 };
        let la = long_above.unwrap_or(0).min(i64::MAX as u64) as i64;
        if (self.write_ratio - wr).abs() > f64::EPSILON || self.long_above != la {
            self.write_ratio = wr;
            self.long_above = la;
            if let Some(masking) = &mut self.masking {
                masking.set_write_and_tier(wr, la);
            } else {
                self.eng.set_write_and_tier(wr, la);
            }
        }
    }

    /// Explicit prompt-cache lifetime in seconds (`0.0` disables pause-expiry cuts; default is
    /// inferred from cache-write pricing: 300 s for 5-minute / standard caches, 3600 s for 1-hour writes).
    pub fn cache_ttl(&mut self, secs: f64) {
        self.ttl_secs = Some(secs);
        if let Some(masking) = &mut self.masking {
            masking.set_cache_ttl(secs);
        }
    }

    /// What the provider said of the call made with the last view: the input tokens it read from its cache
    /// and all the input tokens. With `pockets`, how long the provider keeps a view is learned from it.
    pub fn cached(&mut self, read: u64, input: u64) {
        self.compare_miss(read, input);
        if self.masking.is_none() {
            self.eng.learn(self.head_tokens, read, input);
        }
    }

    /// Sets what the engine expected the call to miss against what the provider said it missed, as counters
    /// (`cal_calls`, `cal_pred_miss`, `cal_real_miss`, and `cal_off` for a call the engine under-counted by
    /// more than `CAL_OFF` of the view), all in the estimated tokens of the view. What the engine expected is
    /// the larger of its own count of what it changed and the messages that came since the last call, since
    /// no cache holds a message the provider has not seen. The first call has no view before it to miss, so
    /// it is not counted. This holds at every spec, since `learn` only listens when `pockets` is on.
    fn compare_miss(&mut self, read: u64, input: u64) {
        let seen = match &self.masking {
            Some(masking) => masking.stats.get("miss").copied().unwrap_or(0),
            None => self.eng.stats.get("miss").copied().unwrap_or(0),
        };
        let (len, fresh) = (self.cal_len, std::mem::take(&mut self.cal_fresh));
        self.cal_len = self.cal_seen;
        let Some(before) = self.cal_miss.replace(seen) else { return };
        if input == 0 {
            return;
        }
        // an engine that started over has read the history anew: all of it is this call's
        let (changed, from) = if fresh { (seen, 0) } else { ((seen - before).max(0), len) };
        let (view_tokens, tail_tokens) = match &self.masking {
            Some(masking) => (masking.tokens(), masking.tokens_from(from)),
            None => (self.eng.tokens(), self.eng.tokens_from(from)),
        };
        let all = self.head_tokens as i64 + view_tokens;
        let predicted = changed.max(tail_tokens);
        let real = ((input - read.min(input)) as f64 / input as f64 * all as f64).round() as i64;
        let stats = match &mut self.masking {
            Some(masking) => &mut masking.stats,
            None => &mut self.eng.stats,
        };
        *stats.entry("cal_calls").or_insert(0) += 1;
        *stats.entry("cal_pred_miss").or_insert(0) += predicted;
        *stats.entry("cal_real_miss").or_insert(0) += real;
        if real - predicted > (CAL_OFF * all as f64) as i64 {
            *stats.entry("cal_off").or_insert(0) += 1;
        }
    }

    /// G0: the rule (and request) that took out the last place message `mi` held `word`, if none sends it.
    pub fn fate(&self, mi: usize, word: &str) -> Option<(u64, &'static str)> {
        if let Some(masking) = &self.masking {
            return masking.fate(mi, word);
        }
        self.eng.fate(mi, word)
    }

    /// For measurement: the features of what the view holds, every `stride` requests, and at the end what
    /// each unit was used by, to `path` (`Engine::dump_to`).
    pub fn dump_to(&mut self, path: &str, stride: usize) -> std::io::Result<()> {
        self.eng.dump_to(path, stride)
    }

    /// Ends the dump of `dump_to`.
    pub fn dump_end(&mut self) {
        self.eng.dump_end();
    }

    /// For measurement: the tokens of the sticky set (`engine/window.rs`) at the last request.
    pub fn sticky_tokens(&self) -> i64 {
        if let Some(masking) = &self.masking {
            return masking.sticky_tokens();
        }
        self.eng.sticky_tokens()
    }

    /// For measurement: the (message, block) of each tool result a window cut took parts of.
    pub fn cut_blocks(&self) -> Vec<(usize, usize)> {
        if let Some(masking) = &self.masking {
            return masking.cut_blocks();
        }
        self.eng.cut_blocks()
    }

    /// G0: token-requests each rule saved so far.
    pub fn savings(&self) -> Vec<(&'static str, i64)> {
        if let Some(masking) = &self.masking {
            return masking.savings();
        }
        self.eng.savings()
    }

    /// For measurement: the topic split of a whole conversation, (first message, thread) of each turn.
    pub fn threads(&mut self, messages: &[Value]) -> Vec<(usize, usize)> {
        self.eng.sync(messages);
        self.eng.turn_threads()
    }

    /// Takes this run's settings from the curator the host set them on (`tools`, `window`, `prices`,
    /// `calls_left`), over what this one was saved with: a restored state carries the old run's, and a window,
    /// prices or tools this run does not know are the defaults of a new curator, as in a full replay.
    pub fn take_host_settings(&mut self, host: &Race) {
        // Only reset saved masking state when the model window genuinely changed (switching between
        // unbounded and bounded, or a >=25% shift), not on sub-percent `tok_ratio` calibration
        // updates between resumed turns on the same model.
        let window_shifted = match (self.window, host.window) {
            (a, b) if a == b => false,
            (0, _) | (_, 0) => true,
            (a, b) => a.abs_diff(b).saturating_mul(4) >= a.max(b),
        };
        let layout_changed = window_shifted || self.left != host.left;
        self.window = host.window;
        self.left = host.left;
        if layout_changed {
            if let Some(masking) = &mut self.masking {
                // Saved under a different model window or horizon: replay cleanly under the new host's window.
                masking.reset();
                self.last.clear();
                self.paged.clear();
            }
        }
        match &host.tools {
            Some(t) => self.tools(t),
            None => {
                self.tools = None;
                if let Some(masking) = &mut self.masking {
                    masking.set_tools(&[]);
                } else {
                    self.eng.tools(&[]);
                }
            }
        }
        if self.price_ratio != host.price_ratio {
            self.price_ratio = host.price_ratio;
            if let Some(masking) = &mut self.masking {
                if let Some(r) = host.price_ratio {
                    masking.set_ratio(r);
                }
            } else if let Ok(p) = params(&crate::masking::strip_legacy_selector(&self.spec)) {
                self.eng.set_ratio(host.price_ratio.unwrap_or(p.ratio));
            }
        }
        if (self.write_ratio - host.write_ratio).abs() > f64::EPSILON || self.long_above != host.long_above {
            self.write_ratio = host.write_ratio;
            self.long_above = host.long_above;
            if let Some(masking) = &mut self.masking {
                masking.set_write_and_tier(host.write_ratio, host.long_above);
            } else {
                self.eng.set_write_and_tier(host.write_ratio, host.long_above);
            }
        }
        if let Some(masking) = &mut self.masking {
            masking.set_window(host.window);
            masking.set_left(host.left);
            if let Some(ttl) = host.ttl_secs {
                self.ttl_secs = Some(ttl);
                masking.set_cache_ttl(ttl);
            }
            if let Some(host_m) = &host.masking {
                masking.set_pin_tails(host_m.pin_tails());
                masking.set_host_tail(host_m.host_tail().map(str::to_string));
            }
        }
        self.msg_overhead = host.msg_overhead.clone();
        self.preserve_media = host.preserve_media;
    }

    /// Keep media blocks (images/documents/audio) untouched during tight-window paging when the host
    /// performs its own fail-closed media admission.
    pub fn preserve_media(&mut self, preserve: bool) {
        self.preserve_media = preserve;
    }

    /// Extra per-message admission tokens the host's provider adds beyond RACE's own `est()` (for
    /// example, historical signed thinking blocks echoed by Anthropic and 1-byte/token opaque
    /// reasoning reserves). Indexed by `messages` passed to the next [`Self::view`].
    pub fn msg_overhead(&mut self, extra: Vec<u64>) {
        self.msg_overhead = extra.into_iter().map(|n| n.min(i64::MAX as u64) as i64).collect();
    }

    /// The tokens the model takes in one call, less its reply (0: no limit). Protected content may exceed it.
    pub fn window(&mut self, tokens: u64) {
        self.window = tokens;
        if let Some(masking) = &mut self.masking {
            masking.set_window(tokens);
        }
    }

    /// The model calls the next view and the ones after it are sent for, that one included, when the host
    /// knows them: a sub-agent's rounds left, a session's steps left (`None`: not known, the default). A cut is
    /// then priced over those calls only, so one the run ends before paying back is not made; the window
    /// still cuts whatever is left.
    pub fn calls_left(&mut self, calls: Option<u64>) {
        self.left = calls;
        if let Some(masking) = &mut self.masking {
            masking.set_left(calls);
        }
    }
}

#[cfg(test)]
mod media_page_tests;
mod paging;
mod view;

pub(crate) use paging::has_media;
#[cfg(test)]
pub(crate) use paging::page;
