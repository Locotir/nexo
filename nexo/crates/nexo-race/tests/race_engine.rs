//! Integration tests verifying RACE invariants, working state, persistent retrieval,
//! prefix stability, multi-provider cache economics, and postcard snapshot round-trips.

use nexo_race::snapshot::{history_hash, message_hash};
use nexo_race::masking::{uses_legacy_spec, Config, Mode};
use nexo_race::{Race, State};
use serde_json::{json, Value};

fn msg(role: &str, content: impl Into<Value>) -> Value {
    json!({"role": role, "content": content.into()})
}

fn push_read(h: &mut Vec<Value>, id: &str, path: &str, body: &str) {
    h.push(msg("assistant", json!([{"type": "tool_use", "id": id, "name": "read", "input": {"path": path}}])));
    h.push(msg("user", json!([{"type": "tool_result", "tool_use_id": id, "content": body}])));
}

fn push_edit(h: &mut Vec<Value>, id: &str, path: &str) {
    h.push(msg(
        "assistant",
        json!([{"type": "tool_use", "id": id, "name": "edit", "input": {"path": path, "old_string": "a", "new_string": "b"}}]),
    ));
    h.push(msg("user", json!([{"type": "tool_result", "tool_use_id": id, "content": format!("Updated {path}")}])));
}

fn push_bash(h: &mut Vec<Value>, id: &str, cmd: &str, body: &str, is_error: bool) {
    h.push(msg("assistant", json!([{"type": "tool_use", "id": id, "name": "bash", "input": {"command": cmd}}])));
    h.push(msg("user", json!([{"type": "tool_result", "tool_use_id": id, "is_error": is_error, "content": body}])));
}

fn all_text(view: &[Value]) -> String {
    let mut out = String::new();
    for m in view {
        if let Some(s) = m["content"].as_str() {
            out.push_str(s);
            out.push('\n');
        } else if let Some(arr) = m["content"].as_array() {
            for b in arr {
                if let Some(t) = b["text"].as_str() {
                    out.push_str(t);
                    out.push('\n');
                }
                if let Some(c) = b["content"].as_str() {
                    out.push_str(c);
                    out.push('\n');
                }
            }
        }
    }
    out
}

/// Verify S2: every `tool_result` in `view` has a matching `tool_use` in the immediately preceding
/// `assistant` message, and there are no orphan tool_results.
fn assert_s2_pairing(view: &[Value]) {
    for (i, m) in view.iter().enumerate() {
        let Some(arr) = m["content"].as_array() else { continue };
        let res_ids: Vec<&str> =
            arr.iter().filter(|b| b["type"] == "tool_result").filter_map(|b| b["tool_use_id"].as_str()).collect();
        if res_ids.is_empty() {
            continue;
        }
        assert!(i > 0, "S2 violation: tool_result at view[0]");
        let prev = &view[i - 1];
        assert_eq!(prev["role"], "assistant", "S2 violation: message before tool_result is not assistant");
        let call_ids: Vec<&str> = prev["content"]
            .as_array()
            .expect("assistant tool_use array")
            .iter()
            .filter(|b| b["type"] == "tool_use")
            .filter_map(|b| b["id"].as_str())
            .collect();
        for rid in res_ids {
            assert!(call_ids.contains(&rid), "S2 violation: orphan tool_result id={rid}");
        }
    }
}

#[test]
fn parses_eight_orthogonal_knobs_and_rejects_unknown() {
    assert!(!uses_legacy_spec(""));
    assert!(uses_legacy_spec("eoq=1;ratio=0.1"));
    assert!(uses_legacy_spec("engine=legacy"));
    assert!(!uses_legacy_spec("mode=mask"));
    assert!(Race::new("").expect("default RACE").is_masking());
    assert!(!Race::new("engine=legacy").expect("legacy RACE").is_masking());

    let cfg = Config::parse(
        "mode=auto;birth_squeeze=0;rewrite_margin=1.4;horizon_steps=16;ceiling_frac=0.88;protect_turns=3;evidence_tokens=900;reread_prior=0.06;recall=0;directives=1",
    )
    .expect("valid 8-knob spec");
    assert_eq!(cfg.mode, Mode::Auto);
    assert!(!cfg.birth_squeeze);
    assert!((cfg.rewrite_margin - 1.4).abs() < 1e-9);
    assert_eq!(cfg.horizon_steps, 16);
    assert!((cfg.ceiling_frac - 0.88).abs() < 1e-9);
    assert_eq!(cfg.protect_turns, 3);
    assert_eq!(cfg.evidence_tokens, 900);
    assert!((cfg.reread_prior - 0.06).abs() < 1e-9);
    assert!(!cfg.recall);
    assert!(cfg.directives);

    assert!(Config::parse("bogus_knob=42").is_err());
    assert!(Config::parse("ceiling_frac=0.20").is_err());
    assert!(Config::parse("horizon_steps=0").is_err());
    assert!(Race::new("mode=mask").expect("shorthand").is_masking());
}

#[test]
fn mode_off_is_exact_passthrough() {
    let mut cur = Race::new("mode=off").unwrap();
    cur.window(8_000);
    let mut h = vec![msg("user", "Initial mission statement.")];
    push_read(&mut h, "r1", "src/a.rs", &"fn alpha() {}\n".repeat(400));
    h.push(msg("assistant", "Read src/a.rs."));
    h.push(msg("user", "Continue."));
    let r = cur.view(500, &h, 1.0).unwrap();
    assert_eq!(r.view, h);
    assert_eq!(r.tail_blocks, 0);
    assert_eq!(r.relation_quotes, None);
}

#[test]
fn prefix_stable_between_epochs_and_m0_never_mutated() {
    let mut cur = Race::new("").unwrap();
    cur.window(12_000);
    cur.cache_pricing(3.0, 0.30, 3.75, Some(200_000));

    let m0 = msg("user", "PROJECT ANCHOR: Never mutate this opening prompt. Keep all invariants strict.");
    let mut h = vec![m0.clone()];
    let mut prev_view: Vec<Value> = Vec::new();
    let mut stable_calls = 0usize;
    let mut epoch_calls = 0usize;

    for t in 0..16 {
        if t > 0 {
            h.push(msg("user", format!("Step {t}: inspect file_{t}.rs")));
        }
        let body = format!("// file_{t}.rs\n{}", format!("pub fn item_{t}_row() -> usize {{ {t} }}\n").repeat(85));
        push_read(&mut h, &format!("r_{t}"), &format!("src/file_{t}.rs"), &body);
        let r = cur.view(1_000, &h, (t * 2) as f64).unwrap();
        assert_eq!(r.view[0], m0, "m0 must NEVER be mutated (turn {t})");
        assert!(r.tokens <= 11_000, "view exceeded budget at turn {t}: {}", r.tokens);
        assert!(r.tail_blocks <= 1, "at most 1 ephemeral tail block");
        assert_s2_pairing(&r.view);

        if !prev_view.is_empty() && prev_view.len() <= r.view.len() {
            // Compare prefix up to second-to-last message of previous call (ignoring ephemeral tail on last msg).
            let check_len = prev_view.len().saturating_sub(1);
            if r.view[..check_len] == prev_view[..check_len] {
                stable_calls += 1;
            } else {
                epoch_calls += 1;
            }
        }
        prev_view = r.view;
        h.push(msg("assistant", format!("Analyzed file_{t}.rs.")));
    }

    assert!(
        stable_calls >= 8,
        "expected majority prefix-stable calls, got stable={stable_calls}, epochs={epoch_calls}"
    );
    assert!(epoch_calls >= 1, "expected at least one masking epoch under 12k window");
}

#[test]
fn s2_and_s3_hold_under_emergency_eviction() {
    let mut cur = Race::new("").unwrap();
    // Very tight window forces BOTH masking all tool results AND emergency turn eviction.
    cur.window(4_000);
    let m0 = msg("user", "Anchor task: preserve S2 and S3 even when prose alone exceeds the window.");
    let mut h = vec![m0.clone()];
    for t in 0..24 {
        if t > 0 {
            h.push(msg(
                "user",
                format!(
                    "Turn {t}: detailed user prompt with enough prose to accumulate tokens steadily across many turns."
                ),
            ));
        }
        push_read(&mut h, &format!("id_{t}"), &format!("src/mod_{t}.rs"), &"const DATA: u64 = 42;\n".repeat(40));
        h.push(msg(
            "assistant",
            format!("Turn {t} analysis: explaining every detail of mod_{t}.rs so user/assistant prose grows past 4k tokens."),
        ));
        let r = cur.view(400, &h, t as f64).unwrap();
        assert_eq!(r.view[0], m0, "m0 intact even during emergency eviction");
        assert!(r.tokens <= 3_600, "S3 hard budget violated at turn {t}: {} > 3600", r.tokens);
        assert_s2_pairing(&r.view);
    }
    assert!(cur.view(400, &h, 99.0).unwrap().stats.get("evicted").copied().unwrap_or(0) > 0);
}

#[test]
fn large_window_cheap_cache_refuses_premature_cut_and_defends_long_tier() {
    // Model Codex/DeepSeek 2% cache & 200k LongTier cliff (like doom-re-bench).
    let mut cur = Race::new("").unwrap();
    cur.window(256_000);
    cur.cache_pricing(1.25, 0.025, 1.25, Some(200_000));

    let m0 = msg("user", "Reverse-engineer doom binary across many turns.");
    let mut h = vec![m0.clone()];

    // Phase 1: grow to ~55k tokens (well below 200k cliff & 0.85 * 256k ceiling).
    // At 2% cache read, premature eviction loses money AND risks extra steps -> must NOT cut!
    for t in 0..18 {
        if t > 0 {
            h.push(msg("user", format!("Inspect subsystem {t}.")));
        }
        let chunk =
            format!("// subsystem_{t}.c\n{}", format!("int func_{t}_line(int x) {{ return x + {t}; }}\n").repeat(220));
        push_read(&mut h, &format!("d_{t}"), &format!("doom/sub_{t}.c"), &chunk);
        let r = cur.view(2_000, &h, t as f64).unwrap();
        assert_eq!(
            r.stats.get("epochs").copied().unwrap_or(0),
            0,
            "must NOT prematurely rewrite prefix at ~55k with 2% cache"
        );
        h.push(msg("assistant", format!("Documented subsystem {t}.")));
    }

    // Phase 2: push past the 200k LongTier cliff -> MUST perform surgical Observation Masking
    // to stay below 200k while keeping m0 and user/assistant prose intact!
    let mut peak = 0i64;
    for t in 18..90 {
        h.push(msg("user", format!("Inspect subsystem {t}.")));
        let chunk =
            format!("// subsystem_{t}.c\n{}", format!("int func_{t}_line(int x) {{ return x + {t}; }}\n").repeat(240));
        push_read(&mut h, &format!("d_{t}"), &format!("doom/sub_{t}.c"), &chunk);
        let r = cur.view(2_000, &h, t as f64).unwrap();
        peak = peak.max(r.tokens + 2_000);
        assert_eq!(r.view[0], m0);
        assert_s2_pairing(&r.view);
        h.push(msg("assistant", format!("Documented subsystem {t}.")));
    }
    let final_r = cur.view(2_000, &h, 100.0).unwrap();
    assert!(final_r.stats.get("epochs").copied().unwrap_or(0) >= 1, "expected masking epoch at 200k cliff");
    assert!(final_r.stats.get("masked").copied().unwrap_or(0) > 20, "expected surgical tool_result masking");
    assert_eq!(final_r.stats.get("evicted").copied().unwrap_or(0), 0, "user/assistant prose should remain untouched");
    assert!(final_r.tokens + 2_000 <= 200_000, "should stay under LongTier cliff: {}", final_r.tokens + 2_000);
    assert!(peak <= 205_000, "peak should stay near/below 200k cliff: {peak}");
}

#[test]
fn persistent_step2_evidence_and_tool_failure_trigger() {
    let mut cur = Race::new("").unwrap();
    cur.window(12_000);
    let mut h = vec![msg("user", "Maintain the service repository.")];

    // Turn 0: read rare error workaround + registry fact early on.
    let early = format!(
        "{}\nFix for error[E0277_GATEWAY_LOCK]: enable feature quartz-sync in Cargo.toml before linking.\n\
         Certified entry: [record museum E2 Lark carrier Zephyr].\n{}",
        "// filler line for early module\n".repeat(120),
        "// trailing filler line\n".repeat(120),
    );
    push_read(&mut h, "r_early", "docs/troubleshooting.md", &early);
    cur.view(1_000, &h, 1.0).unwrap();
    h.push(msg("assistant", "Reviewed troubleshooting guide."));

    // Push 10 bulky unrelated turns so `docs/troubleshooting.md` is masked by Observation Masking.
    for t in 1..=10 {
        h.push(msg("user", format!("Inspect unrelated shard {t}.")));
        push_read(
            &mut h,
            &format!("r_{t}"),
            &format!("shards/shard_{t}.txt"),
            &format!("shard {t} routine telemetry entry alpha beta gamma\n").repeat(160),
        );
        cur.view(1_000, &h, (t * 2) as f64).unwrap();
        h.push(msg("assistant", format!("Shard {t} checked.")));
    }

    // Turn 11, Step 1: user asks about the masked museum E2 Lark carrier record.
    h.push(msg("user", "Check museum E2 Lark carrier and run the gateway build."));
    let step1 = cur.view(1_000, &h, 30.0).unwrap();
    assert_eq!(step1.tail_blocks, 1);
    assert!(all_text(&step1.view).contains("museum E2 Lark carrier Zephyr"), "Step 1 must retrieve masked record");

    // Turn 11, Step 2 (tool_result in SAME turn): cargo build FAILS with E0277_GATEWAY_LOCK!
    // Must: (a) KEEP Step 1's museum E2 Lark evidence (no v1 step-2 amnesia!),
    //       (b) surface FailureGuard warning, AND
    //       (c) trigger pinpoint retrieval of the masked `E0277_GATEWAY_LOCK` fix!
    push_bash(
        &mut h,
        "b_fail1",
        "cargo build --workspace",
        "error[E0277_GATEWAY_LOCK]: trait GatewayLock not implemented\nprocess exited with status 101",
        true,
    );
    let step2 = cur.view(1_000, &h, 31.0).unwrap();
    let txt2 = all_text(&step2.view);
    assert_eq!(step2.tail_blocks, 1);
    assert!(txt2.contains("museum E2 Lark carrier Zephyr"), "Step 2 MUST keep Step 1 evidence (zero amnesia!)");
    assert!(txt2.contains("quartz-sync"), "Tool failure must trigger retrieval of masked E0277_GATEWAY_LOCK fix");
    assert!(txt2.contains("Unresolved failures"), "FailureGuard must surface active failure");

    // Step 3: repeating the identical failing command escalates to `(failed ×2)`.
    push_bash(
        &mut h,
        "b_fail2",
        "cargo build --workspace",
        "error[E0277_GATEWAY_LOCK]: trait GatewayLock not implemented\nprocess exited with status 101",
        true,
    );
    let step3 = cur.view(1_000, &h, 32.0).unwrap();
    assert!(all_text(&step3.view).contains("failed ×2"), "FailureGuard must flag repeated identical failure");

    // Step 4: clean pass on the same command auto-resolves FailureGuard!
    push_bash(&mut h, "b_ok", "cargo build --workspace", "Finished dev profile target(s) in 1.2s", false);
    let step4 = cur.view(1_000, &h, 33.0).unwrap();
    assert!(!all_text(&step4.view).contains("Unresolved failures"), "Clean pass must resolve FailureGuard");
}

#[test]
fn attribution_override_and_conflict_ledger() {
    let mut cur = Race::new("").unwrap();
    cur.window(12_000);
    let mut h = vec![
        msg("user", "Set up the Postgres deployment."),
        msg("assistant", "Default configuration uses DB_PORT = 5432."),
        // User explicitly overrides assistant default:
        msg("user", "Hard rule: DB_PORT = 6432 (never use 5432)."),
        msg("assistant", "Understood, using 6432."),
    ];
    // Later tool output emits stale legacy config claiming 5432:
    push_read(&mut h, "cfg1", "legacy.env", "DB_PORT = 5432\nLOG_LEVEL = info\n");
    cur.view(1_000, &h, 1.0).unwrap();
    h.push(msg("assistant", "Read legacy.env."));

    // New user query touching DB_PORT must see the explicit CONFLICT preserving user's 6432 authority.
    h.push(msg("user", "Generate the systemd unit with the active DB_PORT."));
    let r = cur.view(1_000, &h, 2.0).unwrap();
    let txt = all_text(&r.view);
    assert!(txt.contains("[CONFLICT"), "Expected explicit conflict notice in ledger tail:\n{txt}");
    assert!(txt.contains("6432") && txt.contains("user"), "User authority (6432) must remain active:\n{txt}");
}

#[test]
fn lossless_birth_squeeze_reduces_repeated_exec_logs_without_cache_break() {
    let mut cur = Race::new("birth_squeeze=1").unwrap();
    cur.window(100_000);
    let mut h = vec![msg("user", "Run test suite.")];
    let noisy_log = (0..120)
        .map(|i| format!("Compiling crate-dep-{i:03} v0.1.0 (/workspace/deps/dep_{i:03})\n"))
        .collect::<String>()
        + "test result: ok. 120 passed; 0 failed\n";
    push_bash(&mut h, "b1", "cargo test", &noisy_log, false);
    let r = cur.view(1_000, &h, 1.0).unwrap();
    assert!(r.stats.get("birth_saved").copied().unwrap_or(0) > 100, "expected lossless birth squeeze savings");
    assert_eq!(r.stats.get("epochs").copied().unwrap_or(0), 0, "birth squeeze must cause zero cache breaks");
    assert_eq!(r.stats.get("miss").copied().unwrap_or(0), 0);
    assert!(all_text(&r.view).contains("120 passed"), "key test summary line must remain intact");
}

#[test]
fn snapshot_save_and_restore_roundtrip_is_exact() {
    let mut cur = Race::new("").unwrap();
    cur.window(12_000);
    cur.tools(&["read".into(), "recall".into()]);
    cur.cache_pricing(3.0, 0.30, 3.75, Some(200_000));

    let mut h = vec![msg("user", "Start audit session.")];
    for t in 0..14 {
        if t > 0 {
            h.push(msg("user", format!("Check module {t}.")));
        }
        push_read(
            &mut h,
            &format!("r_{t}"),
            &format!("src/m_{t}.rs"),
            &format!("pub const V_{t}: i32 = {t};\n").repeat(120),
        );
        cur.view(1_000, &h, t as f64).unwrap();
        if t == 2 {
            push_edit(&mut h, "e_2", "src/m_0.rs");
            cur.view(1_000, &h, t as f64 + 0.5).unwrap();
        }
        h.push(msg("assistant", format!("Checked module {t}.")));
    }

    let hashes: Vec<u64> = h.iter().map(message_hash).collect();
    let covered = cur.covered();
    assert_eq!(covered, h.len() - 1, "last assistant message was appended after last view");
    let bytes = cur.save(10, history_hash(&hashes[..covered])).encode();
    let (mut restored, hdr) = Race::restore("", &bytes, &h, &hashes).expect("restore RACE snapshot");
    assert_eq!(hdr.covered as usize, covered);
    restored.take_host_settings(&cur);

    // Next turn on original vs restored must produce identical views, tokens, and stats.
    h.push(msg("user", "What is V_0 in src/m_0.rs?"));
    let r_orig = cur.view(1_000, &h, 20.0).unwrap();
    let r_rest = restored.view(1_000, &h, 20.0).unwrap();
    assert_eq!(r_orig.view, r_rest.view);
    assert_eq!(r_orig.tokens, r_rest.tokens);
    assert_eq!(r_orig.stats, r_rest.stats);
    assert_eq!(r_orig.memory, r_rest.memory);
    assert!(r_rest.memory.cells.iter().any(|c| c.state == State::Cut));
}
