//! Tool calls grouped under one header: folding, navigation, replay.

use super::*;

#[test]
fn group_cost_keeps_its_original_billing_basis_after_provider_switch() {
    for subscription in [false, true] {
        let (mut a, _rx) = bare();
        a.opts.animations = false;
        a.provider = "paid".into();
        a.opts.providers = vec![("paid".into(), nexo_core::ProviderConfig::new("openai", "http://x", None))];
        if subscription {
            a.opts.providers[0].1.login = Some("codex".into());
        }
        let group = a.push(Block::Group { folded: true, len: 1 });
        a.push(card("charged", 1));
        a.charge_group(2.0);
        let original = head(&mut a, group);
        assert!(original.contains("$2.00"), "{original}");
        assert_eq!(original.contains("API"), subscription, "{original}");
        a.opts.providers[0].1.login = if subscription { None } else { Some("codex".into()) };
        a.invalidate_all();
        let switched = head(&mut a, group);
        assert_eq!(switched, original, "historical charges must not be relabelled");
    }
}

#[test]
fn group_cost_omits_mixed_billing_and_nonfinite_amounts() {
    let (mut a, _rx) = bare();
    a.opts.animations = false;
    a.provider = "paid".into();
    a.opts.providers = vec![("paid".into(), nexo_core::ProviderConfig::new("openai", "http://x", None))];
    let group = a.push(Block::Group { folded: true, len: 1 });
    a.push(card("mixed", 1));
    a.charge_group(2.0);
    assert!(head(&mut a, group).contains("$2.00"));
    a.opts.providers[0].1.login = Some("codex".into());
    a.charge_group(3.0);
    assert!(!head(&mut a, group).contains('$'), "mixed actual/equivalent totals are not attributable");
    for amount in [f64::NAN, f64::INFINITY, -1.0] {
        let (mut a, _rx) = bare();
        let group = a.push(Block::Group { folded: true, len: 1 });
        a.push(card("invalid", 1));
        a.charge_group(amount);
        let text = head(&mut a, group);
        assert!(!text.contains('$'), "{amount}: {text}");
    }
}

#[test]
fn group_cost_never_uses_global_weekly_usage_and_omits_unknowns() {
    let (mut a, _rx) = bare();
    a.opts.animations = false;
    let group = a.push(Block::Group { folded: true, len: 1 });
    a.push(card("unknown", 1));
    a.plan_usage = Some(nexo_providers::usage::PlanUsage {
        kind: "codex".into(),
        meters: vec![nexo_providers::usage::Meter {
            slot: "weekly".into(),
            label: "week".into(),
            used_pct: 73.0,
            counts: None,
            window_minutes: Some(10080),
            resets_at: None,
            observed_at: None,
        }],
        ..Default::default()
    });
    let unpriced = head(&mut a, group);
    assert!(!unpriced.contains('$') && !unpriced.contains('%'), "{unpriced}");
    a.provider = "unconfigured".into();
    a.charge_group(2.0);
    let unknown = head(&mut a, group);
    assert!(!unknown.contains('$') && !unknown.contains('%'), "{unknown}");
}

#[test]
fn the_last_code_block_is_found() {
    let text = "run this:\n```bash\ncargo test\n```\nthen\n````rust\nfn a() {}\n```\nx\n````\nend";
    assert_eq!(last_code_block(text).as_deref(), Some("fn a() {}\n```\nx"));
    assert_eq!(last_code_block("```\ncut off"), None);
    assert_eq!(last_code_block("no code"), None);
}

#[test]
fn ctrl_c_clears_a_draft_first_and_the_title_follows_the_turn() {
    let (mut a, _rx) = app();
    a.input.set_text("half a thought");
    a.ctrl_c();
    assert!(a.input.is_empty());
    assert_eq!(a.input.history().last().map(String::as_str), Some("half a thought"));
    assert!(!a.should_quit);
    a.ctrl_c();
    assert!(a.should_quit);

    let (mut a, _rx) = app();
    assert_eq!(a.terminal_title(), "nexo");
    a.session_title = "fix the parser".into();
    assert_eq!(a.terminal_title(), "nexo · fix the parser");
    a.busy = true;
    assert!(a.terminal_title().ends_with(" nexo · fix the parser"));
    assert_ne!(a.terminal_title(), "nexo · fix the parser");
}

#[test]
fn ctrl_d_while_a_turn_runs_needs_a_second_press_but_idle_quits_at_once() {
    let (mut a, mut rx) = app();
    a.busy = true;
    a.ctrl_d();
    assert!(!a.should_quit);
    assert!(rx.try_recv().is_err(), "no Shutdown on the first press");
    // an armed Ctrl+D must not turn a Ctrl+C meant to interrupt the turn into a quit
    a.ctrl_c();
    assert!(!a.should_quit);
    a.ctrl_d();
    assert!(a.should_quit);
    assert!(std::iter::from_fn(|| rx.try_recv().ok()).any(|c| matches!(c, AgentCommand::Shutdown)));

    let (mut a, _rx) = app();
    a.ctrl_d();
    assert!(a.should_quit);
}

#[test]
fn a_long_command_is_cut_so_the_cache_mark_and_price_still_show() {
    use crate::render::wrap::width;
    let theme = Theme::dark();
    let text = |l: &Line| l.spans.iter().map(|s| s.content.to_string()).collect::<String>();
    let head = || Line::from(vec![Span::raw("▸ bash  "), Span::raw("cargo test -p nexo-bench ".repeat(6))]);
    // too long for the line: the command ends in … and the mark and price close the line
    let mut l = head();
    mark_head(&mut l, CallMark::Cached, Some(0.00012), 60, &theme);
    let t = text(&l);
    assert!(t.ends_with("● same prefix ~0.00012 $") && t.contains('…'), "{t}");
    assert_eq!(width(&t), 60);
    // no price known: the word alone
    let mut l = head();
    mark_head(&mut l, CallMark::Sent, None, 50, &theme);
    assert!(text(&l).ends_with("● sent") && width(&text(&l)) == 50, "{}", text(&l));
    // a short command is left whole
    let mut l = Line::from(vec![Span::raw("▸ bash  "), Span::raw("ls")]);
    mark_head(&mut l, CallMark::Cached, Some(0.00012), 60, &theme);
    assert!(text(&l).starts_with("▸ bash  ls ") && !text(&l).contains('…'));
    // a window too narrow for any of it keeps the head as it was
    let mut l = head();
    mark_head(&mut l, CallMark::Cached, Some(0.00012), 20, &theme);
    assert_eq!(text(&l), text(&head()));
}

#[test]
fn repeated_prefix_cost_is_an_undiscounted_estimate_not_a_cache_hit() {
    use nexo_core::pricing::Pricing;
    let (mut a, _rx) = app();
    a.call_tokens.insert("c1".into(), 5000);
    a.handle_agent(AgentEvent::ModelLimits {
        provider: "p".into(),
        model: "m".into(),
        context_window: None,
        max_output: None,
        pricing: Some(Pricing { input: 3.0, cache_read: 0.3, ..Default::default() }),
        source: "config".into(),
    });
    assert_eq!(a.call_cost("c1", CallMark::Cached), Some(0.015));
    assert_eq!(a.call_cost("c1", CallMark::Cached), a.call_cost("c1", CallMark::Sent));
    // Aggregate provider cache usage cannot attribute a hit to this individual output.
    a.last_call_cached = 5000;
    assert_eq!(a.call_cost("c1", CallMark::Cached), Some(0.015));
    for mark in [CallMark::Cut, CallMark::Out, CallMark::Back] {
        assert_eq!(a.call_cost("c1", mark), None);
    }
    assert_eq!(a.call_cost("unknown", CallMark::Cached), None);
    a.limits.as_mut().unwrap().pricing.as_mut().unwrap().input = f64::NAN;
    assert_eq!(a.call_cost("c1", CallMark::Cached), None);
}

#[test]
fn the_cache_tag_leaves_the_last_cell_free_for_the_scrollbar() {
    use crate::render::wrap::width;
    let (mut a, _rx) = app();
    a.handle_agent(AgentEvent::ToolCall {
        id: "c1".into(),
        name: "read".into(),
        args: serde_json::json!({"path":"a.rs"}),
        summary: "a.rs".into(),
    });
    a.handle_agent(AgentEvent::ToolStart { id: "c1".into() });
    a.handle_agent(AgentEvent::ToolDone { id: "c1".into(), output: ToolOutput::ok("ok"), elapsed_ms: 5 });
    a.marks.insert("c1".into(), CallMark::Sent);
    let i = a.blocks.iter().position(|b| matches!(b, Block::Tool { .. })).unwrap();
    let head: String = a.lines(i, 80)[0].spans.iter().map(|s| s.content.to_string()).collect();
    assert!(head.trim_end().ends_with("● sent"), "{head}");
    assert!(width(&head) < 80, "the tag stops one cell short of the edge: {} {head}", width(&head));
}

#[test]
fn a_failed_call_card_carries_no_cache_tag() {
    let (mut a, _rx) = app();
    a.handle_agent(AgentEvent::ToolCall {
        id: "c1".into(),
        name: "read".into(),
        args: serde_json::json!({"path":"missing.rs"}),
        summary: "missing.rs".into(),
    });
    a.handle_agent(AgentEvent::ToolStart { id: "c1".into() });
    a.handle_agent(AgentEvent::ToolDone { id: "c1".into(), output: ToolOutput::error("no such file"), elapsed_ms: 5 });
    a.marks.insert("c1".into(), CallMark::Sent);
    let i = a.blocks.iter().position(|b| matches!(b, Block::Tool { .. })).unwrap();
    let head: String =
        a.lines(i, 80).iter().flat_map(|l| l.spans.iter().map(|s| s.content.to_string())).collect::<Vec<_>>().join("|");
    assert!(matches!(a.blocks[i], Block::Tool { status: ToolStatus::Failed, .. }), "{head}");
    assert!(!head.contains("● sent"), "{head}");
}

#[test]
fn a_head_never_ends_in_a_separator_and_an_ellipsis_or_a_cut_figure() {
    use crate::render::wrap::width;
    let theme = Theme::dark();
    let text = |l: &Line| l.spans.iter().map(|s| s.content.to_string()).collect::<String>();
    // the facts after the text are whole pieces: for every room the mark leaves, none is cut
    for w in 66..=79 {
        let mut l = Line::from(vec![
            Span::raw("✓ "),
            Span::raw("read "),
            Span::raw("src/components/deeply/some-file-name.rs"),
            Span::raw(" · 40 lines"),
            Span::raw("  44ms"),
        ]);
        mark_head(&mut l, CallMark::Sent, None, w, &theme);
        let t = text(&l);
        assert!(!t.contains("· …") && !t.contains("· 4…") && !t.contains("lin…") && !t.contains(" 4…"), "{w}: {t}");
        assert!(t.ends_with("● sent") && width(&t) == w, "{w}: {t}");
    }
}

#[test]
fn a_head_with_a_tab_an_emoji_and_a_selector_keeps_the_mark_at_the_edge() {
    use crate::render::wrap::width;
    use unicode_width::UnicodeWidthChar;
    let theme = Theme::dark();
    for w in 40..=60 {
        let mut l =
            Line::from(vec![Span::raw("✓ "), Span::raw("sh  echo\tdone 🚀 ⚠\u{FE0F} ok\nnext"), Span::raw("  4ms")]);
        mark_head(&mut l, CallMark::Sent, None, w, &theme);
        let t: String = l.spans.iter().map(|s| s.content.to_string()).collect();
        // what the terminal draws, one character at a time, is the width the layout counted
        let cells: usize = t.chars().map(|c| c.width().unwrap_or(0)).sum();
        assert!(t.ends_with("● sent") && width(&t) == w && cells == w, "{w}: {t:?}");
        assert!(!t.contains(['\t', '\n', '\u{FE0F}']), "{t:?}");
    }
}

#[test]
fn an_update_shows_its_card_once_and_a_later_check_only_when_more_came_out() {
    let (mut a, _rx) = app();
    let cards = |a: &App| a.blocks.iter().filter(|b| matches!(b, Block::Update { .. })).count();
    a.update_ready(2);
    a.update_ready(2);
    a.update_ready(1);
    assert_eq!((cards(&a), a.update_behind), (1, Some(2)));
    a.update_ready(5);
    assert_eq!((cards(&a), a.update_behind), (1, Some(5)), "a toast, not a second card");
}

#[test]
fn two_tool_calls_form_one_group_marker_and_a_single_call_does_not() {
    let (mut a, _rx) = bare();
    a.push(Block::User { text: "go".into(), at: None, looped: None });
    let one = a.push(card("a", 2));
    assert_eq!(groups(&a), 0);
    assert_eq!(one, 1);
    let two = a.push(card("b", 2));
    assert_eq!(groups(&a), 1);
    assert!(matches!(a.blocks[1], Block::Group { folded: true, len: 2 }));
    assert_eq!(two, 3, "the call is returned where it now is");
    a.push(card("c", 2));
    assert!(matches!(a.blocks[1], Block::Group { len: 3, .. }), "a third call joins the same group");
    assert_eq!(groups(&a), 1);
    assert_eq!(a.blocks.len(), 5);
    assert!(!a.hidden(1) && a.hidden(2) && a.hidden(3) && a.hidden(4));
}

#[test]
fn reasoning_between_calls_joins_the_group_but_trailing_reasoning_does_not() {
    let (mut a, _rx) = bare();
    a.push(card("a", 1));
    a.push(thinking());
    a.push(card("b", 1));
    assert!(matches!(a.blocks[0], Block::Group { len: 3, .. }), "{:?}", a.blocks.len());
    a.push(thinking());
    assert!(matches!(a.blocks[0], Block::Group { len: 3, .. }), "thinking after the last call is outside");
    assert!(!a.hidden(5));
    a.push(Block::Assistant { text: "x".into(), streaming: false, at: None, started: None, took_ms: None });
    a.push(card("c", 1));
    assert_eq!(groups(&a), 1, "an answer breaks the run");
}

#[test]
fn the_agreed_plan_and_opened_thinking_stay_visible_in_a_folded_group() {
    let (mut a, _rx) = bare();
    a.push(card("a", 1));
    let mut open = thinking();
    if let Block::Reasoning { folded, .. } = &mut open {
        *folded = false;
    }
    a.push(open);
    let mut plan = card("p", 1);
    if let Block::Tool { name, .. } = &mut plan {
        *name = "exit_plan".into();
    }
    a.push(plan);
    a.push(card("b", 1));
    assert!(a.hidden(1) && !a.hidden(2), "thinking the user opened is not hidden");
    assert!(!a.hidden(3), "the plan is not hidden");
    assert!(a.hidden(4));
}

#[test]
fn group_tools_off_creates_no_marker() {
    let (mut a, _rx) = bare();
    a.opts.group_tools = false;
    a.push(card("a", 1));
    a.push(card("b", 1));
    assert_eq!(groups(&a), 0);
    assert_eq!(a.blocks.len(), 2);
}

#[test]
fn a_running_member_stays_folded_into_the_single_group_header() {
    let (mut a, _rx) = bare();
    a.push(card("a", 1));
    a.push(running("b"));
    a.layout(80);
    assert!(a.hidden(1) && a.hidden(2), "both finished and running calls stay folded inside the group");
    let h = head(&mut a, 0);
    assert!(h.contains("Running"), "{h}");
    assert_eq!(a.offsets[1], a.offsets[2], "folded members take no vertical room");
    // Only a call awaiting user approval pops out under a folded group so the real command is shown.
    if let Block::Tool { status, .. } = &mut a.blocks[2] {
        *status = ToolStatus::Pending;
    }
    a.invalidate(2);
    a.layout(80);
    assert!(a.hidden(1) && !a.hidden(2), "pending approval stays visible");
}

#[test]
fn group_header_changes_tense_when_the_last_call_finishes() {
    let (mut a, _rx) = bare();
    a.push(card("a", 1));
    a.push(running("b"));
    a.layout(80);
    assert!(head(&mut a, 0).contains("Running"), "{}", head(&mut a, 0));
    if let Block::Tool { status, output, .. } = &mut a.blocks[2] {
        *status = ToolStatus::Done;
        *output = Some(ToolOutput::ok("ok"));
    }
    a.invalidate(2);
    a.layout(80);
    let h = head(&mut a, 0);
    assert!(h.contains("Ran 2 shell commands"), "{h}");
    assert!(a.hidden(2), "folded again once everything finished");
}

#[test]
fn enter_on_a_group_toggles_it_and_inner_cards_keep_their_own_fold() {
    let (mut a, _rx) = bare();
    a.opts.animations = false;
    a.push(card("a", 3));
    a.push(card("b", 3));
    a.layout(80);
    a.selected = Some(0);
    press(&mut a, KeyCode::Enter);
    assert!(matches!(a.blocks[0], Block::Group { folded: false, .. }));
    a.layout(80);
    assert!(!a.hidden(1) && !a.hidden(2));
    assert!(matches!(a.blocks[1], Block::Tool { folded: true, .. }), "the cards stay folded inside");
    assert!(a.offsets[2] > a.offsets[1]);
    press(&mut a, KeyCode::Enter);
    a.layout(80);
    assert!(a.hidden(1) && a.hidden(2));
    assert_eq!(a.selected, Some(0));
}

#[test]
fn click_on_the_header_selects_then_toggles() {
    let (mut a, _rx) = bare();
    a.push(card("a", 1));
    a.push(card("b", 1));
    a.layout(80);
    a.click_block(0, 0);
    assert_eq!(a.selected, Some(0));
    assert!(a.is_folded(0));
    a.click_block(0, 0);
    assert!(!a.is_folded(0));
}

#[test]
fn arrow_navigation_skips_hidden_members() {
    let (mut a, _rx) = bare();
    a.push(Block::User { text: "a long\nmessage\nof lines".into(), at: None, looped: None });
    a.push(card("a", 3));
    a.push(card("b", 3));
    a.push(Block::Assistant {
        text: "done\n\nmore\n\nlines".into(),
        streaming: false,
        at: None,
        started: None,
        took_ms: None,
    });
    a.layout(80);
    a.selected = None;
    for _ in 0..4 {
        a.select_next(true);
        if let Some(s) = a.selected {
            assert!(!a.hidden(s), "{s} is hidden");
        }
    }
}

#[test]
fn collapse_keeps_scroll_inside_the_transcript() {
    let (mut a, _rx) = bare();
    a.opts.animations = false;
    a.push(Block::User { text: "go".into(), at: None, looped: None });
    for id in ["a", "b", "c", "d"] {
        a.push(card(id, 20));
    }
    a.transcript_area = Rect::new(0, 1, 80, 6);
    a.layout(80);
    a.toggle_block(1);
    for k in 2..6 {
        a.blocks[k].set_fold(false);
        a.invalidate(k);
    }
    a.layout(80);
    a.follow = false;
    a.scroll = a.offsets[5] + 2;
    a.toggle_block(1);
    a.layout(80);
    a.settle(6);
    assert!(a.scroll <= a.max_scroll(6), "{} > {}", a.scroll, a.max_scroll(6));
    assert!(a.scroll <= a.offsets[1] + 1);
}

#[test]
fn ctrl_o_flips_every_group_and_card() {
    let (mut a, _rx) = bare();
    a.push(card("a", 2));
    a.push(card("b", 2));
    a.fold_all();
    assert!(matches!(a.blocks[0], Block::Group { folded: false, .. }), "everything was folded: it opens");
    assert!(matches!(a.blocks[1], Block::Tool { folded: false, .. }));
    a.fold_all();
    assert!(matches!(a.blocks[0], Block::Group { folded: true, .. }));
    assert!(matches!(a.blocks[2], Block::Tool { folded: true, .. }));
}

#[test]
fn search_hit_in_a_folded_group_counts_once_and_unfolds_on_jump() {
    let (mut a, _rx) = bare();
    a.opts.animations = false;
    a.push(card("a", 2));
    a.push(card("b", 2));
    a.transcript_area = Rect::new(0, 1, 80, 10);
    a.layout(80);
    a.open_search();
    a.search.as_mut().unwrap().query = "line".into();
    a.rematch();
    assert_eq!(a.search.as_ref().unwrap().matches.len(), 1, "one hit for the whole folded group");
    a.search_first();
    assert!(matches!(a.blocks[0], Block::Group { folded: false, .. }));
    a.layout(80);
    assert!(!a.search.as_ref().unwrap().matches.is_empty());
}

#[test]
fn a_folded_group_is_one_copyable_line() {
    let (mut a, _rx) = bare();
    a.push(card("a", 1));
    a.push(card("b", 1));
    a.layout(80);
    let t = a.line_text(0).unwrap();
    assert!(t.contains("Ran 2 shell commands"), "{t}");
}

#[test]
fn replayed_session_groups_like_a_live_one() {
    let (mut a, _rx) = bare();
    a.push(card("a", 1));
    a.push(thinking());
    a.push(card("b", 1));
    a.push(card("c", 1));
    assert!(matches!(a.blocks[0], Block::Group { len: 4, .. }));
    assert_eq!(a.blocks.len(), 5);
}

#[test]
fn animations_off_opens_instantly() {
    let (mut a, _rx) = bare();
    a.opts.animations = false;
    a.push(card("a", 4));
    a.push(card("b", 4));
    a.layout(80);
    a.toggle_block(0);
    a.layout(80);
    let full = a.height(1, 80);
    assert_eq!(a.shown(1, 80), full);
}

#[test]
fn a_long_finished_group_costs_nothing_per_frame() {
    let (mut a, _rx) = bare();
    for n in 0..200 {
        a.push(card(&format!("c{n}"), 3));
    }
    a.layout(80);
    a.layout(80);
    let rendered = a.cache.iter().filter(|c| matches!(c, Some((_, _, Some(_), _)))).count();
    assert!(rendered <= 2, "hidden calls are not rendered: {rendered}");
    assert!(a.total_lines <= 2, "one line and its gap: {}", a.total_lines);
}

#[test]
fn skill_cards_stay_visible_between_grouped_tools_and_follow_real_events() {
    let (mut a, _rx) = bare();
    a.opts.animations = false;
    a.push(card("before", 1));
    a.handle_agent(AgentEvent::ToolCall {
        id: "skill".into(),
        name: "skill".into(),
        args: serde_json::json!({"name":"Verify"}),
        summary: "skill Verify".into(),
    });
    a.push(card("after", 1));
    assert!(!a.blocks.iter().any(|b| matches!(b, Block::Group { .. })));
    let i = a.tool_index("skill").unwrap();
    let text = |a: &mut App| a.lines(i, 80).iter().map(crate::render::markdown::text_of).collect::<Vec<_>>().join("\n");
    assert!(text(&mut a).contains("| queued"));
    a.handle_agent(AgentEvent::ToolStart { id: "skill".into() });
    assert!(text(&mut a).contains("| loading"));
    a.handle_agent(AgentEvent::ToolDone {
        id: "skill".into(),
        output: ToolOutput::ok("SECRET INSTRUCTIONS"),
        elapsed_ms: 1,
    });
    let shown = text(&mut a);
    assert!(shown.contains("Skill · Verify | loaded") && !shown.contains("SECRET"), "{shown}");
    // A replayed summary updates the existing card, not its status or fold state.
    a.handle_agent(AgentEvent::ToolCall {
        id: "skill".into(),
        name: "skill".into(),
        args: serde_json::json!({"name":"Verify"}),
        summary: "skill Verify".into(),
    });
    assert!(text(&mut a).contains("| loaded"));
    a.tick_frame(true);
    assert!(!text(&mut a).contains("SECRET"));
    a.toggle_block(i);
    assert!(text(&mut a).contains("SECRET INSTRUCTIONS"));
}

#[test]
fn skill_history_replay_is_folded_static_and_preserves_errors() {
    for error in [false, true] {
        let (mut a, _rx) = bare();
        a.opts.animations = true;
        a.handle_agent(AgentEvent::History {
            index: 0,
            message: Message::new(
                Role::Assistant,
                vec![Part::tool_call("s", "skill", serde_json::json!({"name":"Verify"}))],
            ),
        });
        a.handle_agent(AgentEvent::History {
            index: 1,
            message: Message::tool_results(vec![Part::tool_result("s", "PRIVATE INSTRUCTIONS", error)]),
        });
        let i = a.tool_index("s").unwrap();
        assert!(!a.blocks[i].is_live());
        assert!(matches!(&a.blocks[i], Block::Tool { started: None, folded: true, .. }));
        let rows = a.lines(i, 80).iter().map(crate::render::markdown::text_of).collect::<Vec<_>>();
        assert_eq!(rows.len(), 1);
        assert!(rows[0].contains(if error { "| error" } else { "| loaded" }));
        assert!(!rows[0].contains("PRIVATE"));
        // No extra retained motion state is attached to old skill loads.
        assert!(a.looks[i].done_at.is_none());
        assert!(!a.looks[i].was_live);
    }
}

#[test]
fn live_turn_replaces_single_folded_line_with_latest_description_until_reply() {
    let (mut a, _rx) = bare();
    a.push(Block::User { text: "check README".into(), at: None, looped: None });
    a.handle_agent(AgentEvent::TurnStart { turn: 1 });

    // First call with description: single clean line (no `sh`, no `$ cmd`, no line count).
    a.handle_agent(AgentEvent::ToolCall {
        id: "c1".into(),
        name: "bash".into(),
        args: serde_json::json!({"command": "git fetch -q origin main", "description": "Check README figures on main"}),
        summary: "bash: git fetch -q origin main".into(),
    });
    a.handle_agent(AgentEvent::ToolStart { id: "c1".into() });
    let c1_idx = a.tool_index("c1").unwrap();
    let c1_lines: Vec<String> =
        a.lines(c1_idx, 100).iter().map(|l| l.spans.iter().map(|s| s.content.as_ref()).collect()).collect();
    assert_eq!(c1_lines.len(), 1, "must stay one line without `$ cmd`: {c1_lines:?}");
    assert!(c1_lines[0].contains("Check README figures on main"), "{c1_lines:?}");
    assert!(!c1_lines[0].contains("git fetch") && !c1_lines[0].contains("sh "), "{c1_lines:?}");
    a.handle_agent(AgentEvent::ToolDone { id: "c1".into(), output: ToolOutput::ok("ok\nline2"), elapsed_ms: 12 });

    // Second call joins into one folded group and replaces the single line in place (zero vertical growth).
    a.handle_agent(AgentEvent::ToolCall {
        id: "c2".into(),
        name: "bash".into(),
        args: serde_json::json!({"command": "cargo test", "description": "Verify test suite passes"}),
        summary: "bash: cargo test".into(),
    });
    a.handle_agent(AgentEvent::ToolStart { id: "c2".into() });
    let g = a.blocks.iter().position(|b| matches!(b, Block::Group { .. })).unwrap();
    let c1 = a.tool_index("c1").unwrap();
    let c2 = a.tool_index("c2").unwrap();
    assert!(matches!(a.blocks[g], Block::Group { folded: true, len: 2 }));
    assert!(!a.hidden(g));
    assert!(a.hidden(c1) && a.hidden(c2), "running call must stay inside the single group line");
    let live_line = head(&mut a, g);
    assert!(live_line.contains("Verify test suite passes"), "{live_line}");
    assert!(!live_line.contains("Check README") && !live_line.contains("cargo test"), "{live_line}");

    a.handle_agent(AgentEvent::ToolDone { id: "c2".into(), output: ToolOutput::ok("ok"), elapsed_ms: 25 });
    // Even between tool calls (while the model thinks), the single line still shows the latest clean description.
    let between = head(&mut a, g);
    assert!(between.contains("Verify test suite passes") && between.ends_with('▸'), "{between}");
    assert!(!between.contains("2 shell commands"), "{between}");

    // Once the model replies (◆), the same single line switches to the compact summary counts.
    a.handle_agent(AgentEvent::TextDelta { text: "All figures match.".into() });
    let after_reply = head(&mut a, g);
    assert!(after_reply.contains("Ran 2 shell commands"), "{after_reply}");
    assert!(a.hidden(c1) && a.hidden(c2));

    // Clicking / toggling `▸` expands all individual calls with their commands and details.
    a.toggle_group(g);
    assert!(matches!(a.blocks[g], Block::Group { folded: false, len: 2 }));
    assert!(!a.hidden(c1) && !a.hidden(c2));
}

/// One model message asks three calls: they fold into one group line like calls of separate messages, in
/// the order asked, though they finish backwards; only a call still waiting to start stays in sight. The
/// skipped one says so, apart from a failure, and a reopened session shows the same. Statuses and order come
/// only from engine events, nothing rendered by hand.
#[test]
fn calls_of_one_message_fold_into_one_group_in_order_live_and_replayed() {
    use nexo_core::message::{Message, Part, Role};
    let collision = "not run: the call before it in this message failed. Read its result, then send this call again if it is still wanted.";
    let failed = ToolOutput::error(collision);
    let skipped = failed.clone().with_display(ToolDisplay::Skipped);
    let call = |id: &str| Part::tool_call(id, "bash", serde_json::json!({"command": format!("echo {id}")}));
    let asked = Message::new(Role::Assistant, vec![call("k1"), call("k2"), call("k3")]);
    let results = Message::tool_results(vec![
        Part::tool_result("k1", "one", false),
        Part::tool_result("k2", collision, true),
        Part::tool_result("k3", collision, true),
    ]);
    let rows = |a: &App| -> Vec<(String, ToolStatus, bool)> {
        (0..a.blocks.len())
            .filter_map(|i| match &a.blocks[i] {
                Block::Tool { id, status, .. } => Some((id.clone(), *status, a.hidden(i))),
                _ => None,
            })
            .collect()
    };
    let shown_groups =
        |a: &App| (0..a.blocks.len()).filter(|&i| matches!(a.blocks[i], Block::Group { .. }) && !a.hidden(i)).count();

    let (mut a, _rx) = bare();
    assert!(a.opts.group_tools, "the default setting is under test");
    a.push(Block::User { text: "go".into(), at: None, looped: None });
    a.handle_agent(AgentEvent::TurnStart { turn: 1 });
    a.handle_agent(AgentEvent::AssistantDone { message: asked.clone() });
    for (id, _, args) in asked.tool_calls() {
        let summary = format!("bash: {}", args["command"].as_str().unwrap());
        a.handle_agent(AgentEvent::ToolCall { id: id.into(), name: "bash".into(), args: args.clone(), summary });
    }
    a.handle_agent(AgentEvent::ToolStart { id: "k1".into() });
    a.handle_agent(AgentEvent::ToolStart { id: "k2".into() });
    let live = rows(&a);
    assert_eq!(
        live,
        vec![
            ("k1".into(), ToolStatus::Running, true),
            ("k2".into(), ToolStatus::Running, true),
            ("k3".into(), ToolStatus::Pending, false),
        ]
    );
    // results land backwards: k3 skipped by the engine, then the failure, then the success
    a.handle_agent(AgentEvent::ToolDone { id: "k3".into(), output: skipped.clone(), elapsed_ms: 0 });
    a.handle_agent(AgentEvent::ToolDone { id: "k2".into(), output: failed.clone(), elapsed_ms: 4 });
    a.handle_agent(AgentEvent::ToolDone { id: "k1".into(), output: ToolOutput::ok("one"), elapsed_ms: 9 });
    let done = vec![
        ("k1".to_string(), ToolStatus::Done, true),
        ("k2".to_string(), ToolStatus::Failed, true),
        ("k3".to_string(), ToolStatus::Skipped, true),
    ];
    assert_eq!(rows(&a), done);
    assert_eq!(shown_groups(&a), 1, "one folded line stands for the three calls");
    let k3 = a.tool_index("k3").unwrap();
    assert!(head(&mut a, k3).contains("not run"), "{}", head(&mut a, k3));
    let k2 = a.tool_index("k2").unwrap();
    assert!(!head(&mut a, k2).contains("not run"));

    // On replay there are no start events. Saved outputs precede the model's indistinguishable results.
    let (mut r, _rx) = bare();
    r.handle_agent(AgentEvent::HistoryCleared);
    r.handle_agent(AgentEvent::History { index: 0, message: Message::user("go") });
    r.handle_agent(AgentEvent::History { index: 1, message: asked.clone() });
    r.handle_agent(AgentEvent::ToolDone { id: "k2".into(), output: failed, elapsed_ms: 0 });
    r.handle_agent(AgentEvent::ToolDone { id: "k3".into(), output: skipped, elapsed_ms: 0 });
    r.handle_agent(AgentEvent::History { index: 2, message: results.clone() });
    assert_eq!(rows(&r), done);
    assert_eq!(shown_groups(&r), 1);

    // An old session with only the messages has no evidence for either error being a skip.
    let (mut old, _rx) = bare();
    old.handle_agent(AgentEvent::History { index: 1, message: asked });
    old.handle_agent(AgentEvent::History { index: 2, message: results });
    let mut unmarked = done;
    unmarked[2].1 = ToolStatus::Failed;
    assert_eq!(rows(&old), unmarked);
}

#[test]
fn calls_from_separate_messages_still_fold_into_one_group() {
    let (mut a, _rx) = bare();
    for id in ["n1", "n2"] {
        a.handle_agent(AgentEvent::AssistantDone {
            message: nexo_core::message::Message::new(
                nexo_core::message::Role::Assistant,
                vec![nexo_core::message::Part::tool_call(id, "bash", serde_json::json!({"command": "ls"}))],
            ),
        });
        a.handle_agent(AgentEvent::ToolCall {
            id: id.into(),
            name: "bash".into(),
            args: serde_json::json!({"command": "ls"}),
            summary: "bash: ls".into(),
        });
        a.handle_agent(AgentEvent::ToolDone { id: id.into(), output: ToolOutput::ok("x"), elapsed_ms: 1 });
    }
    let g = a.blocks.iter().position(|b| matches!(b, Block::Group { .. })).unwrap();
    assert!(!a.hidden(g));
    assert!(a.hidden(a.tool_index("n1").unwrap()) && a.hidden(a.tool_index("n2").unwrap()));
}

/// Consecutive calls, live: the one folded line shows the latest call in place of the one before, the
/// calls stay out of sight, and opening the line shows every call.
#[test]
fn consecutive_calls_fold_into_one_line_that_shows_the_latest_call() {
    let (mut a, _rx) = bare();
    a.push(Block::User { text: "who am i".into(), at: None, looped: None });
    a.handle_agent(AgentEvent::TurnStart { turn: 1 });
    let calls = [("w1", "ls -la"), ("w2", "whoami"), ("w3", "id -un")];
    for (id, cmd) in calls {
        a.handle_agent(AgentEvent::AssistantDone {
            message: nexo_core::message::Message::new(
                nexo_core::message::Role::Assistant,
                vec![nexo_core::message::Part::tool_call(id, "bash", serde_json::json!({"command": cmd}))],
            ),
        });
        a.handle_agent(AgentEvent::ToolCall {
            id: id.into(),
            name: "bash".into(),
            args: serde_json::json!({"command": cmd}),
            summary: format!("bash: {cmd}"),
        });
        a.handle_agent(AgentEvent::ToolStart { id: id.into() });
        a.handle_agent(AgentEvent::ToolDone { id: id.into(), output: ToolOutput::ok("x"), elapsed_ms: 1 });
    }
    assert_eq!(groups(&a), 1);
    let g = a.blocks.iter().position(|b| matches!(b, Block::Group { .. })).unwrap();
    assert!(matches!(a.blocks[g], Block::Group { folded: true, .. }));
    let shown = (0..a.blocks.len()).filter(|&i| matches!(a.blocks[i], Block::Tool { .. }) && !a.hidden(i)).count();
    assert_eq!(shown, 0, "no call has a row of its own while the group is folded");
    let line = head(&mut a, g);
    assert!(line.contains("id -un") && !line.contains("whoami") && !line.contains("ls -la"), "{line}");
    a.toggle_group(g);
    assert!(calls.iter().all(|(id, _)| !a.hidden(a.tool_index(id).unwrap())));
}
