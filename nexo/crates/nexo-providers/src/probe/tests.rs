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
        t.status(200).json_body(
            json!({"capabilities": ["completion", "tools", "thinking"], "model_info": {"qwen3.context_length": 40960}}),
        );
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
                .query_param("client_version", CODEX_CATALOG_CLIENT_VERSION)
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
    assert!(effort_levels("openai-chat", "openai-compatible", "https://api.openai.com/v1", "gpt-4.1", false).is_empty());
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

#[test]
fn openai_models_accepts_numeric_pricing_and_rejects_negative_sentinels_and_zero_context() {
    let ms = openai_models(&json!({"data": [
        {
            "id": "openrouter/auto",
            "context_length": "0",
            "pricing": {"prompt": "-1", "completion": "-1"}
        },
        {
            "id": "vendor/numeric",
            "context_length": "65536",
            "pricing": {"prompt": 0.000001, "completion": 0.000004, "input_cache_read": 0.0000001}
        }
    ]}));
    assert_eq!(ms.len(), 2);
    assert_eq!(ms[0].id, "openrouter/auto");
    assert_eq!(ms[0].context_window, None, "string '0' must not parse as Some(0)");
    assert_eq!(ms[0].pricing, None, "OpenRouter '-1' dynamic sentinel must be rejected");
    assert_eq!(ms[1].id, "vendor/numeric");
    assert_eq!(ms[1].context_window, Some(65_536));
    let p = ms[1].pricing.unwrap();
    assert!((p.input - 1.0).abs() < 1e-9 && (p.output - 4.0).abs() < 1e-9 && (p.cache_read - 0.1).abs() < 1e-9);
}

#[test]
fn copilot_codex_and_extended_openai_catalogs_parse_rich_fields() {
    let copilot = copilot_models(&json!({"data": [{
        "id": "claude-sonnet-5.5",
        "name": "Claude Sonnet 5.5",
        "capabilities": {
            "limits": {
                "max_context_window_tokens": 200000,
                "max_prompt_tokens": 128000,
                "max_output_tokens": 16384
            },
            "supports": { "vision": true, "tool_calls": true, "adaptive_thinking": true }
        }
    }]}));
    assert_eq!(copilot.len(), 1);
    assert_eq!(copilot[0].context_window, Some(128_000), "max_prompt_tokens wins over max_context_window_tokens");
    assert_eq!(copilot[0].max_prompt_tokens, Some(128_000));
    assert_eq!(copilot[0].max_output, Some(16_384));
    assert!(copilot[0].vision && copilot[0].tools && copilot[0].reasoning);

    let codex = codex_models(&json!({"models": [{
        "slug": "gpt-6-old",
        "max_context_window": 400000,
        "max_output_tokens": 32768,
        "input_modalities": ["text", "image"],
        "upgrade": { "retirement_at": "2026-12-31" },
        "supported_reasoning_levels": [{"effort": "low"}, {"effort": "high"}]
    }]}));
    assert_eq!(codex.len(), 1);
    assert_eq!(codex[0].context_window, Some(400_000));
    assert_eq!(codex[0].max_output, Some(32_768));
    assert!(codex[0].vision && codex[0].deprecated);

    let ext = openai_models(&json!({"models": [{
        "id": "gw/model",
        "max_input_tokens": 96000,
        "supports_vision": true,
        "supported_openai_params": ["tools"],
        "reasoning": { "supported_efforts": ["low", "high"], "default_effort": "low" },
        "pricing": { "prompt": 2.5, "completion": 10.0 }
    }]}));
    assert_eq!(ext.len(), 1);
    assert_eq!(ext[0].context_window, Some(96_000));
    assert!(ext[0].vision && ext[0].tools);
    assert_eq!(ext[0].efforts, vec!["low", "high"]);
    assert_eq!(ext[0].default_effort.as_deref(), Some("low"));
    // Price heuristic: values > 0.01 are treated as already USD/1M rather than multiplied by 1e6.
    assert!((ext[0].pricing.unwrap().input - 2.5).abs() < 1e-9);
    assert!((ext[0].pricing.unwrap().output - 10.0).abs() < 1e-9);
}

#[tokio::test]
async fn probe_local_loaded_reads_lmstudio_v1_and_ollama_ps() {
    let s = MockServer::start();
    s.mock(|w, t| {
        w.method(GET).path("/api/v1/models");
        t.status(200).json_body(json!({
            "models": [{
                "key": "qwen3-coder",
                "type": "llm",
                "max_context_length": 131072,
                "loaded_instances": [{ "config": { "context_length": 8192 } }]
            }]
        }));
    });
    let c = cfg("openai-chat", &format!("{}/v1", s.base_url()));
    let (ctx, src) = probe_local_loaded(&c, "qwen3-coder").await.unwrap();
    assert_eq!(ctx, 8192);
    assert!(src.contains("/api/v1/models"), "{src}");
}

#[test]
fn codex_fast_tiers_use_the_advertised_id() {
    let list = codex_models(&json!({"models": [
        {"slug":"a", "service_tiers":[{"id":"speedy", "name":"fAsT", "description":"2x speed"}]},
        {"slug":"b", "service_tiers":[]},
        {"slug":"old"}
    ]}));
    assert_eq!(list[0].fast_tier.as_deref(), Some("speedy"));
    assert!(list[0].tiers_known && list[1].tiers_known);
    assert_eq!(list[1].fast_tier, None);
    assert!(!list[2].tiers_known);
}
