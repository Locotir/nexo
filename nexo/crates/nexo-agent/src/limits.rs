//! What is known of the model in use: prices per million tokens, the
//! context window, the largest reply. Resolved from the configuration, the
//! preset, the models.dev catalogue and the vendor's own list, in that
//! order, each filling what the previous left empty; corrected from the
//! provider's errors as they come (`turn.rs`).

use std::collections::BTreeMap;

use nexo_core::agent::AgentEvent;
use nexo_core::config::{ProviderConfig, DEFAULT_MAX_TOKENS};
use nexo_core::pricing::Pricing;
use nexo_core::provider::ModelInfo;

/// The smallest reply asked of a model with a known window: below it a reply has no room for a tool call.
pub const REPLY_FLOOR: u32 = 256;

const CAP_ONLY: &str = "provider cap";
const CAP_ONLY_SUFFIX: &str = ", window from the provider cap";

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Limits {
    pub pricing: Option<Pricing>,
    pub context_window: Option<u32>,
    pub max_output: Option<u32>,
    /// Where the prices come from (`config`, `preset`, `catalogue`, `vendor`,
    /// `error`), or where the first number came from when there are no prices;
    /// `unknown` when nothing is known.
    pub source: String,
}

impl Limits {
    pub fn event(&self, provider: &str, model: &str) -> AgentEvent {
        AgentEvent::ModelLimits {
            provider: provider.to_string(),
            model: model.to_string(),
            pricing: self.pricing,
            context_window: self.context_window,
            max_output: self.max_output,
            source: self.source.clone(),
        }
    }

    /// `wanted` capped by the largest reply, when known, and by a quarter of the window: a reply as large as
    /// a small window (16k asked of an 8k local model) would leave no room for the conversation.
    pub fn max_tokens(&self, wanted: u32) -> u32 {
        let wanted = self.max_output.map(|m| wanted.min(m)).unwrap_or(wanted);
        self.context_window.map(|w| wanted.min((w / 4).max(REPLY_FLOOR))).unwrap_or(wanted)
    }

    /// The reply size to ask for. A thinking model's reasoning counts inside the reply, and a reply cut while
    /// it is still thinking is thrown away and paid twice, so when the window is 16 times the largest reply
    /// (room costs nothing) and `configured` is the default or more, ask for the largest reply from the first
    /// request. Under the default `configured` is the person's own cap and is kept. `boost` doubles what is
    /// asked after a cut reply, as before.
    pub fn reply_room(&self, configured: u32, boost: u32) -> u32 {
        if configured >= DEFAULT_MAX_TOKENS {
            if let (Some(w), Some(m)) = (self.context_window, self.max_output) {
                if m > 0 && u64::from(w) >= 16 * u64::from(m) {
                    return self.max_tokens(m);
                }
            }
        }
        self.max_tokens(configured.saturating_mul(boost.max(1)))
    }

    /// Whether the vendor's list could still add something.
    pub fn incomplete(&self) -> bool {
        self.pricing.is_none() || self.context_window.is_none() || self.max_output.is_none()
    }

    /// Whether the window is only the provider's cap, because nothing else knew it at the time: a window
    /// the catalogue brings later, when smaller, takes its place (`filled`).
    pub fn window_is_cap_only(&self) -> bool {
        self.context_window.is_some() && (self.source == CAP_ONLY || self.source.ends_with(CAP_ONLY_SUFFIX))
    }
}

/// `map[model]`, or the longest matching prefix whose key ends with `*`.
pub fn by_model(map: &BTreeMap<String, u32>, model: &str) -> Option<u32> {
    map.get(model).copied().or_else(|| {
        map.iter()
            .filter(|(k, _)| k.ends_with('*') && model.starts_with(&k[..k.len() - 1]))
            .max_by_key(|(k, _)| k.len())
            .map(|(_, v)| *v)
    })
}

/// The limits of `model` under `provider`, whose configuration is `cfg`
/// (the preset's fields may already be merged into it; a value equal to the
/// preset's counts as the preset's). `vendor`: the vendor's list when fetched.
pub fn resolve(provider: &str, cfg: &ProviderConfig, model: &str, vendor: Option<&[ModelInfo]>) -> Limits {
    let presets = nexo_providers::presets();
    let preset = presets.get(provider);
    let mut l = Limits::default();
    let mut price_src: Option<&str> = None;
    let mut any_src: Option<&str> = None;
    let mut capped = false;
    let mut from_cap = false;
    let mut fill = |l: &mut Limits, pricing: Option<Pricing>, ctx: Option<u32>, out: Option<u32>, src: &'static str| {
        if l.pricing.is_none() && pricing.is_some() {
            l.pricing = pricing;
            price_src.get_or_insert(src);
            any_src.get_or_insert(src);
        }
        if l.context_window.is_none() && ctx.is_some() {
            l.context_window = ctx;
            any_src.get_or_insert(src);
        }
        if l.max_output.is_none() && out.is_some() {
            l.max_output = out;
            any_src.get_or_insert(src);
        }
    };
    // 0. Per-model user overrides (`[providers.<name>.model_overrides.<model>]`) win over everything,
    // including provider caps.
    let mut override_ctx = false;
    let mut override_out = false;
    if let Some(ov) = cfg.model_override(model) {
        override_ctx = ov.context_window.is_some();
        override_out = ov.max_output.is_some();
        fill(&mut l, ov.pricing, ov.context_window, ov.max_output, "override");
    }
    // the configuration, told apart from the preset it may carry
    let own_price = cfg.pricing_for(model);
    let preset_price = preset.and_then(|p| p.pricing_for(model));
    let own_ctx = by_model(&cfg.context_window, model);
    let preset_ctx = preset.and_then(|p| by_model(&p.context_window, model));
    let own_out = by_model(&cfg.max_output, model);
    let preset_out = preset.and_then(|p| by_model(&p.max_output, model));
    let ctx_from_user = override_ctx || (own_ctx.is_some() && own_ctx != preset_ctx);
    let out_from_user = override_out || (own_out.is_some() && own_out != preset_out);
    let src = if own_price.is_some() && own_price == preset_price { "preset" } else { "config" };
    fill(&mut l, own_price, own_ctx, own_out, src);
    if preset.is_some() {
        fill(&mut l, preset_price, preset_ctx, preset_out, "preset");
    }
    if l.incomplete() {
        if let Some((p, c, o)) = nexo_providers::catalogue::lookup(provider, model) {
            fill(&mut l, p, c, o, "catalogue");
        }
    }
    if let Some(list) = vendor {
        if let Some(m) = list.iter().find(|m| m.id == model) {
            let vendor_ctx = m.max_prompt_tokens.or(m.context_window);
            fill(&mut l, m.pricing, vendor_ctx, m.max_output, "vendor");
            // When the server itself advertises a smaller context window / max_prompt_tokens or
            // reply cap than a bundled preset or models.dev catalogue guess, tighten conservatively
            // without overriding explicit user config or `model_overrides`.
            if !ctx_from_user {
                if let (Some(cur_w), Some(ven_w)) = (l.context_window, vendor_ctx) {
                    if ven_w < cur_w {
                        l.context_window = Some(ven_w);
                    }
                }
            }
            if !out_from_user {
                if let (Some(cur_o), Some(ven_o)) = (l.max_output, m.max_output) {
                    if ven_o < cur_o {
                        l.max_output = Some(ven_o);
                    }
                }
            }
        }
    }
    if !override_ctx {
        if let Some(cap) = cfg.window_cap.or_else(|| preset.and_then(|p| p.window_cap)) {
            if l.context_window.is_none_or(|w| w > cap) {
                from_cap = l.context_window.is_none();
                l.context_window = Some(cap);
                capped = true;
            }
        }
    }
    l.source = price_src.or(any_src).unwrap_or("unknown").to_string();
    if capped {
        l.source = if l.source == "unknown" {
            CAP_ONLY.into()
        } else if from_cap {
            format!("{}{CAP_ONLY_SUFFIX}", l.source)
        } else {
            format!("{}, window capped by the provider", l.source)
        };
    }
    l
}

/// `old` with its empty fields taken from `new`; None when that adds nothing. A window that was only the
/// provider's cap gives way to a smaller one in `new` (the catalogue arrived late): the session would
/// otherwise fill a context the model does not have. A window from the config or a preset stays.
pub fn filled(old: &Limits, new: Limits) -> Option<Limits> {
    let mut l = old.clone();
    l.pricing = l.pricing.or(new.pricing);
    l.context_window = l.context_window.or(new.context_window);
    l.max_output = l.max_output.or(new.max_output);
    let mut shrunk = false;
    if let (true, Some(cap), Some(w)) = (old.window_is_cap_only(), old.context_window, new.context_window) {
        if w < cap {
            l.context_window = Some(w);
            shrunk = true;
        }
    }
    if l == *old {
        return None;
    }
    if l.source == "unknown" {
        l.source = new.source;
    } else if shrunk {
        l.source = match l.source.strip_suffix(CAP_ONLY_SUFFIX) {
            Some(rest) => format!("{rest}, window from the catalogue"),
            None => "catalogue".into(),
        };
    }
    Some(l)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn model_limits_prefer_exact_then_longest_matching_prefix() {
        let mut cfg = ProviderConfig::new("openai-chat", "https://example.invalid", None);
        cfg.context_window.insert("local*".into(), 128_000);
        cfg.context_window.insert("local-small*".into(), 20_000);
        cfg.max_output.insert("local*".into(), 16_000);
        cfg.max_output.insert("local-small*".into(), 2_000);
        let l = resolve("unlisted-provider", &cfg, "local-small-v1", None);
        assert_eq!((l.context_window, l.max_output), (Some(20_000), Some(2_000)));
        cfg.context_window.insert("local-small-v1".into(), 8_000);
        assert_eq!(resolve("unlisted-provider", &cfg, "local-small-v1", None).context_window, Some(8_000));
        assert_eq!(by_model(&cfg.context_window, "local-other"), Some(128_000));
        assert_eq!(by_model(&cfg.context_window, "other"), None);
    }

    #[test]
    fn config_wins_then_preset_then_catalogue_then_vendor() {
        // the catalogue is whatever is installed in this process
        nexo_providers::catalogue::install(
            nexo_providers::catalogue::Catalogue::parse(include_str!(
                "../../nexo-providers/tests/fixtures/models_dev_excerpt.json"
            ))
            .unwrap(),
        );
        let mut cfg = ProviderConfig::new("openai-chat", "https://api.deepseek.com", Some("DEEPSEEK_API_KEY"));
        // nothing configured: the preset gives the prices, the catalogue the output limit
        let l = resolve("deepseek", &cfg, "deepseek-chat", None);
        assert_eq!(l.source, "preset");
        assert_eq!(l.pricing.unwrap().cache_read, 0.028);
        assert_eq!(l.max_output, Some(8_192), "from the catalogue");
        // a configured price that differs from the preset's is the configuration's
        cfg.pricing.insert(
            "deepseek-chat".into(),
            Pricing { input: 1.0, output: 2.0, cache_read: 0.1, cache_write: 0.0, cache_write_1h: 0.0, long: None },
        );
        let l = resolve("deepseek", &cfg, "deepseek-chat", None);
        assert_eq!((l.source.as_str(), l.pricing.unwrap().input), ("config", 1.0));
        // an unknown model: only the vendor's list can say
        let l = resolve("deepseek", &cfg, "deepseek-new", None);
        assert_eq!(l.source, "unknown");
        let vendor =
            vec![ModelInfo { id: "deepseek-new".into(), context_window: Some(1_000_000), ..Default::default() }];
        let l = resolve("deepseek", &cfg, "deepseek-new", Some(&vendor));
        assert_eq!((l.source.as_str(), l.context_window), ("vendor", Some(1_000_000)));
        assert_eq!(l.max_tokens(16_384), 16_384);
        let l = resolve("deepseek", &cfg, "deepseek-chat", None);
        assert_eq!(l.max_tokens(16_384), 8_192);
    }

    #[test]
    fn a_provider_cap_limits_the_window_its_backend_allows() {
        nexo_providers::catalogue::install(
            nexo_providers::catalogue::Catalogue::parse(include_str!(
                "../../nexo-providers/tests/fixtures/models_dev_excerpt.json"
            ))
            .unwrap(),
        );
        let mut cfg = ProviderConfig::new("openai-chat", "https://api.deepseek.com", Some("DEEPSEEK_API_KEY"));
        // no cap: the catalogue's window (128000) stays
        let l = resolve("deepseek", &cfg, "deepseek-chat", None);
        assert_eq!(l.context_window, Some(128_000));
        assert!(!l.source.contains("capped"), "{}", l.source);
        // above the cap: capped, and the source says so; the prices are untouched
        let price = l.pricing;
        cfg.window_cap = Some(100_000);
        let l = resolve("deepseek", &cfg, "deepseek-chat", None);
        assert_eq!(l.context_window, Some(100_000));
        assert!(l.source.ends_with("window capped by the provider"), "{}", l.source);
        assert_eq!(l.pricing, price);
        // below the cap: kept
        cfg.window_cap = Some(200_000);
        let l = resolve("deepseek", &cfg, "deepseek-chat", None);
        assert_eq!(l.context_window, Some(128_000));
        assert!(!l.source.contains("capped"), "{}", l.source);
        // a window nobody knows becomes the cap (the backend refuses more)
        let l = resolve("deepseek", &cfg, "deepseek-unlisted", None);
        assert_eq!((l.context_window, l.source.as_str()), (Some(200_000), "provider cap"));
        // a smaller window the person set stays
        cfg.context_window.insert("deepseek-chat".into(), 50_000);
        assert_eq!(resolve("deepseek", &cfg, "deepseek-chat", None).context_window, Some(50_000));
    }

    #[test]
    fn a_late_catalogue_fills_only_the_gaps() {
        let old = Limits { context_window: Some(100), source: "vendor".into(), ..Default::default() };
        let new =
            Limits { context_window: Some(5), max_output: Some(7), source: "catalogue".into(), ..Default::default() };
        let l = filled(&old, new.clone()).unwrap();
        assert_eq!((l.context_window, l.max_output, l.source.as_str()), (Some(100), Some(7), "vendor"));
        let cold = Limits { source: "unknown".into(), ..Default::default() };
        assert_eq!(filled(&cold, new).unwrap().source, "catalogue");
        assert!(filled(&old, Limits::default()).is_none());
    }

    #[test]
    fn wildcard_keys_match_prefixes() {
        let mut m = BTreeMap::new();
        m.insert("gpt-5*".to_string(), 400_000);
        assert_eq!(by_model(&m, "gpt-5-mini"), Some(400_000));
        assert_eq!(by_model(&m, "o3"), None);
    }

    #[test]
    fn a_small_window_keeps_three_quarters_for_the_conversation() {
        let l = Limits { context_window: Some(8_000), ..Default::default() };
        assert_eq!(l.max_tokens(16_384), 2_000);
        let l = Limits { context_window: Some(1_000_000), max_output: Some(8_192), ..Default::default() };
        assert_eq!(l.max_tokens(16_384), 8_192);
        assert_eq!(Limits::default().max_tokens(16_384), 16_384);
    }

    #[test]
    fn a_big_window_asks_for_the_largest_reply_at_once() {
        let big = Limits { context_window: Some(1_048_576), max_output: Some(32_768), ..Default::default() };
        assert_eq!(big.reply_room(16_384, 1), 32_768);
        let mid = Limits { context_window: Some(128_000), max_output: Some(32_768), ..Default::default() };
        assert_eq!(mid.reply_room(16_384, 1), 16_384);
        assert_eq!(mid.reply_room(16_384, 2), 32_000);
        assert_eq!(big.reply_room(4_096, 1), 4_096);
        assert_eq!(big.reply_room(4_096, 2), 8_192);
        assert_eq!(Limits::default().reply_room(16_384, 2), 32_768);
    }

    #[test]
    fn the_billing_note_says_what_the_curator_assumes() {
        let mut cfg = ProviderConfig::new("openai-chat", "https://example.invalid", None);
        let priced = Pricing { input: 1.25, cache_read: 0.125, ..Default::default() };
        assert_eq!(
            billing_note("p", &cfg, Some(priced)),
            "api (worked out) · the curator weighs a cached token at 10 % of a new one"
        );
        // a cache price left out is said to be unknown, and the setting that helps is named
        let note = billing_note("p", &cfg, Some(Pricing { input: 1.25, ..Default::default() }));
        assert!(note.starts_with("api (worked out) · cache price unknown") && note.contains("[providers.p]"), "{note}");
        cfg.billing = Some(nexo_core::config::Billing::Tokens);
        assert!(billing_note("p", &cfg, Some(priced)).starts_with("tokens (set) · every token counts alike"));
    }

    #[test]
    fn vendor_smaller_context_window_tightens_catalogue_guess_but_not_user_config() {
        nexo_providers::catalogue::install(
            nexo_providers::catalogue::Catalogue::parse(include_str!(
                "../../nexo-providers/tests/fixtures/models_dev_excerpt.json"
            ))
            .unwrap(),
        );
        let mut cfg = ProviderConfig::new("openai-chat", "https://proxy.example.invalid/v1", None);
        let vendor = vec![ModelInfo {
            id: "gpt-5".into(),
            context_window: Some(128_000),
            max_output: Some(16_384),
            ..Default::default()
        }];
        let l = resolve("proxy", &cfg, "gpt-5", Some(&vendor));
        assert_eq!(l.context_window, Some(128_000), "proxy /v1/models cap must tighten loose catalogue 400k window");
        assert_eq!(l.max_output, Some(16_384));
        // Explicit user config still takes precedence over vendor list.
        cfg.context_window.insert("gpt-5".into(), 200_000);
        let l_cfg = resolve("proxy", &cfg, "gpt-5", Some(&vendor));
        assert_eq!(l_cfg.context_window, Some(200_000));
    }

    #[test]
    fn model_overrides_win_over_cap_config_preset_and_vendor() {
        let mut cfg = ProviderConfig::new("openai-responses", "https://example.invalid", None);
        cfg.window_cap = Some(272_000);
        cfg.context_window.insert("m".into(), 100_000);
        cfg.model_overrides.insert(
            "m".into(),
            nexo_core::config::ModelOverride {
                context_window: Some(500_000),
                max_output: Some(32_000),
                vision: Some(false),
                efforts: Some(vec!["low".into(), "high".into()]),
                pricing: Some(Pricing { input: 2.0, output: 8.0, ..Default::default() }),
            },
        );
        let l = resolve("codex", &cfg, "m", None);
        assert_eq!(l.context_window, Some(500_000));
        assert_eq!(l.max_output, Some(32_000));
        assert_eq!(l.pricing.unwrap().input, 2.0);
        assert_eq!(l.source, "override");
        assert_eq!(nexo_providers::efforts::resolve(&cfg, "m", None).levels, Some(vec!["low".into(), "high".into()]));
        assert!(!nexo_providers::supports_tool_images(&cfg, "m"));

        // Copilot `max_prompt_tokens` is preferred over combined `context_window`.
        let copilot_cfg = ProviderConfig::new("copilot", "https://api.githubcopilot.com", None);
        let vendor = vec![ModelInfo {
            id: "claude-sonnet-5.5".into(),
            context_window: Some(200_000),
            max_prompt_tokens: Some(128_000),
            max_output: Some(16_384),
            ..Default::default()
        }];
        let lc = resolve("copilot", &copilot_cfg, "claude-sonnet-5.5", Some(&vendor));
        assert_eq!(lc.context_window, Some(128_000));
    }
}

#[cfg(test)]
mod cap_late_tests {
    use super::*;

    #[test]
    fn a_window_that_was_only_the_cap_gives_way_to_a_smaller_one_the_catalogue_brings() {
        let old = Limits { context_window: Some(272_000), source: "provider cap".into(), ..Default::default() };
        let new = Limits {
            context_window: Some(128_000),
            max_output: Some(8_000),
            source: "catalogue".into(),
            ..Default::default()
        };
        let l = filled(&old, new).unwrap();
        assert_eq!(l.context_window, Some(128_000));
        assert_eq!(l.source, "catalogue");
        assert_eq!(l.max_output, Some(8_000));
    }

    #[test]
    fn a_catalogue_window_above_the_cap_leaves_the_cap() {
        let old = Limits { context_window: Some(272_000), source: "provider cap".into(), ..Default::default() };
        let new = Limits { context_window: Some(500_000), source: "catalogue".into(), ..Default::default() };
        assert!(filled(&old, new.clone()).is_none());
        let new = Limits { max_output: Some(8_000), ..new };
        let l = filled(&old, new).unwrap();
        assert_eq!((l.context_window, l.max_output, l.source.as_str()), (Some(272_000), Some(8_000), "provider cap"));
    }

    #[test]
    fn a_window_from_the_config_or_a_preset_is_never_replaced() {
        let new = Limits { context_window: Some(128_000), source: "catalogue".into(), ..Default::default() };
        for src in ["config", "preset", "vendor", "error", "preset, window capped by the provider"] {
            let old = Limits { context_window: Some(272_000), source: src.into(), ..Default::default() };
            assert!(filled(&old, new.clone()).is_none(), "{src}");
        }
    }

    #[test]
    fn a_priced_model_whose_window_was_only_the_cap_also_gives_way() {
        let mut cfg = ProviderConfig::new("openai-chat", "https://x.invalid", None);
        cfg.window_cap = Some(272_000);
        cfg.pricing.insert(
            "m".into(),
            Pricing { input: 1.0, output: 2.0, cache_read: 0.1, cache_write: 0.0, cache_write_1h: 0.0, long: None },
        );
        let old = resolve("nobody", &cfg, "m", None);
        assert_eq!(old.context_window, Some(272_000));
        assert!(old.window_is_cap_only(), "{}", old.source);
        let new = Limits { context_window: Some(128_000), source: "catalogue".into(), ..Default::default() };
        let l = filled(&old, new).unwrap();
        assert_eq!(l.context_window, Some(128_000));
        assert_eq!(l.source, "config, window from the catalogue");
        assert!(!l.window_is_cap_only());
    }
}

/// How the provider `provider` charges and what the context curator makes of it, in one line
/// (`nexo pricing`, `/status`).
pub fn billing_note(provider: &str, cfg: &ProviderConfig, prices: Option<Pricing>) -> String {
    use nexo_core::config::Billing;
    let b = cfg.billing();
    let how = if cfg.billing.is_some() { "set" } else { "worked out" };
    let what = match (b, prices) {
        (Billing::Tokens, _) => "every token counts alike: the curator sends as few as it safely can".to_string(),
        (_, Some(p)) if p.input > 0.0 && p.cache_read > 0.0 => {
            format!("the curator weighs a cached token at {:.0} % of a new one", 100.0 * p.cache_read / p.input)
        }
        (Billing::Local, _) => "nothing to pay".to_string(),
        _ => format!(
            "cache price unknown: the curator weighs a cached token at 10 % of a new one \
             (`billing = \"tokens\"` under [providers.{provider}] if the plan counts every token alike)"
        ),
    };
    format!("{} ({how}) · {what}", b.as_str())
}
