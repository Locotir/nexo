//! Recorded model-list answers (trimmed) and what the parsers make of them: ids and reasoning levels.

use nexo_providers::probe::{anthropic_models, codex_models, openai_models, xai_levels};
use serde_json::Value;

fn json(text: &str) -> Value {
    serde_json::from_str(text).unwrap()
}

#[test]
fn anthropic_models_list_the_levels_each_model_supports() {
    let m = anthropic_models(&json(include_str!("../fixtures/catalogs/anthropic_models.json")));
    let ids: Vec<&str> = m.iter().map(|x| x.id.as_str()).collect();
    assert_eq!(ids, ["claude-opus-5-5", "claude-opus-4-6", "claude-3-5-haiku-latest"]);
    assert_eq!(m[0].efforts, ["low", "medium", "high", "xhigh", "max"]);
    assert_eq!(m[1].efforts, ["low", "medium", "high", "max"]);
    assert!(m[2].efforts.is_empty() && !m[2].reasoning);
}

#[test]
fn codex_models_keep_the_exact_levels_and_skip_hidden_ones() {
    let m = codex_models(&json(include_str!("../fixtures/catalogs/codex_models.json")));
    let ids: Vec<&str> = m.iter().map(|x| x.id.as_str()).collect();
    assert_eq!(ids, ["gpt-6.2-sol", "gpt-6.2-astra"]);
    assert_eq!(m[0].efforts, ["low", "medium", "high", "xhigh", "max", "ultra"]);
    assert_eq!(m[1].efforts, ["low", "medium", "high", "xhigh", "max"]);
    assert_eq!(m[1].context_window, Some(272000));
}

#[test]
fn openai_models_name_no_levels() {
    let m = openai_models(&json(include_str!("../fixtures/catalogs/openai_models.json")));
    let ids: Vec<&str> = m.iter().map(|x| x.id.as_str()).collect();
    assert_eq!(ids, ["gpt-5.2", "gpt-6.2-astra"]);
    assert!(m.iter().all(|x| x.efforts.is_empty()));
}

#[test]
fn xai_models_get_their_levels_from_the_one_table() {
    let m = openai_models(&json(include_str!("../fixtures/catalogs/xai_models.json")));
    let got: Vec<(&str, Vec<String>)> =
        m.iter().map(|x| (x.id.as_str(), xai_levels(&x.id).unwrap_or_default())).collect();
    let l = |s: &[&str]| s.iter().map(|x| x.to_string()).collect::<Vec<_>>();
    assert_eq!(
        got,
        [
            ("grok-4.3", l(&["off", "low", "medium"])),
            ("grok-4.5", l(&["low", "medium", "high"])),
            ("grok-4.7", l(&["low", "medium", "high", "xhigh"])),
        ]
    );
}
