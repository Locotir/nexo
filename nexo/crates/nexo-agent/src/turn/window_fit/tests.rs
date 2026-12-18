use super::*;

#[test]
fn the_estimate_goes_through_the_learned_ratio_only_when_one_is_known() {
    assert_eq!(provider_tokens(1_000, None), 1_000);
    assert_eq!(provider_tokens(1_000, Some(1.3)), 1_300);
}

#[test]
fn before_the_first_count_a_small_window_takes_the_estimate_as_a_third_more_and_a_large_one_as_it_is() {
    assert_eq!(fit_ratio(None, 8_000), Some(FIRST_RATIO));
    assert_eq!(provider_tokens(3_000, fit_ratio(None, 8_000)), 4_000);
    assert_eq!(fit_ratio(None, 200_000), None);
    assert_eq!(fit_ratio(Some(1.1), 8_000), Some(1.1), "a learned ratio wins");
}

#[test]
fn emergency_trimming_counts_only_text_and_leaves_images_in_place() {
    let image =
        Part::Image { source: nexo_core::message::ImageSource::Url { url: "https://example.invalid/a.png".into() } };
    let parts = vec![Part::text("a".repeat(300)), image.clone(), Part::text("caption b")];
    assert_eq!(trimmable_text_bytes(&parts), Some(309));
    assert_eq!(trimmable_text_bytes(&[image]), None);
    assert_eq!(trimmable_text_bytes(&[Part::text("x".repeat(300))]), Some(300));
}

#[test]
fn a_part_is_named_by_what_it_is() {
    let result = Message::tool_results(vec![Part::ToolResult {
        call_id: "c1".into(),
        name: Some("read".into()),
        content: vec![Part::text("x")],
        is_error: false,
    }]);
    assert_eq!(part_name(&result, 3), "the read result in message 3");
    assert_eq!(part_name(&Message::user("hi"), 1), "your message (message 1)");
    assert_eq!(part_name(&Message::assistant("ok"), 2), "a reply of the model (message 2)");
}

#[cfg(test)]
mod opaque_tests {
    use super::*;
    use nexo_core::Role;

    #[test]
    fn responses_reserves_current_but_not_old_encrypted_reasoning() {
        let opaque =
            Part::Reasoning { text: String::new(), signature: None, encrypted: Some("E".repeat(188_423)), model: None };
        let history = vec![
            Message { role: Role::User, content: vec![Part::text("x".repeat(348_000))] },
            Message { role: Role::Assistant, content: vec![opaque.clone(), Part::text("answer")] },
            Message { role: Role::User, content: vec![Part::text("continue")] },
        ];
        let after = admission_tokens(&history, "openai-responses", "m");
        let before = after + serde_json::to_vec(&opaque).unwrap().len() as u64;
        println!("session-shaped admission before={before} after={after}");
        assert!(before > 272_000 && after < 272_000);
        assert_eq!(opaque_reserve(&history, "openai-responses", "m"), 0);
        // Anthropic never sends a block without a signature, and counts its own thinking as text
        assert_eq!(opaque_reserve(&history, "anthropic", "m"), 0);
        assert!(opaque_reserve(&history, "gemini", "m") > 188_423);
        let mut current = history;
        current.push(Message { role: Role::Assistant, content: vec![opaque] });
        assert!(opaque_reserve(&current, "openai-responses", "m") > 188_423);
        assert!(admission_tokens(&current, "openai-responses", "m") > 272_000);
    }

    #[test]
    fn anthropic_does_not_charge_unsigned_thinking_or_encrypted_fields() {
        let answer = Part::text("answer");
        let unsigned = Part::Reasoning {
            text: "ignored".repeat(1_000),
            signature: None,
            encrypted: Some("e".repeat(8_000)),
            model: None,
        };
        let signed = |encrypted| Part::Reasoning {
            text: "sent".repeat(100),
            signature: Some("s".repeat(2_000)),
            encrypted,
            model: None,
        };
        for historical in [false, true] {
            let cost = |content| {
                let mut messages = vec![Message::new(Role::Assistant, content)];
                if historical {
                    messages.push(Message::user("next"));
                }
                (admission_tokens(&messages, "anthropic", "m"), message_overheads(&messages, "anthropic", "m", None))
            };
            assert_eq!(cost(vec![answer.clone(), unsigned.clone()]), cost(vec![answer.clone()]));
            assert_eq!(cost(vec![signed(Some("e".repeat(8_000)))]), cost(vec![signed(None)]));
        }
    }

    /// A long run on Anthropic: 44 rounds since the person's message, each with 2.5 KB of signed thinking, the shape
    /// of a session that measured 77k tokens at the provider and was refused as 211k for a 200k window.
    #[test]
    fn anthropic_thinking_counts_as_text_not_byte_for_byte() {
        let round = |n: usize| {
            [
                Message {
                    role: Role::Assistant,
                    content: vec![
                        Part::Reasoning {
                            text: "t".repeat(1_200),
                            signature: Some("S".repeat(1_300)),
                            encrypted: None,
                            model: Some("m".into()),
                        },
                        Part::tool_call(format!("c{n}"), "read", serde_json::json!({})),
                    ],
                },
                Message::tool_results(vec![Part::tool_result(format!("c{n}"), "ok", false)]),
            ]
        };
        let mut run = vec![Message::user("do the task")];
        run.extend((0..44).flat_map(round));
        let bytes = 44 * 2_500;
        assert_eq!(opaque_reserve(&run, "anthropic", "m"), 0);
        let admitted = admission_tokens(&run, "anthropic", "m");
        assert!(admitted >= bytes / 4 && admitted < bytes / 2, "{admitted} tokens for {bytes} bytes of thinking");
        // still sent: a learned prose ratio below one does not discount it
        assert!(sends_opaque(&run, "anthropic", "m"));
        // the same blocks elsewhere keep the byte-for-byte reserve
        assert!(opaque_reserve(&run, "gemini", "m") > bytes);
        // after the person's next message the thinking still goes back, signature and all
        let mut later = run.clone();
        later.push(Message::user("next"));
        assert!(admission_tokens(&later, "anthropic", "m") >= admitted);
        let (extra, opaque) = message_overheads(&later, "anthropic", "m", Some(0.5));
        assert!(opaque);
        assert!(extra.iter().sum::<u64>() >= 44 * 2_500 / 4, "the curator counts text and signature");
        // If the provider agrees with the fit estimate, learning must not inflate the next fit.
        let req = ModelRequest::new("m", "", later);
        let real = admission_tokens(&req.messages, "anthropic", "m");
        assert_eq!(learn_ratio(None, text_estimate(&req, "anthropic"), real), Some(1.0));
    }
}

#[cfg(test)]
mod fit_spec_tests {
    use super::FIT_SPEC;

    #[test]
    fn the_fit_view_runs_the_same_engine_as_the_turn() {
        assert_eq!(
            nexo_race::masking::uses_legacy_spec(FIT_SPEC),
            nexo_race::masking::uses_legacy_spec(""),
            "{FIT_SPEC}"
        );
    }
}

#[cfg(test)]
mod unsent_reasoning_tests {
    use super::*;

    fn thought(text: &str) -> Message {
        Message {
            role: Role::Assistant,
            content: vec![
                Part::Reasoning { text: "t".repeat(40_000), signature: None, encrypted: None, model: None },
                Part::text(text),
            ],
        }
    }

    #[test]
    fn a_chat_provider_that_is_sent_no_reasoning_counts_none_of_it() {
        let run = vec![Message::user("go"), thought("done"), Message::user("next"), thought("again")];
        let bare: Vec<Message> = run
            .iter()
            .map(|m| Message {
                role: m.role,
                content: m.content.iter().filter(|p| !matches!(p, Part::Reasoning { .. })).cloned().collect(),
            })
            .collect();
        assert_eq!(
            admission_tokens(&run, CHAT_WITHOUT_REASONING, "m"),
            admission_tokens(&bare, CHAT_WITHOUT_REASONING, "m")
        );
        let (extra, opaque) = message_overheads(&run, CHAT_WITHOUT_REASONING, "m", None);
        assert_eq!(extra.iter().sum::<u64>(), 0, "the curator adds nothing for it either");
        assert!(!opaque);
        // a chat provider that is sent the reasoning still counts it
        assert!(admission_tokens(&run, "openai-chat", "m") >= admission_tokens(&bare, "openai-chat", "m") + 20_000);
    }

    #[test]
    fn only_a_chat_provider_without_send_reasoning_reads_as_one_that_is_sent_none() {
        let mut nan = nexo_core::ProviderConfig {
            protocol: "openai-chat".into(),
            base_url: "https://api.nan.builders/v1".into(),
            ..Default::default()
        };
        assert_eq!(sent_protocol(&nan), CHAT_WITHOUT_REASONING);
        nan.extra.insert("send_reasoning".into(), toml::Value::Boolean(true));
        assert_eq!(sent_protocol(&nan), "openai-chat");
        let deepseek = nexo_core::ProviderConfig {
            protocol: "openai-chat".into(),
            base_url: "https://api.deepseek.com".into(),
            ..Default::default()
        };
        assert_eq!(sent_protocol(&deepseek), "openai-chat", "DeepSeek's own API gets the reasoning back");
        let anthropic = nexo_core::ProviderConfig { protocol: "anthropic".into(), ..Default::default() };
        assert_eq!(sent_protocol(&anthropic), "anthropic");
    }
}
