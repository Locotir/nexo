//! A voluntary cut: the suffix cut that pays for its prefix rewrite and risk, or none.

use super::*;

impl MaskPlanner {
    /// Finds the best suffix cut point under the economic and EOQ gates; `None` when no cut pays.
    /// Returns the chosen candidates with the tokens they save.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn voluntary_cut<'a>(
        &mut self,
        cfg: &Config,
        pricing: &PricingModel,
        cands: &'a [Candidate],
        marginal_ok: &impl Fn(&Candidate) -> bool,
        history: &[Value],
        cur_sizes: &[i64],
        cached_end: usize,
        window: i64,
        total: i64,
        calls_left: Option<u64>,
        (r, w, rewrite_pen, out_step, h_future): (f64, f64, f64, f64, f64),
    ) -> Option<(Vec<&'a Candidate>, i64)> {
        let mut chosen: Vec<&Candidate> = Vec::new();
        let mut sim_saved = 0i64;
        // Simple Observation Masking (`mode=mask`) only cuts when approaching ceiling/tier_cliff,
        // never cutting speculatively on large windows.
        if cfg.mode == super::super::Mode::Mask {
            return None;
        }
        // Keep only individually profitable non-stale Tier 0..=2 candidates so tiny high-risk
        // outputs neither get masked nor poison the batch risk of large dead outputs.
        let mut vol_cands: Vec<&Candidate> =
            cands.iter().filter(|c| !c.stale && c.tier < 3 && marginal_ok(c)).collect();
        if vol_cands.is_empty() {
            return None;
        }
        vol_cands.sort_by_key(|c| (c.msg, c.block));

        // Refuse warm voluntary cuts on short/small active sessions below `effective_floor`
        // (`min(voluntary_floor, window / 4)` so small-window local models still curate cleanly).
        let effective_floor = if cfg.voluntary_floor > 0 && window > 0 {
            cfg.voluntary_floor.min(window / 4)
        } else {
            cfg.voluntary_floor
        };
        if effective_floor > 0 && total < effective_floor {
            let total_cand_saved: i64 = vol_cands.iter().map(|c| c.saving).sum();
            let eval_sig = (total, total_cand_saved);
            if self.last_refused_sig != eval_sig {
                self.epochs_refused += 1;
                self.last_refused_sig = eval_sig;
            }
            return None;
        }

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

        // Flat-rate (`billing = "tokens"`, `r >= 0.99`) guard: without a synthetic rewrite penalty,
        // `w - r == 0` collapses EOQ to 0 and triggers per-turn cuts that thrash local/proxy TTFT.
        let flat_rate = r >= 0.99;
        let effective_rewrite_pen = if flat_rate { (cfg.flat_phi_guard * r).max(rewrite_pen) } else { rewrite_pen };
        let min_batch_saved = if window > 0 && window < 32_000 {
            512
        } else if flat_rate {
            2_000
        } else {
            4_000
        };

        // Scan distinct cut boundaries `cut_from` from newest to oldest to find the suffix cut
        // maximizing `S_keep - gamma * (C_rewrite + C_risk)` under the exact break-even + EOQ gates.
        let mut best_cut: Option<(usize, f64)> = None;
        let mut suf_saved = 0i64;
        let mut suf_saved_old = 0i64;
        let mut suf_stub_tokens = 0i64;
        let mut suf_read_p_sum = 0.0f64;
        let mut suf_other_p_sum = 0.0f64;
        let mut suf_p_w_reinject = 0.0f64;
        let mut idx = vol_cands.len();
        while idx > 0 {
            let cut_from = vol_cands[idx - 1].msg;
            while idx > 0 && vol_cands[idx - 1].msg == cut_from {
                idx -= 1;
                let c = vol_cands[idx];
                suf_saved += c.saving;
                if c.msg < cached_end {
                    suf_saved_old += c.saving;
                    suf_stub_tokens += c.stub.tokens;
                }
                if c.is_read {
                    suf_read_p_sum += c.p_reuse;
                    // Mistakenly masking an active source read risks a full file re-read cascade.
                    suf_p_w_reinject += c.p_reuse * w * (c.raw_tokens as f64);
                } else {
                    suf_other_p_sum += c.p_reuse;
                    suf_p_w_reinject += c.p_reuse * 0.75 * w * (c.saving as f64);
                }
            }
            if suf_saved < min_batch_saved {
                continue;
            }
            let resent_old = ((suffix_cached[cut_from] - suf_saved_old).max(0) + suf_stub_tokens) as f64;
            let c_rewrite = effective_rewrite_pen * resent_old;
            let landing_total = (total - suf_saved).max(0) as f64;
            let step_cost = r * landing_total + pricing.alpha_out * out_step;
            let c_risk = suf_p_w_reinject + (1.15 * suf_read_p_sum + suf_other_p_sum) * step_cost;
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
            return None;
        };

        for c in vol_cands {
            if c.msg >= cut_from {
                chosen.push(c);
                sim_saved += c.saving;
            }
        }
        // The cut is going ahead for other reasons: stale reads at or after `cut_from` go for free.
        for c in cands.iter() {
            if c.stale && c.msg >= cut_from && marginal_ok(c) {
                chosen.push(c);
                sim_saved += c.saving;
            }
        }
        Some((chosen, sim_saved))
    }
}
