use super::*;

#[cfg(test)]
mod masking_regression_tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn multiblock_tool_result_is_measured_and_masked_under_budget() {
        let mut engine = MaskingEngine::new(Config::parse("mode=mask;recall=0").unwrap());
        engine.set_window(1_200);
        engine.set_budget(1_000);
        let big_a = "alpha line\n".repeat(400);
        let big_b = "beta line\n".repeat(400);
        let msgs = vec![
            json!({"role": "user", "content": "start the audit"}),
            json!({"role": "assistant", "content": [{"type": "tool_use", "id": "c1", "name": "read", "input": {"path": "a.rs"}}]}),
            json!({"role": "user", "content": [{
                "type": "tool_result",
                "tool_use_id": "c1",
                "content": [
                    {"type": "text", "text": big_a},
                    {"type": "text", "text": big_b},
                ]
            }]}),
            json!({"role": "assistant", "content": "checked a.rs"}),
            json!({"role": "user", "content": "now finish"}),
        ];
        engine.sync_with_prefix(&msgs, 0);
        assert!(
            engine.results[0].raw_tokens > 1_500,
            "multi-block tool_result must not collapse to 8 tokens: got {}",
            engine.results[0].raw_tokens
        );
        let (view, tokens, _, _) = engine.build_view(&msgs);
        assert!(tokens <= 1_000, "masked multi-block result should fit budget: {tokens}");
        let serialized = serde_json::to_string(&view).unwrap();
        assert!(serialized.contains("[curator]"), "oversized multi-block result should be masked:\n{serialized}");
        assert!(!serialized.contains("beta line\nbeta line"), "raw multi-block body should be replaced");
    }

    #[test]
    fn masking_selector_spellings_select_the_masking_engine() {
        for spec in ["masking=1", "masking=off", "engine=masking"] {
            assert!(is_masking_spec(spec), "{spec}");
            assert!(!uses_legacy_spec(spec), "{spec}");
            assert!(Config::parse(spec).is_ok(), "{spec}");
        }
        assert_eq!(Config::parse("masking=mask").unwrap().mode, Mode::Mask);
        assert!(Config::parse("masking=bogus").unwrap_err().contains("selector masking"));
        assert!(!is_masking_spec("old=1") && Config::parse("old=1").is_err());
    }

    #[test]
    fn current_turn_opaque_reasoning_counts_toward_masking_budget() {
        let mut engine = MaskingEngine::new(Config::parse("mode=mask;recall=0").unwrap());
        engine.set_window(6_000);
        engine.set_budget(5_000);
        let old_body: String = (0..300)
            .map(|i| format!("historical log entry #{i:04}: status=ok checksum={:08x}\n", i * 2654435761usize))
            .collect();
        // `nexo-race` represents reasoning as Anthropic `thinking`/`redacted_thinking` blocks and
        // counts opaque fields at 4 chars/token (`16_000` chars = `4_000` tokens).
        let encrypted = "E".repeat(16_000);
        let msgs = vec![
            json!({"role": "user", "content": "initial prompt"}),
            json!({"role": "assistant", "content": [{"type": "tool_use", "id": "c1", "name": "bash", "input": {"command": "cat log"}}]}),
            json!({"role": "user", "content": [{"type": "tool_result", "tool_use_id": "c1", "content": old_body}]}),
            json!({"role": "assistant", "content": "read the log"}),
            json!({"role": "user", "content": "continue current turn"}),
            json!({"role": "assistant", "content": [
                {"type": "thinking", "thinking": "", "encrypted": encrypted},
                {"type": "tool_use", "id": "c2", "name": "read", "input": {"path": "x.rs"}}
            ]}),
            json!({"role": "user", "content": [{"type": "tool_result", "tool_use_id": "c2", "content": "small"}]}),
        ];
        engine.sync_with_prefix(&msgs, 0);
        let (_view, tokens, _, _) = engine.build_view(&msgs);
        // Current-turn encrypted blob (4000t) + old_body (~2500t) exceeds 5000 budget,
        // forcing the masking engine to mask the old tool_result instead of ignoring the opaque blob.
        assert!(!engine.planner.masked.is_empty(), "opaque current-turn reasoning must trigger masking of old outputs");
        assert!(tokens >= 4_000, "reported view tokens must include current-turn opaque reasoning: {tokens}");
    }

    #[test]
    fn host_msg_overhead_evicts_historical_anthropic_thinking_under_budget() {
        let mut engine = MaskingEngine::new(Config::parse("mode=auto;recall=0").unwrap());
        engine.set_window(10_000);
        engine.set_budget(8_000);
        let mut msgs = vec![json!({"role": "user", "content": "project anchor"})];
        let mut overhead = vec![0i64];
        // 8 historical assistant turns whose signed thinking blocks cost 3_000 admission tokens each
        // (24_000 total > 8_000 budget), followed by 2 small recent turns with no thinking overhead.
        for i in 0..8 {
            msgs.push(json!({"role": "assistant", "content": [
                {"type": "thinking", "thinking": "deep reasoning", "signature": "S".repeat(2_900), "model": "claude-opus-5-5"},
                {"type": "text", "text": format!("historical answer {i}")}
            ]}));
            overhead.push(3_000);
            msgs.push(json!({"role": "user", "content": format!("follow up {i}")}));
            overhead.push(0);
        }
        msgs.push(json!({"role": "assistant", "content": "recent concise reply"}));
        overhead.push(0);
        msgs.push(json!({"role": "user", "content": "final user question"}));
        overhead.push(0);

        engine.sync_with_prefix(&msgs, 0);
        engine.set_msg_overhead(&overhead);
        let (view, tokens, _, _) = engine.build_view(&msgs);
        assert!(tokens <= 8_000, "historical signed thinking turns must be evicted under budget: got {tokens}");
        assert!(engine.planner.evicted_until > 1, "expected old signed-thinking turns to be evicted");
        let serialized = serde_json::to_string(&view).unwrap();
        assert!(serialized.contains("project anchor"), "m0 must remain intact");
        assert!(serialized.contains("final user question"), "latest ask must remain intact");
    }
}

#[cfg(test)]
mod recall_name_tests {
    use super::*;

    #[test]
    fn every_form_of_a_recall_name_picks_the_same_message() {
        for name in ["m00042", "m42", "M42", "42", "#42", " 42 "] {
            assert_eq!(parse_recall_target(Some(&serde_json::json!({ "message": name }))), Some(41), "{name}");
        }
        assert_eq!(parse_recall_target(Some(&serde_json::json!({ "id": 42 }))), Some(41));
        assert_eq!(parse_recall_target(Some(&serde_json::json!({ "message": "m0" }))), None);
    }
}

#[cfg(test)]
mod recalled_leave_tests {
    use super::*;
    use serde_json::json;

    fn pressed(protect_turns: usize) -> MaskingEngine {
        let mut engine =
            MaskingEngine::new(Config::parse(&format!("mode=mask;recall=0;protect_turns={protect_turns}")).unwrap());
        engine.set_window(8_000);
        // the output is ~1,800 tokens, so a 1,000 budget forces the cut
        engine.set_budget(1_000);
        let body: String = (0..400).map(|i| format!("line {i:04} payload={:08x}\n", i * 2654435761usize)).collect();
        let mut msgs = vec![
            json!({"role": "user", "content": "start"}),
            json!({"role": "assistant", "content": [{"type": "tool_use", "id": "c1", "name": "bash", "input": {"command": "cat log"}}]}),
            json!({"role": "user", "content": [{"type": "tool_result", "tool_use_id": "c1", "content": body}]}),
            json!({"role": "assistant", "content": [{"type": "tool_use", "id": "c2", "name": "recall", "input": {"message": "m3"}}]}),
            json!({"role": "user", "content": [{"type": "tool_result", "tool_use_id": "c2", "content": "m00003 (bash) as it was"}]}),
        ];
        for i in 0..4 {
            msgs.push(json!({"role": "assistant", "content": format!("answer {i}")}));
            msgs.push(json!({"role": "user", "content": format!("next question {i}")}));
        }
        engine.sync_with_prefix(&msgs, 0);
        let _ = engine.build_view(&msgs);
        engine
    }

    #[test]
    fn a_recalled_output_is_maskable_again_after_its_turns() {
        let engine = pressed(1);
        assert!(engine.planner.masked.contains_key(&(2, 0)), "the recalled output never became maskable");
    }

    /// Two old outputs of the same size, the second one recalled; the budget needs only one of them gone.
    fn two_outputs(protect_turns: usize, budget: i64) -> MaskingEngine {
        let mut engine =
            MaskingEngine::new(Config::parse(&format!("mode=mask;recall=0;protect_turns={protect_turns}")).unwrap());
        engine.set_window(20_000);
        engine.set_budget(budget);
        let body = |k: usize| -> String {
            (0..400).map(|i| format!("file{k} line {i:04} payload={:08x}\n", i * 2654435761usize)).collect()
        };
        let mut msgs = vec![
            json!({"role": "user", "content": "start"}),
            json!({"role": "assistant", "content": [{"type": "tool_use", "id": "c1", "name": "bash", "input": {"command": "cat a"}}]}),
            json!({"role": "user", "content": [{"type": "tool_result", "tool_use_id": "c1", "content": body(1)}]}),
            json!({"role": "assistant", "content": [{"type": "tool_use", "id": "c2", "name": "bash", "input": {"command": "cat b"}}]}),
            json!({"role": "user", "content": [{"type": "tool_result", "tool_use_id": "c2", "content": body(2)}]}),
            // the model asks for the older of the two back (m5 is the second output, index 4)
            json!({"role": "assistant", "content": [{"type": "tool_use", "id": "c3", "name": "recall", "input": {"message": "m5"}}]}),
            json!({"role": "user", "content": [{"type": "tool_result", "tool_use_id": "c3", "content": "m00005 (bash) as it was"}]}),
        ];
        for i in 0..4 {
            msgs.push(json!({"role": "assistant", "content": format!("answer {i}")}));
            msgs.push(json!({"role": "user", "content": format!("next question {i}")}));
        }
        engine.sync_with_prefix(&msgs, 0);
        let _ = engine.build_view(&msgs);
        engine
    }

    #[test]
    fn a_released_recalled_output_goes_after_the_other_old_outputs_not_before() {
        // each output is ~1,800 tokens: the budget of 3,000 needs one gone, and the unrecalled one goes first
        let engine = two_outputs(1, 3_000);
        assert!(engine.planner.masked.contains_key(&(2, 0)), "the plain old output was kept");
        assert!(!engine.planner.masked.contains_key(&(4, 0)), "the recalled output went before the plain one");
    }

    #[test]
    fn a_released_recalled_output_is_still_masked_when_the_cut_needs_it() {
        let engine = two_outputs(1, 1_000);
        assert!(engine.planner.masked.contains_key(&(4, 0)), "a forced cut that needs room kept the recalled output");
    }

    #[test]
    fn a_recalled_output_is_held_while_its_turns_last() {
        let engine = pressed(10);
        assert!(!engine.planner.masked.contains_key(&(2, 0)), "a fresh recall was masked");
    }
}

#[cfg(test)]
mod engine_choice_tests {
    #[test]
    fn working_set_keys_pick_the_previous_engine_and_recall_alone_does_not() {
        assert!(super::uses_legacy_spec("target=10000;cap=20000;hard=30000"));
        assert!(!super::uses_legacy_spec("recall=0"));
        assert!(super::uses_legacy_spec("recall=0;relations=0"));
    }
}

#[cfg(test)]
mod stale_read_tests {
    use super::*;
    use serde_json::json;

    fn edited_file_session(window: u64, budget: i64) -> (MaskingEngine, Vec<Value>) {
        let mut engine = MaskingEngine::new(Config::parse("mode=auto;recall=0").unwrap());
        engine.set_window(window);
        engine.set_budget(budget);
        let body: String = (0..300).map(|i| format!("line {i:04} of a.rs: fn work_{i}() {{ todo!() }}\n")).collect();
        let log: String = (0..300).map(|i| format!("build log {i:04}: compiled crate_{i} in {i}ms\n")).collect();
        let msgs = vec![
            json!({"role": "user", "content": "fix a.rs"}),
            json!({"role": "assistant", "content": [{"type": "tool_use", "id": "c1", "name": "read", "input": {"path": "a.rs"}}]}),
            json!({"role": "user", "content": [{"type": "tool_result", "tool_use_id": "c1", "content": body}]}),
            json!({"role": "assistant", "content": [{"type": "tool_use", "id": "c2", "name": "edit", "input": {"path": "a.rs", "old_string": "x", "new_string": "y"}}]}),
            json!({"role": "user", "content": [{"type": "tool_result", "tool_use_id": "c2", "content": "edited"}]}),
            json!({"role": "assistant", "content": [{"type": "tool_use", "id": "c3", "name": "bash", "input": {"command": "cargo build"}}]}),
            json!({"role": "user", "content": [{"type": "tool_result", "tool_use_id": "c3", "content": log}]}),
            json!({"role": "assistant", "content": "built"}),
            json!({"role": "user", "content": "now finish"}),
        ];
        (engine, msgs)
    }

    #[test]
    fn a_read_of_a_file_edited_since_is_not_shown_as_current_once_the_view_is_cut() {
        let (mut engine, msgs) = edited_file_session(4_000, 3_000);
        engine.sync_with_prefix(&msgs, 0);
        let (view, _, _, _) = engine.build_view(&msgs);
        let shown = serde_json::to_string(&view).unwrap();
        assert!(!shown.contains("fn work_17()"), "the read of a.rs from before the edit is still shown:\n{shown}");
        assert!(shown.contains("file changed by the edit"), "the stub should say why:\n{shown}");
    }

    #[test]
    fn an_edit_alone_does_not_start_a_cut() {
        let (mut engine, msgs) = edited_file_session(1_000_000, 0);
        engine.sync_with_prefix(&msgs, 0);
        let (view, _, _, _) = engine.build_view(&msgs);
        assert!(engine.planner.masked.is_empty(), "a stale read must not be the reason for a cut");
        assert!(serde_json::to_string(&view).unwrap().contains("fn work_17()"));
    }
}

#[cfg(test)]
mod shell_stub_tests {
    use super::*;
    use serde_json::json;

    fn history(out: &str, recall: bool) -> Vec<Value> {
        let filler: String = (0..400).map(|i| format!("line {i:04} payload={:08x}\n", i * 2654435761usize)).collect();
        let mut msgs = vec![
            json!({"role": "user", "content": "start"}),
            json!({"role": "assistant", "content": [{"type": "tool_use", "id": "c1", "name": "bash", "input": {"command": "cargo build"}}]}),
            json!({"role": "user", "content": [{"type": "tool_result", "tool_use_id": "c1", "content": format!("{filler}{out}")}]}),
        ];
        if recall {
            msgs.push(json!({"role": "assistant", "content": [{"type": "tool_use", "id": "c2", "name": "recall", "input": {"message": "m3"}}]}));
            msgs.push(json!({"role": "user", "content": [{"type": "tool_result", "tool_use_id": "c2", "content": "as it was"}]}));
        }
        for i in 0..4 {
            msgs.push(json!({"role": "assistant", "content": format!("answer {i}")}));
            msgs.push(json!({"role": "user", "content": format!("next question {i}")}));
        }
        msgs
    }

    fn engine(msgs: &[Value]) -> MaskingEngine {
        let mut e = MaskingEngine::new(Config::parse("mode=mask;recall=0;protect_turns=1;birth_squeeze=0").unwrap());
        e.set_window(8_000);
        e.set_budget(1_000);
        e.sync_with_prefix(msgs, 0);
        let _ = e.build_view(msgs);
        e
    }

    #[test]
    fn a_masked_failed_shell_output_keeps_its_exit_code_and_error_and_a_success_does_not() {
        let bad = history("error[E0433]: failed to resolve: use of undeclared crate\n\n[exit code 101]", false);
        let e = engine(&bad);
        let t = &e.planner.masked[&(2, 0)].text;
        assert!(t.starts_with("[curator] m00003 (bash, exit 101, ~"), "{t}");
        assert!(t.contains("\"error[E0433]: failed to resolve: use of undeclared crate\""), "{t}");
        let ok = engine(&history("done\n\n[exit code 0]", false));
        assert!(
            ok.planner.masked[&(2, 0)].text.starts_with("[curator] m00003 (bash, ~"),
            "{}",
            ok.planner.masked[&(2, 0)].text
        );
    }

    #[test]
    fn a_stub_carries_the_line_count_and_the_first_and_last_line() {
        let e = engine(&history("test result: ok. 3 passed\n[exit code 0]", false));
        let t = &e.planner.masked[&(2, 0)].text;
        assert!(
            t.contains("; 402 lines, first \"line 0000 payload=00000000\", last \"test result: ok. 3 passed\""),
            "{t}"
        );
    }

    #[test]
    fn the_stub_text_does_not_change_once_built() {
        let msgs = history("error: boom\n[exit code 2]", false);
        let mut e = engine(&msgs);
        let first = e.planner.masked[&(2, 0)].text.clone();
        let mut more = msgs.clone();
        more.push(json!({"role": "assistant", "content": "later"}));
        more.push(json!({"role": "user", "content": "again"}));
        e.sync_with_prefix(&more, 0);
        let _ = e.build_view(&more);
        assert_eq!(e.planner.masked[&(2, 0)].text, first);
    }

    #[test]
    fn mask_and_recall_events_are_logged_and_change_no_prompt_byte() {
        let first = history("ok\n[exit code 0]", false);
        let mut a = engine(&first);
        let ev = a.take_events();
        assert!(ev.iter().any(|e| e.ev == "mask" && e.msg == 2 && e.orig.unwrap_or(0) > e.stub.unwrap_or(0)), "{ev:?}");
        assert!(a.take_events().is_empty(), "taken once");
        let mut msgs = first.clone();
        msgs.push(json!({"role": "assistant", "content": [{"type": "tool_use", "id": "c2", "name": "recall", "input": {"message": "m3", "from": 1, "to": 5}}]}));
        msgs.push(
            json!({"role": "user", "content": [{"type": "tool_result", "tool_use_id": "c2", "content": "as it was"}]}),
        );
        let mut b = engine(&first);
        a.sync_with_prefix(&msgs, 0);
        b.sync_with_prefix(&msgs, 0);
        let (va, ..) = a.build_view(&msgs);
        let (vb, ..) = b.build_view(&msgs); // b never took its events
        assert_eq!(serde_json::to_string(&va).unwrap(), serde_json::to_string(&vb).unwrap());
        let ev = a.take_events();
        let r = ev.iter().find(|e| e.ev == "recall").expect("a recall event");
        assert_eq!((r.msg, r.from, r.to, r.since), (2, Some(1), Some(5), Some(1)), "{r:?}");
    }

    #[test]
    fn the_meter_counts_masked_outputs_and_recalls_of_masked_ones_by_kind() {
        let first = history("ok\n[exit code 0]", false);
        let mut e = engine(&first);
        assert_eq!(e.stats.get("masked_exec"), Some(&1), "{:?}", e.stats);
        // the model then asks for it back
        let mut msgs = first.clone();
        msgs.push(json!({"role": "assistant", "content": [{"type": "tool_use", "id": "c2", "name": "recall", "input": {"message": "m3"}}]}));
        msgs.push(
            json!({"role": "user", "content": [{"type": "tool_result", "tool_use_id": "c2", "content": "as it was"}]}),
        );
        e.sync_with_prefix(&msgs, 0);
        let _ = e.build_view(&msgs);
        assert_eq!(e.stats.get("recalled_exec"), Some(&1), "{:?}", e.stats);
    }
}

#[cfg(test)]
mod edit_state_tests {
    use super::*;
    use serde_json::json;

    fn call(id: &str, name: &str, input: Value) -> Value {
        json!({"role": "assistant", "content": [{"type": "tool_use", "id": id, "name": name, "input": input}]})
    }
    fn result(id: &str, body: &str, is_error: bool) -> Value {
        json!({"role": "user", "content": [{"type": "tool_result", "tool_use_id": id, "content": body, "is_error": is_error}]})
    }

    /// Every kind of block, in more messages than are read ahead, with call ids that later calls take again.
    fn long_history(n: usize) -> Vec<Value> {
        let log = |k: usize| format!("compiling part {k}\r\n").repeat(40);
        let mut msgs = vec![json!({"role": "user", "content": "never edit gen/out.rs; port = 8080"})];
        for k in 0..n {
            if msgs.len() >= n {
                break;
            }
            let id = format!("c{}", k % 7);
            let file = format!("src/part{}.rs", k % 11);
            let (name, input, body, is_error) = match k % 9 {
                0 => (
                    "read",
                    json!({"path": file}),
                    format!("fn part{k}() {{}}\nconst LIMIT_{k}: u32 = {k}000;\nend"),
                    false,
                ),
                1 => ("edit", json!({"path": file}), "old text not found".to_string(), k % 2 == 0),
                2 => ("bash", json!({"command": format!("cat > {file} <<'EOF'\nx{k}\nEOF")}), String::new(), false),
                3 => (
                    "bash",
                    json!({"command": "cargo test"}),
                    format!("{}error[E0277]: part {k}\n[exit code 101]", log(k)),
                    false,
                ),
                4 => ("bash", json!({"command": "make all"}), log(k), false),
                5 => ("recall", json!({"message": format!("m{:05}", k)}), format!("recalled {k}"), false),
                6 => ("write", json!({"path": file, "content": "x"}), "written".to_string(), false),
                // one clean run in three, so that a failure repeats before it is resolved
                7 => {
                    let command = if k % 27 == 7 { "cargo test" } else { "cargo doc" };
                    ("bash", json!({"command": command}), "test result: ok\n[exit code 0]".to_string(), false)
                }
                _ => (
                    "bash",
                    json!({"command": format!("cat {file}")}),
                    format!("timeout_{k} = {k}\nretries: {k}\nlast"),
                    false,
                ),
            };
            msgs.push(call(&id, name, input));
            msgs.push(result(&id, &body, is_error));
            if k % 12 == 11 {
                msgs.push(json!({"role": "assistant", "content": [{"type": "text", "text": format!("decision: keep part{k}")}, {"type": "text", "text": format!("budget_{k} = {k}")}]}));
                msgs.push(json!({"role": "user", "content": [{"type": "text", "text": format!("new task: measure sector {k} of the kiln")}]}));
            }
        }
        msgs
    }

    #[test]
    fn a_history_read_on_several_threads_leaves_the_state_of_one_read_message_by_message() {
        let msgs = long_history(2 * read::AHEAD * read::SHARE + 100);
        let saved = |e: &MaskingEngine| crate::snapshot::options().serialize(e).unwrap();
        let mut whole = MaskingEngine::new(Config::default());
        whole.sync_with_prefix(&msgs, 0);
        let mut steps = MaskingEngine::new(Config::default());
        for n in 1..=msgs.len() {
            steps.sync_with_prefix(&msgs[..n], n - 1);
        }
        for (name, part) in [
            ("squeezed", whole.squeezed.is_empty()),
            ("results", whole.results.is_empty()),
            ("rules", whole.state.pinned.rules.is_empty()),
            ("dead ends", whole.state.pinned.dead_ends.is_empty()),
            ("episodes", whole.assoc_graph.episodes().is_empty()),
        ] {
            assert!(!part, "the history has no {name} to compare");
        }
        assert!(whole.results.iter().zip(&steps.results).all(|(a, b)| a.tool == b.tool && a.path == b.path));
        assert!(saved(&whole) == saved(&steps), "the saved states differ");
    }

    #[test]
    fn a_failed_edit_leaves_the_earlier_read_current() {
        let mut engine = MaskingEngine::new(Config::parse("mode=mask;recall=0").unwrap());
        let msgs = vec![
            json!({"role": "user", "content": "go"}),
            call("c1", "read", json!({"path": "a.rs"})),
            result("c1", "fn a() {}", false),
            call("c2", "edit", json!({"path": "a.rs"})),
            result("c2", "old text not found", true),
            json!({"role": "assistant", "content": "done"}),
        ];
        engine.sync_with_prefix(&msgs, 0);
        let r = engine.results.iter().find(|r| r.kind == Some(Kind::Read)).expect("the read is recorded");
        let st = engine.state.files.status_of("a.rs", r.msg, r.block, r.partial);
        assert!(matches!(st, state::ReadStatus::Current), "{st:?}");
    }

    #[test]
    fn a_shell_head_or_symbol_read_does_not_supersede_the_full_read() {
        for (name, input) in [
            ("bash", json!({"command": "head -5 a.rs"})),
            ("bash", json!({"command": "grep -n fn a.rs"})),
            ("bash", json!({"command": "cat a.rs | tail -3"})),
            ("read", json!({"path": "a.rs", "symbol": "a"})),
        ] {
            let mut engine = MaskingEngine::new(Config::parse("mode=mask;recall=0").unwrap());
            let msgs = vec![
                json!({"role": "user", "content": "go"}),
                call("c1", "read", json!({"path": "a.rs"})),
                result("c1", "fn a() {}\nfn b() {}", false),
                call("c2", name, input.clone()),
                result("c2", "fn a() {}", false),
                json!({"role": "assistant", "content": "done"}),
            ];
            engine.sync_with_prefix(&msgs, 0);
            let st = engine.state.files.status_of("a.rs", 2, 0, false);
            assert!(matches!(st, state::ReadStatus::Current), "{input}: {st:?}");
        }
    }

    #[test]
    fn building_a_message_with_stubs_matches_replacing_them_in_a_clone() {
        let msg = json!({"role": "user", "content": [
            {"type": "tool_result", "tool_use_id": "a", "content": "big body", "is_error": false},
            {"type": "text", "text": "note"},
            {"type": "tool_result", "tool_use_id": "b"},
            {"type": "tool_result", "tool_use_id": "c", "content": "kept"},
        ], "extra": 1});
        let swap = |bi: usize, _: &Value| (bi != 3 && bi != 1).then(|| format!("stub {bi}"));
        let mut want = msg.clone();
        for (bi, b) in want["content"].as_array_mut().unwrap().iter_mut().enumerate() {
            if let Some(t) = swap(bi, b) {
                set_tool_result_text(b, t);
            }
        }
        let (got, changed) = clone_with_results(&msg, swap);
        assert!(changed);
        assert_eq!(serde_json::to_string(&got).unwrap(), serde_json::to_string(&want).unwrap());
        assert!(!clone_with_results(&msg, |_, _| None).1);
    }

    #[test]
    fn a_shell_cat_of_the_whole_file_still_supersedes_the_older_read() {
        let mut engine = MaskingEngine::new(Config::parse("mode=mask;recall=0").unwrap());
        let msgs = vec![
            json!({"role": "user", "content": "go"}),
            call("c1", "read", json!({"path": "a.rs"})),
            result("c1", "fn a() {}", false),
            call("c2", "bash", json!({"command": "cat a.rs"})),
            result("c2", "fn a() {}", false),
            json!({"role": "assistant", "content": "done"}),
        ];
        engine.sync_with_prefix(&msgs, 0);
        let st = engine.state.files.status_of("a.rs", 2, 0, false);
        assert!(matches!(st, state::ReadStatus::SupersededByRead(4)), "{st:?}");
    }

    #[test]
    fn a_recall_finds_its_output_through_the_index() {
        let mut engine = MaskingEngine::new(Config::parse("mode=mask;recall=0").unwrap());
        let msgs = vec![
            json!({"role": "user", "content": "go"}),
            call("c1", "read", json!({"path": "a.rs"})),
            result("c1", "fn a() {}", false),
            json!({"role": "assistant", "content": "done"}),
        ];
        engine.sync_with_prefix(&msgs, 0);
        assert_eq!(engine.results_by_msg.get(&2).map(Vec::len), Some(1));
        assert!(engine.result_of(2, false).is_some());
        assert!(engine.result_of(2, true).is_none(), "nothing is masked yet");
        assert!(engine.result_of(0, false).is_none());
    }

    #[test]
    fn pin_tails_keeps_prefix_byte_identical_and_deduplicates_unchanged_tail() {
        let mut engine = MaskingEngine::new(Config::default());
        engine.set_pin_tails(true);
        let mut msgs = vec![
            json!({"role": "user", "content": "fix parser"}),
            call("c1", "read", json!({"path": "a.rs"})),
            result("c1", "fn a() {}", false),
        ];
        engine.sync_with_prefix(&msgs, 0);
        engine.set_host_tail(Some("<coordination-graph>\nNext: check a.rs\n</coordination-graph>".into()));
        let (v1, _, _, tb1) = engine.build_view(&msgs);
        assert_eq!(tb1, 0, "pinned tails are part of the stable prefix, not ephemeral");
        assert!(v1[2].to_string().contains("<coordination-graph>"), "{v1:?}");

        // Next call with identical coordination state: prefix [0..=2] stays 100% byte-identical
        // and the unchanged coordination graph is not repeated on message 4.
        msgs.push(call("c2", "read", json!({"path": "b.rs"})));
        msgs.push(result("c2", "fn b() {}", false));
        engine.sync_with_prefix(&msgs, 3);
        engine.set_host_tail(Some("<coordination-graph>\nNext: check a.rs\n</coordination-graph>".into()));
        let (v2, _, _, tb2) = engine.build_view(&msgs);
        assert_eq!(tb2, 0);
        assert_eq!(v2[..v1.len()], v1[..], "earlier prefix including pinned tail must stay byte-identical");
        assert!(!v2[4].to_string().contains("<coordination-graph>"), "unchanged graph must not repeat: {:?}", v2[4]);
    }
}

#[test]
fn default_protect_turns_is_the_replay_knee() {
    // Offline replay on 5 recorded sessions: protect_turns=2 forgot 435 words at 25.42 USD,
    // 5 forgot 377 at 27.15 USD, the most words kept per extra dollar among 4..8.
    assert_eq!(Config::default().protect_turns, 5);
}
