use super::*;

#[cfg(test)]
mod request_only_tests {
    use super::*;

    #[tokio::test]
    async fn cancelled_directed_item_is_explicitly_rejected_at_incorporation() {
        use nexo_core::agent::{DirectedReply, DirectedResult, ObservationTarget};
        let (tx, rx) = tokio::sync::oneshot::channel();
        let mut item = InboxItem::sent("queued".into(), Vec::new(), true);
        item.directed = Some((
            ObservationTarget { instance_id: "instance".into(), session_id: "session".into(), generation: 0 },
            DirectedReply::new(tx),
        ));
        let cancel = CancellationToken::new();
        assert!(may_incorporate(Some((&item, &cancel))));
        cancel.cancel();
        assert!(!may_incorporate(Some((&item, &cancel))));
        assert_eq!(rx.await.unwrap(), DirectedResult::Rejected("turn cancelled"));
    }

    #[test]
    fn what_rides_on_the_request_only_is_counted_with_the_estimator_of_the_budget() {
        let block = nexo_supervise::watch::hidden_block(&["x".repeat(40_000)]);
        let t = request_only_tokens(&[&block]);
        assert!(t >= 10_000, "{t}");
        assert_eq!(t, nexo_core::message::estimate_tokens(&[Message::user(block)]));
        assert_eq!(request_only_tokens(&[]), 0);
    }

    #[test]
    fn the_levels_above_high_become_a_reasoning_setting_not_none() {
        for (s, e) in [("xhigh", Effort::Xhigh), ("max", Effort::Max), (" MAX ", Effort::Max)] {
            assert_eq!(reasoning_of(&Some(s.into())), Some(ReasoningConfig::Effort(e)), "{s}");
        }
    }
}

#[cfg(test)]
mod task_model_context_tests {
    use super::*;

    #[test]
    fn effective_catalogue_explicit_settings_policy_and_secrets() {
        let mut config = Config::default();
        config.providers.clear();
        let mut explicit = ProviderConfig::default();
        explicit.effort.insert("gpt-6.1-terra".into(), "medium".into());
        explicit.api_key_cmd = Some("secret-command".into());
        let mut removed = ProviderConfig::default();
        removed.models.push("removed-model".into());
        config.explicit_providers = Some([("codex".into(), explicit.clone()), ("removed".into(), removed)].into());
        let mut effective = explicit.clone();
        effective.models.push("gpt-6-astra".into());
        effective.efforts.insert("cached-only-model".into(), vec!["low".into(), "high".into()]);
        effective.effort.insert("preset-only-model".into(), "low".into());
        config.providers.insert("codex".into(), effective);
        let text = task_model_context(&config, "codex", &explicit, "active");
        for s in [
            "Current session target: codex/active",
            "gpt-6.1-terra",
            "gpt-6-astra",
            "cached-only-model=low|high",
            "preset-only-model (default low)",
            "gpt-6.1-terra (default medium)",
            "explicit default unset, effort gpt-6.1-terra=medium",
            "not checked",
            "medium",
            "low",
            "high",
            "cheapest adequate",
            "task takes provider/model/effort",
            "honor the person's choice",
        ] {
            assert!(text.contains(s), "missing {s} in {text}");
        }
        for s in ["removed-model", "secret-command", "Some(", "None"] {
            assert!(!text.contains(s), "unexpected {s} in {text}");
        }
        let changed = task_model_context(&config, "other", &ProviderConfig::default(), "new-active");
        assert!(changed.contains("Current session target: other/new-active"), "{changed}");
        assert!(!changed.contains("codex/active") && !changed.contains("\"active\""), "{changed}");
        let mut matched = config.clone();
        let effective = matched.providers.get("codex").unwrap().clone();
        matched.explicit_providers.as_mut().unwrap().get_mut("codex").unwrap().default_model =
            effective.default_model.clone();
        matched.explicit_providers.as_mut().unwrap().get_mut("codex").unwrap().effort = effective.effort.clone();
        let same = task_model_context(&matched, "codex", &explicit, "active");
        assert!(!same.contains("explicit "), "{same}");
    }

    #[test]
    fn checkpoint_policy_is_not_described_as_a_hard_turn_limit() {
        let mut config = Config::default();
        config.agent.on_limit = OnLimit::Checkpoint;
        config.agent.max_checkpoints = Some(2);
        let text = task_model_context(&config, "p", &ProviderConfig::default(), "m");
        assert!(text.contains("checkpoint interval"), "{text}");
        assert!(text.contains("reset the round count"), "{text}");
        config.agent.max_checkpoints = Some(0);
        let text = task_model_context(&config, "p", &ProviderConfig::default(), "m");
        assert!(text.contains("Main turn tool-round limit"), "{text}");
        assert!(!text.contains("checkpoint interval"), "{text}");
    }

    #[test]
    fn oversized_provider_does_not_hide_later_providers() {
        let mut config = Config::default();
        config.providers.clear();
        config
            .providers
            .insert("a-large".into(), ProviderConfig { models: vec!["x".repeat(20_000)], ..Default::default() });
        config
            .providers
            .insert("z-small".into(), ProviderConfig { models: vec!["useful-model".into()], ..Default::default() });
        let text = task_model_context(&config, "p", &ProviderConfig::default(), "m");
        assert!(text.contains("useful-model"), "{text}");
        assert!(text.contains("Catalogue truncated"));
        assert!(text.len() < 13_000);
    }

    #[test]
    fn catalogue_is_bounded_and_reports_truncation() {
        let mut config = Config::default();
        config.providers.clear();
        config
            .providers
            .insert("large".into(), ProviderConfig { models: vec!["x".repeat(20_000)], ..Default::default() });
        let text = task_model_context(&config, "p", &ProviderConfig::default(), "m");
        assert!(text.len() < 13_000);
        assert!(text.contains("Catalogue truncated"));
        assert!(text.contains("not checked"));
    }

    /// The `task` tool's catalogue shows the levels the one resolver gives: a provider with no saved levels (the
    /// Claude login, xAI) lists them too, and a stale saved list does not cap them.
    #[test]
    fn catalogue_levels_come_from_the_resolver() {
        let mut config = Config::default();
        config.providers.clear();
        let mut oauth = ProviderConfig::new("anthropic", "https://api.anthropic.com", None);
        oauth.models = vec!["claude-opus-5-5".into()];
        oauth.effort.insert("claude-opus-5-5".into(), "xhigh".into());
        config.providers.insert("anthropic-oauth-t".into(), oauth);
        let mut stale = ProviderConfig::new("anthropic", "https://api.anthropic.com", None);
        stale.models = vec!["claude-opus-5-5".into()];
        stale.efforts.insert("claude-opus-5-5".into(), vec!["off".into(), "low".into(), "high".into()]);
        config.providers.insert("anthropic-stale-t".into(), stale);
        let mut xai = ProviderConfig::new("openai-chat", "https://api.x.ai/v1", None);
        xai.models = vec!["grok-4.7".into(), "grok-4.5".into()];
        config.providers.insert("xai-t".into(), xai);
        let text = task_model_context(&config, "xai-t", &ProviderConfig::default(), "grok-4.7");
        assert!(text.contains("claude-opus-5-5=low|medium|high|xhigh|max (default xhigh)"), "{text}");
        assert!(
            text.contains(
                "anthropic-stale-t: models claude-opus-5-5; efforts claude-opus-5-5=low|medium|high|xhigh|max"
            ),
            "{text}"
        );
        assert!(text.contains("grok-4.5=low|medium|high, grok-4.7=low|medium|high|xhigh"), "{text}");
    }

    /// Same shape as a wide preset list: 25 providers, 6 models, small effort maps, a key command that must not appear.
    #[test]
    fn wide_catalogue_lists_every_provider_and_no_secrets() {
        let mut config = Config::default();
        config.providers.clear();
        for i in 0..25 {
            let mut p = ProviderConfig {
                api_key_cmd: Some("secret-command".into()),
                default_model: Some("m0".into()),
                models: (0..6).map(|m| format!("m{m}")).collect(),
                ..Default::default()
            };
            p.efforts.insert("m0".into(), vec!["low".into(), "medium".into(), "high".into()]);
            p.efforts.insert("m1".into(), vec!["low".into(), "high".into()]);
            p.effort.insert("m0".into(), "high".into());
            p.effort.insert("m1".into(), "low".into());
            config.providers.insert(format!("p{i:02}"), p);
        }
        let text = task_model_context(&config, "p00", &ProviderConfig::default(), "m0");
        assert!(!text.contains("secret-command"), "{text}");
        assert!(!text.contains("Some(") && !text.contains("None"), "{text}");
        for i in 0..25 {
            assert!(text.contains(&format!("\np{i:02}: ")), "{text}");
        }
        assert!(text.contains("m0=low|medium|high (default high)"), "{text}");
        assert!(text.contains("not checked"), "{text}");
        let mut fixture = Config::default();
        let mut mock = ProviderConfig::new("mock", "http://mock", None);
        mock.models = vec!["m1".into()];
        fixture.providers.insert("mock".into(), mock);
        let fixture_text = task_model_context(&fixture, "mock", &ProviderConfig::default(), "m1");
        eprintln!("catalogue chars fixture {} wide {}", fixture_text.len(), text.len());
    }
}
