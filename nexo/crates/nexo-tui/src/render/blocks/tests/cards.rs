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

#[test]
fn quiet_shell_failure_shows_and_copies_the_diagnostic_then_opens_the_whole_log() {
    let log = "starting\nreading\nworking\nmore\nerror: missing file\nexit";
    let mut b = Block::Tool {
        id: "call".into(),
        name: "bash".into(),
        summary: "make".into(),
        args: Value::Null,
        status: ToolStatus::Failed,
        progress: vec![],
        started: None,
        elapsed_ms: Some(5),
        folded: true,
        output: Some(ToolOutput::error(log).with_display(ToolDisplay::Shell {
            command: "make".into(),
            stdout: log.into(),
            stderr: String::new(),
            exit_code: Some(2),
        })),
    };
    let opts = RenderOpts { detail: nexo_core::config::Detail::Quiet, ..opts() };
    let (lines, meta) = b.render_meta(60, &Theme::nexo(), opts);
    let rows = texts(&lines);
    assert!(rows[0].contains("exit 2") && rows[1].contains("missing file") && rows[2].contains("5 more"), "{rows:?}");
    assert_eq!(meta.regions[0].src.as_ref().unwrap()[0], "error: missing file");
    assert_eq!(b.copy_text().as_deref(), Some(log));
    b.set_fold(false);
    let full = texts(&b.render(60, &Theme::nexo(), opts)).join("\n");
    assert!(full.contains("starting") && full.contains("missing file") && full.contains("$ make"), "{full}");
}

#[test]
fn quiet_diagnostics_keep_nearby_errors_and_whole_wrapped_rows() {
    let render = |log: &str| {
        let b = Block::Tool {
            id: "call".into(),
            name: "bash".into(),
            summary: "make".into(),
            args: Value::Null,
            status: ToolStatus::Failed,
            progress: vec![],
            started: None,
            elapsed_ms: Some(5),
            folded: true,
            output: Some(ToolOutput::error(log).with_display(ToolDisplay::Shell {
                command: "make".into(),
                stdout: log.into(),
                stderr: String::new(),
                exit_code: Some(2),
            })),
        };
        let opts = RenderOpts { detail: nexo_core::config::Detail::Quiet, ..opts() };
        b.render_meta(36, &Theme::nexo(), opts)
    };
    let (lines, _) = render("error: first\nerror: second\ncontext\nmore\nlast");
    let rows = texts(&lines);
    assert!(rows[1].contains("first") && rows[2].contains("second") && rows[3].contains("context"), "{rows:?}");
    let (lines, meta) = render(concat!(
        "test result: ok. 1 passed; 0 failed\nstep 1\nstep 2\nstep 3\n",
        "error: the requested translation file does not exist\nlast",
    ));
    let rows = texts(&lines);
    assert!(rows[1].contains("error:") && rows[2].contains("exist"), "{rows:?}");
    assert!(meta.cont_of(2).is_some());
    assert_eq!(meta.region_of(2), Some(0));
    assert_eq!(meta.region_of(3), None);
}
