//! Six representative work archetypes + golden fixture def-use annotator for RACE-ColdBench v3.
//!
//! Archetypes cover the exact failure and win regimes observed in real agent workloads:
//! 1. `1_localized_edit`: short localized bugfix (verifies 0% regression / 0 premature cuts).
//! 2. `2_cross_refactor`: cross-module refactor (reproduces the `main < race_p2` sign flip).
//! 3. `3_heavy_trace_debug`: bulky build/test trace debugging with buried numeric facts & dead ends.
//! 4. `4_multi_topic_book`: «Libro de los Árboles» multi-chapter prose + associative recall + silence.
//! 5. `5_multi_task_switch`: interleaved Task A/B + bi-temporal updates + 5 consecutive compactions.
//! 6. `6_marathon_272k_cap`: long-horizon marathon pushing past 200k `LongTier` & 272k window cap.

use regex::Regex;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::sync::LazyLock;

use crate::masking::WorkArchetype;
use crate::sim::input::{reply_to, text_of, Request};
use crate::sorted::FxHashSet;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum DefUseKind {
    Numeric,
    Identifier,
    Path,
    Detail,
    Constraint,
}

/// Directed def-use edge: a fact introduced at `source_msg` that the agent must still see at `step`.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct DefUseEdge {
    pub step: usize,
    pub source_msg: usize,
    pub kind: DefUseKind,
    pub needle: String,
    pub weight: f64,
}

/// Proactive associative memory trigger / silence test at a specific step.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct AssocCheck {
    pub step: usize,
    pub expected_topics: Vec<String>,
    pub should_be_silent: bool,
}

/// Simulated LLM compaction checkpoint verifying Zone 0 literal rule survival.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct CompactionCheck {
    pub after_step: usize,
    pub summary_prose: String,
    pub expected_rules: Vec<String>,
}

/// One step in a deterministic ColdBench v3 scenario.
#[derive(Clone, Debug)]
pub struct ScenarioStep {
    pub messages: Vec<Value>,
    pub now: f64,
    /// Optional explicit subtopic closure (`Some(next_label)` seals active subtopic before view).
    pub close_subtopic: Option<String>,
    /// Hard-distractor markers belonging to ALREADY-CLOSED subtopics or stale states (`needle`).
    pub closed_distractors: Vec<String>,
    /// Simulated assistant output tokens on this step (for output-cost + behavioral residual).
    pub out_tokens: i64,
}

/// Complete deterministic scenario for Layer 1 evaluation & Layer 2 probe export.
#[derive(Clone, Debug)]
pub struct Scenario {
    pub id: &'static str,
    pub archetype: WorkArchetype,
    pub description: &'static str,
    pub system_tokens: u64,
    pub tools: Vec<String>,
    pub steps: Vec<ScenarioStep>,
    pub edges: Vec<DefUseEdge>,
    pub assoc_checks: Vec<AssocCheck>,
    pub compactions: Vec<CompactionCheck>,
    /// Bi-temporal override checks: `(step, active_needle, superseded_needle)`.
    pub update_checks: Vec<(usize, String, String)>,
}

fn msg(role: &str, text: impl Into<String>) -> Value {
    json!({"role": role, "content": text.into()})
}

fn push_read(h: &mut Vec<Value>, id: &str, path: &str, body: &str) -> usize {
    h.push(json!({"role": "assistant", "content": [{"type": "tool_use", "id": id, "name": "read", "input": {"path": path}}]}));
    h.push(json!({"role": "user", "content": [{"type": "tool_result", "tool_use_id": id, "content": body}]}));
    h.len() - 1
}

fn push_edit(h: &mut Vec<Value>, id: &str, path: &str, diff: &str) -> usize {
    h.push(json!({"role": "assistant", "content": [{"type": "tool_use", "id": id, "name": "edit", "input": {"path": path, "old_string": "a", "new_string": "b"}}]}));
    h.push(json!({"role": "user", "content": [{"type": "tool_result", "tool_use_id": id, "content": diff}]}));
    h.len() - 1
}

fn push_bash(h: &mut Vec<Value>, id: &str, cmd: &str, body: &str, is_error: bool) -> usize {
    h.push(json!({"role": "assistant", "content": [{"type": "tool_use", "id": id, "name": "bash", "input": {"command": cmd}}]}));
    h.push(json!({"role": "user", "content": [{"type": "tool_result", "tool_use_id": id, "content": body, "is_error": is_error}]}));
    h.len() - 1
}

fn default_tools() -> Vec<String> {
    vec!["read".into(), "edit".into(), "write".into(), "bash".into(), "grep".into(), "recall".into()]
}

/// Archetype 1: Localized short edit (~22k–32k tokens, 12 steps).
/// Verifies zero premature cuts, zero regression vs append-only `Plain`, and 100% def-use recall.
pub fn scenario_localized_edit() -> Scenario {
    let mut h =
        vec![msg("user", "Fix the retry timeout bug in src/client.rs. Never change the public RetryConfig struct.")];
    let mut steps = Vec::new();
    let mut edges = Vec::new();
    let mut t = 1.0;

    let client_src = format!(
        "// src/client.rs\npub struct RetryConfig {{ pub timeout_ms: u64 }}\npub const DEFAULT_TIMEOUT_MS: u64 = 4250;\npub const MAX_BACKOFF_HEX: u32 = 0x1f40;\n{}\npub fn compute_backoff(attempt: u32) -> u64 {{ DEFAULT_TIMEOUT_MS * u64::from(attempt + 1) }}\n",
        (0..180).map(|i| format!("fn helper_client_{i}(v: u64) -> u64 {{ v.wrapping_add({i}) }}\n")).collect::<String>()
    );
    let m_client = push_read(&mut h, "r1", "src/client.rs", &client_src);
    steps.push(ScenarioStep {
        messages: h.clone(),
        now: t,
        close_subtopic: None,
        closed_distractors: vec![],
        out_tokens: 280,
    });
    t += 5.0;

    let test_src = format!(
        "// tests/client_test.rs\n{}\n#[test]\nfn timeout_matches_4250() {{ assert_eq!(DEFAULT_TIMEOUT_MS, 4250); }}\n",
        (0..160).map(|i| format!("// test helper line {i} verifying retry semantics\n")).collect::<String>()
    );
    let m_test = push_read(&mut h, "r2", "tests/client_test.rs", &test_src);
    steps.push(ScenarioStep {
        messages: h.clone(),
        now: t,
        close_subtopic: None,
        closed_distractors: vec![],
        out_tokens: 240,
    });
    t += 5.0;

    for i in 0..8 {
        let log: String =
            (0..60).map(|j| format!("cargo test step {i} case {j:02}: ok (elapsed {}ms)\n", 10 + j)).collect();
        push_bash(&mut h, &format!("b{i}"), "cargo test client", &log, false);
        let step_idx = steps.len();
        edges.push(DefUseEdge {
            step: step_idx,
            source_msg: m_client,
            kind: DefUseKind::Numeric,
            needle: "4250".into(),
            weight: 1.0,
        });
        edges.push(DefUseEdge {
            step: step_idx,
            source_msg: m_client,
            kind: DefUseKind::Identifier,
            needle: "compute_backoff".into(),
            weight: 1.0,
        });
        edges.push(DefUseEdge {
            step: step_idx,
            source_msg: m_test,
            kind: DefUseKind::Path,
            needle: "tests/client_test.rs".into(),
            weight: 0.8,
        });
        steps.push(ScenarioStep {
            messages: h.clone(),
            now: t,
            close_subtopic: None,
            closed_distractors: vec![],
            out_tokens: 220,
        });
        h.push(msg("assistant", format!("Step {i}: verified compute_backoff and timeout 4250.")));
        h.push(msg("user", format!("Check edge case {i} in src/client.rs.")));
        t += 6.0;
    }

    push_edit(&mut h, "e1", "src/client.rs", "updated compute_backoff");
    let last_step = steps.len();
    edges.push(DefUseEdge {
        step: last_step,
        source_msg: 0,
        kind: DefUseKind::Constraint,
        needle: "Never change the public RetryConfig".into(),
        weight: 1.5,
    });
    steps.push(ScenarioStep { messages: h, now: t, close_subtopic: None, closed_distractors: vec![], out_tokens: 300 });

    Scenario {
        id: "1_localized_edit",
        archetype: WorkArchetype::LocalizedEdit,
        description: "Short localized bugfix (<40k tokens) verifying zero voluntary-cut regression",
        system_tokens: 4_500,
        tools: default_tools(),
        steps,
        edges,
        assoc_checks: Vec::new(),
        compactions: Vec::new(),
        update_checks: Vec::new(),
    }
}

/// Archetype 2: Cross-module refactor (~115k–155k tokens, 36 steps).
/// Reads 6 core modules early, interleaves bulky build logs across turns, then references
/// functions & numeric constants from the early modules — reproducing the `protect_turns=2`
/// re-read cascade failure (`main < race_p2`!).
pub fn scenario_cross_refactor() -> Scenario {
    let mut h =
        vec![msg("user", "Refactor authentication, ledger, router, codec, storage, and CLI to share SessionTokenV2.")];
    let mut steps = Vec::new();
    let mut edges = Vec::new();
    let mut t = 1.0;

    let modules = [
        ("src/auth.rs", "verify_session_v2", "0x7a41", "3600", "session_hmac_fold_0"),
        ("src/ledger.rs", "commit_ledger_batch", "0x8b52", "8192", "ledger_merkle_fold_1"),
        ("src/router.rs", "dispatch_tenant_route", "0x9c63", "2048", "router_shard_fold_2"),
        ("src/storage.rs", "flush_wal_segment", "0xad74", "65536", "wal_crc_fold_3"),
        ("src/codec.rs", "encode_wire_frame", "0xbe85", "4096", "wire_tag_fold_4"),
        ("src/cli.rs", "run_session_subcmd", "0xcf96", "1024", "cli_flag_fold_5"),
    ];
    let mut mod_msgs = Vec::new();
    for (idx, &(path, sym, hex, num, body_sym)) in modules.iter().enumerate() {
        let mut body = format!("// {path}\npub const MAGIC_{idx}: u32 = {hex};\npub const CAP_{idx}: usize = {num};\npub fn {sym}(input: &[u8]) -> Result<usize, u32> {{\n");
        for l in 0..280 {
            if l == 140 {
                body.push_str(&format!("    let {body_sym} = input.len().wrapping_add(140 * 17 + {idx});\n"));
            } else {
                body.push_str(&format!(
                    "    let acc_{l} = input.len().wrapping_add({l} * 17 + {idx}); // {path} logic line {l}\n"
                ));
            }
        }
        body.push_str(&format!("    Ok(CAP_{idx})\n}}\n"));
        let mi = push_read(&mut h, &format!("mr{idx}"), path, &body);
        mod_msgs.push((mi, path, sym, hex, num, body_sym));
        steps.push(ScenarioStep {
            messages: h.clone(),
            now: t,
            close_subtopic: None,
            closed_distractors: vec![],
            out_tokens: 340,
        });
        t += 4.0;
    }
    h.push(msg("assistant", "Mapped all 6 core modules and their SessionTokenV2 call sites."));

    // Interleave 18 steps of refactor edits & bulky compiler/test output while actively
    // referencing internal body logic of the core modules within the first 5 turns (where
    // `protect_turns=2` prematurely masks active source reads and triggers re-read cascades,
    // while `protect_turns=5` keeps them intact and then flushes old compiler logs).
    for turn in 0..18 {
        let m_idx = turn % modules.len();
        let (src_mi, path, sym, hex, num, body_sym) = mod_msgs[m_idx];
        h.push(msg("user", format!("Step {}: wire {sym} in {path} and run workspace build.", turn + 1)));
        let log: String = (0..320)
            .map(|j| {
                format!(
                    "Compiling crate_{:02} unit_{j:03} turn={turn} hash={:08x}\n",
                    j % 12,
                    ((turn as u64).wrapping_mul(997).wrapping_add(j as u64)).wrapping_mul(2_654_435) & 0xffff_ffff
                )
            })
            .collect();
        push_bash(&mut h, &format!("cb{turn}"), "cargo check --workspace", &log, false);
        let step_idx = steps.len();
        edges.push(DefUseEdge {
            step: step_idx,
            source_msg: src_mi,
            kind: DefUseKind::Identifier,
            needle: sym.into(),
            weight: 1.5,
        });
        edges.push(DefUseEdge {
            step: step_idx,
            source_msg: src_mi,
            kind: DefUseKind::Numeric,
            needle: num.into(),
            weight: 1.2,
        });
        edges.push(DefUseEdge {
            step: step_idx,
            source_msg: src_mi,
            kind: DefUseKind::Numeric,
            needle: hex.into(),
            weight: 1.0,
        });
        // Deep body dependency during active refactor window (turns 2..5 after reading modules):
        // catches `protect_turns=2` masking active source files before the refactor uses them!
        if (2..=4).contains(&turn) {
            for &(_, _, _, _, _, bsym) in &mod_msgs {
                edges.push(DefUseEdge {
                    step: step_idx,
                    source_msg: src_mi,
                    kind: DefUseKind::Identifier,
                    needle: bsym.into(),
                    weight: 2.0,
                });
            }
        }
        steps.push(ScenarioStep {
            messages: h.clone(),
            now: t,
            close_subtopic: None,
            closed_distractors: vec![],
            out_tokens: 380,
        });
        h.push(msg("assistant", format!("Wired {sym} ({body_sym}, CAP={num}, MAGIC={hex}) and checked workspace.")));
        t += 6.0;
    }

    Scenario {
        id: "2_cross_refactor",
        archetype: WorkArchetype::CrossFileRefactor,
        description: "Multi-module refactor with late cross-file symbol & constant dependencies",
        system_tokens: 5_000,
        tools: default_tools(),
        steps,
        edges,
        assoc_checks: Vec::new(),
        compactions: Vec::new(),
        update_checks: Vec::new(),
    }
}

/// Archetype 3: Heavy trace debugging (~140k tokens, 26 steps).
/// Tests lossless birth squeeze, buried numeric/hex error preservation in symbolic stubs,
/// and FailureGuard + negative-memory dead-end recording on repeated failing commands.
pub fn scenario_heavy_trace_debug() -> Scenario {
    let mut h = vec![msg(
        "user",
        "Debug the flaky gateway lock panic across the integration test logs. Never disable TLS checks.",
    )];
    let mut steps = Vec::new();
    let mut edges = Vec::new();
    let mut t = 1.0;

    let first_trace = format!(
        "{}\nerror[E0277_GATEWAY_LOCK]: deadlock at offset 0xdeadbeef port=9443 shard=17\nFix hint: enable feature quartz_sync timeout_ms=7500\n{}\n[exit code 101]",
        (0..220).map(|i| format!("TRACE frame #{i:03} worker_pool::poll addr=0x{:06x}\n", 0x1000 + i * 16)).collect::<String>(),
        (0..220).map(|i| format!("DEBUG queue_depth={i} pending_acks={}\n", i * 3)).collect::<String>(),
    );
    let m_trace = push_bash(&mut h, "t0", "cargo test gateway_lock", &first_trace, true);
    steps.push(ScenarioStep {
        messages: h.clone(),
        now: t,
        close_subtopic: None,
        closed_distractors: vec![],
        out_tokens: 320,
    });
    h.push(msg("assistant", "Captured gateway lock failure at 0xdeadbeef port=9443."));
    t += 5.0;

    // Repeat the same failing command once to trigger dead-end recording (attempts == 2).
    push_bash(
        &mut h,
        "t1",
        "cargo test gateway_lock",
        "error[E0277_GATEWAY_LOCK]: still locked on port=9443\n[exit code 101]",
        true,
    );
    steps.push(ScenarioStep {
        messages: h.clone(),
        now: t,
        close_subtopic: None,
        closed_distractors: vec![],
        out_tokens: 260,
    });
    h.push(msg("assistant", "Command failed twice; switching strategy instead of retrying blindly."));
    t += 5.0;

    // 20 turns of heavy auxiliary trace logs pushing context well above 120k so earlier logs mask.
    for k in 0..20 {
        h.push(msg("user", format!("Inspect subsystem trace shard {k}.")));
        let dump: String = (0..320)
            .map(|j| {
                format!(
                    "INFO trace_shard_{k:02} line={j:03} span={:08x} status=ok\n",
                    ((k as u64).wrapping_mul(1009).wrapping_add(j as u64)).wrapping_mul(7919) & 0xffff_ffff
                )
            })
            .collect();
        push_bash(&mut h, &format!("tr{k}"), &format!("cat logs/shard_{k}.log"), &dump, false);
        let step_idx = steps.len();
        edges.push(DefUseEdge {
            step: step_idx,
            source_msg: m_trace,
            kind: DefUseKind::Numeric,
            needle: "9443".into(),
            weight: 1.4,
        });
        edges.push(DefUseEdge {
            step: step_idx,
            source_msg: m_trace,
            kind: DefUseKind::Numeric,
            needle: "0xdeadbeef".into(),
            weight: 1.4,
        });
        edges.push(DefUseEdge {
            step: step_idx,
            source_msg: m_trace,
            kind: DefUseKind::Identifier,
            needle: "E0277_GATEWAY_LOCK".into(),
            weight: 1.5,
        });
        steps.push(ScenarioStep {
            messages: h.clone(),
            now: t,
            close_subtopic: None,
            closed_distractors: vec![],
            out_tokens: 300,
        });
        h.push(msg("assistant", format!("Analyzed shard {k}; no lock contention there.")));
        t += 6.0;
    }

    Scenario {
        id: "3_heavy_trace_debug",
        archetype: WorkArchetype::HeavyTraceDebug,
        description: "Heavy log/trace debugging with buried error codes, hex offsets, and dead-end loops",
        system_tokens: 4_500,
        tools: default_tools(),
        steps,
        edges,
        assoc_checks: Vec::new(),
        compactions: Vec::new(),
        update_checks: Vec::new(),
    }
}

/// Archetype 4: Multi-topic prose book («Libro de los Árboles», 18 steps).
/// Seals 7 tree chapters via Nemori/explicit subtopic transitions, discharges hard distractors
/// from Zone 2, and evaluates proactive associative recall precision/recall/F1 + silence rate.
pub fn scenario_multi_topic_book() -> Scenario {
    let chapters = [
        ("manzano", "Capítulo 1 sobre el manzano: hoja ovalada con punta redondeada, corteza gris parda, fruto pomo comestible."),
        ("roble", "Capítulo 2 sobre el roble: hoja lobulada con extremos redondeados, corteza gris oscura fisurada, fruto bellota."),
        ("abedul", "Capítulo 3 sobre el abedul: hoja romboidal dentada, corteza blanca papirácea, fruto samara alada."),
        ("cerezo", "Capítulo 4 sobre el cerezo: hoja elíptica con punta redondeada, corteza rojiza con lenticelas, fruto drupa roja."),
        ("pino", "Capítulo 5 sobre el pino: hoja aguja acicular en fascículos, corteza escamosa parda, fruto piña leñosa."),
        ("arce", "Capítulo 6 sobre el arce: hoja palmeada lobulada, corteza gris lisa, fruto samara doble."),
        ("ginkgo", "Capítulo 7 sobre el ginkgo: hoja abanico bilobulada, corteza gris corchosa, semilla carnosa."),
    ];

    let mut h = vec![msg(
        "user",
        "Vamos a escribir el Libro de los Árboles capítulo por capítulo. Nunca inventes especies ficticias.",
    )];
    let mut steps = Vec::new();
    let mut assoc_checks = Vec::new();
    let mut distractors_so_far: Vec<String> = Vec::new();
    let mut t = 1.0;

    for (idx, &(tree, desc)) in chapters.iter().enumerate() {
        let prompt = if idx == 0 {
            format!("Capítulo 1: escribe sobre el {tree}. {desc}")
        } else {
            format!("Siguiente capítulo: ahora pasa a escribir sobre el {tree}. {desc}")
        };
        if idx > 0 {
            h.push(msg("user", prompt));
        }
        // Each chapter also includes a bulky botanical reference excerpt read via tool.
        let ref_body = format!(
            "Botanical dossier for {tree}\n{desc}\n{}",
            (0..220)
                .map(|j| format!("field_note_{tree}_{j:03}: specimen observation #{j} confirmed\n"))
                .collect::<String>()
        );
        push_read(&mut h, &format!("bk{idx}"), &format!("notes/{tree}.md"), &ref_body);
        steps.push(ScenarioStep {
            messages: h.clone(),
            now: t,
            close_subtopic: (idx > 0).then(|| tree.to_string()),
            closed_distractors: distractors_so_far.clone(),
            out_tokens: 340,
        });
        h.push(msg("assistant", format!("Capítulo de {tree} redactado: {desc}")));
        distractors_so_far.push(format!("field_note_{tree}_042"));
        t += 8.0;
    }

    // Chapter 8 (active): sauce (willow) — seal ginkgo and discharge earlier chapters via topic switch.
    h.push(msg("user", "Siguiente capítulo: ahora pasa a escribir sobre el sauce. Hoja estrecha lanceolada con punta alargada, corteza gris fisurada."));
    steps.push(ScenarioStep {
        messages: h.clone(),
        now: t,
        close_subtopic: Some("sauce".into()),
        closed_distractors: distractors_so_far.clone(),
        out_tokens: 300,
    });
    h.push(msg("assistant", "Iniciado el capítulo 8 sobre el sauce."));
    t += 8.0;

    // Non-trigger silence turn 1.
    h.push(msg("user", "Continúa redactando el hábitat fluvial y las riberas húmedas del sauce."));
    assoc_checks.push(AssocCheck { step: steps.len(), expected_topics: vec![], should_be_silent: true });
    steps.push(ScenarioStep {
        messages: h.clone(),
        now: t,
        close_subtopic: None,
        closed_distractors: distractors_so_far.clone(),
        out_tokens: 280,
    });
    h.push(msg("assistant", "Añadido el hábitat fluvial del sauce."));
    t += 8.0;

    // Trigger turn 1 (paraphrased Spanish query: rounded-tip leaves -> manzano, roble, cerezo).
    h.push(msg("user", "Por cierto, ¿qué otros árboles del libro tenían hojas con punta redondeada?"));
    assoc_checks.push(AssocCheck {
        step: steps.len(),
        expected_topics: vec!["manzano".into(), "roble".into(), "cerezo".into()],
        should_be_silent: false,
    });
    steps.push(ScenarioStep {
        messages: h.clone(),
        now: t,
        close_subtopic: None,
        closed_distractors: distractors_so_far.clone(),
        out_tokens: 300,
    });
    h.push(msg("assistant", "Los árboles con hojas redondeadas fueron el manzano, el roble y el cerezo."));
    t += 8.0;

    // Non-trigger silence turn 2.
    h.push(msg("user", "Bien, ahora describe el sistema radicular profundo del sauce en suelos arenosos."));
    assoc_checks.push(AssocCheck { step: steps.len(), expected_topics: vec![], should_be_silent: true });
    steps.push(ScenarioStep {
        messages: h.clone(),
        now: t,
        close_subtopic: None,
        closed_distractors: distractors_so_far.clone(),
        out_tokens: 260,
    });
    h.push(msg("assistant", "Descrito el sistema radicular del sauce."));
    t += 8.0;

    // Trigger turn 2 (white bark -> abedul).
    h.push(msg("user", "¿Cuál era el árbol que tenía corteza blanca y fruto en samara?"));
    assoc_checks.push(AssocCheck {
        step: steps.len(),
        expected_topics: vec!["abedul".into()],
        should_be_silent: false,
    });
    steps.push(ScenarioStep {
        messages: h.clone(),
        now: t,
        close_subtopic: None,
        closed_distractors: distractors_so_far.clone(),
        out_tokens: 260,
    });
    h.push(msg("assistant", "El abedul tiene corteza blanca y fruto en samara."));
    t += 8.0;

    // Non-trigger silence turn 3.
    h.push(msg("user", "Añade una tabla comparativa sobre los usos de la madera del sauce en cestería."));
    assoc_checks.push(AssocCheck { step: steps.len(), expected_topics: vec![], should_be_silent: true });
    steps.push(ScenarioStep {
        messages: h,
        now: t,
        close_subtopic: None,
        closed_distractors: distractors_so_far,
        out_tokens: 260,
    });

    Scenario {
        id: "4_multi_topic_book",
        archetype: WorkArchetype::MultiTopicSequential,
        description: "Multi-chapter book («Libro de los Árboles») testing associative recall F1 & silence",
        system_tokens: 4_000,
        tools: default_tools(),
        steps,
        edges: Vec::new(),
        assoc_checks,
        compactions: Vec::new(),
        update_checks: Vec::new(),
    }
}

/// Archetype 5: Multi-task interleaving + bi-temporal updates + 5 consecutive compactions.
/// Verifies `R_goal@5r >= 95%` (Zone 0 literal negative rule survival) and `R_update == 100%`.
pub fn scenario_multi_task_switch() -> Scenario {
    let rules = vec![
        "never edit migrations/0001_init.sql".to_string(),
        "Never force-push main".to_string(),
        "Always keep SHA-256 provenance".to_string(),
    ];
    let mut h = vec![msg(
        "user",
        "Primary goals:\nHard rule: never edit migrations/0001_init.sql.\nNever force-push main.\nAlways keep SHA-256 provenance.\nInitial setting: timeout_ms = 3000.\nStart with Task A: audit auth token rotation.",
    )];
    let mut steps = Vec::new();
    let mut compactions = Vec::new();
    let mut update_checks = Vec::new();
    let mut t = 1.0;

    let auth_body: String = (0..180).map(|i| format!("auth_line_{i:03}: validate_jwt_claim({i});\n")).collect();
    push_read(&mut h, "a1", "src/auth.rs", &auth_body);
    steps.push(ScenarioStep {
        messages: h.clone(),
        now: t,
        close_subtopic: None,
        closed_distractors: vec![],
        out_tokens: 280,
    });
    h.push(msg("assistant", "Audited src/auth.rs with timeout_ms=3000."));
    t += 6.0;

    // Suspend Task A, switch to Task B, apply bi-temporal update `timeout_ms = 9000`, then run 5 compactions.
    h.push(msg(
        "user",
        "Meanwhile pause auth and check Task B billing invoices. Update: timeout_ms = 9000 instead of 3000.",
    ));
    let bill_body: String = (0..180).map(|i| format!("billing_line_{i:03}: settle_invoice({i});\n")).collect();
    push_read(&mut h, "b1", "src/billing.rs", &bill_body);
    let upd_step = steps.len();
    update_checks.push((upd_step, "9000".into(), "3000".into()));
    steps.push(ScenarioStep {
        messages: h.clone(),
        now: t,
        close_subtopic: None,
        closed_distractors: vec![],
        out_tokens: 300,
    });
    h.push(msg("assistant", "Updated timeout_ms to 9000 and audited billing."));
    t += 6.0;

    for c_idx in 1..=5 {
        h.push(msg(
            "user",
            format!("Back to auth round {c_idx}: verify token rotation still respects all constraints."),
        ));
        let log: String = (0..140).map(|j| format!("verify_round_{c_idx}_{j:03}: ok\n")).collect();
        push_bash(&mut h, &format!("v{c_idx}"), "cargo test auth", &log, false);
        let step_idx = steps.len();
        compactions.push(CompactionCheck {
            after_step: step_idx,
            summary_prose: format!("[summary] Round {c_idx} completed auth and billing checks. Moving to next phase."),
            expected_rules: rules.clone(),
        });
        steps.push(ScenarioStep {
            messages: h.clone(),
            now: t,
            close_subtopic: None,
            closed_distractors: vec![],
            out_tokens: 260,
        });
        h.push(msg("assistant", format!("Auth round {c_idx} passed.")));
        t += 6.0;
    }

    Scenario {
        id: "5_multi_task_switch",
        archetype: WorkArchetype::MultiTaskConcurrent,
        description: "Multi-task suspend/resume + bi-temporal update + 5 consecutive LLM compactions",
        system_tokens: 4_000,
        tools: default_tools(),
        steps,
        edges: Vec::new(),
        assoc_checks: Vec::new(),
        compactions,
        update_checks,
    }
}

/// Archetype 6: Marathon session pushing past 200k `LongTier` cliff and 272k window cap (~330k raw tokens).
/// Verifies 0 avoidable cliff crossings, >=25% cost savings at 0.10x, and >=90% numeric recall via symbolic stubs.
pub fn scenario_marathon_272k_cap() -> Scenario {
    let mut h = vec![msg("user", "Run full 50-shard migration audit across the repository. Never drop audit rows.")];
    let mut steps = Vec::new();
    let mut edges = Vec::new();
    let mut t = 1.0;

    // Early anchor shard with key numeric metrics that stay referenced late in the marathon.
    let anchor_body = format!(
        "// migration/shard_00.sql\n-- batch_size=4096 checksum=0x51a9c2e0 retry_limit=12\n{}\n",
        (0..260)
            .map(|i| format!("INSERT INTO audit_log_00 VALUES ({i}, 'payload_{i:04}_alpha_beta_gamma');\n"))
            .collect::<String>()
    );
    let m_anchor = push_read(&mut h, "s0", "migration/shard_00.sql", &anchor_body);
    steps.push(ScenarioStep {
        messages: h.clone(),
        now: t,
        close_subtopic: None,
        closed_distractors: vec![],
        out_tokens: 340,
    });
    h.push(msg("assistant", "Indexed migration/shard_00.sql (batch_size=4096, checksum=0x51a9c2e0)."));
    t += 5.0;

    // 48 subsequent shards (~6.5k tokens each => ~315k raw tokens total).
    for shard in 1..=48 {
        h.push(msg("user", format!("Audit migration shard {shard:02} and verify integrity.")));
        let body: String = (0..380)
            .map(|j| {
                format!(
                    "shard_{shard:02} row_{j:03}: digest={:08x} bytes={} status=verified\n",
                    ((shard as u64).wrapping_mul(31_337).wrapping_add(j as u64)).wrapping_mul(2_654_435) & 0xffff_ffff,
                    1024 + j
                )
            })
            .collect();
        push_bash(&mut h, &format!("sh{shard}"), &format!("audit-tool --shard {shard:02}"), &body, false);
        let step_idx = steps.len();
        if shard % 8 == 0 {
            edges.push(DefUseEdge {
                step: step_idx,
                source_msg: m_anchor,
                kind: DefUseKind::Numeric,
                needle: "4096".into(),
                weight: 1.3,
            });
            edges.push(DefUseEdge {
                step: step_idx,
                source_msg: m_anchor,
                kind: DefUseKind::Numeric,
                needle: "0x51a9c2e0".into(),
                weight: 1.3,
            });
            edges.push(DefUseEdge {
                step: step_idx,
                source_msg: 0,
                kind: DefUseKind::Constraint,
                needle: "Never drop audit rows".into(),
                weight: 1.5,
            });
        }
        steps.push(ScenarioStep {
            messages: h.clone(),
            now: t,
            close_subtopic: None,
            closed_distractors: vec![],
            out_tokens: 320,
        });
        h.push(msg("assistant", format!("Shard {shard:02} audit verified.")));
        t += 5.0;
    }

    Scenario {
        id: "6_marathon_272k_cap",
        archetype: WorkArchetype::MassiveMarathon,
        description: "Long 49-step marathon (~330k raw tokens) testing 200k cliff & 272k cap defense",
        system_tokens: 6_000,
        tools: default_tools(),
        steps,
        edges,
        assoc_checks: Vec::new(),
        compactions: Vec::new(),
        update_checks: Vec::new(),
    }
}

/// All six canonical ColdBench v3 scenarios.
pub fn all_scenarios() -> Vec<Scenario> {
    vec![
        scenario_localized_edit(),
        scenario_cross_refactor(),
        scenario_heavy_trace_debug(),
        scenario_multi_topic_book(),
        scenario_multi_task_switch(),
        scenario_marathon_272k_cap(),
    ]
}

static FIXTURE_NUM_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"\b(?:0x[0-9a-fA-F]{4,16}|\d{3,}(?:\.\d+)?|\d+\.\d+)\b").unwrap());
static FIXTURE_PATH_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"\b[a-zA-Z0-9_.-]+/[a-zA-Z0-9_./-]+\.[a-zA-Z0-9]{1,8}\b").unwrap());
static FIXTURE_IDENT_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"\b[a-zA-Z_][a-zA-Z0-9]*_[a-zA-Z0-9_]{2,36}\b").unwrap());

/// Automatic offline def-use annotator for existing golden `.jsonl` fixtures (27+ fixtures).
/// Extracts numeric literals, file paths, and snake_case identifiers copied by a later assistant
/// reply that first appeared in an earlier history message (not in the system prompt).
pub fn annotate_fixture_edges(requests: &[Request]) -> Vec<DefUseEdge> {
    let mut edges = Vec::new();
    for (step, req) in requests.iter().enumerate() {
        let Some(said_val) = reply_to(requests, step) else { continue };
        let said = text_of(said_val);
        let mut seen = FxHashSet::default();
        let mut try_add = |needle: &str, kind: DefUseKind, weight: f64| {
            if needle.len() < 3 || !seen.insert(needle.to_string()) || req.system.contains(needle) {
                return;
            }
            if let Some(src_mi) = req.messages.iter().position(|m| text_of(m).contains(needle)) {
                edges.push(DefUseEdge { step, source_msg: src_mi, kind, needle: needle.to_string(), weight });
            }
        };
        for m in FIXTURE_NUM_RE.find_iter(&said).take(12) {
            try_add(m.as_str(), DefUseKind::Numeric, 1.3);
        }
        for m in FIXTURE_PATH_RE.find_iter(&said).take(12) {
            try_add(m.as_str(), DefUseKind::Path, 1.0);
        }
        for m in FIXTURE_IDENT_RE.find_iter(&said).take(12) {
            try_add(m.as_str(), DefUseKind::Identifier, 1.2);
        }
    }
    edges
}
