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
    let mut codex_empty = false;
    if cfg.login.as_deref() == Some("codex") {
        let url = codex_catalog_url(&base);
        if let Ok(answer) = get(&url, bearer(&cfg, key), ASK).await {
            let models = codex_models(&answer.body);
            if answer.ok() && models.is_empty() {
                codex_empty = true;
            }
            if answer.ok() && !models.is_empty() {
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
    // a subscription backend lists no models to an account: the ones nexo knows are offered, and the
    // test request is the proof that the login works
    if cfg.login.is_some() && !cfg.models.is_empty() {
        return Ok(ServerProbe {
            kind: "subscription".into(),
            protocol: cfg.protocol.clone(),
            base_url: base,
            models: cfg.models.iter().map(|m| ModelInfo { id: m.clone(), tools: true, ..Default::default() }).collect(),
            trail: if codex_empty {
                vec![
                    CODEX_EMPTY_CATALOG.into(),
                    "subscription: configured models used as fallback; not verified by the catalog".into(),
                ]
            } else {
                vec!["subscription: the models nexo knows for this login".into()]
            },
            ..Default::default()
        });
    }
    if codex_empty {
        return Err(CODEX_EMPTY_CATALOG.into());
    }
    let root = root_of(&base);
    let mut trail = Vec::new();
    let mut probe = ServerProbe {
        kind: "openai-compatible".into(),
        protocol: if cfg.protocol.is_empty() { "openai-chat".into() } else { cfg.protocol.clone() },
        base_url: base.clone(),
        ..Default::default()
    };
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
                probe.models = local.body["data"]
                    .as_array()
                    .map(|ms| ms.iter().filter(|m| m["type"] != "embeddings").map(lmstudio_info).collect())
                    .unwrap_or_default();
                trail.push(format!("/api/v0/models: {} models", probe.models.len()));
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
    let url = http::join_openai(&base, "models");
    let a = get(&url, bearer(&cfg, key), ASK).await.map_err(|e| format!("nothing answers at {base}: {e}"))?;
    match a.status {
        200..=299 => {
            probe.models = openai_models(&a.body);
            if base.contains("openrouter.ai") {
                probe.kind = "openrouter".into();
            } else if a.body["data"].as_array().is_some_and(|d| d.iter().any(|m| m["owned_by"] == "vllm")) {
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

/// Anthropic's model capabilities (API 2026-10-21); absent metadata stays unknown.
pub fn anthropic_models(body: &Value) -> Vec<ModelInfo> {
    body["data"]
        .as_array()
        .map(|ms| {
            ms.iter()
                .filter_map(|m| {
                    let caps = &m["capabilities"];
                    let efforts = ["low", "medium", "high", "xhigh", "max"]
                        .into_iter()
                        .filter(|l| caps["effort"][*l]["supported"] == true)
                        .map(String::from)
                        .collect();
                    Some(ModelInfo {
                        id: m["id"].as_str()?.into(),
                        display: m["display_name"].as_str().map(String::from),
                        context_window: u32_of(&m["max_input_tokens"]),
                        max_output: u32_of(&m["max_tokens"]),
                        reasoning: caps["thinking"]["supported"] == true,
                        efforts,
                        tools: true,
                        vision: caps["image_input"]["supported"].as_bool().unwrap_or(true),
                        ..Default::default()
                    })
                })
                .collect()
        })
        .unwrap_or_default()
}

pub(crate) const CODEX_EMPTY_CATALOG: &str = "Codex model catalog returned no usable models";

// The catalogue is keyed to Codex CLI compatibility, not the package version.
fn codex_catalog_version() -> &'static str {
    "0.172.0"
}

pub(crate) fn codex_catalog_url(base: &str) -> String {
    format!("{}/models?client_version={}", base.trim_end_matches('/'), codex_catalog_version())
}

/// Codex catalog names are not OpenAI `/models` ids. Keep exact effort names,
/// including special modes such as `ultra`; never equate them with `max`.
pub fn codex_models(body: &Value) -> Vec<ModelInfo> {
    body["models"]
        .as_array()
        .map(|ms| {
            ms.iter()
                .filter_map(|m| {
                    if m["visibility"] == "hide" {
                        return None;
                    }
                    let efforts: Vec<String> = m["supported_reasoning_levels"]
                        .as_array()
                        .map(|ls| ls.iter().filter_map(|l| l["effort"].as_str().map(String::from)).collect())
                        .unwrap_or_default();
                    Some(ModelInfo {
                        id: m["slug"].as_str()?.into(),
                        display: m["display_name"].as_str().map(String::from),
                        context_window: u32_of(&m["context_window"]),
                        reasoning: !efforts.is_empty(),
                        efforts,
                        tools: true,
                        ..Default::default()
                    })
                })
                .collect()
        })
        .unwrap_or_default()
}

fn gemini_models(body: &Value) -> Vec<ModelInfo> {
    body["models"]
        .as_array()
        .map(|ms| {
            ms.iter()
                .filter(|m| {
                    m["supportedGenerationMethods"].as_array().is_none_or(|g| g.iter().any(|x| x == "generateContent"))
                })
                .filter_map(|m| {
                    Some(ModelInfo {
                        id: m["name"].as_str()?.trim_start_matches("models/").to_string(),
                        display: m["displayName"].as_str().map(String::from),
                        context_window: u32_of(&m["inputTokenLimit"]),
                        max_output: u32_of(&m["outputTokenLimit"]),
                        reasoning: m["thinking"].as_bool().unwrap_or(false),
                        tools: true,
                        vision: true,
                        ..Default::default()
                    })
                })
                .collect()
        })
        .unwrap_or_default()
}

fn u32_of(v: &Value) -> Option<u32> {
    v.as_u64().filter(|n| *n > 0 && *n <= u32::MAX as u64).map(|n| n as u32)
}

/// The entries of an OpenAI-style `/models` list, with what each vendor adds to
/// them: `context_length` (OpenRouter, Together), `context_window` (Groq),
/// `max_context_length` (Mistral), `max_model_len` (vLLM), prices per token
/// (OpenRouter), `supported_parameters` and `capabilities`.
pub fn openai_models(body: &Value) -> Vec<ModelInfo> {
    let list = body["data"].as_array().or_else(|| body.as_array());
    let mut out: Vec<ModelInfo> = list.map(|ms| ms.iter().filter_map(openai_info).collect()).unwrap_or_default();
    out.sort_by(|a, b| a.id.cmp(&b.id));
    out
}

fn openai_info(m: &Value) -> Option<ModelInfo> {
    let id = m["id"].as_str()?.to_string();
    let first = |keys: &[&str]| keys.iter().find_map(|k| m.pointer(k).and_then(u32_of_ref));
    let context = first(&[
        "/context_length",
        "/context_window",
        "/max_context_length",
        "/max_model_len",
        "/top_provider/context_length",
    ]);
    let max_output = first(&["/top_provider/max_completion_tokens", "/max_output_tokens", "/max_completion_tokens"]);
    let params: Vec<&str> =
        m["supported_parameters"].as_array().map(|a| a.iter().filter_map(Value::as_str).collect()).unwrap_or_default();
    let caps = &m["capabilities"];
    let per_token = |k: &str| m["pricing"][k].as_str().and_then(|s| s.parse::<f64>().ok()).map(|x| x * 1e6);
    let pricing = match (per_token("prompt"), per_token("completion")) {
        (Some(input), Some(output)) => Some(Pricing {
            input,
            output,
            cache_read: per_token("input_cache_read").unwrap_or(0.0),
            cache_write: per_token("input_cache_write").unwrap_or(0.0),
            cache_write_1h: 0.0,
            long: None,
        }),
        _ => None,
    };
    let modalities = m.pointer("/architecture/input_modalities").and_then(Value::as_array);
    Some(ModelInfo {
        display: m["name"].as_str().filter(|n| *n != id).map(String::from),
        context_window: context,
        max_output,
        pricing,
        reasoning: params.iter().any(|p| *p == "reasoning" || *p == "include_reasoning") || caps["reasoning"] == true,
        tools: params.contains(&"tools") || caps["function_calling"] == true || caps["tool_calling"] == true,
        vision: modalities.is_some_and(|a| a.iter().any(|x| x == "image")) || caps["vision"] == true,
        id,
        ..Default::default()
    })
}

fn u32_of_ref(v: &Value) -> Option<u32> {
    u32_of(v).or_else(|| v.as_str().and_then(|s| s.parse::<u32>().ok()))
}

fn lmstudio_info(m: &Value) -> ModelInfo {
    let caps: Vec<&str> =
        m["capabilities"].as_array().map(|a| a.iter().filter_map(Value::as_str).collect()).unwrap_or_default();
    ModelInfo {
        id: m["id"].as_str().unwrap_or_default().to_string(),
        context_window: u32_of(&m["loaded_context_length"]).or_else(|| u32_of(&m["max_context_length"])),
        tools: caps.contains(&"tool_use"),
        vision: m["type"] == "vlm",
        ..Default::default()
    }
}

/// How the window Ollama serves with is raised: nexo talks to Ollama through its OpenAI-compatible routes, which take
/// no window, so the server's own setting decides.
const OLLAMA_RAISE: &str = "OLLAMA_CONTEXT_LENGTH on the server, or PARAMETER num_ctx in a Modelfile";

/// Ollama's `/api/ps`: the models it has loaded now.
async fn ollama_ps(root: &str) -> Option<Value> {
    get(&format!("{root}/api/ps"), HeaderMap::new(), ASK).await.ok().map(|a| a.body)
}

/// The window `model` is loaded with, in an `/api/ps` answer.
fn ollama_loaded(ps: &Value, model: &str) -> Option<u32> {
    ps["models"]
        .as_array()
        .and_then(|ms| ms.iter().find(|m| m["name"] == model || m["model"] == model))
        .and_then(|m| u32_of(&m["context_length"]))
}

/// `n`, the window the server has the model loaded with, as the model's window, and the fact of it: when it is below
/// the size `info` held (the model's own, which nexo would otherwise take), both numbers and where it is raised.
fn loaded_window(probe: &ServerProbe, info: &mut ModelInfo, n: u32) -> String {
    let full = info.context_window.replace(n);
    let (server, route, past, raise) = match probe.kind.as_str() {
        "ollama" => ("Ollama", "/api/ps", "Ollama cuts a longer prompt without an error", OLLAMA_RAISE),
        "llama.cpp" => {
            ("llama.cpp", "/props", "a longer prompt does not fit", "--ctx-size (-c) when llama-server starts")
        }
        _ => (
            "LM Studio",
            "/api/v0/models",
            "a longer prompt does not fit",
            "the context length in the model's load settings",
        ),
    };
    match full {
        Some(f) if f > n => format!(
            "context {n} from {server} {route}: the window it is loaded with now, below the {f} the model takes; {past} \
             (raise it with {raise})"
        ),
        _ => format!("context {n} from {server} {route} (the window it is loaded with now)"),
    }
}

/// What the server says of `model` once a request has loaded it, when that is new: Ollama loads a model on its first
/// request, so the window it serves with, unknown at the probe while the model was not loaded, is known after the
/// test request. `info` takes that window.
pub async fn after_first_request(probe: &ServerProbe, model: &str, info: &mut ModelInfo) -> Option<String> {
    if probe.kind != "ollama" {
        return None;
    }
    let n = ollama_loaded(&ollama_ps(&root_of(&probe.base_url)).await?, model)?;
    if info.context_window == Some(n) {
        return None;
    }
    Some(loaded_window(probe, info, n))
}

/// What the server itself says of one model, beyond its list: Ollama's
/// `/api/show` (the trained context, `thinking`, `tools`, `vision`) and the
/// window it serves with now (`/api/ps`); llama.cpp's `/props` (the `n_ctx` it
/// was started with). `(facts, where each came from)`.
pub async fn model_details(probe: &ServerProbe, model: &str) -> (ModelInfo, Vec<String>) {
    let mut info = probe
        .models
        .iter()
        .find(|m| m.id == model)
        .cloned()
        .unwrap_or_else(|| ModelInfo { id: model.into(), ..Default::default() });
    let mut said = Vec::new();
    let root = root_of(&probe.base_url);
    match probe.kind.as_str() {
        "ollama" => {
            let body = json!({"model": model});
            if let Ok(a) =
                ask(reqwest::Method::POST, &format!("{root}/api/show"), HeaderMap::new(), Some(&body), ASK).await
            {
                if a.ok() {
                    let caps: Vec<&str> = a.body["capabilities"]
                        .as_array()
                        .map(|c| c.iter().filter_map(Value::as_str).collect())
                        .unwrap_or_default();
                    info.tools = caps.contains(&"tools");
                    info.reasoning = caps.contains(&"thinking");
                    info.vision = caps.contains(&"vision");
                    said.push(format!(
                        "capabilities from Ollama /api/show: {}",
                        if caps.is_empty() { "none listed".into() } else { caps.join(", ") }
                    ));
                    let trained = a.body["model_info"].as_object().and_then(|o| {
                        o.iter().find(|(k, _)| k.ends_with(".context_length")).and_then(|(_, v)| u32_of(v))
                    });
                    if let Some(n) = trained {
                        info.context_window = Some(n);
                        said.push(format!("context {n} from Ollama /api/show (what the model was trained for)"));
                    }
                }
            }
            // the window Ollama actually serves with is its own setting, often far below the model's
            if let Some(ps) = ollama_ps(&root).await {
                match ollama_loaded(&ps, model) {
                    Some(n) => said.push(loaded_window(probe, &mut info, n)),
                    None => said.push(match info.context_window {
                        Some(t) => format!(
                            "context {t} assumed: {model} is not loaded in Ollama now, and Ollama serves with its own \
                             window ({OLLAMA_RAISE}), which may be smaller"
                        ),
                        None => format!(
                            "Ollama serves with its own window ({OLLAMA_RAISE}; 4096 by default on older versions), \
                             which may be smaller than the model's"
                        ),
                    }),
                }
            }
        }
        "llama.cpp" => {
            if let Ok(a) = get(&format!("{root}/props"), HeaderMap::new(), ASK).await {
                if let Some(n) = u32_of(&a.body["default_generation_settings"]["n_ctx"]) {
                    // the size the model was trained for is in llama.cpp's own model list, beside the OpenAI fields
                    let trained = match get(&format!("{root}/v1/models"), HeaderMap::new(), ASK).await {
                        Ok(l) => l.body["data"]
                            .as_array()
                            .and_then(|ms| ms.iter().find(|m| m["id"] == model))
                            .and_then(|m| u32_of(&m["meta"]["n_ctx_train"])),
                        Err(_) => None,
                    };
                    info.context_window = trained.or(info.context_window);
                    said.push(loaded_window(probe, &mut info, n));
                }
            }
        }
        "vllm" if info.context_window.is_some() => {
            said.push(format!(
                "context {} from vLLM /v1/models (max_model_len)",
                info.context_window.unwrap_or_default()
            ));
        }
        "lmstudio" if info.context_window.is_some() => {
            // the list said the loaded size when there is one: the model's own size is asked again to compare
            let entry = match get(&format!("{root}/api/v0/models"), HeaderMap::new(), ASK).await {
                Ok(a) => a.body["data"].as_array().and_then(|ms| ms.iter().find(|m| m["id"] == model).cloned()),
                Err(_) => None,
            };
            match entry.map(|e| (u32_of(&e["loaded_context_length"]), u32_of(&e["max_context_length"]))) {
                Some((Some(n), full)) => {
                    info.context_window = full;
                    said.push(loaded_window(probe, &mut info, n));
                }
                Some((None, _)) => said.push(format!(
                    "context {} assumed from LM Studio /api/v0/models: the model's own size, as it is not loaded now",
                    info.context_window.unwrap_or_default()
                )),
                None => said
                    .push(format!("context {} from LM Studio /api/v0/models", info.context_window.unwrap_or_default())),
            }
        }
        "openrouter" | "gemini" | "openai-compatible" => {
            if let Some(n) = info.context_window {
                said.push(format!("context {n} from the {} model list", kind_label(&probe.kind)));
            }
            if info.pricing.is_some() {
                said.push(format!("prices from the {} model list", kind_label(&probe.kind)));
            }
        }
        _ => {}
    }
    (info, said)
}

/// The one table of xAI's reasoning levels: (model id prefix, levels), as docs.x.ai's reasoning guide lists them.
/// `grok-4.5` treats `xhigh` as `high`, so it lists up to `high`; `grok-4.3` is the only model that turns reasoning
/// off (`none`); `grok-4.20-multi-agent` takes its level as the number of agents. A model outside it has no entry.
pub const XAI_LEVELS: &[(&str, &[&str])] = &[
    ("grok-4.20-multi-agent", &["low", "medium", "high", "xhigh"]),
    ("grok-4.7", &["low", "medium", "high", "xhigh"]),
    ("grok-4.6", &["low", "medium", "high", "xhigh"]),
    ("grok-4.5", &["low", "medium", "high"]),
    ("grok-4.3", &["off", "low", "medium"]),
];

/// The levels [`XAI_LEVELS`] gives `model`, when it has an entry.
pub fn xai_levels(model: &str) -> Option<Vec<String>> {
    let m = model.to_ascii_lowercase();
    XAI_LEVELS.iter().find(|(p, _)| m.starts_with(p)).map(|(_, l)| l.iter().map(|s| s.to_string()).collect())
}

/// The reasoning levels a model takes, by protocol and server: OpenAI's
/// `reasoning_effort` (`minimal` on GPT-5), Anthropic's and Gemini's thinking
/// budgets (nexo maps the levels to budgets; Gemini Pro cannot turn it off),
/// and none for models whose reasoning is fixed (DeepSeek's reasoner).
pub fn effort_levels(protocol: &str, kind: &str, base_url: &str, model: &str, reasoning: bool) -> Vec<String> {
    if !reasoning {
        return Vec::new();
    }
    let m = model.to_ascii_lowercase();
    let v = |l: &[&str]| l.iter().map(|s| s.to_string()).collect();
    if crate::vendors::VENDORS.iter().any(|v| v.fixed_reasoning_host.is_some_and(|h| base_url.contains(h))) {
        // DeepSeek's own models switch thinking off and take `low`, `high` and `max` (its older `reasoner` only
        // thinks); its Anthropic-shaped endpoint takes no level here
        let chat = protocol == crate::openai_chat::ID && !m.contains("reasoner");
        return if chat { v(&["off", "low", "high", "max"]) } else { Vec::new() };
    }
    if protocol == anthropic::ID
        || (protocol == crate::copilot::ID && crate::copilot::route(model) == crate::copilot::Route::Messages)
    {
        return v(anthropic::effort_levels(model));
    }
    if protocol == crate::gemini::ID && crate::gemini::takes_thinking_level(model) {
        return v(crate::gemini::level_names(model));
    }
    if let Some(e) = crate::vendors::by_protocol(protocol).and_then(|v| v.efforts) {
        return v(if m.contains("pro") { e.pro.unwrap_or(e.any) } else { e.any });
    }
    // the models whose levels differ from the common three, by what their vendors document
    if kind == "ollama" && !m.contains("gpt-oss") {
        return v(&["off", "on"]);
    }
    if base_url.contains("x.ai") {
        return xai_levels(&m).unwrap_or_else(|| v(&["low", "medium", "high"]));
    }
    if base_url.contains("mistral.ai") {
        return v(if m.contains("small") || m.contains("medium") {
            &["off", "high"]
        } else {
            &["low", "medium", "high"]
        });
    }
    if base_url.contains("groq.com") {
        return v(if m.contains("qwen3") {
            &["off", "low", "medium", "high"]
        } else if m.contains("muse-spark") {
            &["low", "medium", "high", "xhigh"]
        } else {
            &["low", "medium", "high"]
        });
    }
    if let Some(i) = m.find("gpt-5") {
        // GPT-5 itself has `minimal`; 5.1 dropped it; 5.2 and later add `xhigh`
        let minor: Option<u32> = m[i + 5..]
            .strip_prefix('.')
            .and_then(|r| r.chars().take_while(|c| c.is_ascii_digit()).collect::<String>().parse().ok());
        return v(match minor {
            None => &["minimal", "low", "medium", "high"][..],
            Some(1) => &["low", "medium", "high"][..],
            Some(_) => &["low", "medium", "high", "xhigh"][..],
        });
    }
    if m.contains("gpt-6") {
        // OpenAI's reasoning guide lists `max` above `xhigh` for the GPT-6 line
        return v(&["low", "medium", "high", "xhigh", "max"]);
    }
    v(&["low", "medium", "high"])
}

/// Whether a request with reasoning off thinks less than one with no level, by protocol: Gemini sends a
/// thinking budget of 0, Anthropic as `anthropic::off_thinks_less` says (Copilot serves Claude by it); the
/// OpenAI protocols send nothing for off, the same request as no level.
pub fn off_thinks_less(protocol: &str, model: &str) -> bool {
    if crate::vendors::by_protocol(protocol).is_some_and(|v| v.off_is_zero_budget) {
        return true;
    }
    match protocol {
        anthropic::ID => anthropic::off_thinks_less(model),
        crate::copilot::ID => {
            crate::copilot::route(model) == crate::copilot::Route::Messages && anthropic::off_thinks_less(model)
        }
        _ => false,
    }
}

/// What a side request (a title, a summary, a read of one file, a judge) asks for: the least thinking `model` takes,
/// from the levels its provider lists for it, so it never gets a level it rejects. `off` only where the model lists it
/// and off really thinks less; else the lowest listed level; None when nothing is known to send.
pub fn side_reasoning(cfg: &ProviderConfig, model: &str) -> Option<nexo_core::ReasoningConfig> {
    let levels = cfg.efforts.get(model).map(Vec::as_slice).unwrap_or(&[]);
    nexo_core::provider::lowest_level(levels, off_thinks_less(&cfg.protocol, model))
}

#[cfg(test)]
mod tests {
    use super::*;
    use httpmock::prelude::*;

    fn cfg(protocol: &str, base: &str) -> ProviderConfig {
        ProviderConfig::new(protocol, base, None)
    }

    #[test]
    fn a_side_request_takes_the_lowest_level_the_model_lists_and_off_only_where_it_helps() {
        use nexo_core::{Effort, ReasoningConfig as R};
        let with = |protocol: &str, levels: &[&str]| {
            let mut c = cfg(protocol, "http://x");
            c.efforts.insert("m".into(), levels.iter().map(|l| l.to_string()).collect());
            side_reasoning(&c, "m")
        };
        // Gemini lists off and off thinks less there
        assert_eq!(with("gemini", &["off", "low", "high"]), Some(R::Off));
        // no off in the list: the lowest level, never off
        assert_eq!(with("gemini", &["medium", "high"]), Some(R::Effort(Effort::Medium)));
        assert_eq!(with("openai-chat", &["high", "xhigh"]), Some(R::Effort(Effort::High)));
        // the OpenAI protocols send nothing for off: the lowest rung instead
        assert_eq!(with("openai-chat", &["off", "minimal", "high"]), Some(R::Effort(Effort::Minimal)));
        // no list: nothing for a model where off does nothing, off where it thins the thinking
        assert_eq!(side_reasoning(&cfg("openai-chat", "http://x"), "m"), None);
        assert_eq!(side_reasoning(&cfg("gemini", "http://x"), "m"), Some(R::Off));
    }

    #[test]
    fn off_thinks_less_only_where_the_request_acts_on_it() {
        // Gemini's budget of 0, Sonnet 5.5's lowest setting, and no thinking before 5.5
        assert!(off_thinks_less("gemini", "gemini-2.5-flash"));
        assert!(off_thinks_less("anthropic", "claude-sonnet-5-5"));
        assert!(off_thinks_less("anthropic", "claude-sonnet-4-5"));
        assert!(off_thinks_less("anthropic", "claude-opus-4-1"));
        // the other 5.5 models take nothing for off: the server's default effort
        assert!(!off_thinks_less("anthropic", "claude-opus-5-5"));
        assert!(off_thinks_less("anthropic", "claude-haiku-5-5"));
        assert!(!off_thinks_less("anthropic", "claude-fable-5-2"));
        assert!(!off_thinks_less("copilot", "claude-opus-5.5"));
        assert!(off_thinks_less("copilot", "claude-sonnet-5.5"));
        // the OpenAI protocols send nothing for off (Ollama's qwen3 lists off and on)
        assert!(!off_thinks_less("openai-chat", "qwen3:8b"));
        assert!(!off_thinks_less("openai-responses", "gpt-5"));
        assert!(!off_thinks_less("copilot", "gpt-5"));
        assert!(!off_thinks_less("mock", "m1"));
    }

    #[test]
    fn typed_addresses_become_urls() {
        assert_eq!(normalize_url("localhost:11434"), "http://localhost:11434");
        assert_eq!(normalize_url("192.168.1.20:8000/v1/"), "http://192.168.1.20:8000/v1");
        assert_eq!(normalize_url("api.deepseek.com"), "https://api.deepseek.com");
        assert_eq!(normalize_url(" https://x.ai/v1 "), "https://x.ai/v1");
        assert_eq!(root_of("http://localhost:11434/v1"), "http://localhost:11434");
    }

    #[tokio::test]
    async fn ollama_is_found_with_its_models_and_its_window() {
        let s = MockServer::start();
        s.mock(|w, t| {
            w.method(GET).path("/api/version");
            t.status(200).json_body(json!({"version": "0.12.6"}));
        });
        s.mock(|w, t| {
            w.method(GET).path("/api/tags");
            t.status(200).json_body(json!({"models": [{"name": "qwen3:8b"}, {"name": "gpt-oss:20b"}]}));
        });
        s.mock(|w, t| {
            w.method(POST).path("/api/show");
            t.status(200).json_body(json!({"capabilities": ["completion", "tools", "thinking"], "model_info": {"qwen3.context_length": 40960}}));
        });
        s.mock(|w, t| {
            w.method(GET).path("/api/ps");
            t.status(200).json_body(json!({"models": [{"name": "qwen3:8b", "context_length": 8192}]}));
        });
        let p = server(&cfg("openai-chat", &s.base_url()), None).await.unwrap();
        assert_eq!(p.kind, "ollama");
        assert_eq!(p.version.as_deref(), Some("0.12.6"));
        assert!(p.trail.iter().any(|l| l.contains("/api/tags: 2 models")), "{:?}", p.trail);
        assert_eq!(p.base_url, format!("{}/v1", s.base_url()));
        assert_eq!(p.models.iter().map(|m| m.id.as_str()).collect::<Vec<_>>(), ["gpt-oss:20b", "qwen3:8b"]);
        let (info, said) = model_details(&p, "qwen3:8b").await;
        assert!(info.tools && info.reasoning && !info.vision);
        assert_eq!(info.context_window, Some(8192), "the loaded window wins over the trained one");
        assert!(said.iter().any(|l| l.contains("/api/ps")), "{said:?}");
        assert_eq!(effort_levels(&p.protocol, &p.kind, &p.base_url, "qwen3:8b", true), ["off", "on"]);
        assert_eq!(effort_levels(&p.protocol, &p.kind, &p.base_url, "gpt-oss:20b", true), ["low", "medium", "high"]);
    }

    /// An Ollama server whose `qwen3:8b` was trained for 40 960 tokens, loaded with `loaded` tokens when given.
    fn ollama(loaded: Option<u32>) -> MockServer {
        let s = MockServer::start();
        s.mock(|w, t| {
            w.method(GET).path("/api/version");
            t.status(200).json_body(json!({"version": "0.12.6"}));
        });
        s.mock(|w, t| {
            w.method(GET).path("/api/tags");
            t.status(200).json_body(json!({"models": [{"name": "qwen3:8b"}]}));
        });
        s.mock(|w, t| {
            w.method(POST).path("/api/show");
            t.status(200).json_body(json!({"capabilities": ["tools"], "model_info": {"qwen3.context_length": 40960}}));
        });
        let models = match loaded {
            Some(n) => json!([{"name": "qwen3:8b", "context_length": n}]),
            None => json!([]),
        };
        s.mock(|w, t| {
            w.method(GET).path("/api/ps");
            t.status(200).json_body(json!({ "models": models }));
        });
        s
    }

    #[tokio::test]
    async fn ollama_loaded_below_the_models_size_gives_both_numbers_and_how_to_raise_it() {
        let s = ollama(Some(4096));
        let p = server(&cfg("openai-chat", &s.base_url()), None).await.unwrap();
        let (info, said) = model_details(&p, "qwen3:8b").await;
        assert_eq!(info.context_window, Some(4096));
        let line = said.iter().find(|l| l.contains("/api/ps")).unwrap();
        assert!(line.contains("context 4096 ") && line.contains("below the 40960 the model takes"), "{line}");
        assert!(line.contains("OLLAMA_CONTEXT_LENGTH") && line.contains("PARAMETER num_ctx"), "{line}");
    }

    #[tokio::test]
    async fn ollama_with_the_model_not_loaded_says_its_window_is_assumed_and_the_test_request_tells_it() {
        let s = ollama(None);
        let p = server(&cfg("openai-chat", &s.base_url()), None).await.unwrap();
        let (mut info, said) = model_details(&p, "qwen3:8b").await;
        assert_eq!(info.context_window, Some(40960), "the model's own size, until the server says more");
        assert!(said.iter().any(|l| l.starts_with("context 40960 assumed: qwen3:8b is not loaded")), "{said:?}");
        // nothing loaded yet: nothing new
        assert_eq!(after_first_request(&p, "qwen3:8b", &mut info).await, None);
        // the test request loaded it with Ollama's own window
        let s2 = ollama(Some(8192));
        let p2 = ServerProbe { base_url: format!("{}/v1", s2.base_url()), ..p.clone() };
        let line = after_first_request(&p2, "qwen3:8b", &mut info).await.unwrap();
        assert_eq!(info.context_window, Some(8192));
        assert!(line.contains("below the 40960 the model takes"), "{line}");
        assert_eq!(after_first_request(&p2, "qwen3:8b", &mut info).await, None, "said once");
    }

    #[tokio::test]
    async fn lmstudio_and_llamacpp_loaded_below_the_models_size_give_both_numbers() {
        let m = MockServer::start();
        m.mock(|w, t| {
            w.method(GET).path("/api/v0/models");
            t.status(200).json_body(json!({"data": [{"id": "qwen", "type": "llm", "loaded_context_length": 4096, "max_context_length": 32768}]}));
        });
        let p = server(&cfg("openai-chat", &m.base_url()), None).await.unwrap();
        assert_eq!(p.kind, "lmstudio");
        let (info, said) = model_details(&p, "qwen").await;
        assert_eq!(info.context_window, Some(4096));
        assert!(said.iter().any(|l| l.contains("below the 32768") && l.contains("load settings")), "{said:?}");

        let l = MockServer::start();
        l.mock(|w, t| {
            w.method(GET).path("/props");
            t.status(200).json_body(json!({"default_generation_settings": {"n_ctx": 4096}, "build_info": "b6500"}));
        });
        l.mock(|w, t| {
            w.method(GET).path("/v1/models");
            t.status(200).json_body(json!({"data": [{"id": "local.gguf", "meta": {"n_ctx_train": 32768}}]}));
        });
        let p = server(&cfg("openai-chat", &l.base_url()), None).await.unwrap();
        let (info, said) = model_details(&p, "local.gguf").await;
        assert_eq!(info.context_window, Some(4096));
        assert!(said.iter().any(|l| l.contains("below the 32768") && l.contains("--ctx-size")), "{said:?}");
    }

    #[tokio::test]
    async fn vllm_and_llamacpp_say_their_windows() {
        let s = MockServer::start();
        s.mock(|w, t| {
            w.method(GET).path("/v1/models");
            t.status(200)
                .json_body(json!({"data": [{"id": "Qwen/Qwen3-32B", "owned_by": "vllm", "max_model_len": 32768}]}));
        });
        let p = server(&cfg("openai-chat", &format!("{}/v1", s.base_url())), None).await.unwrap();
        assert_eq!(p.kind, "vllm");
        assert_eq!(p.models[0].context_window, Some(32768));

        let l = MockServer::start();
        l.mock(|w, t| {
            w.method(GET).path("/props");
            t.status(200).json_body(json!({"default_generation_settings": {"n_ctx": 16384}, "build_info": "b6500"}));
        });
        l.mock(|w, t| {
            w.method(GET).path("/v1/models");
            t.status(200).json_body(json!({"data": [{"id": "local.gguf"}]}));
        });
        let p = server(&cfg("openai-chat", &l.base_url()), None).await.unwrap();
        assert_eq!(p.kind, "llama.cpp");
        assert_eq!(p.models.len(), 1, "the OpenAI list fills the models: {p:?}");
        let (info, _) = model_details(&p, "local.gguf").await;
        assert_eq!(info.context_window, Some(16384));
    }

    #[tokio::test]
    async fn a_cloud_list_gives_windows_prices_and_capabilities() {
        let s = MockServer::start();
        s.mock(|w, t| {
            w.method(GET).path("/api/v1/models").header("authorization", "Bearer k");
            t.status(200).json_body(json!({"data": [{
                "id": "deepseek/deepseek-r1", "name": "DeepSeek R1", "context_length": 163840,
                "pricing": {"prompt": "0.0000004", "completion": "0.000002"},
                "top_provider": {"max_completion_tokens": 32768},
                "supported_parameters": ["tools", "reasoning"],
                "architecture": {"input_modalities": ["text"]}
            }]}));
        });
        let p = server(&cfg("openai-chat", &format!("{}/api/v1", s.base_url())), Some("k")).await.unwrap();
        let m = &p.models[0];
        assert_eq!((m.context_window, m.max_output), (Some(163840), Some(32768)));
        assert!(m.tools && m.reasoning && !m.vision);
        let price = m.pricing.unwrap();
        assert!((price.input - 0.4).abs() < 1e-9 && (price.output - 2.0).abs() < 1e-9);
    }

    #[tokio::test]
    async fn a_refused_key_and_a_dead_address_are_told_apart() {
        let s = MockServer::start();
        s.mock(|w, t| {
            w.method(GET).path("/v1/models");
            t.status(401).json_body(json!({"error": {"message": "invalid api key"}}));
        });
        let p = server(&cfg("openai-chat", &format!("{}/v1", s.base_url())), Some("bad")).await.unwrap();
        assert!(p.needs_key && p.models.is_empty());
        assert!(p.trail.iter().any(|l| l.contains("refused")), "{:?}", p.trail);
        let dead = server(&cfg("openai-chat", "http://127.0.0.1:9"), None).await.unwrap_err();
        assert!(dead.contains("nothing answers"), "{dead}");
    }

    #[tokio::test]
    async fn a_key_is_proved_only_by_a_list_that_refuses_without_it() {
        let guarded = MockServer::start();
        guarded.mock(|w, t| {
            w.method(GET).path("/v1/models").header("authorization", "Bearer k");
            t.status(200).json_body(json!({"data": [{"id": "m"}]}));
        });
        guarded.mock(|w, t| {
            w.method(GET).path("/v1/models");
            t.status(401).json_body(json!({"error": {"message": "no key"}}));
        });
        let p = server(&cfg("openai-chat", &format!("{}/v1", guarded.base_url())), Some("k")).await.unwrap();
        assert!(p.key_proved && p.models.len() == 1, "{p:?}");
        let public = MockServer::start();
        public.mock(|w, t| {
            w.method(GET).path("/v1/models");
            t.status(200).json_body(json!({"data": [{"id": "m"}]}));
        });
        let p = server(&cfg("openai-chat", &format!("{}/v1", public.base_url())), Some("wrong")).await.unwrap();
        assert!(!p.key_proved && p.models.len() == 1, "a public list proves nothing: {p:?}");
    }

    #[tokio::test]
    async fn codex_empty_catalog_reports_fallback_or_error() {
        let s = MockServer::start_async().await;
        let mock = s
            .mock_async(|when, then| {
                when.method(GET)
                    .path("/models")
                    .query_param("client_version", "0.172.0")
                    .header("authorization", "Bearer synthetic")
                    .header("chatgpt-account-id", "test-account");
                then.status(200).json_body(json!({"models": []}));
            })
            .await;
        let mut c = cfg("openai-responses", &s.base_url());
        c.login = Some("codex".into());
        c.headers.insert("chatgpt-account-id".into(), "test-account".into());
        c.models = vec!["configured".into()];
        let p = server(&c, Some("synthetic")).await.unwrap();
        assert_eq!(p.models[0].id, "configured");
        assert!(p.trail.iter().any(|s| s.contains("no usable models")));
        assert!(p.trail.iter().any(|s| s.contains("fallback")));
        c.models.clear();
        assert!(server(&c, Some("synthetic")).await.unwrap_err().contains("no usable models"));
        mock.assert_calls_async(2).await;
    }

    #[test]
    fn dynamic_catalogues_preserve_exact_efforts_and_limits() {
        let c = codex_models(&json!({"models":[{
            "slug":"new-model", "context_window":20000,
            "supported_reasoning_levels":[{"effort":"low"},{"effort":"ultra"}]
        }, {"slug":"hidden", "visibility":"hide"}]}));
        assert_eq!(c.len(), 1);
        assert_eq!(c[0].efforts, ["low", "ultra"]);
        assert_eq!(c[0].context_window, Some(20000));
        let a = anthropic_models(&json!({"data":[{
            "id":"claude-new", "max_input_tokens":30000, "max_tokens":4096,
            "capabilities":{"thinking":{"supported":true}, "effort":{
                "low":{"supported":true}, "high":{"supported":false}, "xhigh":{"supported":true}
            }}
        }]}));
        assert_eq!(a[0].efforts, ["low", "xhigh"]);
        assert!(a[0].reasoning);
        assert_eq!(a[0].max_output, Some(4096));
    }

    #[test]
    fn opus_and_gpt_6_offer_the_levels_above_high() {
        let a = effort_levels("anthropic", "anthropic", "https://api.anthropic.com", "claude-opus-4-8", true);
        assert_eq!(a, ["off", "low", "medium", "high", "xhigh", "max"]);
        let o = effort_levels("anthropic", "anthropic", "https://api.anthropic.com", "claude-opus-4-6", true);
        assert_eq!(o, ["off", "low", "medium", "high", "max"]);
        let g = effort_levels("openai-responses", "", "https://api.openai.com/v1", "gpt-6.2-astra", true);
        assert_eq!(g, ["low", "medium", "high", "xhigh", "max"]);
    }

    #[test]
    fn levels_follow_the_protocol_and_the_vendor() {
        assert!(
            effort_levels("openai-chat", "openai-compatible", "https://api.openai.com/v1", "gpt-4.1", false).is_empty()
        );
        assert_eq!(effort_levels("openai-chat", "x", "https://api.openai.com/v1", "gpt-5-mini", true)[0], "minimal");
        assert!(effort_levels("openai-chat", "x", "https://api.deepseek.com", "deepseek-reasoner", true).is_empty());
        assert_eq!(effort_levels("gemini", "gemini", "", "gemini-2.5-pro", true), ["low", "medium", "high"]);
        assert_eq!(effort_levels("anthropic", "anthropic", "", "claude-x", true)[0], "off");
    }

    #[tokio::test]
    async fn a_configured_server_on_this_machine_is_found_under_its_own_name() {
        let s = MockServer::start();
        s.mock(|w, t| {
            w.method(GET).path("/v1/models");
            t.status(200).json_body(json!({"data": [{"id": "m"}]}));
        });
        let own = vec![("mine".to_string(), format!("{}/v1", s.base_url()))];
        let found = scan_local(&own).await;
        assert!(found.iter().any(|(n, w)| n == "mine" && w == "OpenAI-compatible server"), "{found:?}");
    }

    #[tokio::test]
    async fn a_configured_address_that_is_not_this_machine_is_never_asked() {
        // A server that would answer, reached through an address the guard rejects: the user-info part
        // makes the host start with "far@", yet the connection goes to this machine's mock.
        let s = MockServer::start();
        let hits = s.mock(|w, t| {
            w.method(GET);
            t.status(200).json_body(json!({"data": [{"id": "m"}]}));
        });
        let url = format!("http://far.0.0.1:{}/v1", s.port());
        assert!(!nexo_core::provider::on_this_machine(&url));
        let found = scan_local(&[("far".to_string(), url)]).await;
        assert!(found.iter().all(|(n, _)| n != "far"), "{found:?}");
        assert_eq!(hits.calls(), 0);
    }

    #[tokio::test]
    async fn a_preset_named_provider_on_another_port_is_found_at_its_own_address() {
        let s = MockServer::start();
        s.mock(|w, t| {
            w.method(GET).path("/v1/models");
            t.status(200).json_body(json!({"data": [{"id": "m"}]}));
        });
        let found = scan_local(&[("ollama".to_string(), format!("{}/v1", s.base_url()))]).await;
        assert!(found.iter().any(|(n, _)| n == "ollama"), "{found:?}");
        assert!(at_usual_address("ollama", "http://127.0.0.1:11434/v1"));
        assert!(!at_usual_address("ollama", "http://localhost:11500/v1"));
    }

    #[tokio::test]
    async fn a_configured_server_that_does_not_answer_is_not_found() {
        let s = MockServer::start();
        let own = vec![("mine".to_string(), format!("{}/v1", s.base_url()))];
        let found = scan_local(&own).await;
        assert!(found.iter().all(|(n, _)| n != "mine"), "{found:?}");
    }
}
