use super::*;

#[test]
fn a_tool_card_folds_after_the_limit_and_expands_on_toggle() {
    let out = ToolOutput::ok((1..=10).map(|i| format!("line {i}")).collect::<Vec<_>>().join("\n"));
    let mut b = Block::Tool {
        id: "c1".into(),
        name: "bash".into(),
        summary: "ls".into(),
        args: Value::Null,
        status: ToolStatus::Done,
        progress: vec![],
        output: Some(out),
        started: None,
        elapsed_ms: Some(1500),
        folded: true,
    };
    let t = texts(&b.render(60, &Theme::dark(), opts()));
    // folded and finished, the icon stands for the shell's name
    assert!(t[0].starts_with("▸ ls"), "{}", t[0]);
    assert!(t[0].contains("1.5s"));
    assert_eq!(t.len(), 1, "a finished card folds to its head: {t:?}");
    assert!(t[0].contains("· 10 lines") && t[0].ends_with('▸'), "{}", t[0]);
    assert!(b.toggle_fold());
    let t = texts(&b.render(60, &Theme::dark(), opts()));
    assert_eq!(t.len(), 11);
    assert!(t[0].ends_with('▾'), "{}", t[0]);
}

#[test]
fn a_sub_agent_card_shows_a_robot_that_blinks_while_it_works() {
    let card = |status, beat| {
        let b = Block::Tool {
            id: "c9".into(),
            name: "task".into(),
            summary: "task [explore]: map the parser".into(),
            args: Value::Null,
            status,
            progress: vec![],
            output: Some(ToolOutput::ok("report")),
            started: None,
            elapsed_ms: Some(900),
            folded: true,
        };
        texts(&b.render(60, &Theme::dark(), RenderOpts { spinner: beat, ..opts() }))[0].clone()
    };
    let done = card(ToolStatus::Done, 0);
    assert!(done.starts_with("✓ [o_o] agent [explore]: map the parser"), "{done}");
    assert!(card(ToolStatus::Running, 22).contains("[-_-] agent"), "it blinks while it works");
    assert!(card(ToolStatus::Done, 22).contains("[o_o] agent"), "and rests with open eyes");
}

#[test]
fn an_open_running_shell_card_shows_the_whole_command_wrapped() {
    let cmd = format!("echo {}\nls -la", "x".repeat(70));
    let b = Block::Tool {
        id: "c2".into(),
        name: "bash".into(),
        summary: cmd.clone(),
        args: serde_json::json!({ "command": cmd }),
        status: ToolStatus::Running,
        progress: vec![],
        output: None,
        started: None,
        elapsed_ms: None,
        folded: false,
    };
    let t = texts(&b.render(40, &Theme::dark(), opts()));
    let body = t[1..].join("\n");
    assert!(body.contains("$ echo"), "{t:?}");
    assert!(body.contains("ls -la"), "{t:?}");
    assert!(t.iter().all(|l| l.chars().count() <= 40), "{t:?}");
}

#[test]
fn a_failed_card_keeps_a_short_preview_when_folded() {
    let out = ToolOutput::error((1..=10).map(|i| format!("e{i}")).collect::<Vec<_>>().join("\n"));
    let b = Block::Tool {
        id: "c3".into(),
        name: "bash".into(),
        summary: "false".into(),
        args: Value::Null,
        status: ToolStatus::Failed,
        progress: vec![],
        output: Some(out),
        started: None,
        elapsed_ms: Some(10),
        folded: true,
    };
    let t = texts(&b.render(60, &Theme::dark(), opts()));
    assert!(t.len() > 1 && t.len() <= 1 + 3 + 1, "{t:?}");
    assert!(t.last().unwrap().contains("more lines"), "{t:?}");
}

#[test]
fn a_long_shell_output_is_cut_with_a_count_but_the_system_prompt_is_whole() {
    let out = (1..=30).map(|i| format!("l{i}")).collect::<Vec<_>>().join("\n");
    let sh = |code| Block::Shell { command: "ls".into(), output: out.clone(), exit_code: code };
    let t = texts(&sh(Some(0)).render(60, &Theme::dark(), opts()));
    assert_eq!(t.len(), 1 + 6 + 1, "{t:?}");
    assert!(t.last().unwrap().contains("+24 lines"), "{t:?}");
    let t = texts(&sh(None).render(60, &Theme::dark(), opts()));
    assert_eq!(t.len(), 31, "{t:?}");
}

#[test]
fn a_long_notice_has_one_icon_and_wraps_under_its_text() {
    let b = Block::Notice { level: Level::Info, text: "word ".repeat(30) };
    let t = texts(&b.render(40, &Theme::dark(), opts()));
    assert!(t.len() > 1);
    assert!(t[0].starts_with("◇ "));
    assert!(t[1..].iter().all(|l| l.starts_with("  ") && !l.contains('◇')), "{t:?}");
}
