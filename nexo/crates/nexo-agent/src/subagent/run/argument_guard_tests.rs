use super::*;
use nexo_providers::{openai_responses::ResponsesParser, parse::Feed};

#[test]
fn a_streamed_call_costs_the_same_in_one_chunk_or_many() {
    // The wire carries the call id only at the start; the parser repeats it on every delta.
    let id = format!("call_{}", "a".repeat(32));
    let raw = json!({"path":"notes", "content":" word".repeat(120)}).to_string();
    for chunk in [raw.len(), 5, 1] {
        let mut req = ModelRequest::new("m", "", vec![]);
        req.max_tokens = 256;
        let mut g = StreamGuard::new(&req);
        let budget = g.bytes;
        let mut parser = ResponsesParser::default();
        let mut feed = |v: Value| {
            let events = parser.feed(&v.to_string());
            assert_eq!(events.len(), 1);
            g.observe(&events[0]).unwrap();
        };
        feed(json!({"type":"response.output_item.added", "output_index":0,
            "item":{"type":"function_call", "name":"write", "call_id":id}}));
        for part in raw.as_bytes().chunks(chunk) {
            feed(json!({"type":"response.function_call_arguments.delta", "output_index":0,
                "delta":std::str::from_utf8(part).unwrap()}));
        }
        feed(json!({"type":"response.function_call_arguments.done", "output_index":0, "arguments":raw}));
        assert_eq!(budget - g.bytes, raw.len() + 2 * (id.len() + "write".len()));
        assert_eq!(1024 - g.events, 2 + raw.len().div_ceil(chunk));
    }
}

#[test]
fn only_an_exact_replay_on_the_same_open_call_is_free() {
    let start = |id: &str| StreamEvent::ToolCallStart { id: id.into(), name: "w".into() };
    let delta = |id: &str| StreamEvent::ToolCallDelta { id: id.into(), partial_json: "[123]".into() };
    let end = |id: &str, args| StreamEvent::ToolCallEnd { id: id.into(), name: "w".into(), args };
    let guard = || {
        let mut g = StreamGuard::new(&ModelRequest::new("m", "", vec![]));
        g.observe(&start("a")).unwrap();
        g.observe(&start("b")).unwrap();
        g.observe(&delta("a")).unwrap();
        g.bytes = 2; // room for the closing id and name only
        g
    };
    let mut exact = guard();
    exact.observe(&end("a", json!([123]))).unwrap();
    assert_eq!(exact.bytes, 0);
    assert!(guard().observe(&end("b", json!([123]))).is_err());
    assert!(guard().observe(&end("a", json!([321]))).is_err());
    assert!(guard().observe(&end("a", json!([1234]))).is_err());
    let mut reused = guard();
    reused.bytes = 4;
    reused.observe(&end("a", json!([123]))).unwrap();
    assert!(reused.observe(&end("a", json!([123]))).is_err());
}

#[test]
fn unknown_or_oversized_fragment_ids_are_still_charged() {
    let mut g = StreamGuard::new(&ModelRequest::new("m", "", vec![]));
    let id = "a".repeat(1024);
    g.observe(&StreamEvent::ToolCallStart { id: id.clone(), name: "w".into() }).unwrap();
    for id in ["unknown".to_owned(), id] {
        let before = g.bytes;
        let n = id.len();
        g.observe(&StreamEvent::ToolCallDelta { id, partial_json: "{}".into() }).unwrap();
        assert_eq!(before - g.bytes, n + 2);
    }
}
