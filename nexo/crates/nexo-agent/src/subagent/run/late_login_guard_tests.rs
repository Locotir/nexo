use super::*;
use nexo_core::model_client::ModelClient;
use nexo_core::provider::EventStream;

struct LateLogin(bool);
#[async_trait]
impl ModelClient for LateLogin {
    async fn stream(
        &self,
        cfg: &ProviderConfig,
        req: &ModelRequest,
        retries: u32,
    ) -> Result<EventStream, ProviderError> {
        assert_eq!(retries, 0, "late Codex credentials must not enable hidden retries");
        assert!(!cfg.extra.contains_key("omit_max_tokens"));
        // The real credential shaper inserts the flag only inside the client.
        let cred = nexo_core::auth::Credential::Oauth {
            access: "test-only".into(),
            refresh: String::new(),
            expires: 0,
            metadata: [("flow".into(), "codex".into())].into(),
        };
        let effective = nexo_providers::login::apply(cfg, &cred);
        assert!(uncapped(&effective));
        let body = nexo_providers::openai_responses::OpenAiResponses::body(&effective, req);
        assert!(body.get("max_output_tokens").is_none());
        let evs = (0..1024).map(|_| StreamEvent::ReasoningDelta(String::new())).chain([
            if self.0 {
                StreamEvent::RetriedUsage(Usage { input: 11, output: 7, ..Default::default() })
            } else {
                StreamEvent::Usage(Usage { input: 11, output: 7, ..Default::default() })
            },
            StreamEvent::Done,
        ]);
        Ok(Box::pin(futures::stream::iter(evs)))
    }
}

#[tokio::test]
async fn late_login_is_guarded_and_the_usage_crossing_event_limit_is_preserved() {
    let protocol = nexo_providers::openai_responses::ID.into();
    let cfg = ProviderConfig { protocol, auth: Some("stored-login".into()), ..Default::default() };
    assert!(uncapped(&cfg));
    for retried in [false, true] {
        let sub = Run {
            client: Arc::new(LateLogin(retried)),
            target: Target::new("p", cfg.clone(), "m"),
            provider: None,
            model: None,
            effort: None,
            checkout: None,
            skill: None,
            tools: ToolSet::new(),
            profile: profile::builtin().remove(0),
            host: None,
            claims: Default::default(),
            label: String::new(),
            id: String::new(),
            sub: None,
            context: None,
            max_tokens: 128,
            report_tokens: brief::REPORT_TOKENS,
            bound_node: None,
            lease: None,
            lane: None,
        };
        let mut req = ModelRequest::new("m", "", vec![]);
        req.max_tokens = 128;
        let (result, usage) = sub.ask(&cfg, &req, &ToolContext::new(std::env::temp_dir())).await;
        assert!(matches!(result, Err(Failure::Guarded("event limit"))));
        assert_eq!((usage.input, usage.output), (11, 7));
    }
    let mut capped = cfg;
    capped.extra.insert("omit_max_tokens".into(), toml::Value::Boolean(false));
    assert!(!uncapped(&capped), "explicit false is respected by credential shaping too");
}

#[test]
fn of_the_known_providers_as_the_configuration_loads_them_only_codex_is_uncapped() {
    let mut cfg = nexo_core::Config { providers: nexo_providers::presets(), ..Default::default() };
    for e in nexo_providers::directory::all() {
        cfg.providers.entry(e.id.into()).or_insert_with(|| e.to_config());
    }
    cfg.name_auth_entries();
    for (name, p) in &cfg.providers {
        assert!(p.auth.is_some());
        assert_eq!(uncapped(p), name == "codex", "{name}");
    }
}
