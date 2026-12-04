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

    /// The view for the model call that follows ``messages`` (the whole conversation so far).
    pub fn view(&mut self, system_tokens: u64, messages: &[Value], now: f64) -> Result<Reply, String> {
        self.view_with_prefix(system_tokens, messages, 0, now)
    }

    /// Like [`Self::view`], trusting that `messages[..verified_prefix]` is unchanged from the
    /// prefix already ingested by this curator (enabling `O(1)` prefix sync on append-only hosts).
    pub fn view_with_prefix(
        &mut self,
        system_tokens: u64,
        messages: &[Value],
        verified_prefix: usize,
        now: f64,
    ) -> Result<Reply, String> {
        self.head_tokens = system_tokens;
        let budget = match self.window {
            0 => 0,
            w => w.saturating_sub(system_tokens).max(1) as i64,
        };
        if self.masking.is_some() {
            let (mut view, mut tokens, relation_quotes, tail_blocks, missed, memory, curated) = {
                let masking = self.masking.as_mut().expect("checked");
                masking.head = system_tokens as i64;
                masking.set_window(self.window);
                masking.set_budget(budget);
                masking.set_left(self.left);
                let missed = masking.stats.get("miss").copied().unwrap_or(0);
                let fresh = masking.sync_with_prefix(messages, verified_prefix);
                masking.set_msg_overhead(&self.msg_overhead);
                let (view, tokens, relation_quotes, tail_blocks) = masking.build_view_at(messages, now);
                let memory = masking.memory();
                let curated = masking.added();
                self.cal_fresh |= fresh;
                (view, tokens, relation_quotes, tail_blocks, missed, memory, curated)
            };
            self.cal_seen = messages.len();
            let mut paged = Vec::new();
            if budget > 0 && tokens > budget {
                let before: i64 = view.iter().map(json::est).sum();
                paged = page_with(&mut view, tokens - budget, !self.preserve_media);
                if !paged.is_empty() {
                    let after: i64 = view.iter().map(json::est).sum();
                    tokens = (tokens - (before - after).max(0)).max(after);
                }
            }
            let now: Vec<Option<u64>> = (0..view.len())
                .map(|i| paged.contains(&i).then(|| crate::snapshot::text_hash(&view[i].to_string())))
                .collect();
            let differs = |p: usize| now.get(p).copied().flatten() != self.paged.get(p).copied().flatten();
            let masking = self.masking.as_mut().expect("checked");
            if let Some(p) = (0..now.len().max(self.paged.len())).find(|&p| differs(p)).filter(|&p| p < view.len()) {
                let behind: i64 = view[p..].iter().map(json::est).sum();
                let total = masking.stats.get("miss").copied().unwrap_or(0);
                let counted = if total < missed { total } else { total - missed };
                *masking.stats.entry("miss_page").or_insert(0) += behind;
                *masking.stats.entry("miss").or_insert(0) += (behind - counted).max(0);
            }
            let stats = masking.stats.clone();
            self.paged = now;
            let (added, back, removed) = self.activity(&memory);
            return Ok(Reply {
                view,
                tokens,
                stats,
                memory,
                added,
                back,
                removed,
                curated,
                relation_quotes,
                tail_blocks,
            });
        }
        self.eng.head = system_tokens as i64;
        self.eng.now = now;
        // the view takes what the window leaves after the system prompt and tools: a floor above that would
        // only move the overflow to the provider (a small local window under many tools); 0 means no limit,
        // so the least is one token
        self.eng.set_budget(budget);
        self.eng.set_left(self.left);
        self.eng.set_msg_overhead(&self.msg_overhead);
        let missed = self.eng.stats.get("miss").copied().unwrap_or(0);
        self.cal_fresh |= self.eng.sync_with_prefix(messages, verified_prefix);
        self.cal_seen = messages.len();
        let (mut view, evidence) = self.eng.view_with_history(messages);
        let mut tokens = self.eng.tokens();
        let mut paged = Vec::new();
        if budget > 0 && tokens > budget {
            let before: i64 = view.iter().map(json::est).sum();
            paged = page_with(&mut view, tokens - budget, !self.preserve_media);
            if !paged.is_empty() {
                let after: i64 = view.iter().map(json::est).sum();
                tokens = (tokens - (before - after).max(0)).max(after);
            }
        }
        // a text paged otherwise than in the last request (or no longer paged) is sent otherwise: the
        // provider's cache misses from there, past what the engine counted for its own changes
        let now: Vec<Option<u64>> = (0..view.len())
            .map(|i| paged.contains(&i).then(|| crate::snapshot::text_hash(&view[i].to_string())))
            .collect();
        let differs = |p: usize| now.get(p).copied().flatten() != self.paged.get(p).copied().flatten();
        if let Some(p) = (0..now.len().max(self.paged.len())).find(|&p| differs(p)).filter(|&p| p < view.len()) {
            let behind: i64 = view[p..].iter().map(json::est).sum();
            // a history the host rewrote starts the engine's stats over
            let total = self.eng.stats.get("miss").copied().unwrap_or(0);
            let counted = if total < missed { total } else { total - missed };
            *self.eng.stats.entry("miss_page").or_insert(0) += behind;
            *self.eng.stats.entry("miss").or_insert(0) += (behind - counted).max(0);
        }
        // Only the block we appended can carry these quotes. Paging may have cut its middle.
        let relation_quotes = evidence.map(|rows| {
            if rows.is_empty() || !paged.contains(&view.len().saturating_sub(1)) {
                return rows.len();
            }
            let tail = view.last().and_then(|m| m["content"].as_array()?.last()?["text"].as_str()).unwrap_or("");
            rows.iter().filter(|row| tail.lines().any(|line| line == row.as_str())).count()
        });
        self.paged = now;
        let memory = self.eng.memory();
        let (added, back, removed) = self.activity(&memory);
        let curated = self.eng.added();
        Ok(Reply {
            view,
            tokens,
            stats: self.eng.stats.clone(),
            memory,
            added,
            back,
            removed,
            curated,
            relation_quotes,
            tail_blocks: usize::from(self.eng.tail_tokens > 0),
        })
    }

    /// The model's prices per million input tokens: uncached and read from the cache. The view is then
    /// weighed at the ratio of the two when it is under the spec's `ratio` (0.02 for a cache that costs 2 %),
    /// unless the spec sets `ratio`. Replayed over 656 recorded sessions at a 2 % cache: 4.9 % less input
    /// cost and 21 % fewer forgotten words than weighing it at 0.1. A dearer cache (0.25), or none, keeps the
    /// spec's ratio: weighed at its price it cut 2.8 % (13 % with none) of the cost but forgot 6 % (20 %)
    /// more words. No prices (a local model) keep it too.
    pub fn prices(&mut self, input: f64, cache_read: f64) {
        if let Some(masking) = &mut self.masking {
            if input > 0.0 && cache_read >= 0.0 {
                let r = (cache_read / input).clamp(0.0, 1.0);
                self.price_ratio = Some(r);
                masking.set_ratio(r);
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

    /// How many messages this view put in (new or back), how many of those were back (they were in the
    /// last view's history and it left them out), and how many it took out (left out or cut).
    fn activity(&mut self, memory: &Memory) -> (usize, usize, usize) {
        let (mut added, mut back, mut removed) = (0, 0, 0);
        let known = self.last.len();
        let mut count = |i: usize, s: State, was: State| {
            if s != State::Out && was == State::Out {
                added += 1;
                back += usize::from(i < known);
            } else if s == State::Out && was != State::Out || s == State::Cut && was == State::Whole {
                removed += 1;
            }
        };
        let diff = if self.masking.is_none() { self.eng.memory_changed() } else { None };
        match diff {
            // the map went on from the one this last read: only the cells it changed can count
            Some((before, changed)) if before == known => {
                self.last.resize(memory.cells.len(), State::Out);
                for &(i, s) in changed {
                    count(i, s, self.last[i]);
                    self.last[i] = s;
                }
            }
            _ => {
                for (i, c) in memory.cells.iter().enumerate() {
                    count(i, c.state, self.last.get(i).copied().unwrap_or_default());
                }
                self.last = memory.cells.iter().map(|c| c.state).collect();
            }
        }
        (added, back, removed)
    }

    /// One request of the JSON-lines protocol the golden fixtures record (`{"op": "view" | "reset", ...}`)
    /// and its reply.
    pub fn answer(&mut self, req: &Value, now: f64) -> Value {
        let op = req.get("op");
        if op.and_then(Value::as_str) == Some("reset") {
            let spec = req.get("spec").and_then(Value::as_str).unwrap_or("");
            let model = req.get("model").and_then(Value::as_str).unwrap_or("");
            if !model.is_empty() {
                return json!({"ok": false, "error": "model is not supported by the built-in curator"});
            }
            return match Race::new(spec) {
                Ok(c) => {
                    *self = c;
                    json!({"ok": true})
                }
                Err(e) => json!({"ok": false, "error": e}),
            };
        }
        if op.and_then(Value::as_str) != Some("view") {
            let shown = op.map_or("None".to_string(), msg::py_repr);
            return json!({"ok": false, "error": format!("unknown op {shown}")});
        }
        let Some(Value::Array(msgs)) = req.get("messages") else {
            return json!({"ok": false, "error": "messages must be a list"});
        };
        if let Some(Value::Array(ts)) = req.get("tools") {
            let names: Vec<String> = ts.iter().filter_map(Value::as_str).map(str::to_string).collect();
            self.tools(&names);
        }
        let st = match req.get("system_tokens") {
            None | Some(Value::Null) => 0,
            Some(v) => match v.as_f64() {
                Some(x) if x >= 0.0 => x as u64,
                Some(_) => 0,
                None => match v.as_str().map(str::trim).map(str::parse::<u64>) {
                    Some(Ok(x)) => x,
                    _ => {
                        return json!({"ok": false, "error": format!(
                            "system_tokens takes a whole number, not {}", msg::py_repr(v))})
                    }
                },
            },
        };
        match self.view(st, msgs, now) {
            Ok(r) => {
                let stats: Map<String, Value> = r.stats.iter().map(|(k, v)| (k.to_string(), json!(v))).collect();
                json!({"ok": true, "view": r.view, "tokens": r.tokens, "stats": stats, "memory": r.memory.to_value()})
            }
            Err(e) => json!({"ok": false, "error": e}),
        }
    }
}

/// Pages the longest texts of a view until ``over`` tokens are gone: each keeps its head and tail and
/// says which lines were left out and why. Only for what the window cannot take. The messages it changed.
#[cfg(test)]
pub(crate) fn page(view: &mut [Value], over: i64) -> Vec<usize> {
    page_with(view, over, true)
}

fn page_with(view: &mut [Value], over: i64, evict_media: bool) -> Vec<usize> {
    const MAX_PASSES: usize = 256;
    let mut left = over;
    let mut changed = Vec::new();
    let mut exhausted: rustc_hash::FxHashSet<(usize, Vec<usize>)> = rustc_hash::FxHashSet::default();

    // Pass 1: page long plain texts (>= 2,000 chars) keeping generous head/tail context (floor 800 chars).
    // No 8-pass cap: bursts of many results arriving together all get paged until the overflow is cleared.
    page_plain_pass(view, &mut left, &mut changed, &mut exhausted, 2000, 800, false, false, false, MAX_PASSES);

    // Pass 2a: tight-window fallback for shorter tool results (>= 240 chars). Human messages and assistant
    // prose stay verbatim; only tool_result strings are shortened so bursts of small results fit tight windows.
    if left > 0 {
        exhausted.clear();
        page_plain_pass(view, &mut left, &mut changed, &mut exhausted, 240, 160, true, true, false, MAX_PASSES);
    }

    // Pass 2b: under extreme tight budgets where head+tail context on tool results still overflows,
    // collapse remaining tool_result texts to a single-line omission marker.
    if left > 0 {
        exhausted.clear();
        page_plain_pass(view, &mut left, &mut changed, &mut exhausted, 180, 0, true, true, true, MAX_PASSES);
    }

    // Pass 3: if plain text alone cannot satisfy the window and media eviction is enabled, replace
    // media blocks (image/document/audio) in place with a clear text placeholder, preferring older
    // messages and tool results before `m0`. Multimodal captions are never cut in half.
    if left > 0 && evict_media {
        page_media_pass(view, &mut left, &mut changed, MAX_PASSES);
    }

    changed
}

#[allow(clippy::too_many_arguments)]
fn page_plain_pass(
    view: &mut [Value],
    left: &mut i64,
    changed: &mut Vec<usize>,
    exhausted: &mut rustc_hash::FxHashSet<(usize, Vec<usize>)>,
    min_chars: usize,
    min_keep: usize,
    skip_anchor: bool,
    tool_results_only: bool,
    allow_stub: bool,
    max_passes: usize,
) {
    let start = usize::from(skip_anchor && view.len() > 1);
    for _ in 0..max_passes {
        if *left <= 0 {
            break;
        }
        work!(PageCalls, 1);
        let mut best: Option<(usize, Vec<usize>, usize)> = None;
        for (i, m) in view.iter().enumerate().skip(start) {
            let mut visit = |path: &[usize], n: usize| {
                work!(PageByte, n);
                if n >= min_chars && best.as_ref().is_none_or(|b| n > b.2) && !exhausted.contains(&(i, path.to_vec())) {
                    best = Some((i, path.to_vec(), n));
                }
            };
            if tool_results_only {
                walk_tool_results(m, None, false, &mut Vec::new(), &mut visit);
            } else {
                longest(m, &mut Vec::new(), &mut visit);
            }
        }
        let Some((i, path, n)) = best else { break };
        let before_tok = json::est(&view[i]);
        let Some(Value::String(s)) = at(&mut view[i], &path) else { break };
        let Some(paged) = format_paged_text(s, n, *left, min_keep, allow_stub) else {
            exhausted.insert((i, path));
            continue;
        };
        let orig = std::mem::replace(s, paged);
        let after_tok = json::est(&view[i]);
        let saved = before_tok - after_tok;
        if saved <= 0 {
            if let Some(Value::String(slot)) = at(&mut view[i], &path) {
                *slot = orig;
            }
            exhausted.insert((i, path));
            continue;
        }
        *left -= saved;
        if !changed.contains(&i) {
            changed.push(i);
        }
    }
}

fn walk_tool_results(
    v: &Value,
    key: Option<&str>,
    in_tool_result: bool,
    path: &mut Vec<usize>,
    f: &mut dyn FnMut(&[usize], usize),
) {
    match v {
        Value::String(s) => {
            if in_tool_result && matches!(key, Some("text") | Some("content")) {
                f(path, s.chars().count())
            }
        }
        Value::Array(a) => {
            for (k, x) in a.iter().enumerate() {
                path.push(k);
                walk_tool_results(x, key, in_tool_result, path, f);
                path.pop();
            }
        }
        Value::Object(o) => {
            let kind = o.get("type").and_then(Value::as_str).unwrap_or("");
            if ((kind == "tool_result" || o.get("role").and_then(Value::as_str) == Some("user")) && has_media(v))
                || matches!(
                    kind,
                    "image" | "document" | "audio" | "thinking" | "redacted_thinking" | "tool_use" | "server_tool_use"
                )
            {
                return;
            }
            let next_in_result = in_tool_result || kind == "tool_result";
            for (k, (name, x)) in o.iter().enumerate() {
                path.push(k);
                walk_tool_results(x, Some(name.as_str()), next_in_result, path, f);
                path.pop();
            }
        }
        _ => {}
    }
}

fn format_paged_text(s: &str, n: usize, left: i64, min_keep: usize, allow_stub: bool) -> Option<String> {
    // what is kept steps down by eighths of the text, not with the overflow: the overflow changes with
    // every request, and a text cut otherwise each time is read again without the cache each time
    let nl = if s.contains("\r\n") { "\r\n" } else { "\n" };
    let lines: Vec<&str> = s.split_inclusive('\n').collect();
    let total = lines.len();
    if allow_stub {
        let stub = if total > 1 {
            format!("{MARK} lines 1-{total} of {total} left out here: the whole text does not fit the model's window.")
        } else {
            format!("{MARK} characters 1-{n} of {n} left out here: the whole text does not fit the model's window.")
        };
        return (stub.chars().count() < n).then_some(stub);
    }
    let (need, mut keep) = (n as i64 - left * 4 - 400, n as i64);
    while keep > need && keep > n as i64 / 8 {
        keep = keep * 7 / 8;
    }
    let keep = keep.max(n as i64 / 8).max(min_keep as i64) as usize;
    let (mut head, mut tail, mut size) = (0usize, total, 0usize);
    while head < tail {
        let take = if head <= total - tail { lines[head].len() } else { lines[tail - 1].len() };
        if size + take > keep {
            break;
        }
        size += take;
        if head <= total - tail {
            head += 1;
        } else {
            tail -= 1;
        }
    }
    // the line form only when it keeps a line: a first line past what is kept goes by characters
    let paged = if head < tail && total > 2 && (head > 0 || tail < total) {
        format!(
            "{}{MARK} lines {}-{} of {} left out here: the whole text does not fit the model's window. Ask for them by line number if they are needed.{nl}{}",
            lines[..head].concat(),
            head + 1,
            tail,
            total,
            lines[tail..].concat()
        )
    } else {
        // one long line: keep its ends by characters
        let chars: Vec<char> = s.chars().collect();
        let h = keep / 2;
        let t = chars.len().saturating_sub(keep - h);
        if t <= h {
            return None;
        }
        format!(
            "{}\n{MARK} characters {}-{} of {} left out here: the whole text does not fit the model's window.\n{}",
            chars[..h].iter().collect::<String>(),
            h + 1,
            t,
            chars.len(),
            chars[t..].iter().collect::<String>()
        )
    };
    ((n as i64 - paged.chars().count() as i64) / 4 > 0).then_some(paged)
}

fn page_media_pass(view: &mut [Value], left: &mut i64, changed: &mut Vec<usize>, max_passes: usize) {
    let last = view.len().saturating_sub(1);
    for _ in 0..max_passes {
        if *left <= 0 {
            break;
        }
        // Priority order: older messages (1..last) first, then latest message (last, if > 0), then m0 (0) last.
        let mut chosen: Option<(u8, usize, Vec<usize>, String, String)> = None;
        for (i, m) in view.iter().enumerate() {
            let prio = if i > 0 && i < last {
                0
            } else if i > 0 {
                1
            } else {
                2
            };
            find_media_blocks(m, &mut Vec::new(), &mut |path, kind, media_type| {
                if chosen.as_ref().is_none_or(|c| (prio, i) < (c.0, c.1)) {
                    chosen = Some((prio, i, path.to_vec(), kind.to_string(), media_type.to_string()));
                }
            });
        }
        let Some((_, i, path, kind, media_type)) = chosen else { break };
        let before_tok = json::est(&view[i]);
        let Some(slot) = at(&mut view[i], &path) else { break };
        let detail = if media_type.is_empty() { String::new() } else { format!(" ({media_type})") };
        *slot = json!({
            "type": "text",
            "text": format!("{MARK} {kind}{detail} left out here: the whole text does not fit the model's window.")
        });
        let after_tok = json::est(&view[i]);
        let saved = (before_tok - after_tok).max(0);
        if saved == 0 {
            break;
        }
        *left -= saved;
        if !changed.contains(&i) {
            changed.push(i);
        }
    }
}

fn find_media_blocks(v: &Value, path: &mut Vec<usize>, f: &mut dyn FnMut(&[usize], &str, &str)) {
    match v {
        Value::Array(a) => {
            for (k, x) in a.iter().enumerate() {
                path.push(k);
                find_media_blocks(x, path, f);
                path.pop();
            }
        }
        Value::Object(o) => {
            let kind = o.get("type").and_then(Value::as_str).unwrap_or("");
            if matches!(kind, "image" | "document" | "audio") && o.get("source").is_some_and(Value::is_object) {
                let mt = o.get("source").and_then(|s| s.get("media_type")).and_then(Value::as_str).unwrap_or("");
                f(path, kind, mt);
                return;
            }
            for (k, (_, x)) in o.iter().enumerate() {
                path.push(k);
                find_media_blocks(x, path, f);
                path.pop();
            }
        }
        _ => {}
    }
}

/// Calls ``f`` with the path and length (characters) of every string inside ``v``.
/// Only text the model reads as text: the ``text`` and ``content`` strings. Images, thinking, signatures,
/// ids and tool inputs are never visited, cutting them would make the request invalid.
pub(crate) fn longest(v: &Value, path: &mut Vec<usize>, f: &mut dyn FnMut(&[usize], usize)) {
    walk(v, None, path, f)
}

/// Detect media in message or result content, including nested results.
pub(crate) fn has_media(v: &Value) -> bool {
    match v {
        Value::Array(a) => a.iter().any(has_media),
        Value::Object(o) => {
            matches!(o.get("type").and_then(Value::as_str), Some("image" | "document" | "audio"))
                || o.get("content").is_some_and(has_media)
        }
        _ => false,
    }
}

pub(crate) fn walk(v: &Value, key: Option<&str>, path: &mut Vec<usize>, f: &mut dyn FnMut(&[usize], usize)) {
    match v {
        Value::String(s) => {
            if matches!(key, Some("text") | Some("content")) {
                f(path, s.chars().count())
            }
        }
        Value::Array(a) => {
            for (k, x) in a.iter().enumerate() {
                path.push(k);
                walk(x, key, path, f);
                path.pop();
            }
        }
        Value::Object(o) => {
            let kind = o.get("type").and_then(Value::as_str).unwrap_or("");
            if ((kind == "tool_result" || o.get("role").and_then(Value::as_str) == Some("user")) && has_media(v))
                || matches!(
                    kind,
                    "image" | "document" | "audio" | "thinking" | "redacted_thinking" | "tool_use" | "server_tool_use"
                )
            {
                return;
            }
            for (k, (name, x)) in o.iter().enumerate() {
                path.push(k);
                walk(x, Some(name.as_str()), path, f);
                path.pop();
            }
        }
        _ => {}
    }
}

/// The value at ``path`` (indices into arrays and objects, in order).
pub(crate) fn at<'a>(v: &'a mut Value, path: &[usize]) -> Option<&'a mut Value> {
    let Some((&k, rest)) = path.split_first() else { return Some(v) };
    match v {
        Value::Array(a) => at(a.get_mut(k)?, rest),
        Value::Object(o) => at(o.values_mut().nth(k)?, rest),
        _ => None,
    }
}

#[cfg(test)]
mod media_page_tests {
    use super::*;

    #[test]
    fn paging_preserves_user_text_with_image_or_document() {
        for kind in ["image", "document"] {
            let message = json!({"role":"user", "content":[
                {"type":"text", "text":"caption ".repeat(4000)},
                {"type":kind, "source":{"type":"url", "url":"https://example.invalid/a"}}
            ]});
            let mut view = vec![message.clone(), json!({"role":"user", "content":"plain ".repeat(5000)})];
            assert_eq!(page(&mut view, 4000), vec![1]);
            assert_eq!(view[0], message);
            assert!(view[1].to_string().contains("left out here"));
        }
    }

    #[test]
    fn paging_preserves_nested_multimodal_results_but_pages_plain_text() {
        let text = "caption ".repeat(4000);
        let result = json!({"type":"tool_result", "content":[
            {"type":"text", "text":text},
            {"type":"tool_result", "content":[{"type":"image", "source":{"type":"url", "url":"https://example.invalid/a"}}]}
        ]});
        let mut view = vec![
            json!({"role":"user", "content":[result.clone()]}),
            json!({"role":"user", "content":[{"type":"text", "text":"plain ".repeat(5000)}]}),
        ];
        let changed = page(&mut view, 4000);
        assert_eq!(view[0]["content"][0], result);
        assert_eq!(changed, vec![1]);
        assert!(view[1].to_string().contains("left out here"));
    }
}
