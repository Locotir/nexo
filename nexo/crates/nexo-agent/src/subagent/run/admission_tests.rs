use super::*;
use crate::meter::Meters;
use nexo_core::ProviderConfig;

fn request() -> ModelRequest {
    let mut req = ModelRequest::new("m", "system", vec![Message::user("words ".repeat(1000))]);
    req.max_tokens = 1024;
    req
}

fn chat() -> ProviderConfig {
    ProviderConfig {
        protocol: "openai-chat".into(),
        base_url: "https://example.invalid/v1".into(),
        ..Default::default()
    }
}

/// The provider counted `total` for `req`: the meter admits the same request by that count.
fn counted(req: &ModelRequest, total: u64) -> Meters {
    let meters = Meters::default();
    crate::turn::learn_counts(&meters, &chat(), req, total, None);
    meters
}

#[test]
fn only_the_reply_is_shortened_and_the_providers_count_is_respected() {
    let mut req = request();
    let original = serde_json::to_value(&req.messages).unwrap();
    let meters = counted(&req, 2_600);
    let limits = crate::limits::Limits { context_window: Some(3_000), ..Default::default() };
    let (sent, room) = admit_request(&mut req, &limits, &meters, &chat()).unwrap();
    assert_eq!(sent, 2_600);
    assert_eq!(room, 400);
    assert_eq!(req.max_tokens, 400);
    assert_eq!(req.output_ceiling, Some(400));
    assert_eq!(serde_json::to_value(&req.messages).unwrap(), original);
    let tight = crate::limits::Limits { context_window: Some(2_700), ..Default::default() };
    assert!(admit_request(&mut request(), &tight, &meters, &chat()).unwrap_err().contains("request not sent"));
}

#[test]
fn an_image_in_a_tool_result_takes_its_place_in_the_window() {
    use nexo_core::message::{ImageSource, Role};
    let image = Part::Image { source: ImageSource::Url { url: "https://example.test/image".into() } };
    let nested = Part::ToolResult { call_id: "c".into(), name: None, content: vec![image], is_error: false };
    let mut req = ModelRequest::new("m", "system", vec![Message::new(Role::User, vec![nested])]);
    req.max_tokens = 300;
    let limits = crate::limits::Limits {
        context_window: Some(nexo_core::message::MEDIA_TOKENS as u32 / 2),
        ..Default::default()
    };
    assert!(admit_request(&mut req, &limits, &Meters::default(), &chat()).is_err());
}

#[test]
fn an_unknown_window_still_has_a_hard_model_output_cap() {
    let mut req = request();
    let limits = crate::limits::Limits { max_output: Some(300), ..Default::default() };
    let (_, room) = admit_request(&mut req, &limits, &Meters::default(), &chat()).unwrap();
    assert_eq!(room, 300);
    assert_eq!(req.max_tokens, 300);
    assert_eq!(req.output_ceiling, Some(300));
}
