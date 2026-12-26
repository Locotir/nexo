use super::*;

#[test]
fn the_estimate_goes_through_the_learned_ratio_only_when_one_is_known() {
    assert_eq!(provider_tokens(1_000, None), 1_000);
    assert_eq!(provider_tokens(1_000, Some(1.3)), 1_300);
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
mod wire_tests {
    use super::*;
    use crate::meter::Meters;
    use crate::turn::window_fit_count;
    use nexo_core::Role;

    fn cfg(protocol: &str, url: &str) -> ProviderConfig {
        ProviderConfig { protocol: protocol.into(), base_url: url.into(), ..Default::default() }
    }

    #[tokio::test]
    async fn resumed_signed_history_sends_the_same_first_body_and_prefix_as_full_metering() {
        use crate::context::{BuiltIn, ContextPolicy};
        let model = "claude-opus-5-5";
        let cfg = cfg("anthropic", "https://example.invalid");
        let mut history = vec![Message::user("start")];
        for i in 0..50 {
            history.push(Message::new(
                Role::Assistant,
                vec![
                    Part::Reasoning {
                        text: String::new(),
                        signature: Some(format!("signature-{i}")),
                        encrypted: None,
                        model: Some(model.into()),
                    },
                    Part::text(format!("{i} {}", "answer ".repeat(80))),
                ],
            ));
            history.push(Message::user(format!("question {i}")));
        }
        let policy = || {
            let mut p = BuiltIn::new("").unwrap();
            p.window(2400);
            p
        };
        let mut open = policy();
        open.view(300, &history).await.unwrap();
        let bytes = open.save().unwrap()();
        let (mut full, mut fast) = (policy(), policy());
        full.restore(bytes.clone());
        fast.restore(bytes);
        for step in 0..3 {
            match step {
                1 => history.push(Message::user("continue")),
                2 => history[1] = Message::assistant("rewritten"),
                _ => {}
            }
            let overhead = reasoning_overheads(&Meters::default(), &cfg, model, &history, None);
            full.msg_overhead(overhead);
            let a = full.view(300, &history).await.unwrap();
            let provider = cfg.clone();
            let meter = Box::new(move |h: &[Message], start| {
                assert_eq!(start > 1, step < 2);
                view_overheads(&Meters::default(), &provider, model, h, None, start)
            });
            let b = fast.view_metered(300, &history, meter).await.unwrap();
            assert_eq!(a.tokens, b.tokens);
            assert_eq!(a.messages, b.messages);
            let wire = |messages| {
                let req = ModelRequest::new(model, "system", messages);
                serde_json::to_vec(&nexo_providers::compiled::compile(&cfg, &req).body).unwrap()
            };
            assert_eq!(wire(a.messages), wire(b.messages));
        }
    }

    fn bare(run: &[Message]) -> Vec<Message> {
        run.iter()
            .map(|m| {
                let kept = m.content.iter().filter(|p| !matches!(p, Part::Reasoning { .. })).cloned();
                Message::new(m.role, kept.collect())
            })
            .collect()
    }

    /// The refusal that started this: a 1M-token window on a gateway that is sent no reasoning, refused for a
    /// reply's 73k tokens of thinking that never went out.
    #[test]
    fn reasoning_the_body_leaves_out_is_not_counted() {
        let thought = |n: usize| Message {
            role: Role::Assistant,
            content: vec![
                Part::Reasoning { text: "thinking ".repeat(n), signature: None, encrypted: None, model: None },
                Part::text("done"),
            ]
            .into(),
        };
        let run = vec![Message::user("go"), thought(30_000), Message::user("next"), thought(10)];
        let meters = Meters::default();
        let nan = cfg("openai-chat", "https://api.nan.builders/v1");
        let count =
            |c: &ProviderConfig, ms: &[Message]| window_fit_count(&meters, c, &ModelRequest::new("m", "", ms.to_vec()));
        assert_eq!(count(&nan, &run), count(&nan, &bare(&run)));
        assert_eq!(reasoning_overheads(&meters, &nan, "m", &run, None), vec![0; 4]);
        // where it is sent back it is counted, by the same code
        let own = cfg("openai-chat", "https://api.deepseek.com");
        assert!(count(&own, &run).best >= count(&own, &bare(&run)).best + 20_000);
        assert!(reasoning_overheads(&meters, &own, "m", &run, None)[1] >= 20_000);
    }

    /// A long run on Anthropic: 44 rounds since the person's message, each with 2.5 KB of signed thinking, the shape
    /// of a session that measured 77k tokens at the provider and was refused as 211k for a 200k window.
    #[test]
    fn signed_thinking_counts_as_the_text_it_is_not_byte_for_byte() {
        let round = |n: usize| {
            [
                Message {
                    role: Role::Assistant,
                    content: vec![
                        Part::Reasoning {
                            text: format!("step {n}: ") + &"look at the file and decide. ".repeat(40),
                            signature: Some("Eq0KCkYIBxgCKkB".repeat(87)),
                            encrypted: None,
                            model: Some("m".into()),
                        },
                        Part::tool_call(format!("c{n}"), "read", serde_json::json!({})),
                    ]
                    .into(),
                },
                Message::tool_results(vec![Part::tool_result(format!("c{n}"), "ok", false)]),
            ]
        };
        let mut run = vec![Message::user("do the task")];
        run.extend((0..44).flat_map(round));
        let bytes = 44 * 2_500;
        let meters = Meters::default();
        let anthropic = cfg("anthropic", "https://api.anthropic.com");
        let req = ModelRequest::new("m", "", run.clone());
        let n = window_fit_count(&meters, &anthropic, &req);
        // the old reserve took a token a byte; before any count BPE takes the thinking as the text it is and the
        // signature as the dense base64 it is: below the reserve, and above what the provider will count
        assert!(n.upper < bytes, "{n:?} for {bytes} bytes of thinking");
        let extra: u64 = reasoning_overheads(&meters, &anthropic, "m", &run, None).iter().sum();
        assert!(extra >= bytes / 8, "the curator is told of the thinking that goes out: {extra}");
        // the provider's count of it (77k for that session) is what the next round is admitted by
        learn_counts(&meters, &anthropic, &req, 77_000, None);
        let mut next = run;
        next.extend(round(44));
        let n = window_fit_count(&meters, &anthropic, &ModelRequest::new("m", "", next));
        assert!(n.counted >= n.items - 3 && n.upper > 77_000 && n.upper < 80_000, "{n:?}");
    }

    /// The provider's count of a request is what the next one that starts the same way is admitted by, and the
    /// curator's ratio is learned on what its own estimate counts.
    #[test]
    fn the_providers_count_anchors_the_next_request() {
        let meters = Meters::default();
        let chat = cfg("openai-chat", "https://example.invalid/v1");
        let mut req = ModelRequest::new("m", "system", vec![Message::user("x ".repeat(4_000))]);
        let est = fixed_tokens(&req.system, &req.tools) + nexo_core::message::estimate_tokens(&req.messages);
        assert_eq!(learn_counts(&meters, &chat, &req, est, None), Some(1.0));
        assert!(window_fit_count(&meters, &chat, &req).exact);
        assert_eq!(window_fit_count(&meters, &chat, &req).upper, est);
        req.messages.push(Message::assistant("ok"));
        let next = window_fit_count(&meters, &chat, &req);
        // the system prompt is the first item of a chat body
        assert_eq!((next.counted, next.items, next.exact), (2, 3, false));
        assert!(next.upper > est && next.upper < est + 50, "{next:?}");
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
