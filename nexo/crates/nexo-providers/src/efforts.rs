//! Selectable **inference** levels. A catalog preset is not necessarily a wire value.
//! No credentials, IO or model calls: all callers resolve against the same route snapshot.

use nexo_core::{Effort, ErrorKind, ModelInfo, ProviderConfig, ProviderError};

// This is an upper bound on the ordinary ChatGPT Codex Responses transport, NOT an offer for a model.
// In particular Ultra in its CLI catalog enables multi-agent work. The upstream client resolves it
// before inference (protocol/src/openai_models/reasoning_effort.rs, rust-v0.172.0). Nexo must not
// pretend a literal `max` (or xhigh, or delegation) fulfills an explicit request for that mode.
const CODEX_WIRE: &[&str] = &["none", "minimal", "low", "medium", "high", "xhigh", "max"];

fn host(cfg: &ProviderConfig, name: &str) -> bool {
    reqwest::Url::parse(&cfg.base_url).is_ok_and(|u| u.host_str() == Some(name))
}

pub(crate) fn codex(cfg: &ProviderConfig) -> bool {
    cfg.protocol == crate::openai_responses::ID
        && (cfg.login.as_deref() == Some("codex")
            || reqwest::Url::parse(&cfg.base_url).is_ok_and(|u| {
                u.host_str() == Some("chatgpt.com") && u.path().trim_end_matches('/') == "/backend-api/codex"
            }))
}

pub(crate) fn xai(cfg: &ProviderConfig) -> bool {
    host(cfg, "api.x.ai") || cfg.login.as_deref() == Some("xai") || cfg.auth.as_deref() == Some("xai")
}

fn hosted(cfg: &ProviderConfig) -> bool {
    codex(cfg)
        || xai(cfg)
        || ["api.openai.com", "api.anthropic.com", "api.x.ai", "api.groq.com"].iter().any(|h| host(cfg, h))
}

/// Wire identifiers, not text from the catalog to interpolate into a prompt or a diagnostic.
pub fn valid_name(s: &str) -> bool {
    (1..=64).contains(&s.len())
        && s.as_bytes()[0].is_ascii_lowercase()
        && s.bytes().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == b'-' || c == b'_')
}

fn usable(cfg: &ProviderConfig, level: &str) -> bool {
    if codex(cfg) {
        return CODEX_WIRE.contains(&level);
    }
    match level {
        "ultra" | "none" => {
            matches!(cfg.protocol.as_str(), crate::openai_chat::ID | crate::openai_responses::ID | "mock")
        }
        "off" | "on" => true,
        "default" => false, // Nexo's omit-parameter action, not an advertised effort.
        _ => {
            Effort::parse(level).is_some_and(|e| e.as_str() == level)
                || valid_name(level)
                    && matches!(
                        cfg.protocol.as_str(),
                        crate::anthropic::ID | crate::openai_chat::ID | crate::openai_responses::ID
                    )
        }
    }
}

/// The family fallback is used only without an account/model record, only for a documented model
/// family on its own route. The GPT table is a last resort when no list was fetched for the route.
/// An id like `gpt-custom` at a proxy must not inherit OpenAI's ladder.
fn offline(cfg: &ProviderConfig, model: &str) -> Option<Vec<String>> {
    if host(cfg, "api.x.ai") {
        return crate::probe::xai_levels(model).filter(|_| !model.contains("non-reasoning"));
    }
    let claude = (host(cfg, "api.anthropic.com") && cfg.protocol == crate::anthropic::ID
        || cfg.protocol == crate::copilot::ID)
        && [
            "claude-opus-4-",
            "claude-sonnet-4-",
            "claude-opus-5",
            "claude-sonnet-5",
            "claude-haiku-5",
            "claude-fable-5",
            "claude-mythos-5",
        ]
        .iter()
        .any(|p| model.starts_with(p));
    let gpt = (codex(cfg) || host(cfg, "api.openai.com"))
        && matches!(
            model,
            "gpt-5"
                | "gpt-5-mini"
                | "gpt-5.1"
                | "gpt-5.2"
                | "gpt-6-astra"
                | "gpt-6-sol"
                | "gpt-6.1-sol"
                | "gpt-6.1-terra"
                | "gpt-6.2-astra"
                | "gpt-6.2-sol"
        );
    let groq =
        host(cfg, "api.groq.com") && matches!(model, "qwen/qwen3-32b" | "openai/gpt-oss-20b" | "openai/gpt-oss-120b");
    (claude || gpt || groq).then(|| crate::probe::effort_levels(&cfg.protocol, "", &cfg.base_url, model, true))
}

#[derive(Default)]
pub struct Options {
    /// None: unknown (custom models can still be configured). Some([]): no selectable levels.
    pub levels: Option<Vec<String>>,
    pub default: Option<String>,
    pub multi_agent: Option<String>,
}

pub fn resolve(cfg: &ProviderConfig, model: &str, detail: Option<&ModelInfo>) -> Options {
    if let Some(ov_levels) = cfg.model_override(model).and_then(|o| o.efforts.as_ref()) {
        let mut out = Vec::new();
        for l in ov_levels {
            if usable(cfg, l) && !out.contains(l) {
                out.push(l.clone());
            }
        }
        return Options { levels: Some(out), default: None, multi_agent: None };
    }
    let reported = detail.filter(|d| d.efforts_known || !d.efforts.is_empty());
    let levels = if let Some(d) = reported {
        let mut levels = d.efforts.clone();
        // A separate protocol switch, not an extra output_config.effort level.
        if !levels.is_empty()
            && cfg.protocol == crate::anthropic::ID
            && d.reasoning
            && crate::anthropic::off_thinks_less(model)
        {
            levels.insert(0, "off".into());
        }
        Some(levels)
    } else if detail.is_some() && hosted(cfg) {
        // An authenticated ID / reasoning boolean is not a per-model list. Do not revive a
        // previous discovery saved by /model (including when all explicit levels disappear).
        Some(Vec::new())
    } else {
        offline(cfg, model).or_else(|| cfg.efforts.get(model).cloned())
    };
    let levels = levels.map(|ls| {
        let mut out = Vec::new();
        for l in ls {
            if usable(cfg, &l) && !out.contains(&l) {
                out.push(l);
            }
        }
        out
    });
    let default = reported
        .and_then(|m| m.default_effort.as_ref())
        .filter(|d| levels.as_ref().is_some_and(|l| l.contains(d)))
        .cloned();
    // Codex CLI 0.175.0: the model's declared multi-agent effort, then max if listed,
    // then the last usable non-preset level. Don't invent "medium" for an empty list.
    let multi_agent = reported.filter(|d| codex(cfg) && d.efforts.iter().any(|e| e == "ultra")).and_then(|d| {
        let ls = levels.as_ref()?;
        d.multi_agent_effort
            .as_ref()
            .filter(|v| ls.contains(v))
            .or_else(|| ls.iter().find(|e| e.as_str() == "max"))
            .or_else(|| ls.last())
            .cloned()
    });
    Options { levels, default, multi_agent }
}

impl Options {
    pub fn install(self, cfg: &mut ProviderConfig, model: &str) {
        if let Some(e) = self.multi_agent {
            cfg.multi_agent_effort.insert(model.into(), e);
        } else {
            cfg.multi_agent_effort.remove(model);
        }
        if let Some(levels) = self.levels {
            cfg.efforts.insert(model.into(), levels);
        } else {
            cfg.efforts.remove(model);
        }
        if let Some(default) = self.default {
            cfg.advertised_effort.insert(model.into(), default);
        } else {
            cfg.advertised_effort.remove(model);
        }
    }
}

fn listed(cfg: &ProviderConfig, model: &str, level: &str) -> bool {
    cfg.efforts.get(model).map_or_else(
        || !hosted(cfg) && level != "ultra" && (Effort::parse(level).is_some() || matches!(level, "off" | "on")),
        |ls| ls.iter().any(|l| l == level),
    )
}

fn invalid(cfg: &ProviderConfig, model: &str, value: &str) -> ProviderError {
    let options =
        cfg.efforts.get(model).into_iter().flatten().filter(|l| usable(cfg, l)).map(String::as_str).collect::<Vec<_>>();
    let options = if options.is_empty() { "default (no verified levels)".into() } else { options.join(", ") };
    let route = if codex(cfg) { "Codex Responses" } else { cfg.protocol.as_str() };
    let hint = if value == "ultra" && cfg.multi_agent_effort.contains_key(model) {
        " Ultra is a Codex client preset, not an inference level. Where task is available, choose /effort ultra-multi-agent explicitly."
    } else {
        ""
    };
    ProviderError::new(ErrorKind::BadRequest, format!("{route}/{model} does not offer effort `{value}`; current options: {options}. Use /effort default to omit it.{hint}"))
}

/// Validate a person's selection before constructing a request. Budgets translate to a named level
/// on the OpenAI-shaped routes, but are actual token counts on others.
pub fn check_choice(cfg: &ProviderConfig, model: &str, value: &str) -> Result<(), ProviderError> {
    if let Ok(budget) = value.parse::<u32>() {
        if budget > 0 {
            if matches!(cfg.protocol.as_str(), crate::openai_chat::ID | crate::openai_responses::ID) {
                return check_choice(cfg, model, Effort::from_budget(budget).as_str());
            }
            if !cfg.efforts.get(model).is_some_and(Vec::is_empty) {
                return Ok(());
            }
        }
    } else if usable(cfg, value) && listed(cfg, model, value) {
        return Ok(());
    }
    Err(invalid(cfg, model, value))
}

/// Last boundary, after applying request extras. The raw value must fit the transport even if
/// an old cache/config claims otherwise. With no per-model facts the low-level adapter leaves
/// ordinary typed requests to the caller, but never accepts `ultra` without a positive listing.
pub(crate) fn check_wire(cfg: &ProviderConfig, model: &str, value: &str) -> Result<(), ProviderError> {
    let listed = cfg.efforts.get(model).map_or(value != "ultra" && Effort::parse(value).is_some(), |ls| {
        ls.iter().any(|l| {
            l == value
                || (value == "medium" && l == "on")
                || (value == "none" && l == "off" && cfg.protocol == crate::openai_chat::ID)
        })
    });
    if listed && usable(cfg, value) {
        Ok(())
    } else {
        Err(invalid(cfg, model, value))
    }
}

/// Check the final JSON rather than just ModelRequest.reasoning: an extra may overwrite the effort.
pub(crate) fn check_field(
    cfg: &ProviderConfig,
    model: &str,
    field: Option<&serde_json::Value>,
) -> Result<(), ProviderError> {
    match field {
        None => Ok(()),
        Some(v) => check_wire(cfg, model, v.as_str().ok_or_else(|| invalid(cfg, model, "non-string"))?),
    }
}
