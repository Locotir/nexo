use super::*;
use serde_json::json;

#[test]
fn words_and_terms_follow_the_curator() {
    let mut ws = vec![];
    words("cfg.epoch_tokens json.dumps w2 src/parser.rs 2024 1999x 3.11.2 parseLine main.rs api.example.com", &mut ws);
    for w in ["epoch_tokens", "src/parser.rs", "3.11.2", "parseLine", "main.rs", "api.example.com"] {
        assert!(ws.contains(&w), "{w}: {ws:?}");
    }
    assert!(!ws.contains(&"2024") && !ws.contains(&"json.dumps"), "{ws:?}");
    let mut lex = Lex::default();
    let (t, _) = lex.analyze("Fix parseLine in the handler_config");
    let mut got: Vec<&str> = t.iter().map(|&k| lex.strs[k as usize].as_str()).collect();
    got.sort_unstable();
    assert_eq!(got, vec!["confi", "fix", "handl", "handler_config", "line", "parse", "parseLine"]);
}

#[test]
fn line_numbers_are_recognized() {
    assert_eq!(strip_brief_lineno("     8│ fn x()"), "fn x()");
    assert_eq!(strip_brief_lineno("  12\t\tfoo"), "foo");
    assert_eq!(strip_brief_lineno("  12\t \tfoo"), "foo");
    assert_eq!(strip_brief_lineno("12 | bar"), "bar");
    assert_eq!(strip_brief_lineno("12 bar"), "12 bar");
    assert_eq!(strip_mechanical_lineno("  12→x"), "x");
    assert_eq!(strip_mechanical_lineno("12: x"), "x");
    assert_eq!(strip_mechanical_lineno("12 | x"), "x");
    assert_eq!(strip_mechanical_lineno("12x"), "12x");
}

#[test]
fn paragraphs_cut_at_blank_lines() {
    assert_eq!(split_paragraphs("a\nb\nc\n\nd\ne\nf\ng"), vec![(0, 4), (4, 8)]);
    assert_eq!(split_paragraphs("a\nb\nc\n\nd"), vec![(0, 5)]);
    assert_eq!(split_paragraphs(""), vec![(0, 1)]);
}

#[test]
fn tokens_are_estimated_on_canonical_json() {
    let b = json!({"type": "text", "text": "héllo \"x\"\n", "cache_control": {"type": "ephemeral"}});
    assert_eq!(stripped_len(&b, &mut 0), r#"{"text":"héllo \"x\"\n","type":"text"}"#.chars().count());
    let img = json!({"type": "image", "source": {"type": "base64", "data": "AAAA"}});
    let mut media = 0;
    assert_eq!(stripped_len(&img, &mut media), r#"{"source":{"type":"base64"},"type":"image"}"#.len());
    assert_eq!(media, 1);
    assert_eq!(json_len(&json!({"a": [1, 2.5, 1e-5, null, true]})), r#"{"a":[1,2.5,1e-05,null,true]}"#.len());
}

#[test]
fn a_selection_bears_on_the_task_and_keeps_its_budget() {
    let lines: Vec<String> =
        (0..60).map(|i| format!("{:>6}│ fn parse_line_{i}(s: &str) -> Token {{ lex(s, {i}) }}", i + 1)).collect();
    let msgs = vec![
        json!({"role": "user", "content": "Fix parse_line_7 in src/parser.rs"}),
        json!({"role": "assistant", "content": [{"type": "tool_use", "id": "r1", "name": "read", "input": {"path": "src/parser.rs"}}]}),
        json!({"role": "user", "content": [{"type": "tool_result", "tool_use_id": "r1", "content": lines.join("\n")}]}),
    ];
    let r = select("Fix parse_line_7 in src/parser.rs", &msgs, 600);
    let read = r.spans.iter().find(|s| s.label == "read src/parser.rs").expect("the read");
    assert!(read.text.contains("fn parse_line_7("), "{}", read.text);
    assert!(read.text.lines().count() <= LONG, "{}", read.text);
    assert!(r.spans.iter().map(|s| s.tokens).sum::<usize>() <= 600);
    assert_eq!(r, select("Fix parse_line_7 in src/parser.rs", &msgs, 600));
    assert!(select("", &msgs, 600).spans.is_empty());
}

#[test]
fn est_part_matches_json_est_for_all_part_variants() {
    use nexo_core::message::{ImageSource, Part};

    let parts = vec![
        Part::text("héllo \"x\"\n\t\x07world"),
        Part::Reasoning {
            text: "long reasoning body".into(),
            signature: Some("sig123".into()),
            encrypted: Some("enc456".into()),
            model: Some("m1".into()),
        },
        Part::RedactedReasoning { data: "opaque".into(), model: None },
        Part::ToolCall {
            id: "call_1".into(),
            name: "edit".into(),
            args: json!({"path": "src/a.rs", "old_string": "a\nb", "cache_control": {"type": "ephemeral"}}),
        },
        Part::ToolResult {
            call_id: "call_1".into(),
            name: None,
            content: vec![Part::text("ok\nline 2")],
            is_error: false,
        },
        Part::ToolResult {
            call_id: "call_2".into(),
            name: Some("bash".into()),
            content: vec![
                Part::text("failed"),
                Part::Image {
                    source: ImageSource::Base64 { media_type: "image/png".into(), data: "AAAA".to_owned().into() },
                },
            ],
            is_error: true,
        },
        Part::Image { source: ImageSource::Base64 { media_type: "image/jpeg".into(), data: "BBBB".to_owned().into() } },
        Part::Image { source: ImageSource::Url { url: "https://example.com/a.png".into() } },
    ];
    for p in &parts {
        let v = serde_json::to_value(p).unwrap();
        assert_eq!(est_part(p), est(&v), "mismatch for {p:?}\njson={v}");
    }
    // Emptied read stub tool result matches serialized empty-content ToolResult.
    let emptied =
        Part::ToolResult { call_id: "r1".into(), name: Some("read".into()), content: vec![], is_error: false };
    assert_eq!(est_tool_result("r1", Some("read"), &[], false), est(&serde_json::to_value(&emptied).unwrap()),);
}

#[test]
fn curated_index_matches_select_but_across_build_and_incremental_extend() {
    use nexo_core::message::{ImageSource, Message, Part, Role};

    let lines: Vec<String> =
        (0..40).map(|i| format!("{:>6}│ fn parse_line_{i}(s: &str) -> Token {{ lex(s, {i}) }}", i + 1)).collect();
    let mut history = vec![
        Message::new(
            Role::User,
            vec![
                Part::Image { source: ImageSource::Url { url: "https://example.com/s.png".into() } },
                Part::text("Fix parse_line_7 in src/parser.rs and check retry_limit"),
            ],
        ),
        Message::new(
            Role::Assistant,
            vec![
                Part::Reasoning {
                    text: "inspecting parse_line_7".into(),
                    signature: None,
                    encrypted: None,
                    model: None,
                },
                Part::tool_call("r1", "read", json!({"path": "src/parser.rs"})),
            ],
        ),
        Message::tool_results(vec![Part::tool_result("r1", lines.join("\n"), false)]),
        Message::new(Role::Assistant, vec![Part::tool_call("b1", "bash", json!({"command": "cargo test parser"}))]),
        Message::tool_results(vec![Part::tool_result("b1", "error: parse_line_7 failed\n[exit code 101]", true)]),
    ];

    let mut idx = CuratedIndex::build(&history);
    let check_parity = |idx: &CuratedIndex, h: &[Message], task: &str, skip: Option<usize>| {
        let wired = crate::brief::wire(h);
        let expected = select_but(task, &wired, 800, skip);
        let actual = idx.select_but(task, h, 800, skip);
        assert_eq!(actual, expected, "task={task:?} skip={skip:?} len={}", h.len());
    };

    check_parity(&idx, &history, "Fix parse_line_7 in src/parser.rs", None);
    check_parity(&idx, &history, "Fix parse_line_7 in src/parser.rs", Some(0));
    check_parity(&idx, &history, "Caveat: non-request task with parse_line_7", None);

    // Append a new user turn and a write that makes the earlier read of src/parser.rs stale.
    history.push(Message::user("Now edit src/parser.rs and re-read it."));
    history.push(Message::new(
        Role::Assistant,
        vec![Part::tool_call(
            "e1",
            "edit",
            json!({"path": "src/parser.rs", "old_string": "lex(s, 7)", "new_string": "lex_num(s, 7)"}),
        )],
    ));
    history.push(Message::tool_results(vec![Part::tool_result("e1", "edited src/parser.rs", false)]));
    assert!(idx.extend(&history));
    check_parity(&idx, &history, "Fix parse_line_7 in src/parser.rs", None);
    check_parity(&idx, &history, "Fix parse_line_7 in src/parser.rs", Some(5));

    // Pending write call followed by a failed tool result triggers rebuild signal (`extend` returns false).
    history.push(Message::new(
        Role::Assistant,
        vec![Part::tool_call("e2", "edit", json!({"path": "src/other.rs", "old_string": "a", "new_string": "b"}))],
    ));
    assert!(idx.extend(&history));
    history.push(Message::tool_results(vec![Part::tool_result("e2", "old_string not found", true)]));
    assert!(!idx.extend(&history));
    let rebuilt = CuratedIndex::build(&history);
    check_parity(&rebuilt, &history, "Fix parse_line_7 in src/parser.rs", None);
}
