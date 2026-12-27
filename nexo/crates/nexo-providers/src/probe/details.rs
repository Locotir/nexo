use super::*;

/// How the window Ollama serves with is raised: nexo talks to Ollama through its OpenAI-compatible routes, which take
/// no window, so the server's own setting decides.
const OLLAMA_RAISE: &str = "OLLAMA_CONTEXT_LENGTH on the server, or PARAMETER num_ctx in a Modelfile";

/// Ollama's `/api/ps`: the models it has loaded now.
async fn ollama_ps(root: &str) -> Option<Value> {
    get(&format!("{root}/api/ps"), HeaderMap::new(), ASK).await.ok().map(|a| a.body)
}

/// The window `model` is loaded with, in an `/api/ps` answer.
fn ollama_loaded(ps: &Value, model: &str) -> Option<u32> {
    let latest = format!("{model}:latest");
    ps["models"]
        .as_array()
        .and_then(|ms| ms.iter().find(|m| [&m["name"], &m["model"]].iter().any(|n| **n == *model || **n == *latest)))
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

/// Quickly probes a local server on this machine (`Ollama /api/ps`, `llama.cpp /props`, or
/// `LM Studio /api/v1/models` / `/api/v0/models`) for the context window currently loaded for `model`.
/// Never queries remote addresses. Returns `Some((loaded_ctx, source_description))` when known.
pub async fn probe_local_loaded(cfg: &ProviderConfig, model: &str) -> Option<(u32, String)> {
    if !nexo_core::provider::on_this_machine(&cfg.base_url) {
        return None;
    }
    let root = root_of(&normalize_url(&cfg.base_url));
    let wait = Duration::from_secs(2);
    if let Ok(a) = get(&format!("{root}/api/ps"), HeaderMap::new(), wait).await {
        if a.ok() {
            if let Some(n) = ollama_loaded(&a.body, model) {
                return Some((n, format!("Ollama /api/ps ({OLLAMA_RAISE})")));
            }
        }
    }
    if let Ok(a) = get(&format!("{root}/props"), HeaderMap::new(), wait).await {
        if a.ok() {
            if let Some(n) = u32_of(&a.body["default_generation_settings"]["n_ctx"]) {
                return Some((n, "llama.cpp /props (--ctx-size / -c)".into()));
            }
        }
    }
    for path in ["/api/v1/models", "/api/v0/models"] {
        if let Ok(a) = get(&format!("{root}{path}"), HeaderMap::new(), wait).await {
            if !a.ok() {
                continue;
            }
            let list = a.body["models"].as_array().or_else(|| a.body["data"].as_array());
            if let Some(entry) = list.and_then(|ms| ms.iter().find(|m| m["id"] == model || m["key"] == model)) {
                let loaded = u32_of(&entry["loaded_context_length"]).or_else(|| {
                    entry["loaded_instances"].as_array().and_then(|arr| arr.first()).and_then(|inst| {
                        u32_of(&inst["config"]["context_length"]).or_else(|| u32_of(&inst["context_length"]))
                    })
                });
                if let Some(n) = loaded {
                    return Some((n, format!("LM Studio {path} (model load settings)")));
                }
            }
        }
    }
    None
}

/// How long a model may take to load from a slow disk before its first request goes out without its window.
const LOAD: Duration = Duration::from_secs(180);

/// [`probe_local_loaded`] before a request: an Ollama that has not loaded `model` yet loads it now, as that request
/// would make it do, so the request is made for the window the model really has.
pub async fn load_and_probe(cfg: &ProviderConfig, model: &str) -> Option<(u32, String)> {
    if !nexo_core::provider::on_this_machine(&cfg.base_url) {
        return None;
    }
    if let Ok(Some(found)) = tokio::time::timeout(Duration::from_secs(3), probe_local_loaded(cfg, model)).await {
        return Some(found);
    }
    let root = root_of(&normalize_url(&cfg.base_url));
    let ps = get(&format!("{root}/api/ps"), HeaderMap::new(), Duration::from_secs(2)).await.ok()?;
    if !ps.ok() || !ps.body["models"].is_array() {
        return None;
    }
    let body = json!({"model": model, "stream": false});
    let loaded = ask(reqwest::Method::POST, &format!("{root}/api/generate"), HeaderMap::new(), Some(&body), LOAD).await;
    if !loaded.ok()?.ok() {
        return None;
    }
    probe_local_loaded(cfg, model).await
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
            let mut found_route = "/api/v0/models";
            let mut entry = None;
            for path in ["/api/v1/models", "/api/v0/models"] {
                if let Ok(a) = get(&format!("{root}{path}"), HeaderMap::new(), ASK).await {
                    if a.ok() {
                        let list = a.body["models"].as_array().or_else(|| a.body["data"].as_array());
                        if let Some(e) = list.and_then(|ms| ms.iter().find(|m| m["id"] == model || m["key"] == model)) {
                            found_route = path;
                            entry = Some(e.clone());
                            break;
                        }
                    }
                }
            }
            match entry.map(|e| {
                let loaded = u32_of(&e["loaded_context_length"]).or_else(|| {
                    e["loaded_instances"].as_array().and_then(|arr| arr.first()).and_then(|inst| {
                        u32_of(&inst["config"]["context_length"]).or_else(|| u32_of(&inst["context_length"]))
                    })
                });
                (loaded, u32_of(&e["max_context_length"]))
            }) {
                Some((Some(n), full)) => {
                    info.context_window = full;
                    said.push(loaded_window(probe, &mut info, n));
                }
                Some((None, _)) => said.push(format!(
                    "context {} assumed from LM Studio {found_route}: the model's own size, as it is not loaded now",
                    info.context_window.unwrap_or_default()
                )),
                None => said
                    .push(format!("context {} from LM Studio {found_route}", info.context_window.unwrap_or_default())),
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
