//! Finding out, by asking, what answers at an address and what one of its
//! models can do: the setup behind `/model`. Every server kind has a route that
//! describes it (Ollama `/api/version`, `/api/tags`, `/api/show`; llama.cpp
//! `/props`; LM Studio `/api/v0/models`; vLLM and OpenRouter in `/v1/models`;
//! Anthropic and Gemini in their model lists); this module tries them, short
//! timeouts each, and says what it asked and what answered.

use std::time::Duration;

use nexo_core::{ModelInfo, Pricing, ProviderConfig, ServerProbe};
use reqwest::header::HeaderMap;
use serde_json::{json, Value};

use crate::http;
use crate::{anthropic, gemini};

/// How long one question waits; a server on this machine answers in milliseconds.
const ASK: Duration = Duration::from_secs(8);
/// How long the scan of this machine waits per port.
const SCAN: Duration = Duration::from_millis(700);

pub use nexo_core::provider::{kind_label, normalize_url, LOCAL};

/// An answer: the status and the body as JSON (`Null` when it is not JSON).
struct Answer {
    status: u16,
    body: Value,
}

impl Answer {
    fn ok(&self) -> bool {
        (200..300).contains(&self.status)
    }
}

async fn ask(
    method: reqwest::Method,
    url: &str,
    headers: HeaderMap,
    body: Option<&Value>,
    wait: Duration,
) -> Result<Answer, String> {
    let mut rb = http::client().map_err(|e| e.message)?.request(method, url).headers(headers).timeout(wait);
    if let Some(b) = body {
        rb = rb.json(b);
    }
    let resp = rb.send().await.map_err(|e| reason(&e))?;
    let status = resp.status().as_u16();
    let text = resp.text().await.unwrap_or_default();
    Ok(Answer { status, body: serde_json::from_str(&text).unwrap_or(Value::Null) })
}

async fn get(url: &str, headers: HeaderMap, wait: Duration) -> Result<Answer, String> {
    ask(reqwest::Method::GET, url, headers, None, wait).await
}

/// A connection failure in a few words.
fn reason(e: &reqwest::Error) -> String {
    if e.is_timeout() {
        "no answer in time".into()
    } else if e.is_connect() {
        "connection refused or host not found".into()
    } else {
        let s = e.to_string();
        s.split(": ").last().unwrap_or(&s).to_string()
    }
}

/// `scheme://host[:port]` of a URL.
pub fn root_of(url: &str) -> String {
    match reqwest::Url::parse(url) {
        Ok(u) => {
            let mut r = format!("{}://{}", u.scheme(), u.host_str().unwrap_or(""));
            if let Some(p) = u.port() {
                r.push_str(&format!(":{p}"));
            }
            r
        }
        Err(_) => url.trim_end_matches('/').to_string(),
    }
}

fn bearer(cfg: &ProviderConfig, key: Option<&str>) -> HeaderMap {
    let own: Vec<(&str, String)> = key.map(|k| ("authorization", format!("Bearer {k}"))).into_iter().collect();
    http::headers(cfg, &own)
}

/// Looks for the usual local servers at their usual ports, and for the configured providers in `own`
/// (`(name, base_url)`) at their own address, all at once: `(name, what answered)` for each one that is
/// running. An address that is not on this machine is never asked.
pub async fn scan_local(own: &[(String, String)]) -> Vec<(String, String)> {
    let usual = LOCAL.iter().map(|(name, root)| async move {
        // each port ends within 2 s whatever it does, so the scan always ends
        let found = tokio::time::timeout(Duration::from_secs(2), local_kind(root, SCAN)).await.ok()??;
        Some((name.to_string(), describe(&found)))
    });
    // A preset name only counts as covered by the usual-port scan when its address is that usual one;
    // Ollama moved to another port through OLLAMA_HOST is asked at its own address.
    let own = own.iter().filter(|(name, url)| !at_usual_address(name, url)).map(|(name, url)| async move {
        if !nexo_core::provider::on_this_machine(url) {
            return None;
        }
        let what = tokio::time::timeout(Duration::from_secs(2), own_server(url)).await.ok()??;
        Some((name.clone(), what))
    });
    let (usual, own) = futures::join!(futures::future::join_all(usual), futures::future::join_all(own));
    usual.into_iter().chain(own).flatten().collect()
}

/// Whether a configured provider named like a preset sits at that preset's usual address, so the
/// usual-port scan already asks it.
fn at_usual_address(name: &str, url: &str) -> bool {
    let same_host = |r: String| r.replace("//127.0.0.1", "//localhost");
    let root = same_host(root_of(&normalize_url(url)));
    LOCAL.iter().any(|(p, usual)| *p == name && same_host(root_of(usual)) == root)
}

fn describe(found: &Local) -> String {
    let mut what = found.label();
    if let Some(v) = &found.version {
        what.push_str(&format!(" {v}"));
    }
    what
}

/// What answers at a configured provider's own address: a known server kind at its root, or any server
/// that lists models where the provider's `base_url` says.
async fn own_server(url: &str) -> Option<String> {
    let base = normalize_url(url);
    let root = root_of(&base);
    if let Some(found) = local_kind(&root, SCAN).await {
        return Some(describe(&found));
    }
    for route in [format!("{base}/models"), format!("{root}/v1/models")] {
        if let Ok(a) = get(&route, HeaderMap::new(), SCAN).await {
            if a.ok() {
                return Some("OpenAI-compatible server".into());
            }
        }
    }
    None
}

/// A server that describes itself on its own routes.
struct Local {
    kind: &'static str,
    version: Option<String>,
    /// What the describing route said (the model list or the properties).
    body: Value,
}

impl Local {
    fn label(&self) -> String {
        kind_label(self.kind).to_string()
    }
}

/// Ollama, llama.cpp or LM Studio at `root`, by the route each one has.
async fn local_kind(root: &str, wait: Duration) -> Option<Local> {
    let none = HeaderMap::new();
    if let Ok(a) = get(&format!("{root}/api/version"), none.clone(), wait).await {
        if a.ok() {
            if let Some(v) = a.body["version"].as_str() {
                return Some(Local { kind: "ollama", version: Some(v.to_string()), body: a.body.clone() });
            }
        }
    }
    if let Ok(a) = get(&format!("{root}/props"), none.clone(), wait).await {
        if a.ok() && a.body.get("default_generation_settings").is_some() {
            let version = a.body["build_info"].as_str().map(String::from);
            return Some(Local { kind: "llama.cpp", version, body: a.body });
        }
    }
    if let Ok(a) = get(&format!("{root}/api/v1/models"), none.clone(), wait).await {
        if a.ok() && (a.body["models"].is_array() || a.body["data"].is_array()) {
            return Some(Local { kind: "lmstudio", version: None, body: a.body });
        }
    }
    if let Ok(a) = get(&format!("{root}/api/v0/models"), none.clone(), wait).await {
        if a.ok() && a.body["data"].is_array() {
            return Some(Local { kind: "lmstudio", version: None, body: a.body });
        }
    }
    // vLLM: `/version` and an OpenAI model list whose entries carry `max_model_len`
    if let Ok(a) = get(&format!("{root}/v1/models"), none, wait).await {
        let vllm = a.body["data"]
            .as_array()
            .is_some_and(|d| d.iter().any(|m| m["owned_by"] == "vllm" || m.get("max_model_len").is_some()));
        if a.ok() && vllm {
            let version = match get(&format!("{root}/version"), HeaderMap::new(), wait).await {
                Ok(v) => v.body["version"].as_str().map(String::from),
                Err(_) => None,
            };
            return Some(Local { kind: "vllm", version, body: a.body });
        }
    }
    None
}

/// What answers at the provider's address, the protocol to talk to it and its
/// models. `Err` only when nothing answers at all; a server that wants a key
/// comes back with `needs_key` and no models.
pub async fn server(cfg: &ProviderConfig, key: Option<&str>) -> Result<ServerProbe, String> {
    server_for(None, cfg, key).await
}

pub async fn server_for(name: Option<&str>, cfg: &ProviderConfig, key: Option<&str>) -> Result<ServerProbe, String> {
    let base = normalize_url(&cfg.base_url);
    let mut cfg = cfg.clone();
    cfg.base_url = base.clone();
    if let Some(list) = crate::vendors::by_protocol(&cfg.protocol).and_then(|v| v.list) {
        return cloud_list(&cfg, key, list.as_str()).await;
    }
    if cfg.protocol == "mock" {
        return Ok(ServerProbe {
            kind: "mock".into(),
            protocol: cfg.protocol.clone(),
            base_url: base,
            models: cfg.models.iter().map(|m| ModelInfo { id: m.clone(), tools: true, ..Default::default() }).collect(),
            trail: vec!["mock: the built-in test provider".into()],
            ..Default::default()
        });
    }
    if crate::efforts::codex(&cfg) {
        let url = codex_catalog_url(&base);
        if let Ok(answer) = get(&url, bearer(&cfg, key), ASK).await {
            if let Some(models) = crate::codex::catalog(&answer.body).filter(|_| answer.ok()) {
                if models.is_empty() {
                    if let Some(name) = name {
                        crate::modellist::remember(name, &cfg, models);
                    }
                    return Err(CODEX_EMPTY_CATALOG.into());
                }
                return Ok(ServerProbe {
                    kind: "subscription".into(),
                    protocol: cfg.protocol.clone(),
                    base_url: base,
                    models,
                    trail: vec!["Codex: live model catalog and reasoning levels".into()],
                    ..Default::default()
                });
            }
        }
    }
    if crate::efforts::xai(&cfg) {
        let url = http::openai_url(&cfg, "language-models");
        let a = get(&url, bearer(&cfg, key), ASK).await?;
        return Ok(ServerProbe {
            kind: "xai".into(),
            protocol: cfg.protocol,
            base_url: base,
            models: if a.ok() { xai_models(&a.body) } else { Vec::new() },
            needs_key: matches!(a.status, 401 | 403),
            trail: vec![format!("xAI language-models: {}", a.status)],
            ..Default::default()
        });
    }
    let cached = crate::modellist::Snapshot::load().route_models(name, &cfg);
    if crate::codex::authoritative(&cfg, cached.is_some()) {
        let models = cached.unwrap_or_default();
        if models.is_empty() {
            return Err(CODEX_EMPTY_CATALOG.into());
        }
        return Ok(ServerProbe {
            kind: "subscription".into(),
            protocol: cfg.protocol.clone(),
            base_url: base,
            models,
            trail: vec!["Codex: cached model catalog".into()],
            ..Default::default()
        });
    }
    if cfg.login.is_some() && !cfg.models.is_empty() {
        return Ok(ServerProbe {
            kind: "subscription".into(),
            protocol: cfg.protocol.clone(),
            base_url: base,
            models: cfg.models.iter().map(|m| ModelInfo { id: m.clone(), tools: true, ..Default::default() }).collect(),
            trail: vec!["subscription: configured fallback (catalog unavailable)".into()],
            ..Default::default()
        });
    }
    let root = root_of(&base);
    let mut trail = Vec::new();
    let mut probe = ServerProbe {
        kind: "openai-compatible".into(),
        protocol: if cfg.protocol.is_empty() { "openai-chat".into() } else { cfg.protocol.clone() },
        base_url: base.clone(),
        ..Default::default()
    };
    let is_local_host = nexo_core::provider::on_this_machine(&base);
    if is_local_host {
        if let Some(local) = local_kind(&root, ASK).await {
            probe.kind = local.kind.into();
            probe.version = local.version.clone();
            // every one of them speaks the OpenAI protocol under /v1
            probe.protocol = "openai-chat".into();
            probe.base_url = format!("{root}/v1");
            trail.push(format!(
                "{} {}answers at {root}",
                local.label(),
                local.version.as_deref().map(|v| format!("{v} ")).unwrap_or_default()
            ));
            match local.kind {
                "ollama" => {
                    if let Ok(a) = get(&format!("{root}/api/tags"), HeaderMap::new(), ASK).await {
                        probe.models = a.body["models"]
                            .as_array()
                            .map(|ms| {
                                ms.iter()
                                    .filter_map(|m| m["name"].as_str())
                                    .map(|id| ModelInfo { id: id.into(), ..Default::default() })
                                    .collect()
                            })
                            .unwrap_or_default();
                        trail.push(format!("/api/tags: {} models pulled", probe.models.len()));
                    }
                }
                "lmstudio" => {
                    let list = local.body["models"].as_array().or_else(|| local.body["data"].as_array());
                    probe.models = list
                        .map(|ms| {
                            ms.iter()
                                .filter(|m| m["type"] != "embeddings" && m["type"] != "embedding")
                                .map(lmstudio_info)
                                .collect()
                        })
                        .unwrap_or_default();
                    let route = if local.body["models"].is_array() { "/api/v1/models" } else { "/api/v0/models" };
                    trail.push(format!("{route}: {} models", probe.models.len()));
                }
                "vllm" => {
                    probe.models = openai_models(&local.body);
                    trail.push(format!("/v1/models: {} served", probe.models.len()));
                }
                _ => {}
            }
            if !probe.models.is_empty() {
                probe.models.sort_by(|a, b| a.id.cmp(&b.id));
                probe.trail = trail;
                return Ok(probe);
            }
        }
    }
    let url = http::openai_url(&cfg, "models");
    let a = get(&url, bearer(&cfg, key), ASK).await.map_err(|e| format!("nothing answers at {base}: {e}"))?;
    match a.status {
        200..=299 => {
            probe.models = openai_models(&a.body);
            if base.contains("openrouter.ai") {
                probe.kind = "openrouter".into();
            } else if is_local_host
                && a.body["data"].as_array().is_some_and(|d| d.iter().any(|m| m["owned_by"] == "vllm"))
            {
                probe.kind = "vllm".into();
            }
            trail.push(format!("{url}: {} models", probe.models.len()));
            // a list anyone can read proves nothing about a key: asked again without it
            if key.is_some() {
                let bare = get(&url, bearer(&cfg, None), ASK).await;
                probe.key_proved = bare.is_ok_and(|b| matches!(b.status, 401 | 403));
            }
        }
        401 | 403 => {
            probe.needs_key = true;
            trail.push(format!(
                "{url}: {} | {}",
                a.status,
                if key.is_some() { "the key was refused" } else { "a key is needed" }
            ));
        }
        404 => trail.push(format!("{url}: 404, this server has no model list; type the model name")),
        s => trail.push(format!("{url}: {s} {}", http::pretty_error(&a.body.to_string()))),
    }
    probe.trail = trail;
    Ok(probe)
}

/// Anthropic and Gemini: their own model lists, through the adapters' headers.
async fn cloud_list(cfg: &ProviderConfig, key: Option<&str>, kind: &str) -> Result<ServerProbe, String> {
    let (url, headers) = match kind {
        "anthropic" => {
            (http::join_versioned(&cfg.base_url, "v1", "models?limit=100"), anthropic::Anthropic::headers(cfg, key))
        }
        _ => (http::join_versioned(&cfg.base_url, "v1beta", "models?pageSize=200"), gemini::Gemini::headers(cfg, key)),
    };
    let a = get(&url, headers, ASK).await.map_err(|e| format!("nothing answers at {}: {e}", cfg.base_url))?;
    let mut probe = ServerProbe {
        kind: kind.into(),
        protocol: cfg.protocol.clone(),
        base_url: cfg.base_url.clone(),
        ..Default::default()
    };
    match a.status {
        200..=299 => {
            probe.models = if kind == "anthropic" { anthropic_models(&a.body) } else { gemini_models(&a.body) };
            probe.trail.push(format!("{}: {} models", kind_label(kind), probe.models.len()));
            // these lists are never public: an answer with a key is the key accepted
            probe.key_proved = key.is_some();
        }
        400 | 401 | 403 => {
            probe.needs_key = true;
            probe.trail.push(format!(
                "{}: {} | {}",
                kind_label(kind),
                a.status,
                if key.is_some() { "the key was refused" } else { "a key is needed" }
            ));
        }
        s => probe.trail.push(format!("{}: {s} {}", kind_label(kind), http::pretty_error(&a.body.to_string()))),
    }
    Ok(probe)
}

mod catalog;
mod details;
mod reasoning;
#[cfg(test)]
mod tests;

pub use catalog::{
    anthropic_models, codex_models, copilot_models, openai_models, xai_models, CODEX_CATALOG_CLIENT_VERSION,
};
pub(crate) use catalog::{codex_catalog_url, CODEX_EMPTY_CATALOG};
use catalog::{gemini_models, lmstudio_info, u32_of};
pub use details::{after_first_request, load_and_probe, model_details, probe_local_loaded};
pub use reasoning::{effort_levels, off_thinks_less, side_reasoning, xai_levels, XAI_LEVELS};
