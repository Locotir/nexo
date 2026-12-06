use super::*;
use serde_json::json;

pub(crate) const WS_TOKEN: &str = "wsTOKEN1234abcdEFGH5678ijkl";

fn frame(send: bool, time: f64, opcode: u8, data: &str) -> Value {
    json!({ "type": if send { "send" } else { "receive" }, "time": time, "opcode": opcode, "data": data })
}

/// A HAR with a page's REST call, a WebSocket (subscribe, two JSON types, pings, a token in a frame) and an event
/// stream with two event names.
pub(crate) fn har() -> String {
    let t0 = 1_700_000_000.0;
    let sub = format!(r#"{{"type":"subscribe","channel":"prices","token":"{WS_TOKEN}"}}"#);
    let mut frames =
        vec![frame(true, t0, 1, &sub), frame(false, t0 + 0.1, 1, r#"{"type":"subscribed","channel":"prices"}"#)];
    for i in 0..6 {
        let at = t0 + 2.0 + i as f64 * 10.0;
        frames.push(frame(false, at, 1, &format!(r#"{{"type":"ticker","symbol":"BTC","price":{}.5}}"#, 100 + i)));
        frames.push(frame(false, at + 1.0, 1, &format!(r#"{{"type":"trade","id":{i},"qty":2}}"#)));
        frames.push(frame(true, at + 2.0, 9, ""));
        frames.push(frame(false, at + 2.1, 10, ""));
    }
    let stream = "event: tick\ndata: {\"n\":1}\n\n:keepalive\n\nevent: tick\ndata: {\"n\":2}\n\nevent: status\ndata: {\"up\":true}\n\n";
    json!({"log": {"version": "1.2", "entries": [
        {
            "_resourceType": "xhr",
            "request": {"method": "GET", "url": "https://app.test/api/items", "headers": []},
            "response": {"status": 200, "headers": [],
                         "content": {"mimeType": "application/json", "text": "{\"items\":[1]}"}}
        },
        {
            "_resourceType": "websocket",
            "request": {"method": "GET", "url": "wss://app.test/socket?access_token=QUERYTOKEN1234567890",
                        "headers": [{"name": "Authorization", "value": format!("Bearer {WS_TOKEN}")}]},
            "response": {"status": 101, "headers": [], "content": {"mimeType": "x-unknown"}},
            "_webSocketMessages": frames
        },
        {
            "_resourceType": "eventsource",
            "time": 60000,
            "request": {"method": "GET", "url": "https://app.test/api/stream", "headers": []},
            "response": {"status": 200, "headers": [{"name": "Content-Type", "value": "text/event-stream"}],
                         "content": {"mimeType": "text/event-stream", "text": stream}}
        }
    ]}})
    .to_string()
}

#[test]
fn a_websocket_is_read_with_its_types_heartbeats_and_subscribe_example() {
    let (all, live) = crate::har::read_all(&har()).unwrap();
    let chans = build(&all, &live, &[]);
    let ws = chans.iter().find(|c| c.kind == Kind::Ws).expect("a ws channel");
    assert_eq!(ws.id, "ws_socket");
    assert_eq!(ws.origin, "wss://app.test");
    assert_eq!(ws.field.as_deref(), Some("type"));
    let names: Vec<&str> = ws.types.iter().map(|t| t.name.as_str()).collect();
    assert_eq!(names.len(), 4, "{names:?}");
    for n in ["ticker", "trade", "subscribe", "subscribed"] {
        assert!(names.contains(&n), "{n} in {names:?}");
    }
    let ticker = ws.type_named("ticker").unwrap();
    assert_eq!((ticker.sent, ticker.got), (0, 6));
    assert_eq!(ticker.arrow(), "<-");
    assert!(ticker.shape.fields.contains_key("price"));
    let sub = ws.type_named("subscribe").unwrap();
    assert_eq!((sub.sent, sub.got), (1, 0));
    // pings and pongs are counted and named, never types
    let beat = ws.beat.as_ref().expect("heartbeats");
    assert_eq!((beat.sent, beat.got), (6, 6));
    assert_eq!(beat.name, "ping/pong");
    assert_eq!(ws.messages, 14);
    // the first client message is the subscribe example, redacted
    assert_eq!(ws.subscribe.len(), 1);
    assert!(ws.subscribe[0].contains("\"subscribe\"") && ws.subscribe[0].contains("prices"), "{:?}", ws.subscribe);
    // about 54 seconds between the first and the last frame
    let span = ws.span.expect("a span");
    assert!((span - 54.1).abs() < 0.5, "{span}");
    assert!(ws.per_min(6).unwrap() > 5.0);
}

#[test]
fn a_stream_is_read_by_event_name_and_comments_are_heartbeats() {
    let (all, live) = crate::har::read_all(&har()).unwrap();
    let chans = build(&all, &live, &[]);
    let sse = chans.iter().find(|c| c.kind == Kind::Sse).expect("an sse channel");
    assert_eq!(sse.id, "sse_api_stream");
    let tick = sse.type_named("tick").unwrap();
    assert_eq!(tick.got, 2);
    assert!(tick.shape.fields.contains_key("n"));
    let status = sse.type_named("status").unwrap();
    assert_eq!(status.got, 1);
    assert_eq!(sse.types.len(), 2);
    let beat = sse.beat.as_ref().expect("a comment heartbeat");
    assert_eq!(beat.name, "comment");
    assert_eq!(sse.span, Some(60.0));
    assert_eq!(sse.field, None);
}

#[test]
fn a_token_inside_a_frame_never_survives() {
    let (all, live) = crate::har::read_all(&har()).unwrap();
    let chans = build(&all, &live, &[]);
    let all_text = format!("{:?}", live) + &format!("{:?}", chans);
    assert!(!all_text.contains(WS_TOKEN), "token leaked");
    assert!(!all_text.contains("QUERYTOKEN"), "query token leaked");
    let ws = live.iter().find(|l| l.kind == Kind::Ws).unwrap();
    assert!(ws.msgs[0].text.contains(SECRET), "{}", ws.msgs[0].text);
}

#[test]
fn frames_that_are_not_json_are_redacted_word_by_word() {
    let mut known = HashSet::new();
    known.insert(fingerprint("hunter2hunter2"));
    let out = redact_text("login ann hunter2hunter2 sid=abc12345 note=hi", &known);
    assert_eq!(out, "login ann <secret> sid=<secret> note=hi");
    assert_eq!(redact_text("AUTH sh0rt Bearer abc123 hello", &known), "AUTH <secret> Bearer <secret> hello");
    let out = redact_text(r#"{"auth":"shortone","name":"x","echo":"hunter2hunter2"}"#, &known);
    assert!(!out.contains("shortone") && !out.contains("hunter2"), "{out}");
}

#[test]
fn tiny_repeated_frames_are_heartbeats_and_the_shape_names_types_without_a_discriminator() {
    let m = |send: bool, text: &str| Msg { send, time: None, opcode: 1, text: text.to_string(), event: None };
    let msgs = vec![
        m(true, "2"),
        m(false, "3"),
        m(true, "2"),
        m(false, "3"),
        m(true, "2"),
        m(false, "3"),
        m(false, r#"{"bid":1,"ask":2}"#),
        m(false, r#"{"bid":2,"ask":3}"#),
        m(false, r#"[1,2]"#),
    ];
    let c = observe(Kind::Ws, "wss://x.test", "/s", &msgs, None);
    assert_eq!(c.field, None);
    let beat = c.beat.as_ref().unwrap();
    assert_eq!((beat.sent, beat.got), (3, 3));
    let names: Vec<&str> = c.types.iter().map(|t| t.name.as_str()).collect();
    assert_eq!(names, vec!["{ask,bid}", "[]"]);
    assert_eq!(c.types[0].got, 2);
}

#[test]
fn the_parser_joins_pieces_and_ignores_unknown_fields() {
    let mut p = SseParser::new();
    let mut got = p.feed("id: 4\nevent: a\nda");
    assert!(got.is_empty());
    got.extend(p.feed("ta: one\ndata: two\n\r\n\ndata: lone\n"));
    got.extend(p.finish());
    assert_eq!(got.len(), 2);
    assert_eq!(got[0].event.as_deref(), Some("a"));
    assert_eq!(got[0].text, "one\ntwo");
    assert_eq!(got[1].event.as_deref(), Some("message"));
    assert_eq!(got[1].text, "lone");
}
