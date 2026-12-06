use super::*;

fn described(status: ToolStatus, folded: bool, output: Option<ToolOutput>) -> Block {
    Block::Tool {
        id: "d1".into(),
        name: "bash".into(),
        summary: "bash: cd /repo && sed -n 250,300p src/a.rs".into(),
        args: serde_json::json!({"command": "cd /repo && sed -n 250,300p src/a.rs", "description": "Reading the tool selection"}),
        status,
        progress: vec![],
        output,
        started: None,
        elapsed_ms: Some(10),
        folded,
    }
}

#[test]
fn a_call_with_a_description_shows_it_as_its_head_and_the_command_under_it() {
    let t = texts(&described(ToolStatus::Done, true, None).render(80, &Theme::dark(), opts()));
    assert!(t[0].contains("Reading the tool selection") && !t[0].contains("sed -n"), "{t:?}");
    // folded, the command is not shown: it is one arrow away
    assert_eq!(t.len(), 1, "{t:?}");
    assert!(t.iter().all(|l| !l.contains("└ $") && !l.contains("$ cd") && !l.contains("sed -n")), "{t:?}");
    let t = texts(&described(ToolStatus::Running, true, None).render(80, &Theme::dark(), opts()));
    assert!(t[0].contains("Reading the tool selection"), "{t:?}");
    assert!(t.iter().all(|l| !l.contains("$ cd") && !l.contains("sed -n")), "{t:?}");
    // open and running: the whole command already sits under the head, once
    let t = texts(&described(ToolStatus::Running, false, None).render(80, &Theme::dark(), opts()));
    assert_eq!(t.iter().filter(|l| l.contains("sed -n")).count(), 1, "{t:?}");
    // no description: the line is as before
    let mut plain = described(ToolStatus::Done, true, None);
    if let Block::Tool { args, .. } = &mut plain {
        *args = serde_json::json!({"command": "ls", "description": "  "});
    }
    let t = texts(&plain.render(80, &Theme::dark(), opts()));
    assert_eq!(t.len(), 1, "{t:?}");
    assert!(t[0].contains("sh ls"), "{t:?}");
}

#[test]
fn a_call_waiting_for_approval_still_shows_its_real_command() {
    let t = texts(&described(ToolStatus::Pending, true, None).render(80, &Theme::dark(), opts()));
    assert!(t[0].contains("sed -n 250,300p") && !t[0].contains("Reading the tool selection"), "{t:?}");
}

#[test]
fn an_expanded_finished_call_shows_the_description_then_the_command_once() {
    let out = ToolOutput::ok("x").with_display(ToolDisplay::Shell {
        command: "cd /repo && sed -n 250,300p src/a.rs".into(),
        stdout: "line".into(),
        stderr: String::new(),
        exit_code: Some(0),
    });
    let t = texts(&described(ToolStatus::Done, false, Some(out)).render(80, &Theme::dark(), opts()));
    assert!(t[0].contains("Reading the tool selection"), "{t:?}");
    assert_eq!(t.iter().filter(|l| l.contains("sed -n")).count(), 1, "{t:?}");
}

#[test]
fn a_failed_exit_code_stays_on_the_head_even_when_the_command_text_contains_it() {
    let shell = |command: &str| Block::Tool {
        id: "x1".into(),
        name: "bash".into(),
        summary: format!("bash: {command}"),
        args: Value::Null,
        status: ToolStatus::Done,
        progress: vec![],
        output: Some(ToolOutput::ok("[exit code 3]").with_display(ToolDisplay::Shell {
            command: command.into(),
            stdout: String::new(),
            stderr: String::new(),
            exit_code: Some(3),
        })),
        started: None,
        elapsed_ms: Some(2),
        folded: true,
    };
    // the dedupe of stats the summary already says (`1/3 done`) must not eat the chip of a command
    // that merely spells the same words
    let t = texts(&shell(r#"sh -c "exit 3""#).render(80, &Theme::dark(), opts()));
    assert!(t[0].contains("· exit 3"), "{t:?}");
    let t = texts(&shell("cat /nonexistent; false").render(80, &Theme::dark(), opts()));
    assert!(t[0].contains("· exit 3"), "{t:?}");
}

#[test]
fn resolved_agent_header_combines_blink_badge_and_target() {
    let theme = Theme::dark();
    let mut run = AgentRun {
        id: "call#1".into(),
        profile: "explore".into(),
        model: "provider/model".into(),
        effort: Some("high".into()),
        title: "survey".into(),
        running: true,
        state: nexo_core::subs::SubState::Background,
        started_ms: nexo_core::mailbox::now_ms().max(0) as u64,
        ended_ms: None,
        last_call: None,
    };
    for (beat, face) in [(0, "[o_o]"), (22, "[-_-]")] {
        for width in [24, 40, 120] {
            let rows =
                Block::Agent(run.clone()).render(width, &theme, RenderOpts { fx: true, spinner: beat, ..opts() });
            assert!(texts(&rows).join(" ").contains(face));
            assert!(rows.iter().all(|r| r.width() <= width));
            assert!(rows
                .iter()
                .flat_map(|r| &r.spans)
                .any(|s| s.content == " explore " && s.style.bg == Some(theme.accent)));
        }
    }
    run.running = false;
    let rows = Block::Agent(run).render(120, &theme, RenderOpts { fx: true, spinner: 22, ..opts() });
    assert!(texts(&rows)[0].contains("[o_o]"));
}

#[test]
fn active_general_and_explore_badges_have_distinct_stable_theme_colours() {
    for &name in crate::theme::NAMES.iter().filter(|&&name| name != "mono") {
        for theme in [Theme::by_name(name).unwrap(), Theme::by_name(name).unwrap().downsampled()] {
            let badge = |profile: &str, width| {
                let run = AgentRun {
                    id: "call".into(),
                    profile: profile.into(),
                    model: "provider/model".into(),
                    effort: Some("high".into()),
                    title: "survey".into(),
                    running: true,
                    state: nexo_core::subs::SubState::Background,
                    started_ms: nexo_core::mailbox::now_ms().max(0) as u64,
                    ended_ms: None,
                    last_call: None,
                };
                let rows = Block::Agent(run).render(width, &theme, RenderOpts { fx: true, spinner: 0, ..opts() });
                rows.iter()
                    .flat_map(|row| &row.spans)
                    .find(|span| span.content == format!(" {profile} "))
                    .expect("profile badge")
                    .style
                    .bg
            };
            let general = badge("general", 120);
            let explore = badge("explore", 120);
            assert_ne!(general, explore, "theme {name}");
            assert_eq!(general, badge("general", 24), "theme {name}");
            assert_eq!(explore, badge("explore", 24), "theme {name}");
        }
    }
}

#[test]
fn card_title_motion_uses_injected_time_and_keeps_finished_text_final() {
    use crate::motion::Card;
    let theme = Theme::nexo();
    let running = || vec![Line::from(vec![Span::raw("◌ "), Span::raw("Search files")])];
    let mut a = running();
    let mut b = running();
    tool_title_fx(&mut a, Card::Running { now_ms: 800, since_ms: 800 }, None, &theme);
    tool_title_fx(&mut b, Card::Running { now_ms: 1440, since_ms: 1440 }, None, &theme);
    assert_ne!(a[0].spans, b[0].spans);
    assert_eq!(texts(&a), texts(&b));

    let done = || vec![Line::from(vec![Span::raw("✓ "), Span::raw("read"), Span::raw("  2.7s")])];
    // a finished card's text is final at once: no glyph steps, no rolling figure
    for since_ms in [0, 70, 100, 199, 200, 900] {
        let mut l = done();
        tool_title_fx(&mut l, Card::Done { since_ms, ok: true }, Some(2700), &theme);
        assert_eq!(texts(&l), texts(&done()));
    }
    let mut mono = theme.clone();
    mono.mono = true;
    let mut still = done();
    tool_title_fx(&mut still, Card::Done { since_ms: 0, ok: true }, Some(2700), &mono);
    assert_eq!(texts(&still), texts(&done()));
}

#[test]
fn a_folded_shell_card_never_shows_the_command_but_the_expanded_one_does() {
    let out = || {
        ToolOutput::ok("x").with_display(ToolDisplay::Shell {
            command: "cd /repo && cargo test --all".into(),
            stdout: "ok".into(),
            stderr: String::new(),
            exit_code: Some(0),
        })
    };
    let bare = |status, folded, output| {
        let mut b = described(status, folded, output);
        if let Block::Tool { args, summary, .. } = &mut b {
            *args = serde_json::json!({"command": "cd /repo && cargo test --all"});
            *summary = "bash: cd /repo && cargo test --all".into();
        }
        b
    };
    for (status, output) in
        [(ToolStatus::Running, None), (ToolStatus::Done, Some(out())), (ToolStatus::Failed, Some(out()))]
    {
        let t = texts(&bare(status, true, output).render(80, &Theme::dark(), opts()));
        assert!(t[0].contains("sh ") && t[0].contains("cargo test"), "{t:?}");
        assert!(t.iter().all(|l| !l.contains("└ $") && !l.contains("│ $")), "{t:?}");
        // a failure keeps its short output preview; the others are the head alone
        if status != ToolStatus::Failed {
            assert_eq!(t.len(), 1, "{t:?}");
        }
    }
    let t = texts(&bare(ToolStatus::Done, false, Some(out())).render(80, &Theme::dark(), opts()));
    assert!(t.iter().any(|l| l.contains("$ cd /repo && cargo test --all")), "{t:?}");
    let t = texts(&described(ToolStatus::Done, false, Some(out())).render(80, &Theme::dark(), opts()));
    assert!(t.iter().any(|l| l.contains("$ cd /repo && cargo test --all")), "{t:?}");
}

#[test]
fn the_start_screen_has_the_mascot_from_80_columns_only() {
    let theme = Theme::nexo();
    let at = |w, m| welcome(w, &theme, ("m/m", "~/work", "auto"), None, nexo_core::config::Detail::Full, None, m);
    let with = at(100, Some((0, true)));
    let without = at(100, None);
    assert!(with.len() >= without.len());
    assert_ne!(cells(&with), cells(&without), "the mascot is drawn at 100 columns");
    assert_eq!(cells(&at(70, Some((0, true)))), cells(&at(70, None)), "none at 70 columns");
    let mono = at(100, Some((0, false)));
    assert!(mono.iter().all(|l| l.width() <= 100));
}

#[test]
fn agent_rows_show_state_elapsed_and_last_call_without_wrapping() {
    let now = nexo_core::mailbox::now_ms().max(0) as u64;
    let mut run = AgentRun {
        id: "1".into(),
        profile: "explore".into(),
        model: "provider/model".into(),
        effort: Some("high".into()),
        title: "survey".into(),
        running: true,
        state: nexo_core::subs::SubState::Background,
        started_ms: now.saturating_sub(12_000),
        ended_ms: None,
        last_call: Some("read file".into()),
    };
    let render = |r: &AgentRun, w| Block::Agent(r.clone()).render(w, &Theme::dark(), opts());
    let running = texts(&render(&run, 120)).join("");
    assert!(running.contains("● 12s") && running.contains("last read file"), "{running}");
    let narrow = render(&run, 20);
    assert_eq!(narrow.len(), 1);
    assert!(narrow[0].width() <= 20);
    run.running = false;
    run.state = nexo_core::subs::SubState::Ok;
    run.ended_ms = Some(run.started_ms + 5000);
    let done = texts(&render(&run, 120)).join("");
    assert!(done.contains("✓ 5s") && !done.contains("last read"), "{done}");
    assert_eq!(done, texts(&render(&run, 120)).join(""));
    run.state = nexo_core::subs::SubState::Failed;
    assert!(texts(&render(&run, 120)).join("").contains("✗ 5s"));
}
