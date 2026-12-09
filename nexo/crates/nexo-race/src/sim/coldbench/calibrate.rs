//! Layer 3: Live `nexo-bench` `results.jsonl` causal segregation (`rewrites > 0` vs `rewrites == 0`),
//! multi-seed `pass^k` reliability estimator, and behavioral-residual elasticity calibrator.

use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

/// First-principles behavioral residual elasticities converting uncovered def-use edges into
/// expected extra re-reads, recalls, agent steps, and secondary cache-miss cascades.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct ResidualElasticities {
    /// Expected full file re-read calls per uncovered identifier def-use edge.
    pub reread_per_miss_ident: f64,
    /// Expected recall calls per uncovered numeric def-use edge.
    pub recall_per_miss_num: f64,
    /// Extra agent loop steps per file re-read.
    pub step_per_reread: f64,
    /// Extra agent loop steps per recall call.
    pub step_per_recall: f64,
    /// Average uncached suffix tokens rewritten during a re-read/recall recovery step.
    pub cascade_miss_tokens: f64,
}

impl Default for ResidualElasticities {
    fn default() -> Self {
        Self {
            reread_per_miss_ident: 0.45,
            recall_per_miss_num: 0.35,
            step_per_reread: 1.00,
            step_per_recall: 0.60,
            cascade_miss_tokens: 4_500.0,
        }
    }
}

/// One live benchmark run record parsed from `nexo-bench` `results.jsonl`.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct LiveRunRecord {
    pub task: String,
    pub arm: String,
    #[serde(default)]
    pub rep: usize,
    pub passed: bool,
    #[serde(default)]
    pub cost_usd: f64,
    #[serde(default)]
    pub steps: usize,
    #[serde(default)]
    pub rewrites: usize,
    #[serde(default)]
    pub cache_hit_pct: f64,
}

/// Summary of one subset (`causal` where RACE acted vs `non_causal` where RACE was silent).
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct SubsetSummary {
    pub pairs: usize,
    pub base_pass_rate: f64,
    pub cand_pass_rate: f64,
    pub base_pass_hat_k: f64,
    pub cand_pass_hat_k: f64,
    pub cost_delta_pct: f64,
    pub step_delta_pct: f64,
}

/// Full causal segregation + `pass^k` report over a `nexo-bench` run.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct CausalReport {
    pub k: usize,
    pub causal: SubsetSummary,
    pub non_causal: SubsetSummary,
    pub overall: SubsetSummary,
}

/// Exact unbiased combinatorial `pass^k = C(c, k) / C(n, k)` reliability estimator.
pub fn pass_hat_k(n: usize, c: usize, k: usize) -> f64 {
    if k == 0 || n == 0 || c < k || n < k {
        return 0.0;
    }
    let mut prod = 1.0f64;
    for i in 0..k {
        prod *= (c - i) as f64 / (n - i) as f64;
    }
    prod.clamp(0.0, 1.0)
}

fn summarize_pairs(pairs: &[(&LiveRunRecord, &LiveRunRecord)], k: usize) -> SubsetSummary {
    if pairs.is_empty() {
        return SubsetSummary::default();
    }
    let mut by_task: BTreeMap<&str, (usize, usize, usize)> = BTreeMap::new(); // (n, base_c, cand_c)
    let (mut base_pass, mut cand_pass) = (0usize, 0usize);
    let (mut base_cost, mut cand_cost) = (0.0f64, 0.0f64);
    let (mut base_steps, mut cand_steps) = (0.0f64, 0.0f64);
    for &(b, c) in pairs {
        let e = by_task.entry(b.task.as_str()).or_insert((0, 0, 0));
        e.0 += 1;
        if b.passed {
            e.1 += 1;
            base_pass += 1;
        }
        if c.passed {
            e.2 += 1;
            cand_pass += 1;
        }
        base_cost += b.cost_usd;
        cand_cost += c.cost_usd;
        base_steps += b.steps as f64;
        cand_steps += c.steps as f64;
    }
    let tasks = by_task.len().max(1) as f64;
    let base_hat: f64 = by_task.values().map(|&(n, bc, _)| pass_hat_k(n, bc, k.min(n).max(1))).sum::<f64>() / tasks;
    let cand_hat: f64 = by_task.values().map(|&(n, _, cc)| pass_hat_k(n, cc, k.min(n).max(1))).sum::<f64>() / tasks;
    let n_f = pairs.len() as f64;
    SubsetSummary {
        pairs: pairs.len(),
        base_pass_rate: 100.0 * base_pass as f64 / n_f,
        cand_pass_rate: 100.0 * cand_pass as f64 / n_f,
        base_pass_hat_k: 100.0 * base_hat,
        cand_pass_hat_k: 100.0 * cand_hat,
        cost_delta_pct: if base_cost > 1e-9 { 100.0 * (cand_cost - base_cost) / base_cost } else { 0.0 },
        step_delta_pct: if base_steps > 1e-9 { 100.0 * (cand_steps - base_steps) / base_steps } else { 0.0 },
    }
}

/// Pair baseline (`base_arm`) vs candidate (`cand_arm`) runs by `(task, rep)` and split into
/// causal (`cand.rewrites > 0`) vs non-causal (`cand.rewrites == 0`) subsets.
pub fn segregate_causal(records: &[LiveRunRecord], base_arm: &str, cand_arm: &str, k: usize) -> CausalReport {
    let mut base_map: BTreeMap<(&str, usize), &LiveRunRecord> = BTreeMap::new();
    let mut cand_map: BTreeMap<(&str, usize), &LiveRunRecord> = BTreeMap::new();
    for r in records {
        if r.arm == base_arm {
            base_map.insert((r.task.as_str(), r.rep), r);
        } else if r.arm == cand_arm {
            cand_map.insert((r.task.as_str(), r.rep), r);
        }
    }
    let mut all_pairs = Vec::new();
    let mut causal_pairs = Vec::new();
    let mut non_causal_pairs = Vec::new();
    for (key, b) in base_map {
        if let Some(&c) = cand_map.get(&key) {
            all_pairs.push((b, c));
            if c.rewrites > 0 {
                causal_pairs.push((b, c));
            } else {
                non_causal_pairs.push((b, c));
            }
        }
    }
    CausalReport {
        k,
        causal: summarize_pairs(&causal_pairs, k),
        non_causal: summarize_pairs(&non_causal_pairs, k),
        overall: summarize_pairs(&all_pairs, k),
    }
}

/// Calibrate behavioral residual elasticities by scaling step elasticity toward observed causal
/// live step deltas while clamping to physically valid bounds.
pub fn calibrate_elasticities(
    base: ResidualElasticities,
    observed_causal_step_delta: f64,
    pred_step_delta: f64,
) -> ResidualElasticities {
    if pred_step_delta.abs() < 1e-6 || !observed_causal_step_delta.is_finite() {
        return base;
    }
    let ratio = (observed_causal_step_delta / pred_step_delta).clamp(0.5, 2.5);
    ResidualElasticities {
        reread_per_miss_ident: (base.reread_per_miss_ident * ratio).clamp(0.10, 1.50),
        recall_per_miss_num: (base.recall_per_miss_num * ratio).clamp(0.10, 1.20),
        ..base
    }
}
