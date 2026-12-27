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
                        deprecated: m["deprecated"].as_bool().unwrap_or(false)
                            || m["status"].as_str() == Some("deprecated"),
                        ..Default::default()
                    })
                })
                .collect()
        })
        .unwrap_or_default()
}

pub(crate) const CODEX_EMPTY_CATALOG: &str = "Codex model catalog returned no usable models";

/// High semver sentinel sent as `client_version` to Codex's `/models` endpoint so newly
/// released models gated behind `minimal_client_version` are discovered automatically
/// without hardcoding model names or chasing CLI patch versions.
pub const CODEX_CATALOG_CLIENT_VERSION: &str = "99.0.0";

pub(crate) fn codex_catalog_url(base: &str) -> String {
    format!("{}/models?client_version={}", base.trim_end_matches('/'), CODEX_CATALOG_CLIENT_VERSION)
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
                    let vision = m["input_modalities"].as_array().is_some_and(|a| a.iter().any(|x| x == "image"));
                    let deprecated = m["upgrade"]["retirement_at"].as_str().is_some_and(|s| !s.is_empty())
                        || m["status"].as_str() == Some("deprecated")
                        || m["deprecated"].as_bool().unwrap_or(false);
                    Some(ModelInfo {
                        id: m["slug"].as_str()?.into(),
                        display: m["display_name"].as_str().map(String::from),
                        context_window: u32_of(&m["context_window"]).or_else(|| u32_of(&m["max_context_window"])),
                        max_output: u32_of(&m["max_output_tokens"]).or_else(|| u32_of(&m["max_completion_tokens"])),
                        reasoning: !efforts.is_empty(),
                        efforts_known,
                        tiers_known: m["service_tiers"].is_array(),
                        fast_tier: m["service_tiers"].as_array().and_then(|tiers| {
                            tiers.iter().find_map(|tier| {
                                tier["name"].as_str().filter(|name| name.eq_ignore_ascii_case("fast"))?;
                                tier["id"].as_str().filter(|id| !id.is_empty()).map(String::from)
                            })
                        }),
                        multi_agent_effort: m["multi_agent_reasoning_effort"].as_str().map(String::from),
                        default_effort: m["default_reasoning_level"].as_str().map(String::from),
                        efforts,
                        tools: true,
                        vision,
                        deprecated,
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

/// GitHub Copilot `/models`: reads `capabilities.limits.{max_prompt_tokens, max_context_window_tokens,
/// max_output_tokens}` (preferring `max_prompt_tokens` for the effective input window) and
/// `capabilities.supports.{vision, tool_calls}`. Falls back to generic OpenAI entry parsing when
/// `capabilities.limits` is absent.
pub fn copilot_models(body: &Value) -> Vec<ModelInfo> {
    let list = body["data"].as_array().or_else(|| body["models"].as_array()).or_else(|| body.as_array());
    let mut out: Vec<ModelInfo> = list.map(|ms| ms.iter().filter_map(copilot_info).collect()).unwrap_or_default();
    out.sort_by(|a, b| a.id.cmp(&b.id));
    out
}

fn copilot_info(m: &Value) -> Option<ModelInfo> {
    let caps = m.get("capabilities");
    if caps.and_then(|c| c.get("limits")).is_none() && caps.and_then(|c| c.get("supports")).is_none() {
        return openai_info(m);
    }
    let id = m["id"].as_str()?.to_string();
    let limits = &m["capabilities"]["limits"];
    let supports = &m["capabilities"]["supports"];
    let max_prompt = u32_of_ref(&limits["max_prompt_tokens"]);
    let max_ctx = u32_of_ref(&limits["max_context_window_tokens"]);
    let max_output = u32_of_ref(&limits["max_output_tokens"]);
    let (efforts_known, efforts) = named_efforts(m);
    let deprecated = m["status"].as_str() == Some("deprecated")
        || m["deprecated"].as_bool().unwrap_or(false)
        || m["policy"]["state"].as_str() == Some("disabled");
    Some(ModelInfo {
        display: m["name"].as_str().filter(|n| *n != id).map(String::from),
        context_window: max_prompt.or(max_ctx),
        max_prompt_tokens: max_prompt,
        max_output,
        reasoning: !efforts.is_empty()
            || supports["adaptive_thinking"].as_bool().unwrap_or(false)
            || supports["reasoning"].as_bool().unwrap_or(false),
        efforts,
        efforts_known,
        default_effort: m["default_reasoning_level"].as_str().map(String::from),
        tools: supports["tool_calls"].as_bool().unwrap_or(true),
        vision: supports["vision"].as_bool().unwrap_or(false),
        deprecated,
        id,
        ..Default::default()
    })
}

/// The entries of an OpenAI-style `/models` list, with what each vendor adds to
/// them: `context_length` (OpenRouter, Together), `context_window` (Groq),
/// `max_context_length` (Mistral), `max_model_len` (vLLM), `max_input_tokens`,
/// prices (OpenRouter and compatible gateways), `supported_parameters`,
/// `supported_openai_params` (LiteLLM), and `capabilities`.
pub fn openai_models(body: &Value) -> Vec<ModelInfo> {
    let list = body["data"].as_array().or_else(|| body["models"].as_array()).or_else(|| body.as_array());
    let mut out: Vec<ModelInfo> = list.map(|ms| ms.iter().filter_map(openai_info).collect()).unwrap_or_default();
    out.sort_by(|a, b| a.id.cmp(&b.id));
    out
}

/// A list of names is evidence; `supported_parameters: ["reasoning_effort"]` is not.
/// Codex supplies objects, some compatible endpoints supply strings instead.
fn named_efforts(m: &Value) -> (bool, Vec<String>) {
    if let Some(list) = m["supported_reasoning_levels"].as_array() {
        return (
            true,
            list.iter().filter_map(|v| v.as_str().or_else(|| v["effort"].as_str())).map(String::from).collect(),
        );
    }
    if let Some(list) = m.pointer("/reasoning/supported_efforts").and_then(Value::as_array) {
        return (true, list.iter().filter_map(Value::as_str).map(String::from).collect());
    }
    (false, Vec::new())
}

fn openai_info(m: &Value) -> Option<ModelInfo> {
    let id = m["id"].as_str()?.to_string();
    let first = |keys: &[&str]| keys.iter().find_map(|k| m.pointer(k).and_then(u32_of_ref));
    let context = first(&[
        "/context_length",
        "/context_window",
        "/max_context_length",
        "/max_model_len",
        "/max_input_tokens",
        "/top_provider/context_length",
    ]);
    let max_output = first(&["/top_provider/max_completion_tokens", "/max_output_tokens", "/max_completion_tokens"]);
    let mut params: Vec<&str> =
        m["supported_parameters"].as_array().map(|a| a.iter().filter_map(Value::as_str).collect()).unwrap_or_default();
    if let Some(extra_params) = m["supported_openai_params"].as_array() {
        params.extend(extra_params.iter().filter_map(Value::as_str));
    }
    let caps = &m["capabilities"];
    let per_token = |k: &str| {
        let v = &m["pricing"][k];
        let raw = v.as_f64().or_else(|| v.as_str().and_then(|s| s.parse::<f64>().ok()))?;
        if !(raw.is_finite() && raw >= 0.0) {
            return None;
        }
        // OpenRouter reports USD per token (~1e-6..1e-4); gateways that report USD per 1M tokens
        // send values > 0.01 (a per-token price above $0.01 would be > $10,000/1M).
        Some(if raw > 0.01 { raw } else { raw * 1e6 })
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
    let modalities =
        m.pointer("/architecture/input_modalities").or_else(|| m.get("input_modalities")).and_then(Value::as_array);
    let (efforts_known, efforts) = named_efforts(m);
    let default_effort = m["default_reasoning_level"]
        .as_str()
        .or_else(|| m.pointer("/reasoning/default_effort").and_then(Value::as_str))
        .map(String::from);
    let deprecated = m["status"].as_str() == Some("deprecated") || m["deprecated"].as_bool().unwrap_or(false);
    Some(ModelInfo {
        efforts_known,
        default_effort,
        display: m["name"].as_str().filter(|n| *n != id).map(String::from),
        context_window: context,
        max_output,
        pricing,
        reasoning: !efforts.is_empty()
            || params.iter().any(|p| *p == "reasoning" || *p == "include_reasoning")
            || caps["reasoning"] == true,
        efforts,
        tools: params.contains(&"tools") || caps["function_calling"] == true || caps["tool_calling"] == true,
        vision: modalities.is_some_and(|a| a.iter().any(|x| x == "image"))
            || caps["vision"] == true
            || m["supports_vision"] == true,
        deprecated,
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
    let id = m["id"].as_str().or_else(|| m["key"].as_str()).unwrap_or_default().to_string();
    let loaded_v1 = m["loaded_instances"]
        .as_array()
        .and_then(|arr| arr.first())
        .and_then(|inst| u32_of(&inst["config"]["context_length"]).or_else(|| u32_of(&inst["context_length"])));
    let context_window = u32_of(&m["loaded_context_length"]).or(loaded_v1).or_else(|| u32_of(&m["max_context_length"]));
    let vision = m["type"] == "vlm" || m["capabilities"]["vision"].as_bool().unwrap_or(false);
    let tools = caps.contains(&"tool_use") || m["capabilities"]["trained_for_tool_use"].as_bool().unwrap_or(false);
    ModelInfo { id, context_window, tools, vision, ..Default::default() }
}
