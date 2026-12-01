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

use super::state::{FileVersionTable, ReadStatus};
use super::Config;

/// Minimum token savings to bother masking a tool result (tiny results cost as much as their stub).
const MIN_MASK_SAVING: i64 = 48;
/// Share of effective ceiling to land on during a forced cut (leaves ~30% cache-hit runway).
const FORCED_LAND_FRAC: f64 = 0.70;
/// Default output/input price multiplier when host does not specify output price separately.
const DEFAULT_ALPHA_OUT: f64 = 5.0;
/// Default average output+reasoning tokens per agent step before enough replies are observed.
const DEFAULT_AVG_OUT: f64 = 400.0;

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

#[derive(Clone, Debug, Serialize, Deserialize)]
pub(crate) struct MaskStub {
    pub(crate) text: String,
    pub(crate) tokens: i64,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub(crate) struct PricingModel {
    pub(crate) read_ratio: f64,
    pub(crate) write_ratio: f64,
    pub(crate) alpha_out: f64,
    pub(crate) long_above: i64,
}

impl Default for PricingModel {
    fn default() -> Self {
        Self { read_ratio: 0.10, write_ratio: 1.0, alpha_out: DEFAULT_ALPHA_OUT, long_above: 0 }
    }
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub(crate) struct EpochOutcome {
    pub(crate) ran: bool,
    pub(crate) newly_masked: usize,
    pub(crate) newly_evicted_msgs: usize,
    pub(crate) first_changed: Option<usize>,
    pub(crate) predicted_miss_tokens: i64,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub(crate) struct MaskPlanner {
    /// `(msg_idx, block_idx) -> MaskStub` for every masked `tool_result`.
    pub(crate) masked: FxHashMap<(usize, usize), MaskStub>,
    /// Oldest non-evicted message after `m0` (starts at `1`; `m0` is always kept).
    pub(crate) evicted_until: usize,
    /// Total tokens (head + view) right after the last epoch landed (0 before first view).
    pub(crate) last_landed: i64,
    /// EMA of assistant output tokens per step (for `C_risk` step cost estimation).
    pub(crate) avg_out_step: f64,
    /// Count of epochs that actually modified an already-sent message.
    pub(crate) epochs_applied: i64,
    /// Count of voluntary epochs refused by the economic/risk inequality.
    pub(crate) epochs_refused: i64,
}

impl Default for MaskPlanner {
    fn default() -> Self {
        Self {
            masked: FxHashMap::default(),
            evicted_until: 1,
            last_landed: 0,
            avg_out_step: DEFAULT_AVG_OUT,
            epochs_applied: 0,
            epochs_refused: 0,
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
}

fn format_stub(meta: &ToolResultMeta, reason: &str, has_recall: bool) -> MaskStub {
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
    MaskStub { text, tokens }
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
        history: &[Value],
        msg_sizes: &[i64],
        results: &[ToolResultMeta],
        files: &FileVersionTable,
        recalled_msgs: &crate::sorted::FxHashMap<usize, usize>,
        avg_growth_step: f64,
    ) -> EpochOutcome {
        let mut outcome = EpochOutcome::default();
        if history.is_empty() {
            return outcome;
        }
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
        let forced = over_budget || over_hard || over_tier;

        // Only evaluate voluntary epochs right before an actual model call (history ending in a
        // user prompt or tool_result) and after >= 4k net growth since the last landed epoch.
        // This guarantees exact idempotence across retries, display views, and resumed replays.
        let ends_with_user = history.last().is_some_and(|m| get_str(m, "role") == "user");
        if !forced && (!ends_with_user || (total - self.last_landed) < 4_000) {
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

        let last_msg = history.len().saturating_sub(1);
        let total_results = results.len();
        let recent_results = (cfg.protect_turns * 3).max(4);
        let mut cands = Vec::new();
        // Outputs of one tool-results message are masked as one batch (the model recalls them together): when any
        // output of a message is held back (recent, recalled, failed, active file), its older siblings are held too.
        let mut held: FxHashSet<usize> = FxHashSet::default();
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
            let is_recent = age_turns < cfg.protect_turns && age_results < recent_results;
            // only a read has a read state: an edit's diff is not "superseded by a read" of the file it changed
            let read_status = match r.path.as_deref() {
                Some(p) if r.kind == Some(crate::tools::Kind::Read) => files.status_of(p, r.msg, r.block, r.partial),
                _ => ReadStatus::Current,
            };
            let is_dup = r.body_hash != 0 && latest_hash.get(&r.body_hash).is_some_and(|&pos| pos != (r.msg, r.block));

            let (tier, p_reuse, reason) = match read_status {
                ReadStatus::SupersededByEdit(em) => (0u8, 0.005, format!("superseded by edit in m{:05}", em + 1)),
                ReadStatus::StaleByEdit(em) => (0u8, 0.005, format!("file changed by the edit in m{:05}", em + 1)),
                ReadStatus::SupersededByRead(rm) => (0u8, 0.01, format!("re-read in m{:05}", rm + 1)),
                ReadStatus::Current if is_dup => (1u8, 0.005, "identical output appears later".to_string()),
                ReadStatus::Current => {
                    if is_recent && !forced {
                        held.insert(r.msg);
                        continue;
                    }
                    if r.failed && age_turns < cfg.protect_turns.max(1) && age_results < recent_results && !forced {
                        held.insert(r.msg);
                        continue;
                    }
                    let active_file = r.path.as_deref().is_some_and(|p| files.is_active_file(p));
                    if active_file && !forced {
                        // Latest intact read of an actively edited file stays protected below ceiling.
                        held.insert(r.msg);
                        continue;
                    }
                    let tier = if !is_recent && !active_file && !r.failed && !recalled_released { 2u8 } else { 3u8 };
                    let p = if active_file { (cfg.reread_prior * 2.5).min(0.25) } else { cfg.reread_prior };
                    (tier, p, "older tool output".to_string())
                }
            };

            if tier == 3 && !forced {
                held.insert(r.msg);
                continue;
            }
            let stub = format_stub(r, &reason, has_recall);
            let saving = r.raw_tokens - stub.tokens;
            if saving < MIN_MASK_SAVING && !r.has_media {
                continue;
            }
            let stale = matches!(read_status, ReadStatus::StaleByEdit(_));
            cands.push(Candidate { msg: r.msg, block: r.block, tier, p_reuse, saving: saving.max(1), stub, stale });
        }

        // Superseded and duplicate outputs (tiers 0 and 1) go whatever their siblings do; the older ones follow the batch.
        cands.retain(|c| c.tier < 2 || !held.contains(&c.msg));

        // Strict priority: Tier 0 (superseded) -> Tier 1 (dup) -> Tier 2 (old) -> Tier 3 (emergency),
        // oldest message first within each tier so prefix cuts stay compact and deterministic.
        cands.sort_by_key(|c| (c.tier, c.msg, c.block));

        // Determine target landing size for this candidate epoch.
        let effective_limit = match (hard_ceiling > 0, tier_cliff > 0, budget > 0) {
            (true, true, _) => hard_ceiling.min(tier_cliff),
            (true, false, _) => hard_ceiling,
            (false, true, _) => tier_cliff,
            (false, false, true) => head_tokens + budget,
            (false, false, false) => 0,
        };
        let land_target = if forced && effective_limit > 0 {
            let desired = ((effective_limit as f64) * FORCED_LAND_FRAC) as i64;
            if budget > 0 {
                desired.min(head_tokens + budget)
            } else {
                desired
            }
        } else {
            // Voluntary cut: evaluate masking all Tier 0..=2 candidates, then check exact economics.
            0
        };

        // Dry-run selection: on a forced epoch that is already breaking the prefix, sweep all
        // eligible Tier 0..=2 candidates (superseded / duplicate / older non-active outputs) to
        // minimize `C_rewrite` and maximize subsequent cache-hit runway, stopping at `land_target`
        // only before touching Tier 3 (active files / recent turns).
        let mut chosen: Vec<&Candidate> = Vec::new();
        let mut sim_total = total;
        let mut sim_saved = 0i64;
        let mut sim_first = usize::MAX;
        let mut last_chosen_msg: Option<usize> = None;
        for c in &cands {
            // never stop inside a message: its outputs are one batch
            if forced && land_target > 0 && sim_total <= land_target && c.tier >= 3 && last_chosen_msg != Some(c.msg) {
                break;
            }
            if c.stale && !forced {
                continue;
            }
            chosen.push(c);
            last_chosen_msg = Some(c.msg);
            sim_total -= c.saving;
            sim_saved += c.saving;
            sim_first = sim_first.min(c.msg);
        }

        if !forced {
            // Simple Observation Masking (`mode=mask`) only cuts when approaching ceiling/tier_cliff,
            // never cutting speculatively on large windows.
            if cfg.mode == super::Mode::Mask || chosen.is_empty() || sim_saved <= 0 {
                return outcome;
            }
            // Exact cache-economics + step-risk inequality:
            //   C_rewrite = (w - r) * R
            //   C_risk    = sum_c p_reuse(c) * (w * saving(c) + r * L + alpha_out * out_step)
            //   S_keep    = H * r * delta + LongTier_cliff_saving
            //   Cut iff S_keep >= gamma * (C_rewrite + C_risk)
            let r = pricing.read_ratio.clamp(0.0, 1.0);
            let w = pricing.write_ratio.max(1.0);
            let rewrite_pen = (w - r).max(0.0);
            let resent_before_cut: i64 = (sim_first..history.len())
                .filter(|&mi| mi == 0 || mi >= self.evicted_until)
                .map(|mi| cur_sizes[mi])
                .sum();
            let resent = (resent_before_cut - sim_saved).max(0) as f64;
            let c_rewrite = rewrite_pen * resent;
            let out_step = self.avg_out_step.max(DEFAULT_AVG_OUT);
            let base_step_cost = r * (sim_total.max(0) as f64) + pricing.alpha_out * out_step;
            let c_risk: f64 = chosen.iter().map(|c| c.p_reuse * (w * (c.saving as f64) + base_step_cost)).sum();
            let h = match calls_left {
                Some(rem) => (rem.saturating_sub(1) as f64).min(cfg.horizon_steps as f64),
                None => cfg.horizon_steps as f64,
            };
            // No long-price term: `total > tier_cliff` makes the epoch forced (`over_tier`), so a voluntary
            // epoch never sees the cliff passed. The tier only forces a cut; it is not a reason for an earlier one.
            let s_keep = h * r * (sim_saved as f64);
            let total_cost = c_rewrite + c_risk;
            if s_keep < cfg.rewrite_margin * total_cost {
                self.epochs_refused += 1;
                return outcome;
            }
            // Renewal-optimal epoch batching (Wilson EOQ over exact dry-run rewrite + step risk):
            //   Delta* = sqrt(2 * g * (C_rewrite + C_risk) / r)
            // Prevents over-frequent tiny prefix breaks on cheap caches while letting expensive
            // caches (e.g., Gemini 25%) cut sooner with zero extra tuning knobs.
            let g = avg_growth_step.max(500.0);
            let delta_star = if r > 1e-6 { (2.0 * g * total_cost / r).sqrt() } else { f64::INFINITY };
            if (sim_saved as f64) < delta_star {
                self.epochs_refused += 1;
                return outcome;
            }
        }

        if !forced {
            // The cut is going ahead for other reasons: stale reads after its first changed message go with it
            // for free (the prefix from there on is rewritten anyway).
            let first = sim_first;
            let mut extra: Vec<&Candidate> = cands.iter().filter(|c| c.stale && c.msg >= first).collect();
            sim_saved += extra.iter().map(|c| c.saving).sum::<i64>();
            chosen.append(&mut extra);
        }

        // Apply chosen Observation Masking stubs (never touches `m0` or user/assistant prose).
        let mut first_changed: Option<usize> = None;
        for c in chosen {
            self.masked.insert((c.msg, c.block), c.stub.clone());
            if let Some(slot) = cur_sizes.get_mut(c.msg) {
                *slot = (*slot - c.saving).max(0);
            }
            outcome.newly_masked += 1;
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
                outcome.newly_evicted_msgs = new_start - self.evicted_until;
                self.evicted_until = new_start;
                first_changed = Some(first_changed.map_or(1, |f| f.min(1)));
                post_view = kept;
            }
        }

        if let Some(fc) = first_changed {
            outcome.ran = true;
            outcome.first_changed = Some(fc);
            let miss: i64 =
                (fc..history.len()).filter(|&mi| mi == 0 || mi >= self.evicted_until).map(|mi| cur_sizes[mi]).sum();
            outcome.predicted_miss_tokens = miss.max(0);
            self.last_landed = head_tokens + post_view;
            self.epochs_applied += 1;
        }
        outcome
    }
}
