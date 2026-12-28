use super::*;

#[tokio::test]
async fn rejected_summaries_preserve_history_and_bill_each_attempt_exactly_once() {
    for oversized_reply in [true, false] {
        let d = test_tmpdir().unwrap();
        data_dir();
        let mut saved = nexo_agent::Session::create(d.path(), "mock", "m1").unwrap();
        saved.append(&Message::user("original task")).unwrap();
        if !oversized_reply {
            let paths = (0..4_000).map(|i| format!("  src/unique_path_{i:04}.rs")).collect::<Vec<_>>().join("\n");
            saved.append(&Message::user(format!("[files]\nchanged:\n{paths}"))).unwrap();
        }
        saved.append(&Message::assistant("original work")).unwrap();
        let id = saved.id().to_string();
        let before = serde_json::to_value(saved.messages()).unwrap();
        drop(saved);
        let usage =
            Usage { input: 17, output: if oversized_reply { 4_097 } else { 8 }, cache_read: 3, ..Default::default() };
        let retry = Usage { input: 11, output: 2, ..Default::default() };
        let response = || {
            vec![
                StreamEvent::RetriedUsage(retry),
                StreamEvent::TextDelta("valid summary".into()),
                StreamEvent::Usage(usage),
                StreamEvent::Finish(FinishReason::Stop),
                StreamEvent::Done,
            ]
        };
        let client = Scripted::new(vec![Reply::Events(response()), Reply::Events(response())]);
        let mut cfg = config(PermissionMode::Ask);
        cfg.providers.get_mut("mock").unwrap().context_window.insert("m1".into(), 16_000);
        let mut r = start(client.clone(), cfg, Some(id.clone()), d.path()).await;
        // Drain the resume snapshot (including its zero-delta Usage) before measuring a call.
        r.until(|e| matches!(e, AgentEvent::ContextMap { .. })).await;
        for attempt in 1..=2 {
            r.send(AgentCommand::Compact);
            let evs = r.until(|e| matches!(e, AgentEvent::Notice { level: Level::Error, .. })).await;
            let reason = if oversized_reply { "reply budget" } else { "conversation budget" };
            assert!(notices(&evs).iter().any(|n| n.contains(reason)), "{evs:?}");
            assert!(!evs.iter().any(|e| matches!(e, AgentEvent::Compacted { .. })));
            let bills: Vec<_> = evs
                .iter()
                .filter_map(|e| match e {
                    AgentEvent::Usage { turn, call, session, cost_usd } => Some((*turn, *call, *session, *cost_usd)),
                    _ => None,
                })
                .collect();
            assert_eq!(bills.len(), 1, "one billing event per rejected attempt: {evs:?}");
            let spent = usage + retry;
            assert_eq!(bills[0].0, spent);
            assert_eq!(bills[0].1, Usage::default(), "a summary is not the main request's size");
            assert_eq!(bills[0].2, (0..attempt).fold(Usage::default(), |sum, _| sum + spent));
            let price = (spent.input as f64 + 2.0 * spent.output as f64 + 0.1 * spent.cache_read as f64) / 1_000_000.0;
            assert!((bills[0].3 - attempt as f64 * price).abs() < 1e-9);
            assert_eq!(serde_json::to_value(nexo_agent::Session::open(&id).unwrap().messages()).unwrap(), before);
        }
        assert_eq!(client.requests().len(), 2);
        r.stop().await;
    }
}

#[tokio::test]
async fn a_context_length_error_compacts_once_and_retries() {
    compacts_once_and_retries(ProviderError::new(ErrorKind::ContextLength, "too long")).await;
}

#[tokio::test]
async fn a_bare_bedrock_refusal_compacts_once_and_retries() {
    // AWS Bedrock's whole message, with no number: plain answers it as any context error
    let refusal = ProviderError::from_http(400, r#"{"message":"Input is too long for requested model."}"#);
    compacts_once_and_retries(refusal).await;
}

/// The test config runs the plain policy, which answers a context error with a compaction (the curator answers
/// with a smaller view, see provider_limits.rs): `refusal` on the third request, then the summary and the request.
async fn compacts_once_and_retries(refusal: ProviderError) {
    let d = test_tmpdir().unwrap();
    let client = Scripted::new(vec![
        Reply::Events(text("first answer")),
        Reply::Events(text("second answer")),
        Reply::Err(refusal),
        Reply::Events(text("SUMMARY OF ALL")),
        Reply::Events(text("third answer")),
    ]);
    let mut r = start(client.clone(), config(PermissionMode::Ask), None, d.path()).await;
    r.next().await;
    for t in ["one", "two"] {
        r.send(AgentCommand::Submit { text: t.into(), attachments: vec![] });
        r.turn().await;
    }
    r.send(AgentCommand::Submit { text: "three".into(), attachments: vec![] });
    let evs = r.turn().await;
    assert!(
        evs.iter().any(|e| matches!(e, AgentEvent::Notice { text, .. } if text.starts_with("history compacted"))),
        "{evs:?}"
    );
    assert_eq!(text_of(&evs), "third answer");
    assert_eq!(end_of(&evs), TurnEnd::Done);
    let reqs = client.requests();
    assert_eq!(reqs.len(), 5);
    assert!(reqs[3].messages[0].text().contains("Transcript of the session"), "the summary call");
    assert_eq!(reqs[4].messages.len(), 1, "summary merged into the request in progress");
    let t = reqs[4].messages[0].text();
    assert!(t.starts_with("[summary]") && t.contains("SUMMARY OF ALL") && t.ends_with("three"), "{t}");
    r.stop().await;
}

fn big_call(id: &str, name: &str, path: &str) -> Vec<StreamEvent> {
    let mut evs = call(id, name, json!({"path": path}));
    evs[2] = StreamEvent::Usage(Usage { input: 5000, output: 5, ..Default::default() });
    evs
}

#[tokio::test]
async fn compact_summarises_past_its_threshold_and_keeps_the_task_and_files() {
    let d = test_tmpdir().unwrap();
    let client = Scripted::new(vec![
        Reply::Events({
            // a long explanation with the first call: it is summarised away once a later call keeps the tail
            let mut evs = big_call("c1", "write", "b.rs");
            evs.insert(0, StreamEvent::TextDelta("x".repeat(20_000)));
            evs
        }),
        Reply::Events(big_call("c2", "read", "a.rs")),
        Reply::Events(text("SUMMARY ONE")),
        Reply::Events(text("done")),
    ]);
    let mut cfg = config(PermissionMode::Auto);
    cfg.context.policy = "compact".into();
    cfg.context.compact_at = 3000;
    let mut r = start(client.clone(), cfg, None, d.path()).await;
    r.next().await;
    r.send(AgentCommand::Submit { text: "fix the bug in a.rs".into(), attachments: vec![] });
    let evs = r.turn().await;
    let shown = text_of(&evs);
    assert!(shown.ends_with("xdone") && !shown.contains("SUMMARY"), "summaries are not shown as replies");
    let reqs = client.requests();
    assert_eq!(reqs.len(), 4, "one summary: the task alone was too little to summarise");
    assert!(!is_summary(&reqs[0]) && !is_summary(&reqs[1]) && is_summary(&reqs[2]) && !is_summary(&reqs[3]));
    // after the summary: the summary, then the last call with its result, nothing orphaned
    let m = &reqs[3].messages;
    assert_eq!(m.len(), 3, "{m:?}");
    let head = m[0].text();
    assert!(head.contains("[request] fix the bug in a.rs"), "{head}");
    assert!(head.contains("SUMMARY ONE") && head.contains("[files]") && head.contains("b.rs"), "{head}");
    assert!(m[1].content.iter().any(|p| matches!(p, Part::ToolCall { id, .. } if id == "c2")), "{m:?}");
    assert!(m[2].content.iter().any(|p| matches!(p, Part::ToolResult { call_id, .. } if call_id == "c2")));
    let size = |i: usize| serde_json::to_string(&reqs[i].messages).unwrap().len();
    assert!(size(1) > 20_000 && size(3) < 2_000, "{} then {}", size(1), size(3));
    // the summary is billed like any request: 2 calls, 1 summary, 1 answer
    let session = evs
        .iter()
        .rev()
        .find_map(|e| if let AgentEvent::Usage { session, .. } = e { Some(*session) } else { None })
        .unwrap();
    assert_eq!(session.total_input(), 2 * 5000 + 2 * 3000);
    // the summary's request is not the conversation's: it is spent but sized as no call
    let calls: Vec<(u64, u64)> = evs
        .iter()
        .filter_map(|e| match e {
            AgentEvent::Usage { turn, call, .. } => Some((turn.total_input(), call.total_input())),
            _ => None,
        })
        .collect();
    assert_eq!(calls, vec![(5000, 5000), (5000, 5000), (3000, 0), (3000, 3000)]);
    r.stop().await;
}

#[tokio::test]
async fn a_retried_attempt_is_spent_but_does_not_count_in_the_size_of_the_request() {
    let d = test_tmpdir().unwrap();
    let mid = |id: &str, path: &str, used: u64| {
        let mut evs = call(id, "read", json!({"path": path}));
        evs[2] = StreamEvent::Usage(Usage { input: used, output: 5, ..Default::default() });
        evs
    };
    let client = Scripted::new(vec![
        Reply::Events({
            let mut evs = mid("c1", "a.rs", 1000);
            evs.insert(0, StreamEvent::TextDelta("x".repeat(20_000)));
            evs
        }),
        // the client retried this call once: the first attempt was billed 2500 and thrown away
        Reply::Events({
            let mut evs = mid("c2", "b.rs", 1000);
            evs.insert(0, StreamEvent::RetriedUsage(Usage { input: 2500, ..Default::default() }));
            evs
        }),
        Reply::Events(text("done")),
    ]);
    let mut cfg = config(PermissionMode::Auto);
    cfg.context.policy = "compact".into();
    cfg.context.compact_at = 3000;
    let mut r = start(client.clone(), cfg, None, d.path()).await;
    r.next().await;
    r.send(AgentCommand::Submit { text: "fix the bug in a.rs".into(), attachments: vec![] });
    let evs = r.turn().await;
    assert_eq!(text_of(&evs), format!("{}done", "x".repeat(20_000)));
    let reqs = client.requests();
    assert!(reqs.iter().all(|q| !is_summary(q)), "the last request held 1000 tokens, not 3500: no summary");
    assert_eq!(reqs.len(), 3);
    let usages: Vec<(Usage, Usage)> = evs
        .iter()
        .filter_map(|e| if let AgentEvent::Usage { turn, call, .. } = e { Some((*turn, *call)) } else { None })
        .collect();
    assert_eq!((usages[1].0.input, usages[1].1.input), (3500, 1000), "{usages:?}");
    let (session, cost) = evs
        .iter()
        .rev()
        .find_map(
            |e| if let AgentEvent::Usage { session, cost_usd, .. } = e { Some((*session, *cost_usd)) } else { None },
        )
        .unwrap();
    assert_eq!(session.input, 1000 + 3500 + 1000, "the retried attempt is spent");
    // 5500 in x 1 + 110 out x 2 + 2000 cached x 0.1, per million
    assert!((cost - 0.00592).abs() < 1e-9, "{cost}");
    r.stop().await;
}

#[tokio::test]
async fn compact_does_not_summarise_every_round_a_request_its_fixed_part_keeps_over_the_threshold() {
    let d = test_tmpdir().unwrap();
    // every request counts 5000 tokens (a long system prompt, many tools) while each round adds little
    let client = Scripted::new(vec![
        Reply::Events(big_call("c1", "read", "a.py")),
        Reply::Events(big_call("c2", "read", "b.py")),
        Reply::Events(big_call("c3", "read", "c.py")),
        Reply::Events(big_call("c4", "read", "d.py")),
        Reply::Events(text("done")),
    ]);
    let mut cfg = config(PermissionMode::Auto);
    cfg.context.policy = "compact".into();
    cfg.context.compact_at = 3000;
    let mut r = start(client.clone(), cfg, None, d.path()).await;
    r.next().await;
    r.send(AgentCommand::Submit { text: "look at the scripts".into(), attachments: vec![] });
    let evs = r.turn().await;
    assert_eq!(end_of(&evs), TurnEnd::Done);
    let reqs = client.requests();
    assert_eq!(reqs.len(), 5);
    assert!(!reqs.iter().any(is_summary), "no summary of a summary each round");
    assert_eq!(reqs[4].messages.len(), 9, "the history is as it was");
    r.stop().await;
}

#[tokio::test]
async fn a_summary_cut_by_max_tokens_is_not_applied() {
    let d = test_tmpdir().unwrap();
    let mut cut_summary = text("HALF A SUMM");
    for e in &mut cut_summary {
        if let StreamEvent::Finish(f) = e {
            *f = FinishReason::Length;
        }
    }
    let client = Scripted::new(vec![Reply::Events(text("first answer")), Reply::Events(cut_summary)]);
    let mut r = start(client.clone(), config(PermissionMode::Ask), None, d.path()).await;
    r.next().await;
    r.send(AgentCommand::Submit { text: "one".into(), attachments: vec![] });
    r.turn().await;
    r.send(AgentCommand::Compact);
    let evs = r.until(|e| matches!(e, AgentEvent::Notice { level: Level::Error, .. })).await;
    let n = notices(&evs);
    assert!(n.iter().any(|t| t.contains("cut short") && t.contains("history was kept")), "{n:?}");
    assert!(!evs.iter().any(|e| matches!(e, AgentEvent::Compacted { .. })), "{evs:?}");
    assert_eq!(client.requests().len(), 2, "one answer, one summary call");
    r.stop().await;
}

#[tokio::test]
async fn a_cut_summary_is_not_asked_for_again_every_round() {
    let d = test_tmpdir().unwrap();
    let mut cut_summary = text("HALF A SUMM");
    for e in &mut cut_summary {
        if let StreamEvent::Finish(f) = e {
            *f = FinishReason::Length;
        }
    }
    let client = Scripted::new(vec![
        Reply::Events({
            let mut evs = big_call("c1", "write", "b.rs");
            evs.insert(0, StreamEvent::TextDelta("x".repeat(20_000)));
            evs
        }),
        Reply::Events(big_call("c2", "read", "a.rs")),
        Reply::Events(cut_summary),
        Reply::Events(big_call("c3", "read", "c.rs")),
        Reply::Events(big_call("c4", "read", "d.rs")),
        Reply::Events(text("done")),
    ]);
    let mut cfg = config(PermissionMode::Auto);
    cfg.context.policy = "compact".into();
    cfg.context.compact_at = 3000;
    let mut r = start(client.clone(), cfg, None, d.path()).await;
    r.next().await;
    r.send(AgentCommand::Submit { text: "fix the bug in a.rs".into(), attachments: vec![] });
    let evs = r.turn().await;
    assert_eq!(end_of(&evs), TurnEnd::Done);
    let reqs = client.requests();
    assert_eq!(reqs.len(), 6);
    assert_eq!(reqs.iter().filter(|r| is_summary(r)).count(), 1, "one failed summary, no retry each round");
    r.stop().await;
}

/// The curator has no nexo-core dependency, so it holds copies of the marks nexo writes and reads: they must agree.
#[test]
fn the_curators_goal_marks_match_nexos() {
    use nexo_core::agent as ours;
    assert_eq!(nexo_race::GOAL_SET_MARK, ours::GOAL_SET_MARK);
    assert_eq!(nexo_race::GOAL_CONTINUE_MARK, ours::GOAL_CONTINUE_MARK);
    assert_eq!(nexo_race::START_NOTE_HEAD, ours::START_NOTE_HEAD);
    assert_eq!(nexo_race::GOAL_MET_HEAD, ours::GOAL_MET_HEAD);
    assert_eq!(nexo_race::GOAL_PAUSED_HEAD, ours::GOAL_PAUSED_HEAD);
    assert_eq!(nexo_race::ATTACHED, ours::ATTACHED);
    assert_eq!(nexo_race::INCLUDED, ours::INCLUDED);
    assert_eq!(nexo_race::PERSON_MARK, ours::PERSON_MARK);
}

/// The two cuts of a goal request (`goal_request`) read the same text the same way.
#[test]
fn the_curators_goal_request_matches_nexos() {
    use nexo_core::agent as ours;
    let note = format!("{}\nGit: clean", ours::START_NOTE_HEAD);
    let file = format!("@notes.md {}\n```md\nx\n```", ours::ATTACHED);
    let own = format!("src/lib.rs {}\n```rs\nx\n```", ours::INCLUDED);
    let jobs = "[background jobs ended]\n- job 1 done";
    let goal = "[goal set] write the report\n\nand cite the sources";
    for text in [
        goal.to_string(),
        format!("{goal}\n\n{note}"),
        format!("{goal}\n\n{file}\n\n{note}"),
        format!("{jobs}\n\n{goal}\n\n{note}\n\n{own}"),
        format!("{goal}\n\n@shot.png: attached as an image"),
        format!("{}\n\n{note}", ours::GOAL_CONTINUE_MARK),
        format!("{note}\n\nplease add {} to the docs", ours::GOAL_SET_MARK),
        "write the report".to_string(),
    ] {
        assert_eq!(nexo_race::goal_request(&text), ours::goal_request(&text), "{text}");
    }
}

#[tokio::test]
async fn compact_under_race_trims_to_current_topic_without_model_call_and_summary_still_summarises() {
    let d = test_tmpdir().unwrap();
    data_dir();
    let big_auth = "fn check_oauth_token() { /* auth */ }\n".repeat(400);
    let big_billing = "fn invoice_tax_rate() { /* billing */ }\n".repeat(400);
    std::fs::write(d.path().join("auth.rs"), &big_auth).unwrap();
    std::fs::write(d.path().join("billing.rs"), &big_billing).unwrap();

    let client = Scripted::new(vec![
        Reply::Events(call("c1", "read", json!({"path": "auth.rs"}))),
        Reply::Events(text("Auth audit finished.")),
        Reply::Events(call("c2", "read", json!({"path": "billing.rs"}))),
        Reply::Events(text("Looking at invoice_tax_rate in billing.rs.")),
        Reply::Events(text("After trim reply.")),
        Reply::Events(text("EXPLICIT SUMMARY")),
    ]);
    let mut cfg = config(PermissionMode::Auto);
    cfg.context.policy = "curator".into();
    let mut r = start(client.clone(), cfg, None, d.path()).await;
    r.next().await;

    r.send(AgentCommand::Submit { text: "Rule: keep public API. Audit the auth module.".into(), attachments: vec![] });
    r.turn().await;
    r.send(AgentCommand::Submit { text: "Now switch to the billing invoice bug.".into(), attachments: vec![] });
    r.turn().await;
    let calls_before = client.requests().len();
    assert_eq!(calls_before, 4);

    // Default `/compact` under RACE trims without calling the model or erasing history on disk.
    r.send(AgentCommand::Compact);
    let evs = r.until(|e| matches!(e, AgentEvent::Notice { text, .. } if text.starts_with("context trimmed:"))).await;
    assert_eq!(client.requests().len(), calls_before, "RACE trim must make zero model calls");
    let compacted = evs.iter().find_map(|e| match e {
        AgentEvent::Compacted { before_tokens, after_tokens } => Some((*before_tokens, *after_tokens)),
        _ => None,
    });
    let (before_tok, after_tok) = compacted.expect("trim emits Compacted");
    assert!(after_tok < before_tok, "expected smaller view: {before_tok} -> {after_tok}");
    let ctx = evs.iter().rev().find_map(|e| match e {
        AgentEvent::Context { view_tokens, history_tokens, .. } => Some((*view_tokens, *history_tokens)),
        _ => None,
    });
    let (view_tok, hist_tok) = ctx.expect("trim refreshes Context");
    assert!(view_tok < hist_tok, "history stays whole on disk while view shrinks: view={view_tok} hist={hist_tok}");

    // The next request actually sends the trimmed view (billing kept, auth dropped).
    r.send(AgentCommand::Submit { text: "Continue billing work".into(), attachments: vec![] });
    r.turn().await;
    let next_req = serde_json::to_string(&client.requests()[calls_before].messages).unwrap();
    assert!(next_req.contains("keep public API"), "m0 must remain in trimmed request");
    assert!(next_req.contains("invoice_tax_rate"), "active topic file must remain");
    assert!(!next_req.contains("check_oauth_token"), "off-topic file should be trimmed out");

    // Explicit `/compact summary` still calls the model summariser even under RACE.
    let before_sum = client.requests().len();
    r.send(AgentCommand::CompactWith { mode: nexo_core::agent::CompactMode::Summary });
    r.until(|e| matches!(e, AgentEvent::Notice { text, .. } if text.starts_with("history compacted:"))).await;
    assert_eq!(client.requests().len(), before_sum + 1, "explicit summary must call the model");
    r.stop().await;
}

#[tokio::test]
async fn compact_with_target_and_drop_tokens_trims_under_race() {
    let d = test_tmpdir().unwrap();
    data_dir();
    for i in 0..4 {
        std::fs::write(d.path().join(format!("f{i}.rs")), format!("fn work_{i}() {{}}\n").repeat(350)).unwrap();
    }
    let client = Scripted::new(vec![
        Reply::Events(call("c0", "read", json!({"path": "f0.rs"}))),
        Reply::Events(text("Read f0.")),
        Reply::Events(call("c1", "read", json!({"path": "f1.rs"}))),
        Reply::Events(text("Read f1.")),
        Reply::Events(call("c2", "read", json!({"path": "f2.rs"}))),
        Reply::Events(text("Read f2.")),
        Reply::Events(call("c3", "read", json!({"path": "f3.rs"}))),
        Reply::Events(text("Read f3.")),
    ]);
    let mut cfg = config(PermissionMode::Auto);
    cfg.context.policy = "curator".into();
    let mut r = start(client.clone(), cfg, None, d.path()).await;
    r.next().await;

    for i in 0..4 {
        r.send(AgentCommand::Submit { text: format!("Inspect f{i}.rs"), attachments: vec![] });
        r.turn().await;
    }
    let calls_before = client.requests().len();

    r.send(AgentCommand::CompactWith { mode: nexo_core::agent::CompactMode::Drop { tokens: 2_000 } });
    let evs = r.until(|e| matches!(e, AgentEvent::Notice { text, .. } if text.starts_with("context trimmed:"))).await;
    assert_eq!(client.requests().len(), calls_before);
    let (b1, a1) = evs
        .iter()
        .find_map(|e| match e {
            AgentEvent::Compacted { before_tokens, after_tokens } => Some((*before_tokens, *after_tokens)),
            _ => None,
        })
        .expect("drop emits Compacted");
    assert!(b1.saturating_sub(a1) >= 2_000, "expected >=2k dropped: {b1} -> {a1}");

    r.send(AgentCommand::CompactWith { mode: nexo_core::agent::CompactMode::Target { tokens: 1_500 } });
    let evs2 = r.until(|e| matches!(e, AgentEvent::Notice { text, .. } if text.starts_with("context trimmed:"))).await;
    let (_, a2) = evs2
        .iter()
        .find_map(|e| match e {
            AgentEvent::Compacted { before_tokens, after_tokens } => Some((*before_tokens, *after_tokens)),
            _ => None,
        })
        .expect("target emits Compacted");
    assert!(a2 < a1, "target trim should shrink further: {a1} -> {a2}");
    r.stop().await;
}

#[tokio::test]
async fn cut_before_switch_and_resume() {
    data_dir();
    let d = test_tmpdir().unwrap();
    let mut saved = nexo_agent::Session::create(d.path(), "mock", "m1").unwrap();
    for i in 0..8 {
        let rule = if i == 2 { "\nNever edit tests/report.rs." } else { "" };
        let rules = if i == 3 {
            (1..=7).map(|j| format!("\nNever edit tests/report{j}.rs.")).collect::<String>()
        } else {
            String::new()
        };
        saved.append(&Message::user(format!("Audit shared module src/main.rs request{i}{rule}{rules}"))).unwrap();
        saved.append(&Message::assistant(format!("answer{i} {}", "shared module details ".repeat(120)))).unwrap();
    }
    let id = saved.id().to_string();
    drop(saved);
    let mut cfg = config(PermissionMode::Auto);
    cfg.context.policy = "curator".into();
    let client = Scripted::new(vec![
        Reply::Events(call("c2", "recall", json!({"message":"m00004"}))),
        Reply::Events(call("c3", "recall", json!({"message":"m00007"}))),
        Reply::Events(text("new answer")),
    ]);
    let mut r = start_with(
        client.clone(),
        cfg.clone(),
        Some(id.clone()),
        d.path(),
        tools().with(Arc::new(nexo_tools::recall::Recall)),
    )
    .await;
    r.until(|e| matches!(e, AgentEvent::ContextMap { .. })).await;
    for i in 0..2 {
        r.send(AgentCommand::CompactWith { mode: nexo_core::agent::CompactMode::Cut });
        let events = r.until(|e| matches!(e, AgentEvent::Notice { .. })).await;
        assert!(notices(&events).iter().any(|n| n.contains(if i == 0 { "Freed" } else { "Nothing to free" })));
        assert_eq!(notices(&events).iter().any(|n| n.contains("1 hidden request has more rules")), i == 0);
        assert!(client.requests().is_empty());
    }
    assert_eq!(nexo_agent::Session::open(&id).unwrap().messages().len(), 16);
    r.stop().await;
    let mut r = start_with(
        client.clone(),
        cfg.clone(),
        Some(id.clone()),
        d.path(),
        tools().with(Arc::new(nexo_tools::recall::Recall)),
    )
    .await;
    r.until(|e| matches!(e, AgentEvent::ContextMap { .. })).await;
    r.send(AgentCommand::Submit { text: "Plan a garden".into(), attachments: vec![] });
    r.turn().await;
    let sent = serde_json::to_string(&client.requests()[0].messages).unwrap();
    assert!(!sent.contains("answer6"));
    assert!(sent.contains("more rules: recall m00007"));
    assert!(!sent.contains("report7.rs"));
    assert!(serde_json::to_string(&client.requests()[2].messages).unwrap().contains("report7.rs"));
    assert!(
        client.requests()[0].system.contains("Never edit tests/report.rs")
            || sent.contains("Never edit tests/report.rs")
    );
    assert!(sent.contains("request0") && sent.contains("request7") && sent.contains("answer7"));
    assert!(serde_json::to_string(&client.requests()[1].messages).unwrap().contains("answer1"));
    drop(r);
    let client = Scripted::new(vec![Reply::Events(text("ok"))]);
    let mut resumed = start(client.clone(), cfg, Some(id), d.path()).await;
    resumed.until(|e| matches!(e, AgentEvent::ContextMap { .. })).await;
    resumed.send(AgentCommand::Submit { text: "continue".into(), attachments: vec![] });
    resumed.turn().await;
    assert!(serde_json::to_string(&client.requests()[0].messages).unwrap().contains("new answer"));
}

#[tokio::test]
async fn cut_requires_race() {
    data_dir();
    for policy in ["plain", "compact", "curator", "race"] {
        let d = test_tmpdir().unwrap();
        let client = Scripted::new(vec![Reply::Events(text("answer")), Reply::Events(text("unexpected"))]);
        let mut cfg = config(PermissionMode::Auto);
        cfg.context.policy = policy.into();
        cfg.context.curator_spec = if policy == "race" { "engine=legacy" } else { "masking=off" }.into();
        let mut r = start(client.clone(), cfg, None, d.path()).await;
        r.next().await;
        r.send(AgentCommand::Submit { text: "question".into(), attachments: vec![] });
        r.turn().await;
        r.send(AgentCommand::CompactWith { mode: nexo_core::agent::CompactMode::Cut });
        let events = r.until(|e| matches!(e, AgentEvent::Notice { .. } | AgentEvent::Compacted { .. })).await;
        assert_eq!(client.requests().len(), 1);
        assert!(notices(&events).iter().any(|n| n.contains("needs RACE")));
    }
}

#[tokio::test]
async fn cut_during_turn() {
    data_dir();
    let d = test_tmpdir().unwrap();
    let client = Scripted::new(vec![Reply::Hang(vec![StreamEvent::TextDelta("half".into())])]);
    let mut r = start(client, config(PermissionMode::Auto), None, d.path()).await;
    r.next().await;
    r.send(AgentCommand::Submit { text: "go".into(), attachments: vec![] });
    r.until(|e| matches!(e, AgentEvent::TextDelta { .. })).await;
    r.send(AgentCommand::CompactWith { mode: nexo_core::agent::CompactMode::Cut });
    let events = r.until(|e| matches!(e, AgentEvent::Notice { .. })).await;
    assert!(notices(&events).iter().any(|n| n.contains("Nothing was cut") && n.contains("type /cut again")));
    r.stop().await;
}

#[tokio::test]
async fn cut_target_already_met() {
    data_dir();
    let d = test_tmpdir().unwrap();
    let mut cfg = config(PermissionMode::Auto);
    cfg.context.policy = "curator".into();
    let client = Scripted::new(vec![Reply::Events(text("one")), Reply::Events(text("two"))]);
    let mut r = start(client, cfg, None, d.path()).await;
    r.next().await;
    for ask in ["first", "second"] {
        r.send(AgentCommand::Submit { text: ask.into(), attachments: vec![] });
        r.turn().await;
    }
    r.send(AgentCommand::CompactWith { mode: nexo_core::agent::CompactMode::CutTarget { tokens: 50_000 } });
    let events = r.until(|e| matches!(e, AgentEvent::Notice { .. })).await;
    assert!(notices(&events).iter().any(|n| n.contains("Already at or below")));
    r.stop().await;
}
