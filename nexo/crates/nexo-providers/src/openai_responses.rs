//! OpenAI responses: `POST {base}/responses`, an `input` list of typed
//! items, SSE of typed events. Preferred by OpenAI and xAI for their
//! reasoning models; reasoning comes back as opaque items that must be
//! echoed on the next request.

mod input;
mod parser;
#[cfg(test)]
mod tests;

use async_trait::async_trait;
use input::input_items;
use nexo_core::{
    ErrorKind, EventStream, ModelInfo, ModelRequest, Protocol, ProviderConfig, ProviderError, ReasoningConfig,
};
pub use parser::{usage, ResponsesParser};
use serde_json::{json, Value};

use crate::catalogue::Catalogue;
use crate::http;
use crate::openai_chat::{temp, OpenAiChat};
use crate::sse::SseEvent;

#[derive(Debug, Default, Clone, Copy)]
pub struct OpenAiResponses;

pub const ID: &str = "openai-responses";

/// The fields of a responses body that `/responses/input_tokens` takes.
const COUNTED: &[&str] = &[
    "model",
    "input",
    "instructions",
    "tools",
    "tool_choice",
    "reasoning",
    "text",
    "parallel_tool_calls",
    "truncation",
    "previous_response_id",
    "conversation",
];

impl OpenAiResponses {
    pub fn url(cfg: &ProviderConfig) -> String {
        http::openai_url(cfg, "responses")
    }

    /// The request that counts `req`'s input tokens: the address and the part of the body sent that counts.
    pub fn count_request(cfg: &ProviderConfig, req: &ModelRequest) -> Option<(String, Value)> {
        Some((http::openai_url(cfg, "responses/input_tokens"), http::only(&Self::body(cfg, req), COUNTED)))
    }

    /// Refuses, before anything is sent, an effort the model's own list does not have: the level is never
    /// lowered in silence. On a Codex route, raw `ultra` is not a wire level and is refused even when listed.
    pub fn check_effort(cfg: &ProviderConfig, req: &ModelRequest) -> Result<(), ProviderError> {
        let e = match req.reasoning {
            Some(ReasoningConfig::Effort(e)) => e,
            Some(ReasoningConfig::Budget(b)) => nexo_core::Effort::from_budget(b),
            _ => return Ok(()),
        };
        crate::efforts::check_wire(cfg, &req.model, e.as_str())
    }

    /// JSON [`Protocol::stream`] would post, after `named_effort` and extras. Refuses a final
    /// `reasoning.effort` the route cannot send, so a catalog entry or an extra cannot smuggle raw `ultra`
    /// onto Codex. This adapter does not resolve a local preset into that field.
    pub(crate) fn postable(cfg: &ProviderConfig, req: &ModelRequest) -> Result<Value, ProviderError> {
        Self::check_effort(cfg, req)?;
        let json = Self::body(cfg, req);
        crate::efforts::check_field(cfg, &req.model, json.pointer("/reasoning/effort"))?;
        Ok(json)
    }

    pub fn body(cfg: &ProviderConfig, req: &ModelRequest) -> Value {
        Self::body_in(cfg, req, crate::catalogue::cached().as_deref())
    }

    /// `body` with the model catalogue given, so a test does not depend on the one cached on disk.
    fn body_in(cfg: &ProviderConfig, req: &ModelRequest, catalogue: Option<&Catalogue>) -> Value {
        let input = input_items(req);
        let mut body = json!({"model": req.model, "input": input, "stream": true});
        // a subscription backend (ChatGPT's) sets the limit itself, rejects a sampling temperature and
        // wants the instructions even when empty
        let subscription = cfg.extra.get("omit_max_tokens").and_then(|v| v.as_bool()).unwrap_or(false);
        if !subscription {
            body["max_output_tokens"] = json!(req.max_tokens);
        }
        body["store"] = json!(cfg.extra.get("store").and_then(|v| v.as_bool()).unwrap_or(false));
        let salt = req.cache_salt.as_deref().filter(|s| !s.is_empty());
        let key_allowed = cache_key_allowed(cfg);
        let instructions = if !key_allowed {
            match salt {
                Some(s) if req.system.is_empty() => format!("<!-- cache-salt: {s} -->"),
                Some(s) => format!("<!-- cache-salt: {s} -->\n{}", req.system),
                None => req.system.clone(),
            }
        } else {
            req.system.clone()
        };
        if subscription || !instructions.is_empty() {
            body["instructions"] = json!(instructions);
        }
        let fixed = crate::openai_chat::default_temperature_only(cfg, &req.model);
        if let (Some(t), false, false) = (req.temperature, subscription, fixed) {
            body["temperature"] = temp(t);
        }
        if !req.tools.is_empty() {
            body["tools"] = Value::Array(
                req.tools
                    .iter()
                    // `strict: false`: left out, the API takes the schema as strict where it can, and then the
                    // model writes every optional argument on every call (`"wait_until": "", "detach": false`).
                    .map(|t| json!({"type": "function", "name": t.name, "description": t.description, "strict": false, "parameters": t.parameters}))
                    .collect(),
            );
            if req.no_tool_call {
                body["tool_choice"] = json!("none");
            }
        }
        let mut include = Vec::new();
        match req.reasoning {
            Some(ReasoningConfig::Effort(e)) => {
                // sent as asked: a level the model's list lacks is refused before the request ([`Self::check_effort`])
                if e == nexo_core::Effort::None {
                    body["reasoning"] = json!({"effort": "none"});
                } else {
                    body["reasoning"] = json!({"effort": e.as_str(), "summary": "auto"});
                    include.push("reasoning.encrypted_content");
                }
            }
            Some(ReasoningConfig::Budget(b)) => {
                body["reasoning"] = json!({"effort": nexo_core::Effort::from_budget(b).as_str(), "summary": "auto"});
                include.push("reasoning.encrypted_content");
            }
            _ => {}
        }
        if cfg.extra.get("include_reasoning").and_then(|v| v.as_bool()).unwrap_or(false) && include.is_empty() {
            include.push("reasoning.encrypted_content");
        }
        // With no reasoning setting, a model that reasons by default still produces reasoning items, and with
        // `store: false` they come back only when asked for (encrypted); without them the next round of a tool
        // loop starts without the model's earlier reasoning. Sent only where the catalogue says the model
        // reasons, because a model that does not reason answers 400 to the field.
        if include.is_empty()
            && req.reasoning.is_none()
            && !body["store"].as_bool().unwrap_or(false)
            && reasons_by_default(cfg, &req.model, catalogue)
        {
            include.push("reasoning.encrypted_content");
        }
        if !include.is_empty() {
            body["include"] = json!(include);
        }
        if key_allowed {
            let cache_key = match (req.session_id.as_deref(), salt) {
                (Some(id), Some(s)) => Some(format!("{id}:{s}")),
                (Some(id), None) => Some(id.to_string()),
                (None, Some(s)) => Some(s.to_string()),
                (None, None) => None,
            };
            if let Some(k) = cache_key {
                body["prompt_cache_key"] = json!(k);
            }
        }
        if let Some(level) = &req.named_effort {
            body["reasoning"] = json!({"effort": level});
        }
        for (k, v) in &req.extra {
            if subscription && k == "max_output_tokens" {
                continue; // this server rejects a client-supplied reply limit
            }
            body[k] = v.clone();
        }
        if let Some(cap) = req.output_ceiling.filter(|_| !subscription) {
            body["max_output_tokens"] =
                json!(crate::output::bounded(body.get("max_output_tokens"), req.max_tokens, cap));
        }
        body
    }

    /// The request headers: the protocol's, and on a ChatGPT login the session and sticky routing
    /// headers (`session_id`, `session-id`, `thread-id`, `x-client-request-id`, and the backend's
    /// latest `x-codex-turn-state` when seen for this session) so consecutive calls stay pinned to
    /// the same KV-cache replica. A header set in the provider's config wins.
    pub fn request_headers(cfg: &ProviderConfig, key: Option<&str>, req: &ModelRequest) -> reqwest::header::HeaderMap {
        let mut h = OpenAiChat::headers(cfg, key);
        if let Some(routed) = codex_route_key(cfg, req) {
            if let Ok(v) = reqwest::header::HeaderValue::from_str(&routed) {
                for name in ["session_id", "session-id", "thread-id", "x-client-request-id"] {
                    if !h.contains_key(name) {
                        h.insert(reqwest::header::HeaderName::from_static(name), v.clone());
                    }
                }
            }
            if !h.contains_key(TURN_STATE_HEADER) {
                if let Some(state) = lookup_turn_state(&routed) {
                    if let Ok(v) = reqwest::header::HeaderValue::from_str(&state) {
                        h.insert(reqwest::header::HeaderName::from_static(TURN_STATE_HEADER), v);
                    }
                }
            }
        }
        h
    }

    pub fn parse(events: impl futures::Stream<Item = Result<SseEvent, String>> + Send + 'static) -> EventStream {
        crate::parse::run(events, ResponsesParser::default())
    }
}

/// Whether the catalogue says `model` reasons, on a server known to take `reasoning.encrypted_content`
/// (OpenAI itself and a ChatGPT login). Any other server, or a catalogue that does not say, is no.
fn reasons_by_default(cfg: &ProviderConfig, model: &str, catalogue: Option<&Catalogue>) -> bool {
    let preset = if cfg.login.as_deref() == Some("codex") {
        "codex"
    } else if crate::openai_chat::is_openai(cfg) {
        "openai"
    } else if cfg.login.as_deref() == Some("xai")
        || reqwest::Url::parse(&cfg.base_url)
            .ok()
            .and_then(|u| u.host_str().map(|h| h.eq_ignore_ascii_case("api.x.ai")))
            .unwrap_or(false)
    {
        "xai"
    } else {
        return false;
    };
    catalogue.and_then(|c| c.lookup(preset, model)).and_then(|e| e.reasoning) == Some(true)
}

/// Sticky KV-cache replica routing token returned by the ChatGPT Codex backend.
const TURN_STATE_HEADER: &str = "x-codex-turn-state";
const MAX_TURN_STATES: usize = 64;
const MAX_TURN_STATE_BYTES: usize = 4096;

static TURN_STATES: std::sync::Mutex<Vec<(String, String)>> = std::sync::Mutex::new(Vec::new());

fn codex_route_key(cfg: &ProviderConfig, req: &ModelRequest) -> Option<String> {
    if cfg.login.as_deref() != Some("codex") {
        return None;
    }
    let salt = req.cache_salt.as_deref().filter(|s| !s.is_empty());
    match (req.session_id.as_deref(), salt) {
        (Some(id), Some(s)) => Some(format!("{id}:{s}")),
        (Some(id), None) => Some(id.to_string()),
        (None, Some(s)) => Some(s.to_string()),
        (None, None) => None,
    }
}

fn lookup_turn_state(route_key: &str) -> Option<String> {
    let states = TURN_STATES.lock().unwrap_or_else(|e| e.into_inner());
    states.iter().rev().find(|(k, _)| k == route_key).map(|(_, v)| v.clone())
}

fn save_turn_state(route_key: &str, headers: &reqwest::header::HeaderMap) {
    let Some(val) = headers.get(TURN_STATE_HEADER).and_then(|v| v.to_str().ok()).map(str::trim) else {
        return;
    };
    if val.is_empty() || val.len() > MAX_TURN_STATE_BYTES || reqwest::header::HeaderValue::from_str(val).is_err() {
        return;
    }
    let mut states = TURN_STATES.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(pos) = states.iter().position(|(k, _)| k == route_key) {
        states.remove(pos);
    }
    if states.len() >= MAX_TURN_STATES {
        states.remove(0);
    }
    states.push((route_key.to_string(), val.to_string()));
}

/// On by default only where the field is known to be accepted (OpenAI itself and a ChatGPT login);
/// `extra.prompt_cache_key` turns it on or off for any other server.
fn cache_key_allowed(cfg: &ProviderConfig) -> bool {
    let known = cfg.login.as_deref() == Some("codex") || crate::openai_chat::is_openai(cfg);
    cfg.extra.get("prompt_cache_key").and_then(|v| v.as_bool()).unwrap_or(known)
}
#[async_trait]
impl Protocol for OpenAiResponses {
    fn id(&self) -> &'static str {
        ID
    }

    async fn stream(
        &self,
        cfg: &ProviderConfig,
        key: Option<&str>,
        req: &ModelRequest,
    ) -> Result<EventStream, ProviderError> {
        http::check_auth_headers(cfg, key)?;
        let json = Self::postable(cfg, req)?;
        let (body, resp_headers) = http::post_stream_with_headers(
            &Self::url(cfg),
            Self::request_headers(cfg, key, req),
            &json,
            cfg.idle_timeout(),
        )
        .await?;
        if let Some(route_key) = codex_route_key(cfg, req) {
            save_turn_state(&route_key, &resp_headers);
        }
        Ok(Self::parse(http::sse(body)))
    }

    async fn count_input(
        &self,
        cfg: &ProviderConfig,
        key: Option<&str>,
        req: &ModelRequest,
    ) -> Result<Option<u64>, ProviderError> {
        http::check_auth_headers(cfg, key)?;
        let Some((url, body)) = Self::count_request(cfg, req) else { return Ok(None) };
        let v = http::post_json(&url, Self::request_headers(cfg, key, req), &body).await?;
        http::counted(&v, "input_tokens")
    }

    async fn list_models(&self, cfg: &ProviderConfig, key: Option<&str>) -> Result<Vec<ModelInfo>, ProviderError> {
        http::check_auth_headers(cfg, key)?;
        if crate::efforts::codex(cfg) {
            // Codex uses a different envelope and requires a client version, not /v1/models.
            let url = crate::probe::codex_catalog_url(&cfg.base_url);
            let body = http::get_json(&url, OpenAiChat::headers(cfg, key)).await?;
            let models = crate::probe::codex_models(&body);
            if models.is_empty() {
                return Err(ProviderError::new(ErrorKind::Parse, crate::probe::CODEX_EMPTY_CATALOG));
            }
            return Ok(models);
        }
        OpenAiChat.list_models(cfg, key).await
    }
}

#[cfg(test)]
mod catalogue_tests {
    use super::*;
    #[tokio::test]
    async fn codex_empty_catalog_is_diagnostic() {
        let server = httpmock::MockServer::start_async().await;
        let mock = server
            .mock_async(|when, then| {
                when.path("/models").query_param("client_version", crate::probe::CODEX_CATALOG_CLIENT_VERSION);
                then.status(200).json_body(json!({"models": []}));
            })
            .await;
        let mut cfg = ProviderConfig::new("openai-responses", &server.base_url(), None);
        cfg.login = Some("codex".into());
        let err = OpenAiResponses.list_models(&cfg, Some("synthetic")).await.unwrap_err();
        assert!(err.to_string().contains("no usable models"));
        mock.assert_async().await;
    }

    #[tokio::test]
    async fn codex_catalog_uses_subscription_route_headers_and_exact_levels() {
        let server = httpmock::MockServer::start_async().await;
        let mock = server
            .mock_async(|when, then| {
                when.method(httpmock::Method::GET)
                    .path("/backend-api/codex/models")
                    .query_param("client_version", crate::probe::CODEX_CATALOG_CLIENT_VERSION)
                    .header("authorization", "Bearer synthetic")
                    .header("chatgpt-account-id", "test-account");
                then.status(200).json_body(json!({"models":[{
                    "slug":"new-codex", "supported_reasoning_levels":[{"effort":"xhigh"},{"effort":"ultra"}]
                }]}));
            })
            .await;
        let mut cfg =
            ProviderConfig::new("openai-responses", &format!("{}/backend-api/codex", server.base_url()), None);
        cfg.login = Some("codex".into());
        cfg.headers.insert("chatgpt-account-id".into(), "test-account".into());
        let models = OpenAiResponses.list_models(&cfg, Some("synthetic")).await.unwrap();
        assert_eq!(models[0].efforts, ["xhigh", "ultra"]);
        mock.assert_async().await;
    }
}
