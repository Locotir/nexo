//! RACE-ColdBench v3: 3-layer predictive offline evaluation suite for context management.
//!
//! - Layer 1 (`archetypes`, `pricing`, `metrics`): deterministic simulator across 6 work archetypes
//!   and 4 pricing/latency regimes with exact LCP prefix-cache accounting, first-principles behavioral
//!   residual, convex first-drop-of-ink hard-distractor rot, and an 8-dimension Pareto release gate.
//! - Layer 2 (`probes`): frozen single-turn counterfactual probe exporter and deterministic scorer.
//! - Layer 3 (`calibrate`): live `nexo-bench` causal segregation (`rewrites > 0` vs `0`), `pass^k`
//!   reliability estimator, and residual elasticity calibrator.

pub mod archetypes;
pub mod calibrate;
pub mod metrics;
pub mod pricing;
pub mod probes;

pub use archetypes::{all_scenarios, annotate_fixture_edges, DefUseEdge, DefUseKind, Scenario};
pub use calibrate::{
    calibrate_elasticities, pass_hat_k, segregate_causal, CausalReport, LiveRunRecord, ResidualElasticities,
};
pub use metrics::{
    convex_distractor_rot_pct, evaluate_pareto_gate, evaluate_scenario, spearman_rho, ParetoGateResult, PolicyArm,
    ScenarioReport,
};
pub use pricing::PricingProfile;
pub use probes::{export_probes, score_probe, CounterfactualProbe, ProbeScore};

/// Full ColdBench v3 suite output across all 6 archetypes and key pricing regimes.
#[derive(Clone, Debug)]
pub struct SuiteRun {
    pub race_codex: Vec<ScenarioReport>,
    pub plain_codex: Vec<ScenarioReport>,
    pub race_sonnet_marathon: ScenarioReport,
    pub plain_sonnet_marathon: ScenarioReport,
    pub race_fable_marathon: ScenarioReport,
    pub race_flat_marathon: ScenarioReport,
    pub plain_flat_marathon: ScenarioReport,
    pub race_p2_refactor: ScenarioReport,
    pub gate: ParetoGateResult,
}

/// Run the full ColdBench v3 8-dimension suite (deterministic, $0, <1s).
pub fn run_full_suite() -> SuiteRun {
    let scenarios = all_scenarios();
    let elas = ResidualElasticities::default();
    let race_codex: Vec<ScenarioReport> =
        scenarios.iter().map(|s| evaluate_scenario(s, &PolicyArm::RaceDefault, PricingProfile::CODEX, elas)).collect();
    let plain_codex: Vec<ScenarioReport> =
        scenarios.iter().map(|s| evaluate_scenario(s, &PolicyArm::Plain, PricingProfile::CODEX, elas)).collect();

    let marathon = scenarios.iter().find(|s| s.id == "6_marathon_272k_cap").expect("marathon scenario");
    let refactor = scenarios.iter().find(|s| s.id == "2_cross_refactor").expect("refactor scenario");

    let race_sonnet_marathon = evaluate_scenario(marathon, &PolicyArm::RaceDefault, PricingProfile::SONNET_55, elas);
    let plain_sonnet_marathon = evaluate_scenario(marathon, &PolicyArm::Plain, PricingProfile::SONNET_55, elas);
    let race_fable_marathon = evaluate_scenario(marathon, &PolicyArm::RaceDefault, PricingProfile::FABLE_52, elas);
    let race_flat_marathon = evaluate_scenario(marathon, &PolicyArm::RaceDefault, PricingProfile::FLAT_LOCAL, elas);
    let plain_flat_marathon = evaluate_scenario(marathon, &PolicyArm::Plain, PricingProfile::FLAT_LOCAL, elas);
    let race_p2_arm = PolicyArm::RaceSpec {
        name: "race-p2-legacy".into(),
        spec: "protect_turns=2;voluntary_floor=0;rewrite_margin=1.1".into(),
    };
    let race_p2_refactor = evaluate_scenario(refactor, &race_p2_arm, PricingProfile::CODEX, elas);

    let gate = evaluate_pareto_gate(
        &race_codex,
        &plain_codex,
        &race_sonnet_marathon,
        &race_flat_marathon,
        &plain_flat_marathon,
        &race_p2_refactor,
    );

    SuiteRun {
        race_codex,
        plain_codex,
        race_sonnet_marathon,
        plain_sonnet_marathon,
        race_fable_marathon,
        race_flat_marathon,
        plain_flat_marathon,
        race_p2_refactor,
        gate,
    }
}

/// Format a human-readable Markdown summary table of a [`SuiteRun`].
pub fn format_suite_report(run: &SuiteRun) -> String {
    let mut out = String::new();
    out.push_str("# RACE-ColdBench v3 Report\n\n");
    out.push_str("| Scenario | Plain $ | RACE $ | Delta | R_num | Rot_hard | R_goal@5r | Assoc F1 / Sil | Steps | Hit% | Rew (Hist) |\n");
    out.push_str("| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: |\n");
    for (r, p) in run.race_codex.iter().zip(&run.plain_codex) {
        let delta = 100.0 * (r.cost_pred_usd - p.cost_pred_usd) / p.cost_pred_usd.max(1e-9);
        out.push_str(&format!(
            "| {} | ${:.4} | ${:.4} | {:+.1}% | {:.1}% | {:.1}% | {:.1}% | {:.0}% / {:.0}% | {:.3}x | {:.1}% | {} ({}) |\n",
            r.scenario_id,
            p.cost_pred_usd,
            r.cost_pred_usd,
            delta,
            r.r_num,
            r.rot_hard_pct,
            r.r_goal_5r,
            r.assoc_f1,
            r.silence_non_trigger,
            r.steps_ratio,
            r.cache_hit_pct,
            r.rewrites,
            r.history_rewrites,
        ));
    }
    out.push_str("\n## Multi-Rate Marathon (6_marathon_272k_cap)\n\n");
    out.push_str(&format!(
        "- Sonnet 5.5 (200k cliff): RACE ${:.4} ({} cliffs, max {}t) vs Plain ${:.4} ({} cliffs)\n",
        run.race_sonnet_marathon.cost_pred_usd,
        run.race_sonnet_marathon.cliff_crossings,
        run.race_sonnet_marathon.act_ctx_max,
        run.plain_sonnet_marathon.cost_pred_usd,
        run.plain_sonnet_marathon.cliff_crossings,
    ));
    out.push_str(&format!(
        "- Fable 5.2 (0.025x, 200k cliff): RACE ${:.4} ({} cliffs, max {}t)\n",
        run.race_fable_marathon.cost_pred_usd,
        run.race_fable_marathon.cliff_crossings,
        run.race_fable_marathon.act_ctx_max,
    ));
    out.push_str(&format!(
        "- Flat/Local (1.00x, 1k tok/s): RACE TTFT {:.0}ms ({} hist rewrites) vs Plain TTFT {:.0}ms\n",
        run.race_flat_marathon.ttft_total_ms,
        run.race_flat_marathon.history_rewrites,
        run.plain_flat_marathon.ttft_total_ms,
    ));
    out.push_str(&format!(
        "- Sign check (2_cross_refactor): RACE default ${:.4} ({:.3}x steps) vs race_p2 ${:.4} ({:.3}x steps)\n\n",
        run.race_codex.iter().find(|r| r.scenario_id == "2_cross_refactor").map_or(0.0, |r| r.cost_pred_usd),
        run.race_codex.iter().find(|r| r.scenario_id == "2_cross_refactor").map_or(1.0, |r| r.steps_ratio),
        run.race_p2_refactor.cost_pred_usd,
        run.race_p2_refactor.steps_ratio,
    ));
    out.push_str("## 8-Dimension Pareto Gate\n\n");
    for (name, ok, detail) in &run.gate.checks {
        out.push_str(&format!("- [{}] {}: {}\n", if *ok { "PASS" } else { "FAIL" }, name, detail));
    }
    out.push_str(&format!("\nOverall Pareto Gate: {}\n", if run.gate.passed { "PASS" } else { "FAIL" }));
    out
}
