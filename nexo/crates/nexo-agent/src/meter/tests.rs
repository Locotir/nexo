use super::*;
use nexo_core::message::Role;
use nexo_core::{ModelRequest, ProviderConfig};
use serde_json::json;

fn chat(items: Vec<Value>) -> Compiled {
    Compiled { body: json!({"model": "m", "messages": items, "max_tokens": 4096}), turns: Some("/messages") }
}

fn msg(role: &str, text: &str) -> Value {
    json!({"role": role, "content": text})
}

fn prose(words: usize) -> String {
    (0..words).map(|i| format!("word{} ", i % 97)).collect()
}

#[test]
fn a_request_the_provider_counted_is_counted_exactly_and_its_start_is_too() {
    let mut m = Meter::default();
    let first = chat(vec![msg("system", "be brief"), msg("user", &prose(800))]);
    // the provider counts as BPE does, so the factor stays near one
    let total = m.count(&first).best;
    m.learn(&first, total);
    let again = m.count(&first);
    assert!(again.exact);
    assert_eq!((again.best, again.upper), (total, total));

    let mut items = first.turns().to_vec();
    items.push(msg("assistant", "done"));
    items.push(msg("user", &prose(200)));
    let next = m.count(&chat(items));
    assert!(!next.exact);
    assert_eq!((next.counted, next.items), (2, 4));
    assert!(next.best > total && next.upper >= next.best);
    // only the two new items are estimated
    assert!(next.upper - total < 1_000, "{next:?}");
}

#[test]
fn a_moved_cache_marker_or_another_reply_room_keeps_the_count() {
    let mut m = Meter::default();
    let a = Compiled {
        body: json!({"max_tokens": 1000, "messages": [
            {"role": "user", "content": [{"type": "text", "text": prose(500), "cache_control": {"type": "ephemeral"}}]}
        ]}),
        turns: Some("/messages"),
    };
    m.learn(&a, 3_210);
    let b = Compiled {
        body: json!({"max_tokens": 9000, "messages": [
            {"role": "user", "content": [{"type": "text", "text": prose(500)}]}
        ]}),
        turns: Some("/messages"),
    };
    let c = m.count(&b);
    assert!(c.exact, "{c:?}");
    assert_eq!(c.upper, 3_210);
}

#[test]
fn new_settings_outside_the_conversation_are_counted_as_new() {
    let mut m = Meter::default();
    let base =
        Compiled { body: json!({"system": "s", "messages": [msg("user", &prose(400))]}), turns: Some("/messages") };
    let total = m.count(&base).best;
    m.learn(&base, total);
    let tools = Compiled {
        body: json!({"system": "s", "tools": [{"name": "read", "description": prose(300)}], "messages": [msg("user", &prose(400))]}),
        turns: Some("/messages"),
    };
    let c = m.count(&tools);
    assert!(!c.exact);
    assert!(c.best > total + 300, "{c:?}");
}

#[test]
fn an_image_counts_at_a_fixed_size_however_large_its_data() {
    let mut m = Meter::default();
    let data = format!("data:image/png;base64,{}", "A".repeat(2_000_000));
    let c = chat(vec![json!({"role": "user", "content": [
        {"type": "text", "text": "what is this"},
        {"type": "image_url", "image_url": {"url": data}}
    ]})]);
    let n = m.count(&c);
    let (best, upper) = (MEDIA_MEAN0 as u64, MEDIA_UPPER0 as u64);
    assert!(n.best >= best && n.best < best + 100, "{n:?}");
    assert!(n.upper >= upper && n.upper < upper + 100, "{n:?}");
    // inline data with a mime type (Gemini), not a typed block
    let g = Compiled {
        body: json!({"contents": [{"role": "user", "parts": [{"inlineData": {"mimeType": "image/png", "data": "QUJD".repeat(500_000)}}]}]}),
        turns: Some("/contents"),
    };
    assert!(m.count(&g).best < best + 100);
    // a file named by its address
    let f = Compiled {
        body: json!({"contents": [{"role": "user", "parts": [{"fileData": {"fileUri": "https://example.invalid/a.png"}}]}]}),
        turns: Some("/contents"),
    };
    assert!(m.count(&f).best >= best);
}

#[test]
fn the_providers_count_of_new_media_calibrates_what_an_image_takes() {
    let mut m = Meter::default();
    let text = chat(vec![msg("user", &prose(400))]);
    let t = m.count(&text).best;
    m.learn(&text, t);
    let mut items = text.turns().to_vec();
    items.push(
        json!({"role": "user", "content": [{"type": "image_url", "image_url": {"url": "data:image/png;base64,AAAA"}}]}),
    );
    let with = chat(items);
    // this provider counts the picture at 3000 tokens
    m.learn(&with, t + ITEM_FRAMING + 10 + 3_000);
    let mut items = with.turns().to_vec();
    items.push(
        json!({"role": "user", "content": [{"type": "image_url", "image_url": {"url": "data:image/png;base64,BBBB"}}]}),
    );
    let n = m.count(&chat(items));
    assert!(n.best > t + 5_900 && n.upper >= n.best, "{n:?}");
}

#[test]
fn the_factor_rises_at_once_and_falls_slowly() {
    let mut m = Meter::default();
    m.sample(1.0);
    assert!((m.k_mean - 1.0).abs() < 1e-9 && (m.k_upper - HEADROOM).abs() < 1e-9);
    m.sample(1.6);
    assert!(m.k_upper >= 1.6 * HEADROOM - 1e-9, "a denser tokenizer is believed at once");
    let high = m.k_upper;
    for _ in 0..5 {
        m.sample(1.0);
    }
    assert!(m.k_upper < high && m.k_upper > 1.3, "and doubted slowly: {}", m.k_upper);
    assert!(m.k_upper >= m.k_mean * HEADROOM);
}

#[test]
fn what_is_new_since_the_last_count_calibrates_the_factor() {
    let mut m = Meter::default();
    let one = chat(vec![msg("user", &prose(100))]);
    m.learn(&one, 600);
    let mut items = one.turns().to_vec();
    items.push(msg("assistant", &prose(1_000)));
    let two = chat(items);
    let bpe = m.count(&two).best - 600;
    // the provider counts the new reply at twice what BPE does
    m.learn(&two, 600 + 2 * bpe);
    assert!(m.k_mean > 1.5 && m.k_upper >= m.k_mean, "{} {}", m.k_mean, m.k_upper);
}

#[test]
fn reasoning_is_counted_where_the_body_carries_it_and_only_there() {
    let thought = Message {
        role: Role::Assistant,
        content: vec![
            Part::Reasoning { text: prose(3_000), signature: None, encrypted: None, model: None },
            Part::tool_call("c1", "read", json!({"path": "a"})),
        ]
        .into(),
    };
    let history = vec![Message::user("go"), thought, Message::tool_results(vec![Part::tool_result("c1", "ok", false)])];
    let req = ModelRequest::new("deepseek-v4-flash", "", history.clone());
    let cfg = |url: &str| ProviderConfig { protocol: "openai-chat".into(), base_url: url.into(), ..Default::default() };
    let mut m = Meter::default();

    // a gateway that is not sent the reasoning: none of it is counted, whatever its size
    let strict = cfg("https://api.nan.builders/v1");
    let c = nexo_providers::compiled::compile(&strict, &req);
    assert_eq!(m.sent_reasoning(&c, &history), vec![0, 0, 0]);
    let bare = m.count(&c);

    // the vendor's own API gets it back: it is counted, and the request is larger by it
    let own = cfg("https://api.deepseek.com");
    let c = nexo_providers::compiled::compile(&own, &req);
    let sent = m.sent_reasoning(&c, &history);
    assert!(sent[1] > 2_000, "{sent:?}");
    assert!(m.count(&c).best >= bare.best + 2_000);
}

#[test]
fn a_long_run_of_one_character_is_counted_in_pieces() {
    let s = "x".repeat(200_000);
    let n = bpe_count(&s);
    assert!(n > 0 && n < 200_000 / 2, "{n}");
    // cut at character boundaries
    assert!(bpe_count(&"ñ".repeat(5_000)) > 0);
}

#[test]
fn the_meters_of_two_endpoints_are_apart() {
    let meters = Meters::default();
    let a = ProviderConfig { protocol: "openai-chat".into(), base_url: "https://a".into(), ..Default::default() };
    let b = ProviderConfig { protocol: "openai-chat".into(), base_url: "https://b".into(), ..Default::default() };
    meters.with(&a, "m", |m| m.sample(2.0));
    assert!((meters.with(&a, "m", |m| m.k_mean) - 2.0).abs() < 1e-9);
    assert!((meters.with(&b, "m", |m| m.k_mean) - K_MEAN0).abs() < 1e-9);
    assert!((meters.with(&a, "n", |m| m.k_mean) - K_MEAN0).abs() < 1e-9);
}

#[test]
fn a_count_outside_what_the_body_can_take_is_not_believed() {
    let mut m = Meter::default();
    let c = chat(vec![msg("user", &prose(2_000))]);
    let before = m.count(&c);
    // a usage report that left the prompt out
    m.learn(&c, 1);
    assert_eq!(m.count(&c), before, "no anchor, no calibration");
    // nor one that counts far more than the body holds
    m.learn(&c, 1_000_000);
    assert_eq!(m.count(&c), before, "no anchor, no calibration");
    assert!((m.k_upper - K_UPPER0).abs() < 1e-9);
}

#[test]
fn a_calibration_is_kept_whole_and_taken_back_within_range() {
    let d = tempfile::tempdir().unwrap();
    let path = d.path().join("meters.json");
    let mut m = Meter::default();
    m.sample(1.4);
    m.sample_media(900.0);
    store(&path, "a", Calibration::of(&m));
    store(&path, "b", Calibration::of(&Meter::default()));
    let mut back = Meter::default();
    stored(&path, "a").unwrap().apply(&mut back);
    assert_eq!(Calibration::of(&back), Calibration::of(&m));
    assert!(stored(&path, "b").is_some(), "the other calibrations stay");
    // a file written by hand cannot take a factor out of range
    let wild = Calibration { k_mean: 100.0, k_upper: 0.0, samples: 3, ..Calibration::of(&m) };
    let mut w = Meter::default();
    wild.apply(&mut w);
    assert!(w.k_mean <= K_MAX && w.k_upper >= w.k_mean);
}
