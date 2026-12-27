//! Vendors as presets: a protocol, a base URL, the key variable, a few
//! models and prices (per million tokens; 0 where unknown). A preset is a
//! starting point: the configuration file overrides any field.

use std::collections::BTreeMap;

use nexo_core::{Pricing, ProviderConfig};

use crate::{anthropic, copilot, directory, login, openai_responses};

struct Preset {
    name: &'static str,
    protocol: &'static str,
    base_url: &'static str,
    models: &'static [(&'static str, Pricing, u32)],
    headers: &'static [(&'static str, &'static str)],
}

mod hosts;
mod labs;

/// Every hand-written preset, in the order they are listed.
fn listed() -> impl Iterator<Item = &'static Preset> {
    labs::LABS.iter().chain(hosts::HOSTS)
}

/// Last resort for Codex, only when no provider list has ever been cached for the route.
const CODEX_MODELS: &[&str] = &[
    "gpt-6.1-sol",
    "gpt-6.1-terra",
    "gpt-6.3-astra",
    "gpt-6.2-astra",
    "gpt-6.2-sol",
    "gpt-6-sol",
    "gpt-6-astra",
    "gpt-6-luna",
    "gpt-5.6-luna",
];

/// Every vendor preset, by name: the hand-written ones plus the two that
/// only a subscription login opens (`copilot`, `codex`).
pub fn presets() -> BTreeMap<String, ProviderConfig> {
    let mut all = written();
    let mut claude = all["anthropic"].clone();
    claude.api_key_env = None;
    claude.login = Some("claude".into());
    claude.auth = Some("anthropic-oauth".into());
    all.insert("anthropic-oauth".into(), claude);
    all.insert("copilot".into(), copilot_preset());
    all.insert("codex".into(), codex_preset());
    if let Some(x) = all.get_mut("xai") {
        x.login = Some("xai".into());
    }
    all
}

fn copilot_preset() -> ProviderConfig {
    let mut c = directory::get("github-copilot").map(|e| e.to_config()).unwrap_or_default();
    c.protocol = copilot::ID.into();
    c.base_url = copilot::BASE_URL.into();
    c.api_key_env = None;
    c.login = Some("copilot".into());
    // a subscription: nothing is billed per token
    for m in &c.models {
        c.pricing.insert(m.clone(), Pricing::default());
    }
    c
}

/// What the ChatGPT subscription backend allows in one request.
pub const CODEX_WINDOW_CAP: u32 = 272_000;

fn codex_preset() -> ProviderConfig {
    let mut c = ProviderConfig::new(openai_responses::ID, login::CODEX_BASE_URL, None);
    c.login = Some("codex".into());
    // the ChatGPT backend takes 272000 per request (Codex CLI's own models.json: 272000 for most models)
    c.window_cap = Some(CODEX_WINDOW_CAP);
    c.extra.insert("omit_max_tokens".into(), toml::Value::Boolean(true));
    for m in CODEX_MODELS {
        c.models.push(m.to_string());
    }
    c.default_model = CODEX_MODELS.first().map(|m| m.to_string());
    c
}

fn written() -> BTreeMap<String, ProviderConfig> {
    listed()
        .map(|pr| {
            let key = crate::vendors::get(pr.name).and_then(|v| v.key_env);
            let mut cfg = ProviderConfig::new(pr.protocol, pr.base_url, key);
            for (m, price, ctx) in pr.models {
                cfg.models.push(m.to_string());
                if price.is_known() {
                    cfg.pricing.insert(m.to_string(), *price);
                }
                if *ctx > 0 {
                    cfg.context_window.insert(m.to_string(), *ctx);
                }
                if pr.name == "anthropic" && anthropic::modern(m) {
                    cfg.max_output.insert(m.to_string(), anthropic::MODERN_MAX_OUTPUT);
                }
            }
            cfg.default_model = pr.models.first().map(|m| m.0.to_string());
            for (k, v) in pr.headers {
                cfg.headers.insert(k.to_string(), v.to_string());
            }
            (pr.name.to_string(), cfg)
        })
        .collect()
}

/// The names of the presets, in the order they are listed.
pub fn names() -> Vec<&'static str> {
    listed().map(|p| p.name).chain(["copilot", "codex", "anthropic-oauth"]).collect()
}

/// A provider by name: a preset, else a directory entry (by its id or an
/// alias of a preset).
pub fn find(name: &str) -> Option<ProviderConfig> {
    let mut all = presets();
    if let Some(p) = all.remove(name) {
        return Some(p);
    }
    if let Some(p) = directory::alias(name) {
        return all.remove(p);
    }
    directory::get(name).map(|e| e.to_config())
}

/// The presets whose key is present in the environment (or that need none).
pub fn available() -> Vec<String> {
    presets().into_iter().filter(|(n, c)| c.ready(n)).map(|(n, _)| n).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn haiku_5_5_pays_the_dearer_rates_for_a_prompt_over_100k() {
        let p = presets()["anthropic"].pricing["claude-haiku-5-5"];
        let u = |input| nexo_core::stream::Usage { input, output: 1_000_000, ..Default::default() };
        assert!((p.cost(&u(100_000)) - (0.01 + 0.50)).abs() < 1e-9);
        assert!((p.cost(&u(100_001)) - (0.0500005 + 2.50)).abs() < 1e-9);
    }

    #[test]
    fn presets_are_complete_and_distinct() {
        let all = presets();
        assert!(all.len() >= 19);
        for (name, cfg) in &all {
            assert!(!cfg.protocol.is_empty(), "{name}");
            assert!(cfg.base_url.starts_with("http"), "{name}");
            assert!(!cfg.base_url.ends_with('/'), "{name}");
        }
        assert_eq!(all["deepseek"].api_key_env.as_deref(), Some("DEEPSEEK_API_KEY"));
        assert_eq!(all["deepseek"].default_model.as_deref(), Some("deepseek-flash"));
        assert_eq!(all["deepseek"].context_window["deepseek-flash"], 1_048_576);
        assert_eq!(all["deepseek"].pricing_for("deepseek-chat").unwrap().cache_read, 0.028);
        assert_eq!(all["ollama"].api_key_env, None);
        assert_eq!(all["openrouter"].headers["X-Title"], "nexo");
        assert!(names().contains(&"xai"));
        assert_eq!(all["copilot"].protocol, "copilot");
        assert_eq!(all["copilot"].login.as_deref(), Some("copilot"));
        assert!(all["copilot"].needs_key() && all["copilot"].api_key_env.is_none());
        assert!(!all["copilot"].models.is_empty());
        assert_eq!(all["codex"].base_url, "https://chatgpt.com/backend-api/codex");
        assert_eq!(all["codex"].window_cap, Some(272_000));
        assert!(all["codex"].models.contains(&"gpt-6.3-astra".to_string()));
        // speed is an option of the request there: the server knows no such name
        assert!(!all["codex"].models.iter().any(|m| m.ends_with("-fast")));
        assert_eq!(all["xai"].login.as_deref(), Some("xai"));
        assert_eq!(all["xai"].default_model.as_deref(), Some("grok-4.7"));
        assert_eq!(all["xai"].models.len(), 6);
        assert!(all["xai"].models.contains(&"grok-build-0.1".to_string()));
        assert!(!all["xai"].models.iter().any(|m| m == "grok-4" || m == "grok-4-fast" || m == "grok-code-fast-1"));
        assert_eq!(all["xai"].context_window["grok-4.7"], 500_000);
    }

    #[test]
    fn a_name_finds_a_preset_an_alias_or_a_directory_entry() {
        assert_eq!(find("deepseek").unwrap().default_model.as_deref(), Some("deepseek-flash"));
        assert_eq!(find("google").unwrap().protocol, "gemini");
        let d = directory::all()
            .into_iter()
            .find(|e| find(e.id).is_some() && !presets().contains_key(e.id) && directory::alias(e.id).is_none())
            .unwrap();
        assert_eq!(find(d.id).unwrap().api_key_env.as_deref(), Some(d.key_env));
        assert!(find("no-such-vendor").is_none());
    }

    #[test]
    fn a_model_without_known_prices_has_no_pricing_entry() {
        assert!(presets()["deepseek"].pricing_for("no-such-model").is_none());
        assert!(!presets()["anthropic"].context_window.is_empty());
    }

    #[test]
    fn the_claude_5_5_models_have_real_prices_a_big_window_and_a_reply_size() {
        use nexo_core::Usage;
        let a = &presets()["anthropic"];
        for m in ["claude-sonnet-5-5", "claude-opus-5-5", "claude-haiku-5-5"] {
            assert!(a.pricing_for(m).is_some_and(|p| p.is_known() && p.cache_write > p.input), "{m}");
            assert_eq!(a.context_window[m], 1_000_000, "{m}");
            assert_eq!(a.max_output[m], 128_000, "{m}");
        }
        assert!(!a.max_output.contains_key("claude-sonnet-4-5"), "older models keep what they had");
        let f = a.pricing_for("claude-fable-5-2").unwrap();
        assert_eq!((f.input, f.output, f.cache_read, f.cache_write), (8.0, 40.0, 0.20, 10.0));
        assert_eq!(a.context_window["claude-fable-5-2"], 1_000_000);
        // 1M fresh input, 1M output, 1M read, 1M written to the cache
        let u = Usage {
            input: 1_000_000,
            output: 1_000_000,
            cache_read: 1_000_000,
            cache_write: 1_000_000,
            cache_write_1h: 0,
            transformations: 0,
            reasoning: 0,
        };
        let cost = |m: &str| a.pricing_for(m).unwrap().cost(&u);
        assert!((cost("claude-sonnet-5-5") - (2.0 + 10.0 + 0.10 + 2.50)).abs() < 1e-9);
        assert!((cost("claude-opus-5-5") - (4.0 + 20.0 + 0.20 + 5.0)).abs() < 1e-9);
        // 3M prompt tokens are far over Haiku's 100K line, so the whole usage is billed at its long-prompt rates
        assert!((cost("claude-haiku-5-5") - (0.50 + 2.50 + 0.05 + 0.625)).abs() < 1e-9);
    }
}
