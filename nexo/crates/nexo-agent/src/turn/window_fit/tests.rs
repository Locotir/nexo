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
        assert!(opaque_reserve(&history, "anthropic", "m") > 188_423);
        assert!(opaque_reserve(&history, "gemini", "m") > 188_423);
        let mut current = history;
        current.push(Message { role: Role::Assistant, content: vec![opaque] });
        assert!(opaque_reserve(&current, "openai-responses", "m") > 188_423);
        assert!(admission_tokens(&current, "openai-responses", "m") > 272_000);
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
