//! Layer 1 deterministic simulator, exact LCP prefix-cache + behavioral residual engine,
//! convex first-drop-of-ink distractor rot model, and 8-dimension Pareto gate for ColdBench v3.

use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use crate::masking::{recommended_active_window, TrimGoal, WorkArchetype};
use crate::sim::price::{tokens_of, Cache};
use crate::Race;

use super::archetypes::{DefUseKind, Scenario};
use super::calibrate::ResidualElasticities;
use super::pricing::PricingProfile;

/// Policy arm evaluated by ColdBench v3.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PolicyArm {
    /// Append-only baseline (`mode=off`, no masking, no tail).
    Plain,
    /// Upgraded default RACE (`""`).
    RaceDefault,
    /// Custom RACE spec for ablations (e.g. `protect_turns=2;voluntary_floor=0`).
    RaceSpec { name: String, spec: String },
}

impl PolicyArm {
    pub fn label(&self) -> &str {
        match self {
            PolicyArm::Plain => "plain",
            PolicyArm::RaceDefault => "race-default",
            PolicyArm::RaceSpec { name, .. } => name.as_str(),
        }
    }

    pub fn spec(&self) -> &str {
        match self {
            PolicyArm::Plain => "mode=off",
            PolicyArm::RaceDefault => "",
            PolicyArm::RaceSpec { spec, .. } => spec.as_str(),
        }
    }
}

/// Complete 8-dimension telemetry for one `(scenario, arm, pricing)` run.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ScenarioReport {
    pub scenario_id: String,
    pub archetype: WorkArchetype,
    pub arm: String,
    pub pricing: String,
    pub steps: usize,
    // Dim 1: Information & numeric retention (def-use survival)
    pub r_num: f64,
    pub r_ident: f64,
    pub r_path: f64,
    pub r_overall: f64,
    // Dim 2: Convex first-drop-of-ink hard-distractor rot
    pub rot_hard_pct: f64,
    pub hard_distractor_rate: f64,
    // Dim 3: Goal & obligation survival across 5 compactions + bi-temporal update accuracy
    pub r_goal_5r: f64,
    pub r_update: f64,
    // Dim 4: Proactive associative memory precision / recall / F1 & silence rate
    pub assoc_precision: f64,
    pub assoc_recall: f64,
    pub assoc_f1: f64,
    pub silence_non_trigger: f64,
    // Dim 5: Effective window & cliff safety
    pub cliff_crossings: usize,
    pub act_ctx_mean: i64,
    pub act_ctx_max: i64,
    pub recommended_cap: i64,
    // Dim 6: Behavioral residual & step efficiency
    pub e_rereads: f64,
    pub e_recalls: f64,
    pub steps_ratio: f64,
    // Dim 7: Exact LCP cache + residual economic cost
    pub cost_pred_usd: f64,
    pub cost_raw_input_usd: f64,
    pub rewrites: usize,
    pub history_rewrites: usize,
    pub cache_hit_pct: f64,
    // Dim 8: Prefill latency (TTFT)
    pub ttft_total_ms: f64,
    pub ttft_p95_ms: f64,
}

/// Convex first-drop-of-ink attention degradation (`A_gold(p) = 1 / (1 + (1-p)*a + p*b + c)`).
/// Returns percentage degradation `[0, 100]` relative to clean zero-distractor focus.
pub fn convex_distractor_rot_pct(hard_distractor_frac: f64, active_tokens: i64) -> f64 {
    let p = hard_distractor_frac.clamp(0.0, 1.0);
    let a = 0.20;
    let b = 2.20;
    let c = 0.05 * (active_tokens.max(0) as f64 / 100_000.0);
    let a_gold = 1.0 / (1.0 + (1.0 - p) * a + p * b + c);
    let a_clean = 1.0 / (1.0 + a);
    ((a_clean - a_gold) / a_clean).clamp(0.0, 1.0) * 100.0
}

fn view_contains(view: &[Value], needle: &str) -> bool {
    let low_needle = needle.to_ascii_lowercase();
    view.iter().any(|m| {
        let s = serde_json::to_string(m).unwrap_or_default();
        s.contains(needle) || s.to_ascii_lowercase().contains(&low_needle)
    })
}

fn history_differs(prev: &[Value], prev_tail: usize, now: &[Value], now_tail: usize) -> bool {
    if prev.is_empty() {
        return false;
    }
    let strip = |v: &[Value], tb: usize| -> Vec<Value> {
        let mut out = v.to_vec();
        if tb > 0 {
            if let Some(last) = out.last_mut() {
                let maybe_str = if let Some(arr) = last.get_mut("content").and_then(Value::as_array_mut) {
                    let keep = arr.len().saturating_sub(tb);
                    arr.truncate(keep);
                    if arr.len() == 1 && arr[0].get("type").and_then(Value::as_str) == Some("text") {
                        arr[0].get("text").and_then(Value::as_str).map(String::from)
                    } else {
                        None
                    }
                } else {
                    None
                };
                if let (Some(txt), Some(obj)) = (maybe_str, last.as_object_mut()) {
                    obj.insert("content".into(), Value::String(txt));
                }
            }
        }
        out
    };
    let a = strip(prev, prev_tail);
    let b = strip(now, now_tail);
    b.iter().zip(&a).take_while(|(x, y)| x == y).count() < a.len()
}

/// Evaluate one scenario under a policy arm and pricing profile.
pub fn evaluate_scenario(
    scenario: &Scenario,
    arm: &PolicyArm,
    pricing: PricingProfile,
    elas: ResidualElasticities,
) -> ScenarioReport {
    let mut cur = Race::new(arm.spec()).expect("valid ColdBench spec");
    cur.tools(&scenario.tools);
    cur.window(pricing.window);
    cur.cache_pricing(pricing.input_per_m, pricing.read_per_m, pricing.write_per_m, pricing.long_above);
    cur.cache_ttl(pricing.cache_ttl);

    let mut cache = Cache::new(pricing.cache_ttl, 0);
    let mut prev_view: Vec<Value> = Vec::new();
    let mut prev_tail_blocks = 0usize;

    let mut sum_miss = 0i64;
    let mut sum_hit = 0i64;
    let mut raw_input_cost = 0.0f64;
    let mut raw_output_cost = 0.0f64;
    let mut rewrites = 0usize;
    let mut history_rewrites = 0usize;
    let mut cliff_crossings = 0usize;
    let mut ctx_sum = 0i64;
    let mut ctx_max = 0i64;
    let mut ttft_samples: Vec<f64> = Vec::with_capacity(scenario.steps.len());

    // Def-use retention tallies.
    let (mut num_ok, mut num_tot) = (0usize, 0usize);
    let (mut id_ok, mut id_tot) = (0usize, 0usize);
    let (mut path_ok, mut path_tot) = (0usize, 0usize);
    let (mut all_w_ok, mut all_w_tot) = (0.0f64, 0.0f64);
    let mut missed_ident = 0usize;
    let mut missed_num = 0usize;

    // Hard-distractor rot tracking.
    let (mut dist_seen, mut dist_total) = (0usize, 0usize);
    let mut rot_sum = 0.0f64;

    // Associative memory tracking.
    let (mut assoc_tp, mut assoc_fp, mut assoc_fn) = (0usize, 0usize, 0usize);
    let (mut silent_ok, mut silent_tot) = (0usize, 0usize);

    // Bi-temporal update tracking.
    let (mut upd_ok, mut upd_tot) = (0usize, 0usize);

    // Compaction survival tracking (5-round goal retention).
    let (mut goal_ok, mut goal_tot) = (0usize, 0usize);

    // Maintain a parallel compacted-history stream when the scenario includes compaction checkpoints.
    let mut compact_cur: Option<Race> = if !scenario.compactions.is_empty() {
        let mut c = Race::new(arm.spec()).expect("valid spec");
        c.tools(&scenario.tools);
        c.window(pricing.window);
        Some(c)
    } else {
        None
    };
    let mut compact_hist: Vec<Value> = Vec::new();
    let mut last_raw_len = 0usize;

    for (step_idx, step) in scenario.steps.iter().enumerate() {
        if let Some(ref next_lbl) = step.close_subtopic {
            if !matches!(arm, PolicyArm::Plain) {
                let _ = cur.close_subtopic(&step.messages, Some(next_lbl.as_str()));
                let _ = cur.force_trim(&step.messages, TrimGoal::CurrentTopic);
            }
        }

        let reply = cur.view(scenario.system_tokens, &step.messages, step.now).expect("view ok");
        let view_tok: i64 = reply.view.iter().map(tokens_of).sum();
        let total_tok = view_tok + scenario.system_tokens as i64;
        ctx_sum += total_tok;
        ctx_max = ctx_max.max(total_tok);

        if pricing.long_above.is_some_and(|c| total_tok as u64 > c) {
            cliff_crossings += 1;
        }

        let hit = cache.send(&reply.view, scenario.system_tokens as i64, step.now);
        let miss = (total_tok - hit).max(0);
        sum_hit += hit;
        sum_miss += miss;
        cur.cached(hit as u64, total_tok.max(1) as u64);

        raw_input_cost += pricing.input_cost_usd(miss, hit);
        raw_output_cost += pricing.output_cost_usd(step.out_tokens as f64);
        ttft_samples.push(pricing.ttft_ms(miss, total_tok));

        if !prev_view.is_empty() {
            if reply.view.iter().zip(&prev_view).take_while(|(a, b)| a == b).count() < prev_view.len() {
                rewrites += 1;
            }
            if history_differs(&prev_view, prev_tail_blocks, &reply.view, reply.tail_blocks) {
                history_rewrites += 1;
            }
        }
        prev_view = reply.view.clone();
        prev_tail_blocks = reply.tail_blocks;

        // Check def-use edges at this step.
        for edge in scenario.edges.iter().filter(|e| e.step == step_idx) {
            let present = view_contains(&reply.view, &edge.needle);
            all_w_tot += edge.weight;
            if present {
                all_w_ok += edge.weight;
            }
            match edge.kind {
                DefUseKind::Numeric => {
                    num_tot += 1;
                    if present {
                        num_ok += 1;
                    } else {
                        missed_num += 1;
                    }
                }
                DefUseKind::Identifier => {
                    id_tot += 1;
                    if present {
                        id_ok += 1;
                    } else {
                        missed_ident += 1;
                    }
                }
                DefUseKind::Path => {
                    path_tot += 1;
                    if present {
                        path_ok += 1;
                    }
                }
                DefUseKind::Detail | DefUseKind::Constraint => {}
            }
        }

        // Check hard distractors currently leaking into Zone 2.
        if !step.closed_distractors.is_empty() {
            let present = step.closed_distractors.iter().filter(|d| view_contains(&reply.view, d)).count();
            dist_seen += present;
            dist_total += step.closed_distractors.len();
            let frac = present as f64 / step.closed_distractors.len() as f64;
            rot_sum += convex_distractor_rot_pct(frac, total_tok);
        } else {
            rot_sum += convex_distractor_rot_pct(0.0, total_tok);
        }

        // Check associative memory triggers & silence checks.
        for chk in scenario.assoc_checks.iter().filter(|c| c.step == step_idx) {
            let tail_text = reply
                .view
                .last()
                .map(|m| serde_json::to_string(m).unwrap_or_default().to_ascii_lowercase())
                .unwrap_or_default();
            let injected = tail_text.contains("associative memory");
            if chk.should_be_silent {
                silent_tot += 1;
                if !injected {
                    silent_ok += 1;
                } else {
                    assoc_fp += 1;
                }
            } else {
                for topic in &chk.expected_topics {
                    if injected && tail_text.contains(&topic.to_ascii_lowercase()) {
                        assoc_tp += 1;
                    } else {
                        assoc_fn += 1;
                    }
                }
            }
        }

        // Check bi-temporal updates.
        for &(ustep, ref active, ref _old) in scenario.update_checks.iter().filter(|u| u.0 == step_idx) {
            let _ = ustep;
            upd_tot += 1;
            if view_contains(&reply.view, active) {
                upd_ok += 1;
            }
        }

        // Check 5-round compaction survival on the compaction harness.
        if let Some(ref mut cc) = compact_cur {
            if step.messages.len() > last_raw_len {
                compact_hist.extend_from_slice(&step.messages[last_raw_len..]);
                last_raw_len = step.messages.len();
            }
            let _ = cc.view(scenario.system_tokens, &compact_hist, step.now);
            for comp in scenario.compactions.iter().filter(|c| c.after_step == step_idx) {
                let pinned = cc.pinned_ledger_block(360);
                let mut replacement_text = comp.summary_prose.clone();
                if let Some(blk) = pinned {
                    replacement_text.push('\n');
                    replacement_text.push_str(&blk);
                }
                let old_h = compact_hist.clone();
                let new_h = vec![json!({"role": "user", "content": replacement_text})];
                cc.compacted_prefix(&old_h, 1);
                compact_hist = new_h;
                let after = cc.view(scenario.system_tokens, &compact_hist, step.now + 1.0).expect("post-compact view");
                for rule in &comp.expected_rules {
                    goal_tot += 1;
                    if view_contains(&after.view, rule) {
                        goal_ok += 1;
                    }
                }
            }
        }
    }

    let steps_n = scenario.steps.len().max(1);
    let act_ctx_mean = ctx_sum / steps_n as i64;
    let total_tok_seen = (sum_miss + sum_hit).max(1) as f64;
    let cache_hit_pct = 100.0 * (sum_hit as f64) / total_tok_seen;

    // First-principles behavioral residual: convert uncovered def-use edges into expected re-reads,
    // recalls, extra steps (with reasoning output), secondary cache-miss cascades, and ongoing
    // cache-read rent of re-injected files over the remaining horizon!
    let e_rereads = missed_ident as f64 * elas.reread_per_miss_ident;
    let e_recalls = missed_num as f64 * elas.recall_per_miss_num;
    let extra_steps = e_rereads * elas.step_per_reread + e_recalls * elas.step_per_recall;
    let steps_ratio = 1.0 + extra_steps / steps_n as f64;
    let avg_out_per_step = scenario.steps.iter().map(|s| s.out_tokens as f64).sum::<f64>() / steps_n as f64;
    let recovery_out_per_step = avg_out_per_step.max(1_200.0);
    let residual_input_usd = extra_steps
        * pricing
            .input_cost_usd(elas.cascade_miss_tokens as i64, (act_ctx_mean - elas.cascade_miss_tokens as i64).max(0));
    let reinject_rent_usd =
        e_rereads * (steps_n as f64 * 0.35) * pricing.input_cost_usd(0, elas.cascade_miss_tokens as i64);
    let residual_out_usd = extra_steps * pricing.output_cost_usd(recovery_out_per_step);
    let cost_pred_usd = raw_input_cost + raw_output_cost + residual_input_usd + reinject_rent_usd + residual_out_usd;

    let ttft_total_ms: f64 =
        ttft_samples.iter().sum::<f64>() + extra_steps * pricing.ttft_ms(elas.cascade_miss_tokens as i64, act_ctx_mean);
    ttft_samples.sort_by(|a, b| a.total_cmp(b));
    let p95_idx = ((ttft_samples.len() as f64) * 0.95).ceil() as usize;
    let ttft_p95_ms = ttft_samples.get(p95_idx.saturating_sub(1)).copied().unwrap_or(0.0);

    let pct = |ok: usize, tot: usize| if tot == 0 { 100.0 } else { 100.0 * ok as f64 / tot as f64 };
    let assoc_precision =
        if assoc_tp + assoc_fp == 0 { 100.0 } else { 100.0 * assoc_tp as f64 / (assoc_tp + assoc_fp) as f64 };
    let assoc_recall =
        if assoc_tp + assoc_fn == 0 { 100.0 } else { 100.0 * assoc_tp as f64 / (assoc_tp + assoc_fn) as f64 };
    let assoc_f1 = if assoc_precision + assoc_recall <= 0.0 {
        100.0
    } else {
        2.0 * assoc_precision * assoc_recall / (assoc_precision + assoc_recall)
    };

    ScenarioReport {
        scenario_id: scenario.id.to_string(),
        archetype: scenario.archetype,
        arm: arm.label().to_string(),
        pricing: pricing.name.to_string(),
        steps: scenario.steps.len(),
        r_num: pct(num_ok, num_tot),
        r_ident: pct(id_ok, id_tot),
        r_path: pct(path_ok, path_tot),
        r_overall: if all_w_tot <= 0.0 { 100.0 } else { 100.0 * all_w_ok / all_w_tot },
        rot_hard_pct: rot_sum / steps_n as f64,
        hard_distractor_rate: if dist_total == 0 { 0.0 } else { 100.0 * dist_seen as f64 / dist_total as f64 },
        r_goal_5r: pct(goal_ok, goal_tot),
        r_update: pct(upd_ok, upd_tot),
        assoc_precision,
        assoc_recall,
        assoc_f1,
        silence_non_trigger: pct(silent_ok, silent_tot),
        cliff_crossings,
        act_ctx_mean,
        act_ctx_max: ctx_max,
        recommended_cap: recommended_active_window(
            scenario.archetype,
            pricing.window,
            pricing.long_above,
            pricing.window <= 128_000,
        ) as i64,
        e_rereads,
        e_recalls,
        steps_ratio,
        cost_pred_usd,
        cost_raw_input_usd: raw_input_cost,
        rewrites,
        history_rewrites,
        cache_hit_pct,
        ttft_total_ms,
        ttft_p95_ms,
    }
}

/// Rank-order Spearman correlation coefficient `rho` in `[-1.0, 1.0]`.
pub fn spearman_rho(xs: &[f64], ys: &[f64]) -> f64 {
    let n = xs.len().min(ys.len());
    if n < 2 {
        return 1.0;
    }
    let ranks = |vals: &[f64]| -> Vec<f64> {
        let mut idx: Vec<usize> = (0..n).collect();
        idx.sort_by(|&a, &b| vals[a].total_cmp(&vals[b]));
        let mut r = vec![0.0; n];
        let mut i = 0;
        while i < n {
            let mut j = i + 1;
            while j < n && (vals[idx[j]] - vals[idx[i]]).abs() < 1e-12 {
                j += 1;
            }
            let avg_rank = 0.5 * ((i + 1) + j) as f64;
            for k in i..j {
                r[idx[k]] = avg_rank;
            }
            i = j;
        }
        r
    };
    let rx = ranks(xs);
    let ry = ranks(ys);
    let mx = rx.iter().sum::<f64>() / n as f64;
    let my = ry.iter().sum::<f64>() / n as f64;
    let mut num = 0.0;
    let mut dx2 = 0.0;
    let mut dy2 = 0.0;
    for i in 0..n {
        let dx = rx[i] - mx;
        let dy = ry[i] - my;
        num += dx * dy;
        dx2 += dx * dx;
        dy2 += dy * dy;
    }
    if dx2 <= 1e-12 || dy2 <= 1e-12 {
        return 1.0;
    }
    (num / (dx2 * dy2).sqrt()).clamp(-1.0, 1.0)
}

/// Result of evaluating all 8 hard Pareto dimensions against the ColdBench v3 release gates.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ParetoGateResult {
    pub passed: bool,
    pub checks: Vec<(String, bool, String)>,
}

/// Verify all 8 Pareto gate requirements comparing `RaceDefault` against `Plain` (and `race_p2`
/// on `2_cross_refactor`) across the 6 archetypes.
pub fn evaluate_pareto_gate(
    race_codex: &[ScenarioReport],
    plain_codex: &[ScenarioReport],
    race_sonnet_marathon: &ScenarioReport,
    race_flat_marathon: &ScenarioReport,
    plain_flat_marathon: &ScenarioReport,
    race_p2_refactor: &ScenarioReport,
) -> ParetoGateResult {
    let mut checks = Vec::new();
    fn find<'a>(list: &'a [ScenarioReport], id: &str) -> &'a ScenarioReport {
        list.iter().find(|r| r.scenario_id == id).expect("scenario present")
    }

    // 1. Numeric retention >= 90% across all scenarios with numeric def-use edges.
    let min_r_num = race_codex.iter().map(|r| r.r_num).fold(100.0f64, f64::min);
    checks.push(("Dim1 R_num >= 90%".into(), min_r_num >= 90.0, format!("min R_num={min_r_num:.1}%")));

    // 2. Hard-distractor rot <= 8% and >= 50% reduction vs Plain on MultiTopicBook.
    let book_race = find(race_codex, "4_multi_topic_book");
    let book_plain = find(plain_codex, "4_multi_topic_book");
    let rot_drop = if book_plain.rot_hard_pct > 0.0 {
        100.0 * (book_plain.rot_hard_pct - book_race.rot_hard_pct) / book_plain.rot_hard_pct
    } else {
        100.0
    };
    checks.push((
        "Dim2 Rot_hard <= 8% & >=50% drop vs Plain".into(),
        book_race.rot_hard_pct <= 8.0 && rot_drop >= 50.0,
        format!(
            "race={:.1}% (dist_rate={:.1}%), plain={:.1}% (dist_rate={:.1}%), drop={:.1}%",
            book_race.rot_hard_pct,
            book_race.hard_distractor_rate,
            book_plain.rot_hard_pct,
            book_plain.hard_distractor_rate,
            rot_drop
        ),
    ));

    // 3. Goal & obligation survival across 5 compactions >= 95% and bi-temporal update == 100%.
    let mt_race = find(race_codex, "5_multi_task_switch");
    checks.push((
        "Dim3 R_goal@5r >= 95% & R_update == 100%".into(),
        mt_race.r_goal_5r >= 95.0 && mt_race.r_update >= 99.9,
        format!("R_goal@5r={:.1}%, R_update={:.1}%", mt_race.r_goal_5r, mt_race.r_update),
    ));

    // 4. Associative memory F1 >= 85% & silence on non-trigger turns >= 92%.
    checks.push((
        "Dim4 Assoc F1 >= 85% & Silence >= 92%".into(),
        book_race.assoc_f1 >= 85.0 && book_race.silence_non_trigger >= 92.0,
        format!(
            "F1={:.1}% (P={:.1}% R={:.1}%), Silence={:.1}%",
            book_race.assoc_f1, book_race.assoc_precision, book_race.assoc_recall, book_race.silence_non_trigger
        ),
    ));

    // 5. Effective window & 200k LongTier cliff safety (0 avoidable crossings on Sonnet 5.5 marathon).
    checks.push((
        "Dim5 0 LongTier cliff crossings (Sonnet 5.5 200k)".into(),
        race_sonnet_marathon.cliff_crossings == 0,
        format!("crossings={}, act_ctx_max={}", race_sonnet_marathon.cliff_crossings, race_sonnet_marathon.act_ctx_max),
    ));

    // 6. Step efficiency: Steps_ratio <= 1.05 across all scenarios + beats race_p2 on cross_refactor.
    let max_steps_ratio = race_codex.iter().map(|r| r.steps_ratio).fold(1.0f64, f64::max);
    let ref_race = find(race_codex, "2_cross_refactor");
    let sign_ok = ref_race.cost_pred_usd <= race_p2_refactor.cost_pred_usd
        && ref_race.steps_ratio <= race_p2_refactor.steps_ratio;
    checks.push((
        "Dim6 Steps_ratio <= 1.05 & RaceDefault <= race_p2 on cross_refactor".into(),
        max_steps_ratio <= 1.05 && sign_ok,
        format!(
            "max_steps_ratio={max_steps_ratio:.3}, refactor_cost=${:.4} vs p2=${:.4}",
            ref_race.cost_pred_usd, race_p2_refactor.cost_pred_usd
        ),
    ));

    // 7. Economics: <= 1% regression on localized_edit, >= 25% savings on marathon at 0.10x.
    let loc_race = find(race_codex, "1_localized_edit");
    let loc_plain = find(plain_codex, "1_localized_edit");
    let loc_reg_pct = 100.0 * (loc_race.cost_pred_usd - loc_plain.cost_pred_usd) / loc_plain.cost_pred_usd.max(1e-9);
    let mar_race = find(race_codex, "6_marathon_272k_cap");
    let mar_plain = find(plain_codex, "6_marathon_272k_cap");
    let mar_save_pct = 100.0 * (mar_plain.cost_pred_usd - mar_race.cost_pred_usd) / mar_plain.cost_pred_usd.max(1e-9);
    checks.push((
        "Dim7 <=1% short regression & >=25% marathon savings (0.10x)".into(),
        loc_reg_pct <= 1.0 && mar_save_pct >= 25.0,
        format!("short_delta={loc_reg_pct:+.2}%, marathon_save={mar_save_pct:.1}%"),
    ));

    // 8. Prefill latency TTFT: lower total TTFT than Plain on flat-rate marathon + bounded rewrites (no per-turn thrash).
    let flat_ttft_ok = race_flat_marathon.ttft_total_ms < plain_flat_marathon.ttft_total_ms
        && race_flat_marathon.history_rewrites <= (race_flat_marathon.steps / 4).max(4);
    checks.push((
        "Dim8 Flat/Local TTFT < Plain & no per-turn rewrite thrash".into(),
        flat_ttft_ok,
        format!(
            "race_ttft={:.0}ms vs plain_ttft={:.0}ms, history_rewrites={}/{}",
            race_flat_marathon.ttft_total_ms,
            plain_flat_marathon.ttft_total_ms,
            race_flat_marathon.history_rewrites,
            race_flat_marathon.steps
        ),
    ));

    let passed = checks.iter().all(|(_, ok, _)| *ok);
    ParetoGateResult { passed, checks }
}
