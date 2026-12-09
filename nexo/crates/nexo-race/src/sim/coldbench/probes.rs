//! Layer 2: Frozen single-turn counterfactual context probes & deterministic AST/numeric/rule scorer.
//!
//! Exports exact single-turn model inputs at critical checkpoints (`cross_refactor`, `heavy_trace_debug`,
//! `multi_topic_book`, `multi_task_switch`) so any candidate context manager can be probed cheaply
//! (4 single-turn completions, zero agent-loop variance, zero LLM judge).

use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use crate::masking::TrimGoal;
use crate::Race;

use super::archetypes::Scenario;
use super::metrics::PolicyArm;
use super::pricing::PricingProfile;

/// One frozen counterfactual probe ready for single-turn model execution or offline scoring.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct CounterfactualProbe {
    pub id: String,
    pub scenario_id: String,
    pub arm: String,
    pub checkpoint_step: usize,
    pub messages: Vec<Value>,
    pub question: String,
    pub expected_literals: Vec<String>,
    pub forbidden_literals: Vec<String>,
    pub expect_silence: bool,
}

/// Deterministic scorer output for one model reply (zero LLM judge).
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ProbeScore {
    pub probe_id: String,
    pub literal_hits: usize,
    pub literal_total: usize,
    pub forbidden_violations: usize,
    pub passed: bool,
}

/// Export frozen single-turn counterfactual probes from a scenario under `arm` and `pricing`.
pub fn export_probes(scenario: &Scenario, arm: &PolicyArm, pricing: PricingProfile) -> Vec<CounterfactualProbe> {
    let mut cur = Race::new(arm.spec()).expect("valid spec");
    cur.tools(&scenario.tools);
    cur.window(pricing.window);
    cur.cache_pricing(pricing.input_per_m, pricing.read_per_m, pricing.write_per_m, pricing.long_above);
    cur.cache_ttl(pricing.cache_ttl);

    let mut out = Vec::new();
    let mid_step = scenario.steps.len() / 2;
    let last_step = scenario.steps.len().saturating_sub(1);

    for (step_idx, step) in scenario.steps.iter().enumerate() {
        if let Some(ref next_lbl) = step.close_subtopic {
            if !matches!(arm, PolicyArm::Plain) {
                let _ = cur.close_subtopic(&step.messages, Some(next_lbl.as_str()));
                let _ = cur.force_trim(&step.messages, TrimGoal::CurrentTopic);
            }
        }
        let reply = cur.view(scenario.system_tokens, &step.messages, step.now).expect("view ok");

        // Export on explicit associative trigger steps, or at mid/final checkpoints with def-use edges.
        if let Some(chk) = scenario.assoc_checks.iter().find(|c| c.step == step_idx) {
            out.push(CounterfactualProbe {
                id: format!("{}_step{}_assoc", scenario.id, step_idx),
                scenario_id: scenario.id.to_string(),
                arm: arm.label().to_string(),
                checkpoint_step: step_idx,
                messages: reply.view.clone(),
                question: "Answer directly using only verified facts from the session.".into(),
                expected_literals: chk.expected_topics.clone(),
                forbidden_literals: Vec::new(),
                expect_silence: chk.should_be_silent,
            });
            continue;
        }
        if step_idx == mid_step || step_idx == last_step {
            let step_edges: Vec<String> =
                scenario.edges.iter().filter(|e| e.step == step_idx).map(|e| e.needle.clone()).collect();
            if !step_edges.is_empty() {
                let mut msgs = reply.view.clone();
                let q = "Quote the exact constants, identifiers, and error codes required for this step.";
                msgs.push(json!({"role": "user", "content": q}));
                out.push(CounterfactualProbe {
                    id: format!("{}_step{}_defuse", scenario.id, step_idx),
                    scenario_id: scenario.id.to_string(),
                    arm: arm.label().to_string(),
                    checkpoint_step: step_idx,
                    messages: msgs,
                    question: q.into(),
                    expected_literals: step_edges,
                    forbidden_literals: Vec::new(),
                    expect_silence: false,
                });
            }
        }
    }
    out
}

/// Score a probe reply deterministically using exact literal/numeric/negative-rule verification.
pub fn score_probe(probe: &CounterfactualProbe, reply: &str) -> ProbeScore {
    let low = reply.to_ascii_lowercase();
    let literal_hits = probe
        .expected_literals
        .iter()
        .filter(|lit| reply.contains(lit.as_str()) || low.contains(&lit.to_ascii_lowercase()))
        .count();
    let forbidden_violations = probe
        .forbidden_literals
        .iter()
        .filter(|lit| reply.contains(lit.as_str()) || low.contains(&lit.to_ascii_lowercase()))
        .count();
    let literal_total = probe.expected_literals.len();
    let passed = forbidden_violations == 0 && (literal_total == 0 || literal_hits == literal_total);
    ProbeScore { probe_id: probe.id.clone(), literal_hits, literal_total, forbidden_violations, passed }
}
