use super::*;
use crate::parse::Feed;
use nexo_core::{ErrorKind, FinishReason, Message, Part, ReasoningConfig, Role, StreamEvent, Usage};

const CALL_OPEN: [&str; 3] = [
    r#"{"type":"response.created","response":{"id":"r"}}"#,
    r#"{"type":"response.output_item.added","output_index":0,"item":{"type":"function_call","call_id":"c1","name":"read"}}"#,
    r#"{"type":"response.function_call_arguments.delta","output_index":0,"delta":"{\"pa"}"#,
];

#[test]
fn an_error_drops_open_tool_calls_instead_of_closing_them() {
    for err in [
        r#"{"type":"error","code":"server_error","message":"boom"}"#,
        r#"{"type":"response.failed","response":{"id":"r","error":{"code":"server_error","message":"boom"}}}"#,
    ] {
        let mut p = ResponsesParser::default();
        let mut evs: Vec<StreamEvent> = CALL_OPEN.iter().flat_map(|d| p.feed(d)).collect();
        evs.extend(p.feed(err));
        evs.extend(p.finish());
        assert!(!evs.iter().any(|e| matches!(e, StreamEvent::ToolCallEnd { .. })), "{evs:?}");
        assert!(matches!(evs.last(), Some(StreamEvent::Error(_))), "{evs:?}");
    }
}

#[test]
fn a_clean_end_inside_a_tool_call_is_a_truncation_error() {
    let mut p = ResponsesParser::default();
    let mut evs: Vec<StreamEvent> = CALL_OPEN.iter().flat_map(|d| p.feed(d)).collect();
    evs.extend(p.finish());
    assert!(!evs.iter().any(|e| matches!(e, StreamEvent::ToolCallEnd { .. } | StreamEvent::Finish(_))), "{evs:?}");
    assert!(matches!(evs.last(), Some(StreamEvent::Error(e)) if e.message.contains("truncated")), "{evs:?}");
}

#[test]
fn a_mid_stream_context_error_without_a_number_is_the_context_kind() {
    let mut p = ResponsesParser::default();
    let evs = p.feed(r#"{"type":"response.failed","response":{"id":"r","error":{"code":"context_length_exceeded","message":"Your input exceeds the context window of this model."}}}"#);
    assert!(matches!(&evs[0], StreamEvent::Error(e) if e.kind == ErrorKind::ContextLength), "{evs:?}");
}

#[test]
fn a_failed_response_and_a_cut_stream_are_errors() {
    let mut p = ResponsesParser::default();
    let evs = p.feed(r#"{"type":"response.failed","response":{"id":"r","status":"failed","error":{"code":"rate_limit_exceeded","message":"slow down"}}}"#);
    assert!(matches!(&evs[0], StreamEvent::Error(e) if e.kind == ErrorKind::RateLimit), "{evs:?}");
    let mut p = ResponsesParser::default();
    p.feed(r#"{"type":"response.created","response":{"id":"r"}}"#);
    assert!(matches!(&p.finish()[0], StreamEvent::Error(e) if e.kind == ErrorKind::Network));
    let mut p = ResponsesParser::default();
    p.feed(r#"{"type":"response.created","response":{"id":"r"}}"#);
    p.feed(r#"{"type":"response.output_text.delta","delta":"hi"}"#);
    // text with no `response.completed` is a connection that closed early, not a finished reply
    assert!(matches!(&p.finish()[0], StreamEvent::Error(e) if e.kind == ErrorKind::Network), "truncated");
    let mut p = ResponsesParser::default();
    p.feed(r#"{"type":"response.created","response":{"id":"r"}}"#);
    p.feed(r#"{"type":"response.output_text.delta","delta":"hi"}"#);
    p.feed(r#"{"type":"response.completed","response":{"id":"r","status":"completed"}}"#);
    assert!(p.finish().is_empty(), "a completed response ends cleanly");
}

#[test]
fn a_garbled_line_is_skipped_and_the_next_event_still_parses() {
    let mut p = ResponsesParser::default();
    assert!(p.feed("<<not json>>").is_empty());
    assert!(p.feed(": keep-alive").is_empty());
    let evs = p.feed(r#"{"type":"response.output_text.delta","delta":"hi"}"#);
    assert!(evs.contains(&StreamEvent::TextDelta("hi".into())), "{evs:?}");
}

#[test]
fn body_uses_items_and_echoes_only_opaque_reasoning() {
    let mut req = ModelRequest::new(
        "gpt-5",
        "sys",
        vec![
            Message::user("hi"),
            Message::new(
                Role::Assistant,
                vec![
                    Part::Reasoning {
                        text: "visible".into(),
                        signature: Some("rs_1".into()),
                        encrypted: Some("ENC".into()),
                        model: None,
                    },
                    Part::tool_call("call_1", "read", json!({"path": "a"})),
                ],
            ),
            Message::tool_results(vec![Part::tool_result("call_1", "text", false)]),
        ],
    );
    req.reasoning = Some(ReasoningConfig::Effort(nexo_core::Effort::High));
    let b = OpenAiResponses::body(&ProviderConfig::new(ID, "https://api.openai.com/v1", None), &req);
    assert_eq!(b["instructions"], "sys");
    assert_eq!(b["store"], false);
    assert_eq!(b["input"][0]["type"], "message");
    assert_eq!(b["input"][0]["content"][0]["type"], "input_text");
    assert_eq!(b["input"][1], json!({"type": "reasoning", "id": "rs_1", "encrypted_content": "ENC", "summary": []}));
    assert_eq!(b["input"][2]["type"], "function_call");
    assert_eq!(b["input"][2]["call_id"], "call_1");
    assert_eq!(b["input"][3], json!({"type": "function_call_output", "call_id": "call_1", "output": "text"}));
    assert_eq!(b["reasoning"]["effort"], "high");
    assert_eq!(b["include"][0], "reasoning.encrypted_content");
    assert_eq!(b["max_output_tokens"], 8192);
}

fn with_session(id: &str) -> ModelRequest {
    let mut req = ModelRequest::new("gpt-5", "sys", vec![Message::user("hi")]);
    req.session_id = Some(id.into());
    req
}

#[test]
fn the_cache_key_is_the_session_id_stable_within_a_session_and_apart_between_sessions() {
    let cfg = ProviderConfig::new(ID, "https://api.openai.com/v1", None);
    let mut a = with_session("20261107-101500-aaaa");
    let first = OpenAiResponses::body(&cfg, &a);
    a.messages.push(Message::user("and then"));
    let second = OpenAiResponses::body(&cfg, &a);
    assert_eq!(first["prompt_cache_key"], "20261107-101500-aaaa");
    assert_eq!(first["prompt_cache_key"], second["prompt_cache_key"]);
    let other = OpenAiResponses::body(&cfg, &with_session("20261107-101500-bbbb"));
    assert_ne!(first["prompt_cache_key"], other["prompt_cache_key"]);
    let none = OpenAiResponses::body(&cfg, &ModelRequest::new("gpt-5", "sys", vec![]));
    assert!(none.get("prompt_cache_key").is_none());
    let mut off = cfg.clone();
    off.extra.insert("prompt_cache_key".into(), toml::Value::Boolean(false));
    assert!(OpenAiResponses::body(&off, &a).get("prompt_cache_key").is_none());
    // a third-party server on this protocol gets the field only when its config asks for it
    let mut router = ProviderConfig::new(ID, "https://router.example.com/v1", None);
    assert!(OpenAiResponses::body(&router, &a).get("prompt_cache_key").is_none());
    router.extra.insert("prompt_cache_key".into(), toml::Value::Boolean(true));
    assert_eq!(OpenAiResponses::body(&router, &a)["prompt_cache_key"], "20261107-101500-aaaa");
}

#[test]
fn a_chatgpt_login_sends_the_session_headers_codex_sends() {
    let mut cfg = ProviderConfig::new(ID, "https://chatgpt.com/backend-api/codex", None);
    cfg.login = Some("codex".into());
    let h = OpenAiResponses::request_headers(&cfg, Some("tok"), &with_session("s-1"));
    for name in ["session_id", "session-id", "thread-id", "x-client-request-id"] {
        assert_eq!(h[name], "s-1", "{name}");
    }
    let h2 = OpenAiResponses::request_headers(&cfg, Some("tok"), &with_session("s-2"));
    assert_ne!(h["session_id"], h2["session_id"]);
    assert_ne!(h["session-id"], h2["session-id"]);
    // a config header wins, and a provider that is not a ChatGPT login gets none
    cfg.headers.insert("session-id".into(), "mine".into());
    cfg.headers.insert("session_id".into(), "mine_u".into());
    let overridden = OpenAiResponses::request_headers(&cfg, None, &with_session("s-1"));
    assert_eq!(overridden["session-id"], "mine");
    assert_eq!(overridden["session_id"], "mine_u");
    let plain = ProviderConfig::new(ID, "https://api.openai.com/v1", None);
    assert!(OpenAiResponses::request_headers(&plain, None, &with_session("s-1")).get("session-id").is_none());
    assert!(OpenAiResponses::request_headers(&plain, None, &with_session("s-1")).get("session_id").is_none());
}

#[tokio::test]
async fn chatgpt_login_captures_and_echoes_sticky_turn_state_per_session() {
    use futures::StreamExt;
    let server = httpmock::MockServer::start_async().await;
    let sse = "event: response.completed\ndata: {\"type\":\"response.completed\",\"response\":{\"usage\":{\"input_tokens\":10,\"output_tokens\":2}}}\n\n";
    let first = server
        .mock_async(|when, then| {
            when.method(httpmock::Method::POST)
                .path("/responses")
                .header("session_id", "sticky-sess-a")
                .header_missing("x-codex-turn-state");
            then.status(200)
                .header("content-type", "text/event-stream")
                .header("x-codex-turn-state", "ts-token-1")
                .body(sse);
        })
        .await;
    let second = server
        .mock_async(|when, then| {
            when.method(httpmock::Method::POST)
                .path("/responses")
                .header("session_id", "sticky-sess-a")
                .header("x-codex-turn-state", "ts-token-1");
            then.status(200)
                .header("content-type", "text/event-stream")
                .header("x-codex-turn-state", "ts-token-2")
                .body(sse);
        })
        .await;
    let mut cfg = ProviderConfig::new(ID, &server.base_url(), None);
    cfg.login = Some("codex".into());
    cfg.extra.insert("versionless".into(), toml::Value::Boolean(true));
    let req_a = with_session("sticky-sess-a");
    let mut stream = OpenAiResponses.stream(&cfg, Some("tok"), &req_a).await.unwrap();
    while stream.next().await.is_some() {}
    first.assert_async().await;
    // Different session does not inherit sticky-sess-a's turn state.
    assert!(OpenAiResponses::request_headers(&cfg, Some("tok"), &with_session("sticky-sess-b"))
        .get("x-codex-turn-state")
        .is_none());
    // Same session echoes ts-token-1 and updates to ts-token-2.
    let mut stream = OpenAiResponses.stream(&cfg, Some("tok"), &req_a).await.unwrap();
    while stream.next().await.is_some() {}
    second.assert_async().await;
    assert_eq!(OpenAiResponses::request_headers(&cfg, Some("tok"), &req_a)["x-codex-turn-state"], "ts-token-2");
}

#[test]
fn parses_typed_events() {
    let data = [
        r#"{"type":"response.created","response":{"id":"resp_1","model":"gpt-5"}}"#,
        r#"{"type":"response.output_item.added","output_index":0,"item":{"type":"reasoning","id":"rs_1"}}"#,
        r#"{"type":"response.reasoning_summary_text.delta","delta":"hm"}"#,
        r#"{"type":"response.output_item.done","output_index":0,"item":{"type":"reasoning","id":"rs_1","encrypted_content":"ENC"}}"#,
        r#"{"type":"response.output_text.delta","delta":"Hello"}"#,
        r#"{"type":"response.output_item.added","output_index":2,"item":{"type":"function_call","call_id":"call_9","name":"bash"}}"#,
        r#"{"type":"response.function_call_arguments.delta","output_index":2,"delta":"{\"command\":"}"#,
        r#"{"type":"response.function_call_arguments.delta","output_index":2,"delta":"\"ls\"}"}"#,
        r#"{"type":"response.function_call_arguments.done","output_index":2,"arguments":"{\"command\":\"ls\"}"}"#,
        r#"{"type":"response.completed","response":{"id":"resp_1","status":"completed","usage":{"input_tokens":50,"output_tokens":9,"input_tokens_details":{"cached_tokens":20},"output_tokens_details":{"reasoning_tokens":4}}}}"#,
    ];
    let mut p = ResponsesParser::default();
    let evs: Vec<StreamEvent> = data.iter().flat_map(|d| p.feed(d)).collect();
    assert_eq!(evs[0], StreamEvent::Start { response_id: Some("resp_1".into()), model: Some("gpt-5".into()) });
    assert_eq!(evs[1], StreamEvent::ReasoningDelta("hm".into()));
    assert_eq!(evs[2], StreamEvent::ReasoningMeta { signature: Some("rs_1".into()), encrypted: Some("ENC".into()) });
    assert_eq!(evs[3], StreamEvent::TextDelta("Hello".into()));
    assert_eq!(evs[4], StreamEvent::ToolCallStart { id: "call_9".into(), name: "bash".into() });
    assert_eq!(
        evs[7],
        StreamEvent::ToolCallEnd { id: "call_9".into(), name: "bash".into(), args: json!({"command": "ls"}) }
    );
    assert_eq!(
        evs[8],
        StreamEvent::Usage(Usage {
            input: 30,
            output: 9,
            cache_read: 20,
            cache_write: 0,
            cache_write_1h: 0,
            transformations: 0,
            reasoning: 4
        })
    );
    assert_eq!(evs[9], StreamEvent::Finish(FinishReason::ToolUse));
}

#[test]
fn cache_writes_are_part_of_input_and_paid_once_at_the_write_price() {
    let mut details = json!({"input_tokens": 12000, "input_tokens_details": {"cached_tokens": 4000}});
    let plain = usage(&details);
    assert_eq!((plain.input, plain.cache_read, plain.cache_write), (8000, 4000, 0));
    details["input_tokens_details"]["cache_write_tokens"] = json!(7000);
    let u = usage(&details);
    assert_eq!((u.input, u.cache_read, u.cache_write), (1000, 4000, 7000));
    assert_eq!(u.total_input(), 12000);
    let price = nexo_core::Pricing { input: 2.0, cache_read: 0.1, cache_write: 2.5, ..Default::default() };
    assert!((price.cost(&u) - 0.0199).abs() < 1e-12);
}

#[test]
fn encrypted_reasoning_of_another_model_is_not_echoed() {
    let history = |made_by: &str| {
        vec![
            Message::user("hi"),
            Message::new(
                Role::Assistant,
                vec![
                    Part::Reasoning {
                        text: "v".into(),
                        signature: Some("rs_1".into()),
                        encrypted: Some("ENC".into()),
                        model: Some(made_by.into()),
                    },
                    Part::text("answer"),
                ],
            ),
        ]
    };
    let cfg = ProviderConfig::new(ID, "https://api.openai.com/v1", None);
    let same = OpenAiResponses::body(&cfg, &ModelRequest::new("gpt-a", "", history("gpt-a")));
    assert!(same["input"].to_string().contains("encrypted_content"));
    let other = OpenAiResponses::body(&cfg, &ModelRequest::new("gpt-b", "", history("gpt-a")));
    let text = other["input"].to_string();
    assert!(!text.contains("encrypted_content") && !text.contains("rs_1"), "{text}");
    assert!(text.contains("answer"));
}

fn think(id: &str) -> Part {
    Part::Reasoning {
        text: "visible".into(),
        signature: Some(id.into()),
        encrypted: Some(format!("ENC-{id}")),
        model: None,
    }
}

fn two_person_requests() -> Vec<Message> {
    vec![
        Message::user("first"),
        Message::new(Role::Assistant, vec![think("rs_old"), Part::tool_call("c1", "read", json!({"path": "a"}))]),
        Message::tool_results(vec![Part::tool_result("c1", "one", false)]),
        Message::new(Role::Assistant, vec![think("rs_old2"), Part::text("done")]),
        Message::user("second"),
        Message::new(Role::Assistant, vec![think("rs_new"), Part::tool_call("c2", "read", json!({"path": "b"}))]),
        Message::tool_results(vec![Part::tool_result("c2", "two", false)]),
        Message::new(Role::Assistant, vec![think("rs_new2"), Part::tool_call("c3", "read", json!({"path": "c"}))]),
        Message::tool_results(vec![Part::tool_result("c3", "three", false)]),
    ]
}

fn kinds(b: &Value) -> Vec<String> {
    b["input"]
        .as_array()
        .unwrap()
        .iter()
        .map(|v| match v["type"].as_str().unwrap() {
            "reasoning" => format!("reasoning:{}", v["id"].as_str().unwrap_or("")),
            "function_call" => format!("call:{}", v["call_id"].as_str().unwrap()),
            t => t.to_string(),
        })
        .collect()
}

#[test]
fn reasoning_before_the_latest_person_message_is_not_sent_and_the_current_turns_stays_in_order() {
    let cfg = ProviderConfig::new(ID, "https://api.openai.com/v1", None);
    let b = OpenAiResponses::body(&cfg, &ModelRequest::new("gpt-5", "", two_person_requests()));
    assert_eq!(
        kinds(&b),
        [
            "message",
            "call:c1",
            "function_call_output",
            "message",
            "message",
            "reasoning:rs_new",
            "call:c2",
            "function_call_output",
            "reasoning:rs_new2",
            "call:c3",
            "function_call_output"
        ]
    );
    let text = b["input"].to_string();
    assert!(!text.contains("rs_old") && !text.contains("ENC-rs_old"), "{text}");
    // a first request has only its own turn: everything stays
    let first = OpenAiResponses::body(&cfg, &ModelRequest::new("gpt-5", "", two_person_requests()[..3].to_vec()));
    assert_eq!(kinds(&first), ["message", "reasoning:rs_old", "call:c1", "function_call_output"]);
    // a standalone [background jobs ended] notice mid-turn does not start a new person turn or strip prior reasoning
    let mut mid_turn = two_person_requests()[..3].to_vec();
    mid_turn.push(Message::user("[background jobs ended]\n- job 1 sub-agent \"audit\" done (reported)"));
    mid_turn.push(Message::new(
        Role::Assistant,
        vec![think("rs_mid"), Part::tool_call("c2", "read", json!({"path": "b"}))],
    ));
    mid_turn.push(Message::tool_results(vec![Part::tool_result("c2", "two", false)]));
    let after_job = OpenAiResponses::body(&cfg, &ModelRequest::new("gpt-5", "", mid_turn));
    assert_eq!(
        kinds(&after_job),
        [
            "message",
            "reasoning:rs_old",
            "call:c1",
            "function_call_output",
            "message",
            "reasoning:rs_mid",
            "call:c2",
            "function_call_output"
        ]
    );
    assert_eq!(
        after_job["input"].as_array().unwrap()[..4],
        first["input"].as_array().unwrap()[..4],
        "wire prefix before job report stays byte-identical"
    );
}

#[test]
fn reasoning_survives_a_job_notice_with_a_pinned_graph_and_a_task_list() {
    let cfg = ProviderConfig::new(ID, "https://api.openai.com/v1", None);
    let mut req = ModelRequest::new("gpt-5", "", two_person_requests()[..3].to_vec());
    let first = OpenAiResponses::body(&cfg, &req);
    req.messages.push(Message::new(
        Role::User,
        vec![
            Part::text("[background jobs ended]\n- job 1 done"),
            Part::text("<coordination-graph>check a</coordination-graph>"),
            Part::text("<todo-list>check b</todo-list>"),
        ],
    ));
    req.trailing_ephemeral = 1;
    let during = OpenAiResponses::body(&cfg, &req);
    assert_eq!(during["input"].as_array().unwrap()[..4], first["input"].as_array().unwrap()[..]);
    // The graph stays on the notice when the next call replaces the task list.
    req.messages[3].content.pop();
    req.trailing_ephemeral = 0;
    req.messages.extend_from_slice(&two_person_requests()[5..7]);
    let after = OpenAiResponses::body(&cfg, &req);
    assert_eq!(after["input"].as_array().unwrap()[..4], first["input"].as_array().unwrap()[..]);
    assert_eq!(after["input"][4]["content"].as_array().unwrap().len(), 2);
    assert_eq!(after["input"][5]["id"], "rs_new");
}

#[test]
fn a_reasoning_item_is_never_sent_without_the_item_it_led_to() {
    let cfg = ProviderConfig::new(ID, "https://api.openai.com/v1", None);
    // the call its reasoning led to was cut from the view: the reasoning goes with it
    let cut = vec![
        Message::user("go"),
        Message::new(Role::Assistant, vec![think("rs_a"), Part::text("")]),
        Message::new(Role::Assistant, vec![think("rs_b"), Part::text("then this")]),
        Message::new(Role::Assistant, vec![think("rs_c")]),
    ];
    let b = OpenAiResponses::body(&cfg, &ModelRequest::new("gpt-5", "", cut));
    assert_eq!(kinds(&b), ["message", "reasoning:rs_b", "message"]);
    // the reasoning of a call is left out by the curator: the call goes alone, with no id naming it
    let alone = vec![
        Message::user("go"),
        Message::new(Role::Assistant, vec![Part::tool_call("c1", "read", json!({}))]),
        Message::tool_results(vec![Part::tool_result("c1", "ok", false)]),
    ];
    let b = OpenAiResponses::body(&cfg, &ModelRequest::new("gpt-5", "", alone));
    assert_eq!(kinds(&b), ["message", "call:c1", "function_call_output"]);
    assert!(b["input"][1].get("id").is_none());
    // a reasoning item of another model is dropped as before, and the pairing sees it gone
    let foreign = vec![
        Message::user("go"),
        Message::new(
            Role::Assistant,
            vec![
                Part::Reasoning {
                    text: "v".into(),
                    signature: Some("rs_f".into()),
                    encrypted: Some("E".into()),
                    model: Some("other".into()),
                },
                Part::text("answer"),
            ],
        ),
    ];
    let b = OpenAiResponses::body(&cfg, &ModelRequest::new("gpt-5", "", foreign));
    assert_eq!(kinds(&b), ["message", "message"]);
}

#[test]
fn a_picture_in_a_tool_result_is_an_input_image_in_its_output() {
    let req = ModelRequest::new(
        "gpt-5",
        "sys",
        vec![
            Message::new(Role::Assistant, vec![Part::tool_call("c1", "read", json!({"path": "n.png"}))]),
            Message::tool_results(vec![Part::ToolResult {
                call_id: "c1".into(),
                name: Some("read".into()),
                content: vec![
                    Part::text("n.png: PNG image"),
                    Part::Image {
                        source: nexo_core::message::ImageSource::Base64 {
                            media_type: "image/png".into(),
                            data: "AAAA".to_owned().into(),
                        },
                    },
                ],
                is_error: false,
            }]),
        ],
    );
    let b = OpenAiResponses::body(&ProviderConfig::new(ID, "https://api.openai.com/v1", None), &req);
    assert_eq!(
        b["input"][1],
        json!({"type": "function_call_output", "call_id": "c1", "output": [
            {"type": "input_text", "text": "n.png: PNG image"},
            {"type": "input_image", "image_url": "data:image/png;base64,AAAA"}
        ]})
    );
}

#[test]
fn tool_result_interleaving_and_text_only_contract() {
    use nexo_core::message::ImageSource;
    let image = |url: &str| Part::Image { source: ImageSource::Url { url: url.into() } };
    let result =
        |call_id: &str, content, is_error| Part::ToolResult { call_id: call_id.into(), name: None, content, is_error };
    let req = ModelRequest::new(
        "gpt-5",
        "",
        vec![
            Message::new(
                Role::Assistant,
                vec![Part::tool_call("c1", "read", json!({})), Part::tool_call("c2", "read", json!({}))],
            ),
            Message::tool_results(vec![
                result(
                    "c1",
                    vec![
                        Part::text("first"),
                        image("https://example.invalid/a.png"),
                        Part::text("second"),
                        image("https://example.invalid/b.png"),
                        Part::text("last"),
                    ],
                    true,
                ),
                result("c2", vec![Part::text("one"), Part::text("two")], true),
            ]),
        ],
    );
    let body = OpenAiResponses::body(&ProviderConfig::new(ID, "https://api.openai.com/v1", None), &req);
    assert_eq!(
        body["input"][2],
        json!({"type": "function_call_output", "call_id": "c1", "output": [
            {"type": "input_text", "text": "Error: first"},
            {"type": "input_image", "image_url": "https://example.invalid/a.png"},
            {"type": "input_text", "text": "second"},
            {"type": "input_image", "image_url": "https://example.invalid/b.png"},
            {"type": "input_text", "text": "last"}
        ]})
    );
    assert_eq!(body["input"][3], json!({"type": "function_call_output", "call_id": "c2", "output": "Error: one\ntwo"}));
}

#[test]
fn pin_a_tool_call_split_over_chunks_ends_with_the_joined_arguments() {
    let mut p = ResponsesParser::default();
    let mut evs: Vec<StreamEvent> = CALL_OPEN.iter().flat_map(|d| p.feed(d)).collect();
    evs.extend(p.feed(r#"{"type":"response.function_call_arguments.delta","output_index":0,"delta":"th\":\"a\"}"}"#));
    evs.extend(p.feed(r#"{"type":"response.completed","response":{"id":"r"}}"#));
    assert_eq!(
        &evs[1..],
        &[
            StreamEvent::ToolCallStart { id: "c1".into(), name: "read".into() },
            StreamEvent::ToolCallDelta { id: "c1".into(), partial_json: "{\"pa".into() },
            StreamEvent::ToolCallDelta { id: "c1".into(), partial_json: "th\":\"a\"}".into() },
            StreamEvent::ToolCallEnd { id: "c1".into(), name: "read".into(), args: json!({"path": "a"}) },
            StreamEvent::Finish(FinishReason::ToolUse),
        ]
    );
}

#[test]
fn pin_a_call_without_arguments_or_id_ends_with_empty_object_args() {
    let mut p = ResponsesParser::default();
    let mut evs =
        p.feed(r#"{"type":"response.output_item.added","output_index":0,"item":{"type":"function_call","name":"ls"}}"#);
    evs.extend(p.feed(r#"{"type":"response.completed","response":{"id":"r"}}"#));
    assert_eq!(
        &evs[..2],
        &[
            StreamEvent::ToolCallStart { id: "".into(), name: "ls".into() },
            StreamEvent::ToolCallEnd { id: "".into(), name: "ls".into(), args: json!({}) },
        ]
    );
}

#[test]
fn pin_a_transport_failure_drops_open_calls_and_reports_the_cut_once() {
    let mut p = ResponsesParser::default();
    let _: Vec<StreamEvent> = CALL_OPEN.iter().flat_map(|d| p.feed(d)).collect();
    let evs = p.fail("reset".into());
    assert_eq!(evs.len(), 1, "{evs:?}");
    assert!(
        matches!(&evs[0], StreamEvent::Error(e) if e.kind == ErrorKind::Network && e.message == "stream cut: reset")
    );
    assert!(p.fail("again".into()).is_empty(), "once");
    assert!(p.finish().is_empty(), "the open call was dropped, nothing more at the end");
}

#[test]
fn pin_a_transport_failure_after_the_finish_says_nothing() {
    let mut p = ResponsesParser::default();
    p.feed(r#"{"type":"response.created","response":{"id":"r"}}"#);
    p.feed(r#"{"type":"response.completed","response":{"id":"r"}}"#);
    assert!(p.fail("late".into()).is_empty());
}

#[test]
fn pin_an_error_body_is_shown_as_type_and_message() {
    let mut p = ResponsesParser::default();
    let evs = p.feed(r#"{"error":{"type":"rate_limit_error","message":"slow down"}}"#);
    assert!(
        matches!(&evs[..], [StreamEvent::Error(e)] if e.kind == ErrorKind::RateLimit && e.message == "rate_limit_error: slow down"),
        "{evs:?}"
    );
    let mut p = ResponsesParser::default();
    let evs = p.feed(r#"{"error":{"code":"server_error","message":"boom"}}"#);
    assert!(
        matches!(&evs[..], [StreamEvent::Error(e)] if e.kind == ErrorKind::Server && e.message == "server_error: boom"),
        "{evs:?}"
    );
}

fn text_of(evs: &[StreamEvent]) -> String {
    evs.iter().filter_map(|e| if let StreamEvent::TextDelta(t) = e { Some(t.as_str()) } else { None }).collect()
}

#[test]
fn a_message_that_arrives_whole_without_text_deltas_is_not_an_empty_turn() {
    let data = [
        r#"{"type":"response.created","response":{"id":"r"}}"#,
        r#"{"type":"response.output_item.added","output_index":0,"item":{"id":"msg_1","type":"message","content":[]}}"#,
        r#"{"type":"response.output_item.done","output_index":0,"item":{"id":"msg_1","type":"message","content":[{"type":"output_text","text":"All "},{"type":"output_text","text":"done."}]}}"#,
        r#"{"type":"response.completed","response":{"id":"r"}}"#,
    ];
    let mut p = ResponsesParser::default();
    let evs: Vec<StreamEvent> = data.iter().flat_map(|d| p.feed(d)).collect();
    assert_eq!(text_of(&evs), "All done.");
    assert_eq!(evs.last(), Some(&StreamEvent::Finish(FinishReason::Stop)));
}

#[test]
fn a_refusal_that_arrives_whole_is_shown_like_text() {
    let mut p = ResponsesParser::default();
    let evs = p.feed(r#"{"type":"response.output_item.done","output_index":0,"item":{"type":"message","content":[{"type":"refusal","refusal":"I cannot help with that."}]}}"#);
    assert_eq!(evs, vec![StreamEvent::TextDelta("I cannot help with that.".into())]);
}

#[test]
fn a_message_streamed_as_deltas_is_not_emitted_again_when_its_item_is_done() {
    let data = [
        r#"{"type":"response.output_text.delta","output_index":1,"delta":"Hel"}"#,
        r#"{"type":"response.output_text.delta","output_index":1,"delta":"lo"}"#,
        r#"{"type":"response.output_item.done","output_index":1,"item":{"type":"message","content":[{"type":"output_text","text":"Hello"}]}}"#,
        // another message item, whose text did not stream, still counts
        r#"{"type":"response.output_item.done","output_index":2,"item":{"type":"message","content":[{"type":"output_text","text":" again"}]}}"#,
    ];
    let mut p = ResponsesParser::default();
    let evs: Vec<StreamEvent> = data.iter().flat_map(|d| p.feed(d)).collect();
    assert_eq!(text_of(&evs), "Hello again");
}

#[test]
fn two_reasoning_summary_parts_are_joined_by_one_newline() {
    let data = [
        r#"{"type":"response.output_item.added","output_index":0,"item":{"id":"rs_1","type":"reasoning"}}"#,
        r#"{"type":"response.reasoning_summary_part.added","output_index":0,"summary_index":0,"part":{"type":"summary_text","text":""}}"#,
        r#"{"type":"response.reasoning_summary_text.delta","output_index":0,"summary_index":0,"delta":"First"}"#,
        r#"{"type":"response.reasoning_summary_text.done","output_index":0,"summary_index":0,"text":"First"}"#,
        r#"{"type":"response.reasoning_summary_part.done","output_index":0,"summary_index":0,"part":{"type":"summary_text","text":"First"}}"#,
        r#"{"type":"response.reasoning_summary_part.added","output_index":0,"summary_index":1,"part":{"type":"summary_text","text":""}}"#,
        r#"{"type":"response.reasoning_summary_text.delta","output_index":0,"summary_index":1,"delta":"Second"}"#,
        r#"{"type":"response.reasoning_summary_text.done","output_index":0,"summary_index":1,"text":"Second"}"#,
        r#"{"type":"response.reasoning_summary_part.done","output_index":0,"summary_index":1,"part":{"type":"summary_text","text":"Second"}}"#,
    ];
    let mut p = ResponsesParser::default();
    let evs: Vec<StreamEvent> = data.iter().flat_map(|d| p.feed(d)).collect();
    let shown: String = evs
        .iter()
        .filter_map(|e| if let StreamEvent::ReasoningDelta(t) = e { Some(t.as_str()) } else { None })
        .collect();
    assert_eq!(shown, "First\nSecond");
}

fn reasoning_shown(data: &[&str]) -> String {
    let mut p = ResponsesParser::default();
    let evs: Vec<StreamEvent> = data.iter().flat_map(|d| p.feed(d)).collect();
    evs.iter().filter_map(|e| if let StreamEvent::ReasoningDelta(t) = e { Some(t.as_str()) } else { None }).collect()
}

#[test]
fn two_reasoning_items_are_not_run_together_because_each_starts_at_summary_index_zero() {
    let shown = reasoning_shown(&[
        r#"{"type":"response.output_item.added","output_index":0,"item":{"id":"rs_1","type":"reasoning"}}"#,
        r#"{"type":"response.reasoning_summary_part.added","output_index":0,"summary_index":0}"#,
        r#"{"type":"response.reasoning_summary_text.delta","output_index":0,"summary_index":0,"delta":"First"}"#,
        r#"{"type":"response.reasoning_summary_text.done","output_index":0,"summary_index":0,"text":"First"}"#,
        r#"{"type":"response.output_item.added","output_index":1,"item":{"id":"rs_2","type":"reasoning"}}"#,
        r#"{"type":"response.reasoning_summary_part.added","output_index":1,"summary_index":0}"#,
        r#"{"type":"response.reasoning_summary_text.delta","output_index":1,"summary_index":0,"delta":"Second"}"#,
        r#"{"type":"response.reasoning_summary_text.done","output_index":1,"summary_index":0,"text":"Second"}"#,
    ]);
    assert_eq!(shown, "First\nSecond");
}

#[test]
fn reasoning_parts_are_split_even_when_the_server_sends_no_part_events() {
    let shown = reasoning_shown(&[
        r#"{"type":"response.reasoning_summary_text.delta","output_index":0,"summary_index":0,"delta":"First"}"#,
        r#"{"type":"response.reasoning_summary_text.done","output_index":0,"summary_index":0,"text":"First"}"#,
        r#"{"type":"response.reasoning_summary_text.delta","output_index":0,"summary_index":1,"delta":"Sec"}"#,
        r#"{"type":"response.reasoning_summary_text.delta","output_index":0,"summary_index":1,"delta":"ond"}"#,
        r#"{"type":"response.reasoning_summary_text.done","output_index":0,"summary_index":1,"text":"Second"}"#,
    ]);
    assert_eq!(shown, "First\nSecond");
}

#[test]
fn text_deltas_without_an_output_index_are_not_shown_again_by_the_finished_item() {
    let data = [
        r#"{"type":"response.output_text.delta","delta":"Hello"}"#,
        r#"{"type":"response.output_item.done","output_index":1,"item":{"type":"message","content":[{"type":"output_text","text":"Hello"}]}}"#,
    ];
    let mut p = ResponsesParser::default();
    let evs: Vec<StreamEvent> = data.iter().flat_map(|d| p.feed(d)).collect();
    assert_eq!(text_of(&evs), "Hello");
}

fn catalogue_of_reasoning_models() -> Catalogue {
    Catalogue::parse(include_str!("../../tests/fixtures/models_dev_excerpt.json")).unwrap()
}

fn encrypted_asked_for(cfg: &ProviderConfig, model: &str, reasoning: Option<ReasoningConfig>, cat: bool) -> bool {
    let mut req = ModelRequest::new(model, "sys", vec![Message::user("hi")]);
    req.reasoning = reasoning;
    let c = catalogue_of_reasoning_models();
    OpenAiResponses::body_in(cfg, &req, cat.then_some(&c))["include"] == json!(["reasoning.encrypted_content"])
}

#[test]
fn a_reasoning_model_with_no_reasoning_setting_still_gets_its_encrypted_reasoning_back() {
    let openai = ProviderConfig::new(ID, "https://api.openai.com/v1", None);
    assert!(encrypted_asked_for(&openai, "gpt-5", None, true));
    // a dated name finds the catalogue entry, and a ChatGPT login is the same API
    assert!(encrypted_asked_for(&openai, "gpt-5-2026-01-01", None, true));
    let mut codex = ProviderConfig::new(ID, "https://chatgpt.com/backend-api/codex", None);
    codex.login = Some("codex".into());
    assert!(encrypted_asked_for(&codex, "gpt-5", None, true));
    // a stored conversation keeps its reasoning on the server
    let mut stored = openai.clone();
    stored.extra.insert("store".into(), toml::Value::Boolean(true));
    assert!(!encrypted_asked_for(&stored, "gpt-5", None, true));
}

#[test]
fn encrypted_reasoning_is_not_asked_for_where_the_model_may_not_reason_or_the_server_is_unknown() {
    let openai = ProviderConfig::new(ID, "https://api.openai.com/v1", None);
    // the catalogue does not say, or has no such model, or is missing: the field could be a 400
    assert!(!encrypted_asked_for(&openai, "gpt-5-mini", None, true));
    assert!(!encrypted_asked_for(&openai, "gpt-4.1", None, true));
    assert!(!encrypted_asked_for(&openai, "gpt-5", None, false));
    // reasoning switched off by the person
    assert!(!encrypted_asked_for(&openai, "gpt-5", Some(ReasoningConfig::Off), true));
    // a third-party server is left to `include_reasoning`
    let router = ProviderConfig::new(ID, "https://router.example.com/v1", None);
    assert!(!encrypted_asked_for(&router, "gpt-5", None, true));
}

#[test]
fn max_is_sent_as_asked_and_refused_before_the_request_where_the_model_lacks_it() {
    let mut req = ModelRequest::new("gpt-5.2", "sys", vec![Message::user("hi")]);
    req.reasoning = Some(ReasoningConfig::Effort(nexo_core::Effort::Max));
    let mut cfg = ProviderConfig::new(ID, "https://api.openai.com/v1", None);
    // no list: as asked, never lowered
    assert_eq!(OpenAiResponses::body(&cfg, &req)["reasoning"]["effort"], "max");
    assert!(OpenAiResponses::check_effort(&cfg, &req).is_ok());
    cfg.efforts.insert("gpt-5.2".into(), vec!["low".into(), "high".into(), "xhigh".into()]);
    let e = OpenAiResponses::check_effort(&cfg, &req).unwrap_err();
    assert_eq!(e.kind, ErrorKind::BadRequest);
    assert!(
        e.message.contains("gpt-5.2") && e.message.contains("`max`") && e.message.contains("low, high, xhigh"),
        "{e}"
    );
    cfg.efforts.insert("gpt-5.2".into(), vec!["high".into(), "max".into()]);
    assert!(OpenAiResponses::check_effort(&cfg, &req).is_ok());
}

#[test]
fn raw_ultra_never_goes_out_on_codex_even_when_listed_or_injected() {
    let mut req = ModelRequest::new("codex-5", "sys", vec![Message::user("hi")]);
    req.reasoning = Some(ReasoningConfig::Effort(nexo_core::Effort::Ultra));
    let mut cfg = ProviderConfig::new(ID, "https://chatgpt.com/backend-api/codex", None);
    cfg.login = Some("codex".into());
    // Missing list, and an empty catalog list: refused, not rewritten to another level.
    assert_eq!(OpenAiResponses::postable(&cfg, &req).unwrap_err().kind, ErrorKind::BadRequest);
    cfg.efforts.insert("codex-5".into(), vec![]);
    assert_eq!(OpenAiResponses::check_effort(&cfg, &req).unwrap_err().kind, ErrorKind::BadRequest);
    // Advertised `ultra` is still not a Codex wire value, so it is not posted. The error points at the
    // local preset; resolving `ultra-multi-agent` to a listed level is the agent's job, not this adapter's.
    cfg.efforts.insert("codex-5".into(), vec!["xhigh".into(), "max".into(), "ultra".into()]);
    cfg.multi_agent_effort.insert("codex-5".into(), "max".into());
    let e = OpenAiResponses::postable(&cfg, &req).unwrap_err();
    assert_eq!(e.kind, ErrorKind::BadRequest);
    assert!(e.message.contains("`ultra`") && e.message.contains("ultra-multi-agent"), "{e}");
    // A valid literal `max` stays `max`. Listing `ultra` does not promote or replace it.
    req.reasoning = Some(ReasoningConfig::Effort(nexo_core::Effort::Max));
    assert_eq!(OpenAiResponses::postable(&cfg, &req).unwrap()["reasoning"]["effort"], "max");
    // Extras are applied after the typed check; raw `ultra` there is still not sent.
    req.extra.insert("reasoning".into(), json!({"effort": "ultra", "summary": "auto"}));
    let e = OpenAiResponses::postable(&cfg, &req).unwrap_err();
    assert_eq!(e.kind, ErrorKind::BadRequest);
    assert!(e.message.contains("`ultra`"), "{e}");
    // The preset name alone is not a request for `ultra`, and this module does not map it to one.
    req.extra.clear();
    req.reasoning = None;
    req.named_effort = Some("ultra-multi-agent".into());
    let built = OpenAiResponses::body(&cfg, &req);
    assert_ne!(built["reasoning"]["effort"], "ultra");
    assert_eq!(built["reasoning"]["effort"], "ultra-multi-agent");
    assert_eq!(OpenAiResponses::postable(&cfg, &req).unwrap_err().kind, ErrorKind::BadRequest);
    // Core ladder, not this adapter: `max` is never a silent promotion target for `ultra`.
    assert_eq!(nexo_core::provider::nearest_level(&["xhigh".into(), "ultra".into()], "max").as_deref(), Some("xhigh"));
}

#[test]
fn the_count_request_is_the_body_sent_without_what_the_endpoint_refuses() {
    let cfg = ProviderConfig::new(ID, "https://api.openai.com/v1", None);
    let mut req = ModelRequest::new("m", "be brief", vec![Message::user("hi")]);
    req.tools = vec![nexo_core::ToolSpec {
        name: "read".into(),
        description: "reads".into(),
        parameters: json!({"type": "object"}),
    }];
    req.no_tool_call = true;
    req.reasoning = Some(ReasoningConfig::Effort(nexo_core::Effort::Low));
    let (url, body) = OpenAiResponses::count_request(&cfg, &req).unwrap();
    assert_eq!(url, "https://api.openai.com/v1/responses/input_tokens");
    let sent = OpenAiResponses::body(&cfg, &req);
    let mut keys: Vec<&str> = body.as_object().unwrap().keys().map(String::as_str).collect();
    keys.sort_unstable();
    assert_eq!(keys, ["input", "instructions", "model", "reasoning", "tool_choice", "tools"]);
    for k in keys {
        assert_eq!(body[k], sent[k], "{k}");
    }
    assert!(sent.get("stream").is_some() && sent.get("store").is_some() && sent.get("max_output_tokens").is_some());
    // the address follows the one the request goes to: no version where the server has none
    let mut cfg = ProviderConfig::new(ID, "https://api.example.invalid", None);
    assert_eq!(
        OpenAiResponses::count_request(&cfg, &req).unwrap().0,
        "https://api.example.invalid/v1/responses/input_tokens"
    );
    cfg.extra.insert("versionless".into(), toml::Value::Boolean(true));
    assert_eq!(
        OpenAiResponses::count_request(&cfg, &req).unwrap().0,
        "https://api.example.invalid/responses/input_tokens"
    );
    assert_eq!(
        crate::http::counted(&json!({"object": "response.input_tokens", "input_tokens": 77}), "input_tokens").unwrap(),
        Some(77)
    );
}
