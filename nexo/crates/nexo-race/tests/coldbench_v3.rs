//! End-to-end RACE-ColdBench v3 Pareto gate, Associative Memory, Pinned Ledger, Flat-Rate TTFT
//! Guard, and Re-read Circuit Breaker integration tests ($0, deterministic, <2s).

use nexo_race::sim::coldbench::{
    all_scenarios, evaluate_scenario, export_probes, pass_hat_k, run_full_suite, score_probe, segregate_causal,
    spearman_rho, LiveRunRecord, PolicyArm, PricingProfile, ResidualElasticities,
};
use nexo_race::{recommended_active_window, Race, TrimGoal, WorkArchetype};
use serde_json::{json, Value};

#[test]
fn coldbench_v3_passes_full_8_dimension_pareto_gate() {
    let run = run_full_suite();
    let report = nexo_race::sim::coldbench::format_suite_report(&run);
    for (name, ok, detail) in &run.gate.checks {
        assert!(*ok, "ColdBench v3 Pareto gate failed [{name}]: {detail}\n\n{report}");
    }
    assert!(run.gate.passed, "{report}");
}

#[test]
fn recommended_active_window_respects_cliff_and_nominal_caps() {
    // 200k cliff -> never exceeds 0.90 * 200k = 180k, and obeys archetype W*.
    assert_eq!(recommended_active_window(WorkArchetype::LocalizedEdit, 1_000_000, Some(200_000), false), 48_000);
    assert_eq!(recommended_active_window(WorkArchetype::MassiveMarathon, 1_000_000, Some(200_000), false), 150_000);
    assert_eq!(recommended_active_window(WorkArchetype::MassiveMarathon, 272_000, None, false), 108_800);
    assert_eq!(recommended_active_window(WorkArchetype::MassiveMarathon, 272_000, None, true), 32_000);
}

#[test]
fn flat_rate_billing_tokens_avoids_per_turn_rewrite_thrashing() {
    let scenarios = all_scenarios();
    let marathon = scenarios.iter().find(|s| s.id == "6_marathon_272k_cap").unwrap();
    let elas = ResidualElasticities::default();
    let guarded = evaluate_scenario(marathon, &PolicyArm::RaceDefault, PricingProfile::FLAT_LOCAL, elas);
    let plain = evaluate_scenario(marathon, &PolicyArm::Plain, PricingProfile::FLAT_LOCAL, elas);
    assert!(
        guarded.ttft_total_ms < plain.ttft_total_ms,
        "RACE must reduce total TTFT on flat/local: race={:.0}ms plain={:.0}ms",
        guarded.ttft_total_ms,
        plain.ttft_total_ms
    );
    assert!(
        guarded.history_rewrites <= 12,
        "flat_phi_guard must batch cuts instead of thrashing every turn: got {} history rewrites over {} steps",
        guarded.history_rewrites,
        guarded.steps
    );
}

#[test]
fn reread_circuit_breaker_pins_masked_file_permanently() {
    let mut cur = Race::new("protect_turns=1;voluntary_floor=0").unwrap();
    cur.tools(&["read".into(), "bash".into(), "recall".into()]);
    cur.window(12_000);

    let file_body: String = (0..220).map(|i| format!("pub fn core_rule_{i}() -> u32 {{ {} }}\n", i * 7 + 1)).collect();
    let read_pair = |id: &str, path: &str, body: &str| -> [Value; 2] {
        [
            json!({"role": "assistant", "content": [{"type": "tool_use", "id": id, "name": "read", "input": {"path": path}}]}),
            json!({"role": "user", "content": [{"type": "tool_result", "tool_use_id": id, "content": body}]}),
        ]
    };

    let mut h = vec![json!({"role": "user", "content": "Audit src/core.rs"})];
    h.extend(read_pair("r0", "src/core.rs", &file_body));
    cur.view(1_000, &h, 1.0).unwrap();
    h.push(json!({"role": "assistant", "content": "Read src/core.rs."}));

    // Push enough bulky logs to force masking of src/core.rs under the tight 12k window.
    for t in 1..=6 {
        h.push(json!({"role": "user", "content": format!("Check log {t}")}));
        let log: String = (0..180).map(|j| format!("log_{t}_{j:03} status=ok payload={:08x}\n", t * 997 + j)).collect();
        h.push(json!({"role": "assistant", "content": [{"type": "tool_use", "id": format!("b{t}"), "name": "bash", "input": {"command": format!("cat log_{t}")}}]}));
        h.push(json!({"role": "user", "content": [{"type": "tool_result", "tool_use_id": format!("b{t}"), "content": log}]}));
        cur.view(1_000, &h, (t + 1) as f64).unwrap();
        h.push(json!({"role": "assistant", "content": format!("Checked log {t}.")}));
    }

    // Re-read src/core.rs -> must trigger the circuit breaker pin!
    h.push(json!({"role": "user", "content": "Re-read src/core.rs now."}));
    h.extend(read_pair("r_again", "src/core.rs", &file_body));
    let after_reread = cur.view(1_000, &h, 20.0).unwrap();
    assert!(
        after_reread.stats.get("circuit_breaker_pins").copied().unwrap_or(0) >= 1,
        "expected circuit_breaker_pins >= 1 after re-reading a masked file: {:?}",
        after_reread.stats
    );

    // Relax window so only voluntary cuts can run, add more turns, and confirm the re-read stays unmasked!
    cur.window(256_000);
    h.push(json!({"role": "assistant", "content": "Re-read src/core.rs."}));
    for t in 7..=12 {
        h.push(json!({"role": "user", "content": format!("Extra turn {t}")}));
        let log: String = (0..180).map(|j| format!("extra_{t}_{j:03} payload={:08x}\n", t * 313 + j)).collect();
        h.push(json!({"role": "assistant", "content": [{"type": "tool_use", "id": format!("bx{t}"), "name": "bash", "input": {"command": format!("cat extra_{t}")}}]}));
        h.push(json!({"role": "user", "content": [{"type": "tool_result", "tool_use_id": format!("bx{t}"), "content": log}]}));
        cur.view(1_000, &h, (20 + t) as f64).unwrap();
        h.push(json!({"role": "assistant", "content": format!("Done extra {t}.")}));
    }
    let final_v = cur.view(1_000, &h, 40.0).unwrap();
    let rendered = serde_json::to_string(&final_v.view).unwrap();
    assert!(rendered.contains("core_rule_42"), "circuit-breaker-pinned file must remain unmasked on voluntary cuts");
}

#[test]
fn layer2_probes_and_layer3_causal_segregation_work_deterministically() {
    let scenarios = all_scenarios();
    let book = scenarios.iter().find(|s| s.id == "4_multi_topic_book").unwrap();
    let probes = export_probes(book, &PolicyArm::RaceDefault, PricingProfile::CODEX);
    assert!(!probes.is_empty(), "expected exported counterfactual probes");
    let trigger_probe = probes.iter().find(|p| !p.expect_silence).expect("trigger probe");
    let good = score_probe(trigger_probe, "Los árboles fueron el manzano, el roble y el cerezo.");
    assert!(good.passed, "{good:?}");
    let bad = score_probe(trigger_probe, "Solo el pino.");
    assert!(!bad.passed, "{bad:?}");

    // Layer 3 pass^k & causal segregation check.
    assert!((pass_hat_k(4, 3, 2) - 0.5).abs() < 1e-9);
    let recs = vec![
        LiveRunRecord {
            task: "short1".into(),
            arm: "plain".into(),
            rep: 0,
            passed: true,
            cost_usd: 0.10,
            steps: 10,
            rewrites: 0,
            cache_hit_pct: 90.0,
        },
        LiveRunRecord {
            task: "short1".into(),
            arm: "race".into(),
            rep: 0,
            passed: true,
            cost_usd: 0.10,
            steps: 10,
            rewrites: 0,
            cache_hit_pct: 90.0,
        },
        LiveRunRecord {
            task: "long1".into(),
            arm: "plain".into(),
            rep: 0,
            passed: true,
            cost_usd: 1.00,
            steps: 40,
            rewrites: 0,
            cache_hit_pct: 92.0,
        },
        LiveRunRecord {
            task: "long1".into(),
            arm: "race".into(),
            rep: 0,
            passed: true,
            cost_usd: 0.65,
            steps: 40,
            rewrites: 3,
            cache_hit_pct: 88.0,
        },
    ];
    let rep = segregate_causal(&recs, "plain", "race", 1);
    assert_eq!(rep.causal.pairs, 1);
    assert_eq!(rep.non_causal.pairs, 1);
    assert!(rep.causal.cost_delta_pct < -30.0, "{rep:?}");

    // Spearman rank check.
    assert!((spearman_rho(&[1.0, 2.0, 3.0, 4.0], &[10.0, 20.0, 30.0, 40.0]) - 1.0).abs() < 1e-9);
}

#[test]
fn end_to_end_race_assoc_and_trim_stay_clean() {
    let mut cur = Race::new("").unwrap();
    cur.tools(&["read".into(), "recall".into()]);
    let mut h = vec![
        json!({"role": "user", "content": "Capítulo 1: escribe sobre el abedul. Corteza blanca papirácea, fruto samara alada."}),
    ];
    cur.view(1_000, &h, 1.0).unwrap();
    h.push(json!({"role": "assistant", "content": "Capítulo 1 del abedul listo."}));
    assert!(cur.close_subtopic(&h, Some("sauce")).is_some());
    assert_eq!(cur.assoc_stats(), (1, 1));
    let _ = cur.force_trim(&h, TrimGoal::CurrentTopic);
    h.push(json!({"role": "user", "content": "¿Qué árbol tenía corteza blanca y fruto en samara?"}));
    let r = cur.view(1_000, &h, 2.0).unwrap();
    let tail = serde_json::to_string(r.view.last().unwrap()).unwrap().to_ascii_lowercase();
    assert!(tail.contains("associative memory") && tail.contains("abedul"), "expected abedul card in tail: {tail}");
}
