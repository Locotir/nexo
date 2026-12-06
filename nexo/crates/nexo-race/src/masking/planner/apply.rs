//! Applying an epoch: the chosen stubs, then emergency turn eviction if still over the hard cap.

use super::*;

impl MaskPlanner {
    /// Masks the chosen candidates, evicts whole turns if the view is still over its hard cap, and fills in
    /// what the epoch changed.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn apply_epoch(
        &mut self,
        mut outcome: EpochOutcome,
        chosen: Vec<&Candidate>,
        forced: bool,
        round: u64,
        history: &[Value],
        cur_sizes: &mut [i64],
        (view_tokens, sim_saved): (i64, i64),
        (budget, hard_ceiling, head_tokens): (i64, i64, i64),
    ) -> EpochOutcome {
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
