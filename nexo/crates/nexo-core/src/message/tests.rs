use super::*;

#[test]
fn replay_shares_image_data_without_changing_its_json() {
    let wire = r#"{"type":"base64","media_type":"image/png","data":"AA+/AA=="}"#;
    let source: ImageSource = serde_json::from_str(wire).unwrap();
    let copy = source.clone();
    assert_eq!(serde_json::to_string(&copy).unwrap(), wire);
    let ImageSource::Base64 { data, .. } = source else { unreachable!() };
    let ImageSource::Base64 { data: other, .. } = copy else { unreachable!() };
    assert!(Arc::ptr_eq(&data, &other));
}

#[test]
fn token_estimate_counts_characters_and_gives_media_a_nominal_size() {
    let text = |s: &str| estimate_tokens(&[Message::user(s.to_string())]);
    assert_eq!(text(&"é".repeat(400)), text(&"e".repeat(400)), "characters, not bytes");
    let image = |n: usize| {
        let source = ImageSource::Base64 { media_type: "image/png".into(), data: "A".repeat(n).into() };
        estimate_tokens(&[Message::new(Role::User, vec![Part::Image { source }])])
    };
    assert_eq!(image(10), image(4_000_000), "the picture's bytes are not counted");
    assert!(image(10) >= MEDIA_TOKENS);
    let reasoning = |sig: usize| {
        let p = Part::Reasoning { text: "hm".into(), signature: Some("s".repeat(sig)), encrypted: None, model: None };
        estimate_tokens(&[Message::new(Role::Assistant, vec![p]), Message::user("next")])
    };
    assert_eq!(reasoning(1), reasoning(100_000), "opaque signatures of an earlier turn are not counted");
}

#[test]
fn opaque_reasoning_counts_only_after_the_latest_person_message() {
    let think = |n: usize| {
        Message::new(
            Role::Assistant,
            vec![
                Part::Reasoning { text: "hm".into(), signature: None, encrypted: Some("E".repeat(n)), model: None },
                Part::tool_call("c", "read", serde_json::json!({})),
            ],
        )
    };
    let result = || Message::tool_results(vec![Part::tool_result("c", "ok", false)]);
    let turn = |n: usize| vec![Message::user("go"), think(n), result()];
    // one turn: its reasoning is sent back with the call, so it counts
    assert_eq!(estimate_tokens(&turn(4000)) - estimate_tokens(&turn(40)), (4000 - 40) / 4);
    // a second request: the first turn's reasoning is not sent, only the new one is
    let mut two = turn(4000);
    two.push(Message::user("next"));
    two.extend([think(80), result()]);
    let mut two_small = turn(40);
    two_small.push(Message::user("next"));
    two_small.extend([think(80), result()]);
    assert_eq!(estimate_tokens(&two), estimate_tokens(&two_small), "an earlier turn's reasoning is free");
    // a tool result with text next to it is not the person's message
    assert!(!Message::new(Role::User, vec![Part::tool_result("c", "ok", false), Part::text("note")]).is_person());
    // a standalone [background jobs ended] harness notice is not a person turn, while one carrying
    // [the person's message] is
    let job_only = Message::user("[background jobs ended]\n- job 1 done (reported)");
    assert!(!job_only.is_person());
    let job_with_person =
        Message::user(format!("[background jobs ended]\n- job 1 done\n\n{}\nnow continue", crate::agent::PERSON_MARK));
    assert!(job_with_person.is_person());
    assert!(Message::user("x").is_person() && !think(1).is_person() && !result().is_person());
    assert_eq!(latest_person(&two), Some(3));
    let mut with_job = turn(4000);
    with_job.push(job_only);
    assert_eq!(latest_person(&with_job), Some(0));
    with_job[3].content.push(Part::text("<coordination-graph>check a</coordination-graph>"));
    assert_eq!(latest_person(&with_job), Some(0));
    with_job.push(job_with_person);
    assert_eq!(latest_person(&with_job), Some(4));
}

#[test]
fn an_image_in_a_tool_result_costs_the_nominal_size_and_its_bytes_nothing() {
    let result = |parts: Vec<Part>| {
        let r = Part::ToolResult { call_id: "c".into(), name: None, content: parts, is_error: false };
        estimate_tokens(&[Message::new(Role::User, vec![r])])
    };
    // a 1000 by 800 picture: only the header of its data would tell, and the estimate never reads it
    let png = |n: usize| Part::Image {
        source: ImageSource::Base64 { media_type: "image/png".into(), data: "iVBORw0KGgo".repeat(n).into() },
    };
    let bare = result(vec![Part::text("shot")]);
    // the nominal size and the few characters of the block that stands in for the picture
    let rise = |a: u64, b: u64| (MEDIA_TOKENS..MEDIA_TOKENS + 20).contains(&(a - b));
    assert!(rise(result(vec![Part::text("shot"), png(1)]), bare));
    assert_eq!(result(vec![Part::text("shot"), png(50_000)]), result(vec![Part::text("shot"), png(1)]));
    assert!(rise(result(vec![png(1), png(1)]), result(vec![png(1)])), "each image counts");
}

#[test]
fn round_trips_the_messages_api_shape() {
    let m = Message::new(
        Role::Assistant,
        vec![
            Part::Reasoning { text: "hm".into(), signature: Some("sig".into()), encrypted: None, model: None },
            Part::text("I will read it"),
            Part::tool_call("c1", "read", serde_json::json!({"path": "a.rs"})),
        ],
    );
    let j = serde_json::to_value(&m).unwrap();
    assert_eq!(j["role"], "assistant");
    assert_eq!(j["content"][0]["type"], "thinking");
    assert_eq!(j["content"][0]["thinking"], "hm");
    assert_eq!(j["content"][2]["type"], "tool_use");
    assert_eq!(j["content"][2]["input"]["path"], "a.rs");
    let back: Message = serde_json::from_value(j).unwrap();
    assert_eq!(back, m);
}

#[test]
fn reads_string_content_and_string_tool_results() {
    let m: Message = serde_json::from_str(r#"{"role":"user","content":"hi"}"#).unwrap();
    assert_eq!(m.text(), "hi");
    let m: Message =
        serde_json::from_str(r#"{"role":"user","content":[{"type":"tool_result","tool_use_id":"c1","content":"ok"}]}"#)
            .unwrap();
    assert!(m.is_tool_results());
    match &m.content[0] {
        Part::ToolResult { content, is_error, .. } => {
            assert_eq!(result_text(content), "ok");
            assert!(!is_error);
        }
        _ => panic!(),
    }
    let j = serde_json::to_value(&m).unwrap();
    assert!(j["content"][0].get("is_error").is_none(), "false is left out");
}

fn calls(ids: &[&str]) -> Message {
    Message::new(Role::Assistant, ids.iter().map(|i| Part::tool_call(*i, "read", serde_json::json!({}))).collect())
}

fn results(ids: &[&str]) -> Message {
    Message::tool_results(ids.iter().map(|i| Part::tool_result(*i, format!("out {i}"), false)).collect())
}

#[test]
fn a_well_formed_history_comes_back_as_it_is() {
    let ms = vec![
        Message::user("go"),
        calls(&["a", "b"]),
        // results in another order than the calls, and the person's words after them
        Message::new(Role::User, {
            let mut c = results(&["b", "a"]).content.to_vec();
            c.push(Part::text("and then?"));
            c
        }),
        Message::assistant("done"),
    ];
    assert!(is_well_formed(&ms));
    let (out, fixes) = well_formed(ms.clone());
    assert_eq!(out, ms);
    assert!(fixes.is_empty());
    assert!(is_well_formed(&[]) && is_well_formed(&[Message::user("hi")]));
}

#[test]
fn a_call_with_no_result_is_answered_as_one_that_may_have_run() {
    // the session stopped between the calls and their results
    let ms = vec![Message::user("go"), calls(&["a", "b"])];
    let (out, fixes) = well_formed(ms);
    assert!(is_well_formed(&out));
    assert_eq!(out.len(), 3);
    assert!(out[2].is_tool_results());
    assert!(out[2].content.iter().all(|p| matches!(p, Part::ToolResult { is_error: true, content, .. }
        if result_text(content) == NO_RESULT)));
    assert_eq!(fixes.len(), 2, "{fixes:?}");
    // the program can have been killed after the call ran: neither the model nor the person is told it did not
    for said in fixes.iter().map(String::as_str).chain([NO_RESULT]) {
        assert!(said.contains("may have run") && !said.contains("not run"), "{said}");
    }
    // one of two answered, and the next turn already begun
    let ms = vec![calls(&["a", "b"]), results(&["a"]), Message::assistant("so"), Message::user("more")];
    let (out, fixes) = well_formed(ms);
    assert!(is_well_formed(&out));
    assert_eq!(out[1].content.len(), 2);
    assert!(fixes[0].contains("the call b (read) had no result"), "{fixes:?}");
    // a call followed by another assistant message
    let (out, _) = well_formed(vec![calls(&["a"]), Message::assistant("hm")]);
    assert!(is_well_formed(&out) && out.len() == 3 && out[1].is_tool_results());
}

#[test]
fn a_result_away_from_its_call_moves_or_becomes_text() {
    // the person's words came between the call and its result
    let ms = vec![calls(&["a"]), Message::user("wait"), results(&["a"])];
    let (out, fixes) = well_formed(ms);
    assert!(is_well_formed(&out), "{out:?}");
    assert_eq!(out.len(), 2, "the emptied message goes");
    assert!(matches!(&out[1].content[0], Part::ToolResult { call_id, .. } if call_id == "a"));
    assert_eq!(out[1].text(), "wait", "nothing is lost");
    assert!(fixes[0].contains("moved next to its call"), "{fixes:?}");
    // a result with no call before it (its call was left out): text, with the tool's name
    let orphan = Part::ToolResult {
        call_id: "x".into(),
        name: Some("grep".into()),
        content: vec![Part::text("3 matches")],
        is_error: false,
    };
    let ms = vec![Message::user("go"), Message::new(Role::User, vec![orphan]), Message::assistant("ok")];
    let (out, fixes) = well_formed(ms);
    assert!(is_well_formed(&out));
    assert_eq!(out[1].text(), "[output of grep (call x)]\n3 matches");
    assert!(fixes[0].contains("a result of grep had no call"), "{fixes:?}");
    // the same call answered twice: the second answer is text
    let ms = vec![calls(&["a"]), results(&["a", "a"])];
    let (out, fixes) = well_formed(ms);
    assert!(is_well_formed(&out) && out[1].content.len() == 2 && fixes.len() == 1);
}

#[test]
fn orphan_nested_results_keep_images_text_and_error_labels() {
    let image = |url: &str| Part::Image { source: ImageSource::Url { url: url.into() } };
    let nested = Part::ToolResult {
        call_id: "inner".into(),
        name: Some("read".into()),
        is_error: true,
        content: vec![
            Part::text("failed"),
            image("inner"),
            Part::ToolResult {
                call_id: "deep".into(),
                name: None,
                is_error: false,
                content: vec![image("deep"), Part::text("detail")],
            },
        ],
    };
    let orphan = Part::ToolResult {
        call_id: "outer".into(),
        name: Some("batch".into()),
        is_error: false,
        content: vec![Part::text("before"), image("outer"), nested, Part::text("after")],
    };
    let (out, fixes) = well_formed(vec![Message::new(Role::User, vec![orphan])]);
    assert!(is_well_formed(&out));
    assert_eq!(fixes.len(), 1);
    assert_eq!(
        out[0].content,
        vec![
            Part::text("[output of batch (call outer)]\nbefore"),
            image("outer"),
            Part::text("[error of read (call inner)]\nfailed"),
            image("inner"),
            Part::text("[output of a call (call deep)]\n"),
            image("deep"),
            Part::text("detail\n[end result of call deep]\n[end result of call inner]\nafter"),
        ]
    );
}

#[test]
fn orphan_sibling_results_preserve_text_image_association() {
    let image = |url: &str| Part::Image { source: ImageSource::Url { url: url.into() } };
    let result = |id: &str, description: &str| Part::ToolResult {
        call_id: id.into(),
        name: Some("read".into()),
        is_error: false,
        content: vec![Part::text(description), image(id)],
    };
    let outer = Part::ToolResult {
        call_id: "batch".into(),
        name: Some("batch".into()),
        is_error: false,
        content: vec![result("one", "first image"), result("two", "second image")],
    };
    let (out, _) = well_formed(vec![Message::new(Role::User, vec![outer])]);
    assert_eq!(
        out[0].content,
        vec![
            Part::text("[output of batch (call batch)]\n[output of read (call one)]\nfirst image"),
            image("one"),
            Part::text("[end result of call one]\n[output of read (call two)]\nsecond image"),
            image("two"),
            Part::text("[end result of call two]"),
        ]
    );
}

#[test]
fn orphan_outer_ids_and_nested_calls_are_preserved() {
    let nested_args = serde_json::json!({"query": "hello", "options": [1, {"enabled": true}]});
    let result = |id: &str, content| Part::ToolResult {
        call_id: id.into(),
        name: Some("read".into()),
        is_error: false,
        content,
    };
    let nested = Part::ToolCall { id: "nested-id".into(), name: "search".into(), args: nested_args.clone() };
    let (out, _) = well_formed(vec![Message::new(
        Role::User,
        vec![
            result("first", vec![Part::text("before"), nested, Part::text("after")]),
            result("second", vec![Part::text("other")]),
        ],
    )]);
    assert!(is_well_formed(&out));
    assert_eq!(out[0].text(), format!(
        "[output of read (call first)]\nbefore\n[call nested-id (search) with args {nested_args}]\nafter\n\n[output of read (call second)]\nother"
    ));
}

#[test]
fn reasoning_model_is_optional_and_not_written_when_absent() {
    let old = r#"{"type":"thinking","thinking":"hm","signature":"s"}"#;
    let p: Part = serde_json::from_str(old).unwrap();
    assert_eq!(p, Part::Reasoning { text: "hm".into(), signature: Some("s".into()), encrypted: None, model: None });
    assert_eq!(serde_json::to_string(&p).unwrap(), old);
    let r: Part = serde_json::from_str(r#"{"type":"redacted_thinking","data":"d"}"#).unwrap();
    assert_eq!(serde_json::to_string(&r).unwrap(), r#"{"type":"redacted_thinking","data":"d"}"#);

    let tagged = Part::Reasoning { text: "hm".into(), signature: None, encrypted: None, model: Some("m1".into()) };
    let back: Part = serde_json::from_str(&serde_json::to_string(&tagged).unwrap()).unwrap();
    assert_eq!(back, tagged);
    let tagged = Part::RedactedReasoning { data: "d".into(), model: Some("m1".into()) };
    let back: Part = serde_json::from_str(&serde_json::to_string(&tagged).unwrap()).unwrap();
    assert_eq!(back, tagged);
    assert!(tagged.is_foreign_reasoning("m2") && !tagged.is_foreign_reasoning("m1"));
    assert!(!r.is_foreign_reasoning("m2"));
}
