//! The body a request goes out as: what the provider receives, and so what counts against its window. Whatever a
//! protocol leaves out of it (reasoning it is not sent, foreign thinking, unsigned blocks) is not there to count,
//! and whatever it adds (framing, tool schemas, cache markers) is.

use nexo_core::{ModelRequest, ProviderConfig};
use serde_json::Value;

use crate::{anthropic, copilot, gemini, openai_chat, openai_responses};

/// A request as its protocol sends it.
#[derive(Debug, Clone)]
pub struct Compiled {
    /// The body, as the adapter builds it for the wire.
    pub body: Value,
    /// Where in `body` the conversation is (a JSON pointer to its array of messages or items), for a protocol
    /// that has one; everything else in the body is the same from one request of a session to the next.
    pub turns: Option<&'static str>,
}

impl Compiled {
    /// The conversation's items, in the order they are sent.
    pub fn turns(&self) -> &[Value] {
        self.turns.and_then(|p| self.body.pointer(p)).and_then(Value::as_array).map_or(&[], Vec::as_slice)
    }
}

/// The protocol `cfg` sends `req` with, after Copilot's routing: its id and the configuration it is sent with.
fn routed<'a>(
    cfg: &'a ProviderConfig,
    req: &ModelRequest,
    shaped: &'a mut Option<ProviderConfig>,
) -> (&'static str, &'a ProviderConfig) {
    if cfg.protocol != copilot::ID {
        let id = match cfg.protocol.as_str() {
            anthropic::ID => anthropic::ID,
            openai_chat::ID => openai_chat::ID,
            openai_responses::ID => openai_responses::ID,
            gemini::ID => gemini::ID,
            _ => "",
        };
        return (id, cfg);
    }
    let route = copilot::route(&req.model);
    let id = match route {
        copilot::Route::Messages => anthropic::ID,
        copilot::Route::Responses => openai_responses::ID,
        copilot::Route::Chat => openai_chat::ID,
    };
    (id, shaped.insert(copilot::shape(cfg, Some(req), route)))
}

/// `req` as `cfg`'s protocol sends it. A protocol this crate does not build bodies for (the mock, an external
/// client) gets the protocol-neutral request, with no conversation to point at.
pub fn compile(cfg: &ProviderConfig, req: &ModelRequest) -> Compiled {
    let mut shaped = None;
    let (id, cfg) = routed(cfg, req, &mut shaped);
    match id {
        anthropic::ID => Compiled { body: anthropic::Anthropic::body(cfg, req), turns: Some("/messages") },
        openai_chat::ID => Compiled { body: openai_chat::OpenAiChat::body(cfg, req), turns: Some("/messages") },
        openai_responses::ID => {
            let mut body = openai_responses::OpenAiResponses::body(cfg, req);
            // Codex login supplies this default at send time when it is not explicit in the config.
            if cfg.login.as_deref() == Some("codex") && !cfg.extra.contains_key("omit_max_tokens") {
                if let Some(o) = body.as_object_mut() {
                    o.remove("max_output_tokens");
                }
            }
            Compiled { body, turns: Some("/input") }
        }
        gemini::ID => Compiled { body: gemini::Gemini::body(cfg, req), turns: Some("/contents") },
        _ => Compiled {
            body: serde_json::json!([
                req.model,
                req.system,
                req.messages,
                req.tools,
                req.no_tool_call,
                req.reasoning,
                req.extra,
                req.max_tokens.min(req.output_ceiling.unwrap_or(u32::MAX))
            ]),
            turns: None,
        },
    }
}
