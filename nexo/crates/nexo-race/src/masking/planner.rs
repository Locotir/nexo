//! Prefix-stable Observation Masking epoch planner (`MaskPlanner`) for RACE.
//!
//! Core guarantees:
//! 1. Between epochs, nothing before the appended tail mutates (~95%+ prefix KV-cache hit across
//!    Anthropic, OpenAI/Codex, DeepSeek, Gemini, and xAI).
//! 2. `m0` (the opening user message) is NEVER mutated.
//! 3. Below the emergency ceiling, user/assistant prose and thinking blocks are NEVER deleted;
//!    only eligible `tool_result` bodies are replaced with short addressable `[curator] ` stubs.
//! 4. Voluntary cuts use a dry-run exact cost + step-risk inequality,
//!    `S_keep >= gamma * (C_rewrite + C_risk)`, accounting for `cache_read`, `cache_write` (5m/1h), `LongTier` (>200k cliff), real landing
//!    size `L`, and the step cost of a mistaken eviction (`r * L + alpha_out * avg_out_step`).
//! 5. Emergency turn eviction (only when masking all eligible tool results still exceeds budget)
//!    enforces S2 (call/result pairing) and S3 (assistant-boundary total accounting) by construction.

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::json::est_str;
use crate::msg::get_str;
use crate::sorted::{FxHashMap, FxHashSet};

use super::state::{FailureGuard, FileVersionTable, ReadStatus};
use super::Config;

/// Minimum token savings to bother masking a tool result (tiny results cost as much as their stub).
const MIN_MASK_SAVING: i64 = 48;
/// Share of effective ceiling to land on during a forced cut (leaves ~30% cache-hit runway).
const FORCED_LAND_FRAC: f64 = 0.70;
/// Default output/input price multiplier when host does not specify output price separately.
const DEFAULT_ALPHA_OUT: f64 = 5.0;
/// Default average output+reasoning tokens per agent step before enough replies are observed.
const DEFAULT_AVG_OUT: f64 = 400.0;
/// Working-set cap on recent tool results in the current turn that the agent has not yet written about.
const UNDIGESTED_CAP: i64 = 16_000;

#[derive(Clone, Debug, Serialize, Deserialize)]
pub(crate) struct ToolResultMeta {
    pub(crate) msg: usize,
    pub(crate) block: usize,
    pub(crate) turn: usize,
    pub(crate) tool: String,
    pub(crate) path: Option<String>,
    pub(crate) partial: bool,
    pub(crate) is_error: bool,
    pub(crate) failed: bool,
    pub(crate) raw_tokens: i64,
    pub(crate) body_hash: u64,
    pub(crate) has_media: bool,
    /// What a failed shell output said, kept for its stub (`None` for everything else, and for successes).
    #[serde(default)]
    pub(crate) shell: Option<super::stub::ShellFail>,
    #[serde(default)]
    pub(crate) kind: Option<crate::tools::Kind>,
    /// Line count and first and last non-empty line of the output, read once when it is indexed, for its stub.
    #[serde(default)]
    pub(crate) preview: Option<super::stub::Preview>,
}

/// Rule that removed a tool result, for measurement (`Race::fate` and `Race::savings`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) enum MaskRule {
    Superseded,
    Stale,
    Dup,
    #[default]
    Old,
    Forced,
    Cold,
}

impl MaskRule {
    pub(crate) fn as_str(self) -> &'static str {
        match self {
            MaskRule::Superseded => "mask_superseded",
            MaskRule::Stale => "mask_stale",
            MaskRule::Dup => "mask_dup",
            MaskRule::Old => "mask_old",
            MaskRule::Forced => "mask_forced",
            MaskRule::Cold => "mask_cold",
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub(crate) struct MaskStub {
    pub(crate) text: String,
    pub(crate) tokens: i64,
    #[serde(default)]
    pub(crate) rule: MaskRule,
    #[serde(default)]
    pub(crate) round: u64,
    #[serde(default)]
    pub(crate) saved_tokens: i64,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub(crate) struct PricingModel {
    pub(crate) read_ratio: f64,
    pub(crate) write_ratio: f64,
    pub(crate) alpha_out: f64,
    pub(crate) long_above: i64,
    /// Prompt-cache lifetime in seconds (`0.0` disables expiry cuts; default 300s, 3600s for 1h writes).
    #[serde(default = "default_cache_ttl")]
    pub(crate) cache_ttl: f64,
    /// Whether the host explicitly configured `cache_ttl` (overrides write-ratio inference).
    #[serde(default)]
    pub(crate) explicit_ttl: bool,
}

fn default_cache_ttl() -> f64 {
    300.0
}

impl Default for PricingModel {
    fn default() -> Self {
        Self {
            read_ratio: 0.10,
            write_ratio: 1.0,
            alpha_out: DEFAULT_ALPHA_OUT,
            long_above: 0,
            cache_ttl: default_cache_ttl(),
            explicit_ttl: false,
        }
    }
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub(crate) struct EpochOutcome {
    pub(crate) ran: bool,
    pub(crate) newly_masked: usize,
    pub(crate) newly_evicted_msgs: usize,
    pub(crate) first_changed: Option<usize>,
    pub(crate) predicted_miss_tokens: i64,
    pub(crate) newly_masked_msgs: Vec<usize>,
    pub(crate) cold_cut: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub(crate) struct MaskPlanner {
    /// `(msg_idx, block_idx) -> MaskStub` for every masked `tool_result`.
    pub(crate) masked: FxHashMap<(usize, usize), MaskStub>,
    /// Oldest non-evicted message after `m0` (starts at `1`; `m0` is always kept).
    pub(crate) evicted_until: usize,
    /// `(msg_idx, round, tokens)` for each emergency-evicted message (for `fate` / `savings`).
    #[serde(default)]
    pub(crate) evicted_records: FxHashMap<usize, (u64, i64)>,
    /// Total tokens (head + view) right after the last epoch landed (0 before first view).
    pub(crate) last_landed: i64,
    /// EMA of assistant output tokens per step (for `C_risk` step cost estimation).
    pub(crate) avg_out_step: f64,
    /// Count of epochs that actually modified an already-sent message.
    pub(crate) epochs_applied: i64,
    /// Count of distinct voluntary epoch evaluations refused by the economic/risk inequality.
    pub(crate) epochs_refused: i64,
    /// Last `(total, sim_saved)` refused so repeated unchanged evaluations are not double-counted.
    #[serde(default)]
    pub(crate) last_refused_sig: (i64, i64),
    /// Estimated sticky (protected) tokens at the last planned view (for `Race::sticky_tokens`).
    #[serde(default)]
    pub(crate) last_sticky_tokens: i64,
    /// Number of messages present in the previous view (only messages `< prev_sent_len` are in cache).
    #[serde(default)]
    pub(crate) prev_sent_len: usize,
    /// Number of distinct model calls (`ends_with_user` with new messages) observed so far.
    #[serde(default)]
    pub(crate) model_calls: u64,
    /// Cumulative raw tokens of maskable tool results (`>= MIN_MASK_SAVING`) observed so far.
    #[serde(default)]
    pub(crate) maskable_tokens_seen: i64,
    /// Count of `results` already folded into `maskable_tokens_seen`.
    #[serde(default)]
    pub(crate) results_accounted: usize,
    /// EMA of maskable tool-result tokens added per model call (`phi * g` for Wilson EOQ).
    #[serde(default)]
    pub(crate) ema_maskable_step: f64,
}

impl Default for MaskPlanner {
    fn default() -> Self {
        Self {
            masked: FxHashMap::default(),
            evicted_until: 1,
            evicted_records: FxHashMap::default(),
            last_landed: 0,
            avg_out_step: DEFAULT_AVG_OUT,
            epochs_applied: 0,
            epochs_refused: 0,
            last_refused_sig: (0, 0),
            last_sticky_tokens: 0,
            prev_sent_len: 0,
            model_calls: 0,
            maskable_tokens_seen: 0,
            results_accounted: 0,
            ema_maskable_step: 1_000.0,
        }
    }
}

#[derive(Clone, Debug)]
struct Candidate {
    msg: usize,
    block: usize,
    tier: u8,
    p_reuse: f64,
    saving: i64,
    stub: MaskStub,
    /// Read of a file a later edit changed: masked along with a cut that happens anyway, never the reason for one.
    stale: bool,
    rule: MaskRule,
}

fn format_stub(meta: &ToolResultMeta, reason: &str, has_recall: bool, rule: MaskRule) -> MaskStub {
    let target = meta.path.as_deref().map(|p| format!("{} {}", meta.tool, p)).unwrap_or_else(|| meta.tool.clone());
    let recall_hint = if has_recall { format!("; recall m{:05}", meta.msg + 1) } else { String::new() };
    let what = meta.shell.as_ref().map(super::stub::ShellFail::describe).unwrap_or_default();
    let peek = meta.preview.as_ref().map(super::stub::Preview::describe).unwrap_or_default();
    let text = format!(
        "[curator] m{:05} ({target}{}, ~{}t, {reason}{what}{peek}{recall_hint})",
        meta.msg + 1,
        meta.shell.as_ref().and_then(|f| f.exit).map(|c| format!(", exit {c}")).unwrap_or_default(),
        meta.raw_tokens
    );
    let tokens = est_str(&text) + 4;
    MaskStub { text, tokens, rule, round: 0, saved_tokens: 0 }
}

impl MaskPlanner {
    pub(crate) fn note_assistant_tokens(&mut self, tokens: i64) {
        if tokens > 0 {
            self.avg_out_step = (0.8 * self.avg_out_step + 0.2 * (tokens as f64)).max(DEFAULT_AVG_OUT);
        }
    }

    /// Evaluate whether a new masking/eviction epoch should run on the current history.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn plan_epoch(
        &mut self,
        cfg: &Config,
        pricing: &PricingModel,
        head_tokens: i64,
        window: i64,
        budget: i64,
        calls_left: Option<u64>,
        has_recall: bool,
        current_turn: usize,
        round: u64,
        cache_cold: bool,
        last_assistant_text_msg: Option<usize>,
        history: &[Value],
        msg_sizes: &[i64],
        results: &[ToolResultMeta],
        files: &FileVersionTable,
        failures: &FailureGuard,
        recalled_msgs: &crate::sorted::FxHashMap<usize, usize>,
    ) -> EpochOutcome {
        let mut outcome = EpochOutcome::default();
        if history.is_empty() {
            return outcome;
        }
        let prev_sent_len = self.prev_sent_len;
        let ends_with_user = history.last().is_some_and(|m| get_str(m, "role") == "user");
        let new_call = ends_with_user && history.len() > prev_sent_len;
        if results.len() > self.results_accounted {
            let new_maskable: i64 = results[self.results_accounted..]
                .iter()
                .filter(|r| r.raw_tokens >= MIN_MASK_SAVING)
                .map(|r| r.raw_tokens)
                .sum();
            self.results_accounted = results.len();
            self.maskable_tokens_seen += new_maskable;
            if new_call {
                self.model_calls += 1;
                if self.model_calls == 1 {
                    self.ema_maskable_step = (new_maskable as f64).max(400.0);
                } else {
                    self.ema_maskable_step = (0.85 * self.ema_maskable_step + 0.15 * (new_maskable as f64)).max(200.0);
                }
            }
        } else if new_call {
            self.model_calls += 1;
            self.ema_maskable_step = (0.85 * self.ema_maskable_step).max(200.0);
        }
        self.prev_sent_len = history.len();

        let mut cur_sizes: Vec<i64> = msg_sizes.to_vec();
        for r in results {
            if let Some(stub) = self.masked.get(&(r.msg, r.block)) {
                let saved = (r.raw_tokens - stub.tokens).max(0);
                if let Some(slot) = cur_sizes.get_mut(r.msg) {
                    *slot = (*slot - saved).max(0);
                }
            }
        }
        let view_tokens: i64 =
            (0..history.len()).filter(|&mi| mi == 0 || mi >= self.evicted_until).map(|mi| cur_sizes[mi]).sum();
        let total = head_tokens + view_tokens;

        if self.last_landed == 0 {
            self.last_landed = total;
        }

        let hard_ceiling = if window > 0 { ((window as f64) * cfg.ceiling_frac.clamp(0.5, 0.98)) as i64 } else { 0 };
        let tier_cliff = pricing.long_above;
        let over_budget = budget > 0 && view_tokens > budget;
        let over_hard = hard_ceiling > 0 && total > hard_ceiling;
        let over_tier = tier_cliff > 0 && total > tier_cliff;
        let hard_forced = over_budget || over_hard;
        let last_msg = history.len().saturating_sub(1);
        // Defend the LongTier pricing cliff only when masking eligible tool results can actually buy
        // meaningful headroom below `tier_cliff` (>= 4k tokens and <= 92% of the cliff). Otherwise
        // unmasked prose already keeps the prompt near/above LongTier, and forcing tiny or recent
        // masks on every call destroys warm prefix cache without escaping the tier.
        let tier_target = ((tier_cliff as f64) * 0.92) as i64;
        let can_escape_tier = over_tier && !hard_forced && {
            let max_maskable: i64 = results
                .iter()
                .filter(|r| {
                    r.msg >= self.evicted_until
                        && r.msg != last_msg
                        && !self.masked.contains_key(&(r.msg, r.block))
                        && r.raw_tokens >= MIN_MASK_SAVING
                })
                .map(|r| r.raw_tokens)
                .sum();
            max_maskable >= 4_000 && (total - max_maskable) <= tier_target
        };
        let forced = hard_forced || can_escape_tier;

        // Cold cache after a pause > cache_ttl: the provider will rewrite the whole prefix anyway,
        // so sweeping dead outputs costs zero extra rewrite penalty and saves write + future rent.
        let try_cold = cache_cold && !forced && cfg.mode == super::Mode::Auto && ends_with_user;

        // Only evaluate warm voluntary epochs right before an actual model call (history ending in a
        // user prompt or tool_result) and after >= 4k net growth since the last landed epoch.
        // This guarantees exact idempotence across retries, display views, and resumed replays.
        if !forced && !try_cold && (!ends_with_user || (total - self.last_landed) < 4_000) {
            self.last_sticky_tokens = view_tokens;
            return outcome;
        }

        // Latest copy of each body_hash currently unmasked in view (for duplicate detection).
        let mut latest_hash: FxHashMap<u64, (usize, usize)> = FxHashMap::default();
        for r in results {
            if (r.msg == 0 || r.msg >= self.evicted_until)
                && !self.masked.contains_key(&(r.msg, r.block))
                && r.body_hash != 0
            {
                latest_hash.insert(r.body_hash, (r.msg, r.block));
            }
        }

        // Protect the newest reading burst of the active turn when the agent has not written prose
        // or a note since receiving those results (bounded by `UNDIGESTED_CAP` so silent loops still cut).
        let mut undigested_from = usize::MAX;
        if cfg.protect_turns > 0 {
            let after_write = last_assistant_text_msg.map_or(0, |m| m + 1);
            let mut undigested_tok = 0i64;
            for r in results.iter().rev() {
                if r.msg < after_write || r.turn != current_turn {
                    break;
                }
                if r.msg < self.evicted_until || self.masked.contains_key(&(r.msg, r.block)) {
                    continue;
                }
                if undigested_tok + r.raw_tokens > UNDIGESTED_CAP && undigested_from != usize::MAX {
                    break;
                }
                undigested_tok += r.raw_tokens;
                undigested_from = r.msg;
            }
        }

        let total_results = results.len();
        let recent_results = (cfg.protect_turns * 3).max(4);
        let mut cands = Vec::new();
        // Outputs of one tool-results message are masked as one batch (the model recalls them together): when any
        // output of a message is held back (recent, undigested, recalled, failed, active file), its older siblings are held too.
        let mut held: FxHashSet<usize> = FxHashSet::default();
        let active_turns = cfg.protect_turns.max(2);
        for (r_idx, r) in results.iter().enumerate() {
            if r.msg < self.evicted_until || r.msg == last_msg || self.masked.contains_key(&(r.msg, r.block)) {
                continue;
            }
            // a recalled output is held for the turns it was recalled for. After that it is no longer pinned, but the
            // person (or the model) fetched it on purpose: it is let go only when a cut is forced anyway (last, tier 3),
            // never as the reason for a voluntary one, which would rewrite the cache to hide what was just asked for.
            let recalled_released = match recalled_msgs.get(&r.msg) {
                Some(&t) if current_turn.saturating_sub(t) < cfg.protect_turns.max(1) => {
                    held.insert(r.msg);
                    continue;
                }
                Some(_) => true,
                None => false,
            };
            let age_turns = current_turn.saturating_sub(r.turn);
            let age_results = total_results.saturating_sub(1).saturating_sub(r_idx);
            let is_recent = (age_turns < cfg.protect_turns && age_results < recent_results)
                || (r.msg >= undigested_from && cfg.protect_turns > 0);
            let is_read = r.kind == Some(crate::tools::Kind::Read);
            // only a read has a read state: an edit's diff is not "superseded by a read" of the file it changed
            let read_status = match r.path.as_deref() {
                Some(p) if is_read => files.status_of(p, r.msg, r.block, r.partial),
                _ => ReadStatus::Current,
            };
            let is_dup = r.body_hash != 0 && latest_hash.get(&r.body_hash).is_some_and(|&pos| pos != (r.msg, r.block));

            let (tier, p_reuse, reason, rule) = match read_status {
                ReadStatus::SupersededByEdit(em) => {
                    (0u8, 0.005, format!("superseded by edit in m{:05}", em + 1), MaskRule::Superseded)
                }
                ReadStatus::StaleByEdit(em) => {
                    (0u8, 0.005, format!("file changed by the edit in m{:05}", em + 1), MaskRule::Stale)
                }
                ReadStatus::SupersededByRead(rm) => {
                    (0u8, 0.01, format!("re-read in m{:05}", rm + 1), MaskRule::Superseded)
                }
                ReadStatus::Current if is_dup => {
                    (1u8, 0.005, "identical output appears later".to_string(), MaskRule::Dup)
                }
                ReadStatus::Current => {
                    if is_recent && !forced {
                        held.insert(r.msg);
                        continue;
                    }
                    let failure_held = r.failed
                        && ((age_turns < cfg.protect_turns.max(1) && age_results < recent_results)
                            || failures.is_unresolved_msg(r.msg, current_turn));
                    if failure_held && !forced {
                        held.insert(r.msg);
                        continue;
                    }
                    let active_file_recent = is_read
                        && r.path
                            .as_deref()
                            .is_some_and(|p| files.is_recently_edited(p, current_turn, last_msg, active_turns, 48));
                    let active_file_ever = is_read && r.path.as_deref().is_some_and(|p| files.is_active_file(p));
                    if active_file_recent && !forced {
                        // Latest intact read of a recently edited file stays protected below ceiling.
                        held.insert(r.msg);
                        continue;
                    }
                    let tier = if !is_recent && !active_file_recent && !failure_held && !recalled_released {
                        2u8
                    } else {
                        3u8
                    };
                    // Age- and tool-kind-aware reuse prior, scaled monotonically by `cfg.reread_prior`.
                    let kind_mul = match r.kind.unwrap_or(crate::tools::Kind::Other) {
                        crate::tools::Kind::Read if active_file_ever => 2.0,
                        crate::tools::Kind::Read => 1.25,
                        crate::tools::Kind::Exec if r.failed => 1.25,
                        crate::tools::Kind::Exec => 0.80,
                        crate::tools::Kind::Search => 0.70,
                        crate::tools::Kind::Write => 0.30,
                        crate::tools::Kind::Other => 0.85,
                    };
                    let excess_turns = age_turns.saturating_sub(cfg.protect_turns) as f64;
                    let excess_results = age_results.saturating_sub(recent_results) as f64;
                    // Intact source-file reads retain reuse value longer across a task than transient
                    // exec/search logs, which decay sharply with age.
                    let decay = if is_read {
                        1.0 / (1.0 + excess_turns / 12.0 + excess_results / 48.0)
                    } else {
                        1.0 / (1.0 + excess_turns / 4.0 + excess_results / 24.0)
                    };
                    let p = if cfg.reread_prior <= 0.0 {
                        0.0
                    } else if active_file_recent {
                        (cfg.reread_prior * 2.5).min(0.25)
                    } else {
                        (cfg.reread_prior * kind_mul * decay).clamp(0.004, 0.25)
                    };
                    (tier, p, "older tool output".to_string(), MaskRule::Old)
                }
            };

            if tier == 3 && !forced {
                held.insert(r.msg);
                continue;
            }
            let stub = format_stub(r, &reason, has_recall, if forced && tier >= 3 { MaskRule::Forced } else { rule });
            let saving = r.raw_tokens - stub.tokens;
            if saving < MIN_MASK_SAVING && !r.has_media {
                continue;
            }
            let stale = matches!(read_status, ReadStatus::StaleByEdit(_));
            cands.push(Candidate {
                msg: r.msg,
                block: r.block,
                tier,
                p_reuse,
                saving: saving.max(1),
                stub,
                stale,
                rule,
            });
        }

        // Superseded and duplicate outputs (tiers 0 and 1) go whatever their siblings do; the older ones follow the batch.
        cands.retain(|c| c.tier < 2 || !held.contains(&c.msg));

        // Track sticky tokens: everything in view that is not voluntarily maskable (m0, prose, protected results).
        let voluntary_maskable: i64 = cands.iter().filter(|c| c.tier < 3).map(|c| c.saving).sum();
        self.last_sticky_tokens = (view_tokens - voluntary_maskable).max(0);

        let r = pricing.read_ratio.clamp(0.0, 1.0);
        let w = pricing.write_ratio.max(1.0);
        let rewrite_pen = (w - r).max(0.0);
        let out_step = self.avg_out_step.max(DEFAULT_AVG_OUT);
        let base_step_cost_cur = r * (total.max(0) as f64) + pricing.alpha_out * out_step;
        // Heavy-tailed sessions follow a Lindy survival curve: stay conservative at `cfg.horizon_steps`
        // for short sessions (<= 24 calls), then ramp expected remaining calls with elapsed length,
        // bounded by `calls_left` when known. Subtract 1 so total horizon (this call + future) equals `surv_h`.
        let base_h = cfg.horizon_steps as f64;
        let surv_h = (base_h + 0.5 * (self.model_calls.saturating_sub(24) as f64)).min((base_h * 8.0).max(96.0));
        let h_future = match calls_left {
            Some(rem) => (rem.saturating_sub(1) as f64).min((surv_h - 1.0).max(0.0)),
            None => (surv_h - 1.0).max(0.0),
        };
        let cached_end = prev_sent_len.min(history.len());
        let marginal_ok = |c: &Candidate| -> bool {
            let s = c.saving as f64;
            // Cold-cache and unsent outputs save write + future rent; already-cached outputs in a
            // warm cut only save this call's rent + future rent (`(1 + h_future) * r * s`).
            let benefit =
                if try_cold || c.msg >= cached_end { (w + h_future * r) * s } else { (1.0 + h_future) * r * s };
            let risk = c.p_reuse * (w * s + base_step_cost_cur);
            benefit >= cfg.rewrite_margin * risk
        };

        let mut chosen: Vec<&Candidate> = Vec::new();
        let mut sim_saved = 0i64;

        if forced {
            // Determine target landing size for this forced epoch.
            let effective_limit = match (hard_ceiling > 0, tier_cliff > 0, budget > 0) {
                (true, true, _) => hard_ceiling.min(tier_cliff),
                (true, false, _) => hard_ceiling,
                (false, true, _) => tier_cliff,
                (false, false, true) => head_tokens + budget,
                (false, false, false) => 0,
            };
            let land_target = if effective_limit > 0 {
                let desired = ((effective_limit as f64) * FORCED_LAND_FRAC) as i64;
                if budget > 0 {
                    desired.min(head_tokens + budget)
                } else {
                    desired
                }
            } else {
                0
            };

            // Within Tier 2 and Tier 3 on a forced cut, prefer masking messages with the lowest
            // risk per token saved (large logs before small dense reads) while keeping each
            // message's outputs contiguous so batch boundaries stay intact.
            let mut msg_density: FxHashMap<(u8, usize), (f64, i64)> = FxHashMap::default();
            for c in &cands {
                if c.tier >= 2 {
                    let e = msg_density.entry((c.tier, c.msg)).or_insert((0.0, 0));
                    e.0 += c.p_reuse;
                    e.1 += c.saving;
                }
            }
            cands.sort_by(|a, b| {
                a.tier
                    .cmp(&b.tier)
                    .then_with(|| {
                        if a.tier >= 2 {
                            let da = msg_density.get(&(a.tier, a.msg)).map_or(0.0, |&(p, s)| p / (s.max(1) as f64));
                            let db = msg_density.get(&(b.tier, b.msg)).map_or(0.0, |&(p, s)| p / (s.max(1) as f64));
                            da.total_cmp(&db)
                        } else {
                            std::cmp::Ordering::Equal
                        }
                    })
                    .then(a.msg.cmp(&b.msg))
                    .then(a.block.cmp(&b.block))
            });

            let mut sim_total = total;
            let mut sim_first = usize::MAX;
            let mut last_chosen_msg: Option<usize> = None;
            for c in &cands {
                let same_msg = last_chosen_msg == Some(c.msg);
                if land_target > 0 && sim_total <= land_target && !same_msg {
                    if c.tier >= 3 {
                        break;
                    }
                    // Below land_target, only sweep additional Tier 2 candidates that sit behind
                    // the prefix break already being paid and are individually worth masking.
                    if c.tier == 2 && (c.msg < sim_first || !marginal_ok(c)) {
                        continue;
                    }
                }
                chosen.push(c);
                last_chosen_msg = Some(c.msg);
                sim_total -= c.saving;
                sim_saved += c.saving;
                sim_first = sim_first.min(c.msg);
            }
            if !hard_forced && (sim_saved < 4_000 || (total - sim_saved) > tier_target) {
                return outcome;
            }
        } else if try_cold {
            // Cache expired after a pause > TTL: rewriting costs nothing extra (`C_rewrite = 0`),
            // so mask every Tier 0..=2 candidate (including stale reads) whose write + rent savings
            // outweigh its recall risk.
            cands.sort_by_key(|c| (c.msg, c.block));
            for c in &cands {
                if c.tier < 3 && marginal_ok(c) {
                    chosen.push(c);
                    sim_saved += c.saving;
                }
            }
            if chosen.is_empty() || sim_saved <= 0 {
                return outcome;
            }
            outcome.cold_cut = true;
        } else {
            // Simple Observation Masking (`mode=mask`) only cuts when approaching ceiling/tier_cliff,
            // never cutting speculatively on large windows.
            if cfg.mode == super::Mode::Mask {
                return outcome;
            }
            // Keep only individually profitable non-stale Tier 0..=2 candidates so tiny high-risk
            // outputs neither get masked nor poison the batch risk of large dead outputs.
            let mut vol_cands: Vec<&Candidate> =
                cands.iter().filter(|c| !c.stale && c.tier < 3 && marginal_ok(c)).collect();
            if vol_cands.is_empty() {
                return outcome;
            }
            vol_cands.sort_by_key(|c| (c.msg, c.block));

            // Exact previously-cached suffix sizes: unsent messages `>= cached_end` are never
            // charged to `C_rewrite` because the provider writes them fresh either way.
            let mut suffix_cached = vec![0i64; history.len() + 1];
            for mi in (0..cached_end).rev() {
                let add = if mi == 0 || mi >= self.evicted_until { cur_sizes[mi] } else { 0 };
                suffix_cached[mi] = suffix_cached[mi + 1] + add;
            }

            // Maskable growth per call (`phi * g`) for renewal-optimal Wilson EOQ over fixed `C_rewrite`.
            let avg_m = self.maskable_tokens_seen as f64 / self.model_calls.max(1) as f64;
            let g_m = (0.5 * avg_m + 0.5 * self.ema_maskable_step).max(200.0);

            // Scan distinct cut boundaries `cut_from` from newest to oldest to find the suffix cut
            // maximizing `S_keep - gamma * (C_rewrite + C_risk)` under the economic + EOQ gates.
            let mut best_cut: Option<(usize, f64)> = None;
            let mut suf_saved = 0i64;
            let mut suf_saved_old = 0i64;
            let mut suf_p_sum = 0.0f64;
            let mut suf_p_w_saving = 0.0f64;
            let mut idx = vol_cands.len();
            while idx > 0 {
                let cut_from = vol_cands[idx - 1].msg;
                while idx > 0 && vol_cands[idx - 1].msg == cut_from {
                    idx -= 1;
                    let c = vol_cands[idx];
                    suf_saved += c.saving;
                    if c.msg < cached_end {
                        suf_saved_old += c.saving;
                    }
                    suf_p_sum += c.p_reuse;
                    suf_p_w_saving += c.p_reuse * w * (c.saving as f64);
                }
                let resent_old = (suffix_cached[cut_from] - suf_saved_old).max(0) as f64;
                let c_rewrite = rewrite_pen * resent_old;
                let landing_total = (total - suf_saved).max(0) as f64;
                let c_risk = suf_p_w_saving + suf_p_sum * (r * landing_total + pricing.alpha_out * out_step);
                let saved_new = (suf_saved - suf_saved_old).max(0) as f64;
                let s_keep = r * (suf_saved_old as f64) + w * saved_new + h_future * r * (suf_saved as f64);
                let total_cost = c_rewrite + c_risk;
                let net = s_keep - cfg.rewrite_margin * total_cost;
                if net < 0.0 {
                    continue;
                }
                // Clean Wilson EOQ over the margin-weighted fixed prefix-rewrite cost `K_0 = gamma * C_rewrite`
                // (linear per-token risk `C_risk` drops out of `d/dDelta (cost/call)`). Cap by remaining
                // horizon only when `calls_left` is explicitly known.
                let raw_eoq = if r > 1e-6 && c_rewrite > 0.0 {
                    (2.0 * g_m * (cfg.rewrite_margin * c_rewrite) / r).sqrt()
                } else {
                    0.0
                };
                let delta_star = match calls_left {
                    Some(rem) => raw_eoq.min(0.5 * (rem as f64) * g_m),
                    None => raw_eoq,
                };
                if (suf_saved as f64) >= delta_star && best_cut.is_none_or(|(_, bnet)| net > bnet) {
                    best_cut = Some((cut_from, net));
                }
            }

            let Some((cut_from, _)) = best_cut else {
                let eval_sig = (total, suf_saved);
                if self.last_refused_sig != eval_sig {
                    self.epochs_refused += 1;
                    self.last_refused_sig = eval_sig;
                }
                return outcome;
            };

            for c in vol_cands {
                if c.msg >= cut_from {
                    chosen.push(c);
                    sim_saved += c.saving;
                }
            }
            // The cut is going ahead for other reasons: stale reads at or after `cut_from` go for free.
            for c in &cands {
                if c.stale && c.msg >= cut_from && marginal_ok(c) {
                    chosen.push(c);
                    sim_saved += c.saving;
                }
            }
        }

        // Apply chosen Observation Masking stubs (never touches `m0` or user/assistant prose).
        let mut first_changed: Option<usize> = None;
        for c in chosen {
            let mut stub = c.stub.clone();
            stub.round = round;
            stub.saved_tokens = c.saving;
            stub.rule = if forced && c.tier >= 3 {
                MaskRule::Forced
            } else if outcome.cold_cut && c.tier >= 2 {
                MaskRule::Cold
            } else {
                c.rule
            };
            self.masked.insert((c.msg, c.block), stub);
            if let Some(slot) = cur_sizes.get_mut(c.msg) {
                *slot = (*slot - c.saving).max(0);
            }
            outcome.newly_masked += 1;
            outcome.newly_masked_msgs.push(c.msg);
            first_changed = Some(first_changed.map_or(c.msg, |f| f.min(c.msg)));
        }

        // Emergency turn eviction ONLY if we are STILL over hard budget/ceiling after masking
        // every eligible tool result. Enforces S2 (never breaks tool call/result pairs) and
        // S3 (tracks `kept` at assistant boundaries) by construction; `m0` stays untouched.
        let mut post_view = view_tokens - sim_saved;
        let hard_view_cap = match (budget > 0, hard_ceiling > 0) {
            (true, true) => budget.min((hard_ceiling - head_tokens).max(1)),
            (true, false) => budget,
            (false, true) => (hard_ceiling - head_tokens).max(1),
            (false, false) => 0,
        };
        if hard_view_cap > 0 && post_view > hard_view_cap {
            let target_view = ((hard_view_cap as f64) * 0.85) as i64;
            let mut running = post_view;
            let mut kept = post_view;
            let mut mi = self.evicted_until;
            let mut new_start = self.evicted_until;
            // Always leave the latest human ask (I8) and last message intact, and never touch `m0`.
            let latest_ask = (1..history.len())
                .rev()
                .find(|&i| get_str(&history[i], "role") == "user" && crate::json::is_person(&history[i]));
            let limit_mi = latest_ask.unwrap_or(history.len().saturating_sub(1));
            while mi < limit_mi && kept > target_view {
                running -= cur_sizes[mi];
                mi += 1;
                // S2 + S3: only land on an `assistant` boundary so no tool_result is ever orphaned,
                // and update `kept` ONLY when a valid boundary is reached.
                if mi < history.len() && get_str(&history[mi], "role") == "assistant" {
                    new_start = mi;
                    kept = running;
                }
            }
            if new_start > self.evicted_until {
                for (em, &sz) in cur_sizes.iter().enumerate().take(new_start).skip(self.evicted_until) {
                    self.evicted_records.entry(em).or_insert((round, sz));
                }
                outcome.newly_evicted_msgs = new_start - self.evicted_until;
                self.evicted_until = new_start;
                first_changed = Some(first_changed.map_or(1, |f| f.min(1)));
                post_view = kept;
            }
        }

        if let Some(fc) = first_changed {
            outcome.ran = true;
            outcome.first_changed = Some(fc);
            let miss: i64 = if outcome.cold_cut {
                post_view
            } else {
                (fc..history.len()).filter(|&mi| mi == 0 || mi >= self.evicted_until).map(|mi| cur_sizes[mi]).sum()
            };
            outcome.predicted_miss_tokens = miss.max(0);
            self.last_landed = head_tokens + post_view;
            self.last_refused_sig = (0, 0);
            self.epochs_applied += 1;
        }
        outcome
    }
}
