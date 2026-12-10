use super::*;

/// Anthropic's model capabilities (API 2026-10-21); absent metadata stays unknown.
pub fn anthropic_models(body: &Value) -> Vec<ModelInfo> {
    body["data"]
        .as_array()
        .map(|ms| {
            ms.iter()
                .filter_map(|m| {
                    let caps = &m["capabilities"];
                    let effort = &caps["effort"];
                    let mut efforts: Vec<String> = ["low", "medium", "high", "xhigh", "max"]
                        .into_iter()
                        .filter(|l| effort[*l]["supported"] == true && effort["supported"] != false)
                        .map(String::from)
                        .collect();
                    if let Some(options) = effort.as_object().filter(|_| effort["supported"] != false) {
                        for (name, cap) in options {
                            if cap["supported"] == true && !efforts.contains(name) {
                                efforts.push(name.clone());
                            }
                        }
                    }
                    Some(ModelInfo {
                        id: m["id"].as_str()?.into(),
                        display: m["display_name"].as_str().map(String::from),
                        context_window: u32_of(&m["max_input_tokens"]),
                        max_output: u32_of(&m["max_tokens"]),
                        reasoning: caps["thinking"]["supported"] == true,
                        efforts,
                        efforts_known: effort["supported"] == false
                            || effort.as_object().is_some_and(|o| o.values().any(|v| v["supported"].is_boolean())),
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
                    if matches!(m["visibility"].as_str(), Some("hide" | "none")) {
                        return None;
                    }
                    let (efforts_known, efforts) = named_efforts(m);
                    Some(ModelInfo {
                        id: m["slug"].as_str()?.into(),
                        display: m["display_name"].as_str().map(String::from),
                        context_window: u32_of(&m["context_window"]),
                        reasoning: !efforts.is_empty(),
                        efforts_known,
                        multi_agent_effort: m["multi_agent_reasoning_effort"].as_str().map(String::from),
                        default_effort: m["default_reasoning_level"].as_str().map(String::from),
                        efforts,
                        tools: true,
                        ..Default::default()
                    })
                })
                .collect()
        })
        .unwrap_or_default()
}

pub(super) fn gemini_models(body: &Value) -> Vec<ModelInfo> {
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

pub(super) fn u32_of(v: &Value) -> Option<u32> {
    v.as_u64().filter(|n| *n > 0 && *n <= u32::MAX as u64).map(|n| n as u32)
}

/// `/v1/language-models` includes model-wide effort levels (not guaranteed by the compact
/// OpenAI-compatible list). Aliases may have different defaults: don't invent one for an alias.
pub fn xai_models(v: &Value) -> Vec<ModelInfo> {
    let mut result = Vec::new();
    for m in v["models"].as_array().into_iter().flatten() {
        let Some(mut info) = openai_info(m) else { continue };
        let caps = &m["capabilities"];
        if let Some(ls) = caps["reasoning_effort"].as_array() {
            info.efforts_known = true;
            info.efforts = ls.iter().filter_map(Value::as_str).map(String::from).collect();
            info.reasoning = !info.efforts.is_empty();
            info.default_effort = caps["default_reasoning_effort"].as_str().map(String::from);
        }
        result.push(info.clone());
        for alias in m["aliases"].as_array().into_iter().flatten().filter_map(Value::as_str) {
            result.push(ModelInfo { id: alias.into(), default_effort: None, ..info.clone() });
        }
    }
    result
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

/// A list of names is evidence; `supported_parameters: ["reasoning_effort"]` is not.
/// Codex supplies objects, some compatible endpoints supply strings instead.
fn named_efforts(m: &Value) -> (bool, Vec<String>) {
    let Some(list) = m["supported_reasoning_levels"].as_array() else { return (false, Vec::new()) };
    (true, list.iter().filter_map(|v| v.as_str().or_else(|| v["effort"].as_str())).map(String::from).collect())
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
    let per_token = |k: &str| {
        let v = &m["pricing"][k];
        let raw = v.as_f64().or_else(|| v.as_str().and_then(|s| s.parse::<f64>().ok()))?;
        (raw.is_finite() && raw >= 0.0).then_some(raw * 1e6)
    };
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
    let (efforts_known, efforts) = named_efforts(m);
    Some(ModelInfo {
        efforts_known,
        default_effort: m["default_reasoning_level"].as_str().map(String::from),
        display: m["name"].as_str().filter(|n| *n != id).map(String::from),
        context_window: context,
        max_output,
        pricing,
        reasoning: !efforts.is_empty()
            || params.iter().any(|p| *p == "reasoning" || *p == "include_reasoning")
            || caps["reasoning"] == true,
        efforts,
        tools: params.contains(&"tools") || caps["function_calling"] == true || caps["tool_calling"] == true,
        vision: modalities.is_some_and(|a| a.iter().any(|x| x == "image")) || caps["vision"] == true,
        id,
        ..Default::default()
    })
}

fn u32_of_ref(v: &Value) -> Option<u32> {
    u32_of(v).or_else(|| v.as_str().and_then(|s| s.parse::<u32>().ok()).filter(|&n| n > 0))
}

pub(super) fn lmstudio_info(m: &Value) -> ModelInfo {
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
