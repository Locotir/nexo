//! The providers of nexo: one adapter per *wire protocol*, vendors as
//! presets, and a client that retries. See `docs/providers-base.md` for the
//! protocols and `nexo/ARCHITECTURE.md` for the API this crate commits to.
//!
//! Adding a vendor that speaks one of the protocols here is a
//! [`nexo_core::ProviderConfig`] (a base URL, a key variable), nothing more.
//! Adding a protocol is one module implementing [`nexo_core::Protocol`] and
//! one line in [`registry`].

pub mod anthropic;
pub mod catalogue;
pub mod client;
pub mod codex;
pub mod compiled;
pub mod copilot;
pub mod directory;
pub mod efforts;
pub mod gemini;
pub mod hints;
mod http;
pub mod keys;
pub mod login;
pub mod mock;
pub mod modellist;
pub mod openai_chat;
pub mod openai_responses;
mod output;
pub mod parse;
pub mod presets;
pub mod probe;
pub mod sse;
pub mod testing;
pub use nexo_http::tls;
pub mod usage;
pub mod vendors;
#[cfg(test)]
mod vendors_pin;
pub mod wire;
mod wire_report;

pub use client::{registry, unusable, Client, Registry};
pub use nexo_http::build_client;
pub use presets::presets;

/// Whether the wire protocol for `(cfg, model)` can carry images inside tool results.
/// `openai-chat` (and Copilot models routed through it) only accept text in `role: "tool"` messages.
pub fn supports_tool_images(cfg: &nexo_core::ProviderConfig, model: &str) -> bool {
    if cfg.model_override(model).and_then(|o| o.vision) == Some(false) {
        return false;
    }
    if cfg.protocol == openai_chat::ID {
        return false;
    }
    if cfg.protocol == copilot::ID && copilot::route(model) == copilot::Route::Chat {
        return false;
    }
    true
}

/// Known vision capability for `(provider, cfg, model)`: user `model_overrides` first,
/// then live/cached vendor detail, then the models.dev catalogue; `None` when unknown.
pub fn model_supports_vision(provider: &str, cfg: &nexo_core::ProviderConfig, model: &str) -> Option<bool> {
    if let Some(v) = cfg.model_override(model).and_then(|o| o.vision) {
        return Some(v);
    }
    if let Some(d) = modellist::Snapshot::load().detail(provider, cfg, model) {
        if d.vision {
            return Some(true);
        }
        // Only treat `vision == false` as authoritative when the entry actually carries capability metadata.
        if d.context_window.is_some() || d.max_output.is_some() || d.max_prompt_tokens.is_some() {
            return Some(false);
        }
    }
    catalogue::cached().and_then(|c| c.lookup(provider, model)).and_then(|e| e.vision)
}

/// Flatten nested tool-result payloads without cloning image data. Nested results are
/// payload, not independent protocol calls, so only their leaves go on the wire.
fn result_parts(parts: &[nexo_core::Part]) -> Vec<&nexo_core::Part> {
    let mut out = Vec::new();
    let mut stack = vec![parts.iter()];
    while let Some(iter) = stack.last_mut() {
        match iter.next() {
            Some(nexo_core::Part::ToolResult { content, .. }) => stack.push(content.iter()),
            Some(part) => out.push(part),
            None => {
                stack.pop();
            }
        }
    }
    out
}

fn result_text(parts: &[&nexo_core::Part]) -> String {
    parts.iter().filter_map(|p| p.as_text()).collect::<Vec<_>>().join("\n")
}

#[cfg(test)]
fn nested_image_result() -> nexo_core::Message {
    use nexo_core::{ImageSource, Message, Part};
    let image = Part::Image { source: ImageSource::Url { url: "https://example.invalid/p.png".into() } };
    Message::tool_results(vec![Part::ToolResult {
        call_id: "outer".into(),
        name: None,
        is_error: true,
        content: vec![
            Part::text("before"),
            Part::ToolResult {
                call_id: "inner".into(),
                name: None,
                is_error: false,
                content: vec![Part::text("nested"), image],
            },
            Part::text("after"),
        ],
    }])
}

#[cfg(test)]
mod block1_tests {
    use super::*;
    use crate::parse::Feed;
    use nexo_core::{ProviderConfig, StreamEvent};

    #[test]
    fn copilot_chat_models_disable_tool_images_while_responses_and_claude_allow_them() {
        let copilot_cfg = ProviderConfig::new(copilot::ID, copilot::BASE_URL, None);
        assert!(!supports_tool_images(&copilot_cfg, "gpt-5-mini"));
        assert!(!supports_tool_images(&copilot_cfg, "gpt-4.1"));
        assert!(supports_tool_images(&copilot_cfg, "claude-sonnet-5.5"));
        assert!(supports_tool_images(&copilot_cfg, "gpt-6"));
        let chat_cfg = ProviderConfig::new(openai_chat::ID, "https://api.openai.com/v1", None);
        assert!(!supports_tool_images(&chat_cfg, "gpt-5"));
    }

    #[test]
    fn auth_header_validation_rejects_multiline_keys() {
        let cfg = ProviderConfig::new(openai_chat::ID, "https://api.openai.com/v1", None);
        assert!(http::check_auth_headers(&cfg, Some("sk-good-token")).is_ok());
        assert!(http::check_auth_headers(&cfg, Some("sk-line1\nline2")).is_err());
    }

    #[test]
    fn chat_and_gemini_parsers_emit_usage_before_error_on_failure() {
        let mut chat = openai_chat::ChatParser::default();
        chat.feed(r#"{"id":"c1","model":"m","choices":[],"usage":{"prompt_tokens":100,"completion_tokens":20}}"#);
        let events = chat.fail("reset".into());
        assert!(matches!(events.first(), Some(StreamEvent::Usage(_))), "{events:?}");
        assert!(matches!(events.last(), Some(StreamEvent::Error(_))), "{events:?}");

        let mut gem = gemini::GeminiParser::default();
        gem.feed(r#"{"candidates":[{"content":{"parts":[{"text":"hi"}]}}],"usageMetadata":{"promptTokenCount":50,"candidatesTokenCount":10,"totalCachedTokenCount":25}}"#);
        let events = gem.fail("eof".into());
        assert!(matches!(events.first(), Some(StreamEvent::Usage(u)) if u.cache_read == 25), "{events:?}");
        assert!(matches!(events.last(), Some(StreamEvent::Error(_))), "{events:?}");
    }
}
