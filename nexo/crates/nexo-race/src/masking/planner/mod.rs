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

mod apply;
mod candidates;
mod forced;
mod voluntary;

/// Minimum token savings to bother masking a tool result (tiny results cost as much as their stub).
pub(crate) const MIN_MASK_SAVING: i64 = 48;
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
    /// Deterministic symbolic middle facts (declarations, numbers, offsets, codes, paths) indexed once at birth.
    #[serde(default)]
    pub(crate) symbolic: Option<super::stub::SymbolicFacts>,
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
            read_ratio: crate::masking::DEFAULT_READ_RATIO,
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
    /// Newest eight hidden requests with incomplete rules, plus the total across cuts.
    pub(crate) rule_requests: Vec<usize>,
    pub(crate) rule_count: usize,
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
            rule_requests: Vec::new(),
            rule_count: 0,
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
    raw_tokens: i64,
    is_read: bool,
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
    // Never attach symbolic middle facts to Superseded/Stale/Dup stubs (avoids leaking outdated values).
    let sym = if matches!(rule, MaskRule::Old | MaskRule::Forced | MaskRule::Cold) {
        meta.symbolic.as_ref().map(super::stub::SymbolicFacts::describe).unwrap_or_default()
    } else {
        String::new()
    };
    let text = format!(
        "[curator] m{:05} ({target}{}, ~{}t, {reason}{what}{peek}{sym}{recall_hint})",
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
        pinned_paths: &FxHashSet<String>,
        closed_turns: &FxHashSet<usize>,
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
        // Defend the LongTier pricing cliff proactively (at 90% headroom target) only when masking
        // eligible tool results can meaningfully escape the cliff (>= 4k tokens). Otherwise unmasked
        // prose already keeps the prompt near/above LongTier, and forcing tiny or recent masks on
        // every call destroys warm prefix cache without escaping the tier.
        let tier_target = ((tier_cliff as f64) * 0.90) as i64;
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

        let mut cands = self.candidates(
            cfg,
            has_recall,
            current_turn,
            last_assistant_text_msg,
            last_msg,
            forced,
            results,
            files,
            failures,
            recalled_msgs,
            pinned_paths,
            closed_turns,
        );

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
            let (picked, saved) =
                Self::forced_choice(&mut cands, hard_ceiling, tier_cliff, budget, head_tokens, total, &marginal_ok);
            chosen = picked;
            sim_saved = saved;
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
            let Some((picked, saved)) = self.voluntary_cut(
                cfg,
                pricing,
                &cands,
                &marginal_ok,
                history,
                &cur_sizes,
                cached_end,
                window,
                total,
                calls_left,
                (r, w, rewrite_pen, out_step, h_future),
            ) else {
                return outcome;
            };
            chosen = picked;
            sim_saved = saved;
        }

        self.apply_epoch(
            outcome,
            chosen,
            forced,
            round,
            history,
            &mut cur_sizes,
            (view_tokens, sim_saved),
            (budget, hard_ceiling, head_tokens),
        )
    }
}
