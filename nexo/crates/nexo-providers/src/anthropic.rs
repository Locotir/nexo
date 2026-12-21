//! Anthropic messages: `POST {base}/v1/messages`, content blocks, SSE with
//! named events and explicit cache breakpoints. Served compatibly by
//! several other vendors (`…/anthropic` base URLs).

mod family;
mod messages;
mod parser;
mod request;
#[cfg(test)]
mod tests;

pub use family::{binds_thinking, effort_levels, modern, off_thinks_less};
pub use parser::MessagesParser;
pub use request::{reply_size, MODERN_MAX_OUTPUT};

use async_trait::async_trait;
use nexo_core::{EventStream, ModelInfo, ModelRequest, Protocol, ProviderConfig, ProviderError};

use crate::http;

#[derive(Debug, Default, Clone, Copy)]
pub struct Anthropic;

pub const ID: &str = "anthropic";
pub const VERSION: &str = "2023-06-01";

/// The beta that lets the API drop a thinking block whose history was edited, instead of a 400.
pub const BINDING_BETA: &str = "thinking-binding-controls-2026-08-01";

/// The fields of a messages body that `/v1/messages/count_tokens` takes.
const COUNTED: &[&str] = &["model", "messages", "system", "tools", "tool_choice", "thinking", "mcp_servers"];

impl Anthropic {
    /// The headers `json` goes out with: the protocol's, and the binding beta when the body asks for it.
    fn headers_for(cfg: &ProviderConfig, key: Option<&str>, json: &serde_json::Value) -> reqwest::header::HeaderMap {
        let mut headers = Self::headers(cfg, key);
        if json["thinking"]["block_binding"].is_object() {
            let have = headers.get("anthropic-beta").and_then(|v| v.to_str().ok()).unwrap_or("").to_string();
            if !have.split(',').any(|b| b.trim() == BINDING_BETA) {
                let v = if have.is_empty() { BINDING_BETA.to_string() } else { format!("{have},{BINDING_BETA}") };
                if let Ok(v) = reqwest::header::HeaderValue::from_str(&v) {
                    headers.insert("anthropic-beta", v);
                }
            }
        }
        headers
    }

    /// The request that counts `req`'s input tokens: the address and the part of the body sent that counts.
    pub fn count_request(cfg: &ProviderConfig, req: &ModelRequest) -> Option<(String, serde_json::Value)> {
        let url = http::join_versioned(&cfg.base_url, "v1", "messages/count_tokens");
        Some((url, http::only(&Self::body(cfg, req), COUNTED)))
    }
}

#[async_trait]
impl Protocol for Anthropic {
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
        request::check_effort(cfg, req)?;
        let json = Self::body(cfg, req);
        crate::efforts::check_field(cfg, &req.model, json.pointer("/output_config/effort"))?;
        let headers = Self::headers_for(cfg, key, &json);
        let body = http::post_stream(&Self::url(cfg), headers, &json, cfg.idle_timeout()).await?;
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
        let mut headers = Self::headers_for(cfg, key, &body);
        headers.insert("accept", reqwest::header::HeaderValue::from_static("application/json"));
        http::counted(&http::post_json(&url, headers, &body).await?, "input_tokens")
    }

    async fn list_models(&self, cfg: &ProviderConfig, key: Option<&str>) -> Result<Vec<ModelInfo>, ProviderError> {
        use nexo_core::ErrorKind;
        use std::collections::HashSet;

        http::check_auth_headers(cfg, key)?;

        let invalid = || ProviderError::new(ErrorKind::Parse, "invalid Anthropic model pagination");
        let base = http::join_versioned(&cfg.base_url, "v1", "models");
        let mut url = reqwest::Url::parse(&base).map_err(|_| invalid())?;
        url.query_pairs_mut().append_pair("limit", "100");
        let mut models = Vec::new();
        let mut ids = HashSet::new();
        let mut cursors = HashSet::new();
        // A broken or hostile endpoint must not produce an unbounded traversal.
        for _ in 0..1000 {
            let v = http::get_json(url.as_str(), Self::headers(cfg, key)).await?;
            let data = v["data"].as_array().ok_or_else(invalid)?;
            for model in data {
                let id = model["id"].as_str().filter(|id| !id.is_empty()).ok_or_else(invalid)?;
                if !ids.insert(id.to_owned()) {
                    return Err(invalid());
                }
            }
            let more = v["has_more"].as_bool().ok_or_else(invalid)?;
            models.extend(crate::probe::anthropic_models(&v));
            if !more {
                return Ok(models);
            }
            let cursor = v["last_id"].as_str().filter(|id| !id.is_empty()).ok_or_else(invalid)?;
            if data.last().and_then(|m| m["id"].as_str()) != Some(cursor) || !cursors.insert(cursor.to_owned()) {
                return Err(invalid());
            }
            url.query_pairs_mut().clear().append_pair("limit", "100").append_pair("after_id", cursor);
        }
        Err(invalid())
    }
}
