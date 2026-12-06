//! A forced cut: what goes when the view is over its budget, ceiling or price tier.

use super::*;

impl MaskPlanner {
    /// Picks the candidates a forced cut masks, cheapest risk per token first, down to the landing target;
    /// returns them with the tokens they save.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn forced_choice<'a>(
        cands: &'a mut [Candidate],
        hard_ceiling: i64,
        tier_cliff: i64,
        budget: i64,
        head_tokens: i64,
        total: i64,
        marginal_ok: &impl Fn(&Candidate) -> bool,
    ) -> (Vec<&'a Candidate>, i64) {
        let mut chosen: Vec<&Candidate> = Vec::new();
        let mut sim_saved = 0i64;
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
        for c in cands.iter() {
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

        let cands: &'a [Candidate] = cands;
        let mut sim_total = total;
        let mut sim_first = usize::MAX;
        let mut last_chosen_msg: Option<usize> = None;
        for c in cands.iter() {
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
        (chosen, sim_saved)
    }
}
