use super::*;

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
