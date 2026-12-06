use super::*;

fn request() -> ModelRequest {
    let mut req = ModelRequest::new("m", "system", vec![Message::user("words ".repeat(1000))]);
    req.max_tokens = 1024;
    req
}

#[test]
fn only_the_reply_is_shortened_and_the_learned_count_is_respected() {
    let mut req = request();
    let original = serde_json::to_value(&req.messages).unwrap();
    let estimate =
        crate::turn::fixed_tokens(&req.system, &req.tools) + nexo_core::message::estimate_tokens(&req.messages);
    let input = estimate * 2;
    let limits = crate::limits::Limits { context_window: Some(input as u32 + 400), ..Default::default() };
    let (sent, room) = admit_request(&mut req, &limits, Some(2.0)).unwrap();
    assert_eq!(sent, estimate);
    assert_eq!(room, 400);
    assert_eq!(req.max_tokens, 400);
    assert_eq!(req.output_ceiling, Some(400));
    assert_eq!(serde_json::to_value(&req.messages).unwrap(), original);
    assert!(admit_request(&mut request(), &limits, Some(3.0)).unwrap_err().contains("request not sent"));
}

#[test]
fn worker_admission_preserves_nested_media_and_old_opaque_reserves() {
    use nexo_core::message::{ImageSource, Role};
    let image = Part::Image { source: ImageSource::Url { url: "https://example.test/image".into() } };
    let nested = Part::ToolResult { call_id: "c".into(), name: None, content: vec![image], is_error: false };
    let mut req = ModelRequest::new("m", "system", vec![Message::new(Role::User, vec![nested])]);
    req.max_tokens = 300;
    let plain = crate::turn::fixed_tokens(&req.system, &req.tools) + nexo_core::message::estimate_tokens(&req.messages);
    let limits = crate::limits::Limits { context_window: Some(plain as u32 + 255), ..Default::default() };
    assert!(admit_request(&mut req, &limits, Some(0.1)).is_err());

    let old = Part::RedactedReasoning { data: "x".repeat(4000), model: None };
    let mut req =
        ModelRequest::new("m", "system", vec![Message::new(Role::Assistant, vec![old]), Message::user("next")]);
    req.max_tokens = 300;
    let plain = crate::turn::fixed_tokens(&req.system, &req.tools) + nexo_core::message::estimate_tokens(&req.messages);
    let limits = crate::limits::Limits { context_window: Some(plain as u32 + 1000), ..Default::default() };
    assert!(admit_request(&mut req, &limits, Some(0.1)).is_err());
}

#[test]
fn an_unknown_window_still_has_a_hard_model_output_cap() {
    let mut req = request();
    let limits = crate::limits::Limits { max_output: Some(300), ..Default::default() };
    let (_, room) = admit_request(&mut req, &limits, None).unwrap();
    assert_eq!(room, 300);
    assert_eq!(req.max_tokens, 300);
    assert_eq!(req.output_ceiling, Some(300));
}
