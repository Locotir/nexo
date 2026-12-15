use super::*;

#[test]
fn a_todo_card_lists_the_tasks_with_their_glyphs_and_counts() {
    let items = vec![
        TodoItem { text: "read the test".into(), status: TodoStatus::Done },
        TodoItem { text: "fix the conversion".into(), status: TodoStatus::InProgress },
        TodoItem { text: "run the suite".into(), status: TodoStatus::Pending },
    ];
    assert_eq!(todo_counts(&items), (1, 3));
    let b = Block::Tool {
        id: "t".into(),
        name: "todo".into(),
        summary: "3 tasks".into(),
        args: Value::Null,
        status: ToolStatus::Done,
        progress: vec![],
        output: Some(ToolOutput::ok("ok").with_display(ToolDisplay::Todo { items })),
        started: None,
        elapsed_ms: None,
        folded: false,
    };
    let t = texts(&b.render(60, &Theme::nexo(), opts()));
    assert!(t[0].contains("todo 3 tasks · 1/3 done"), "{}", t[0]);
    let mut said = b.clone();
    if let Block::Tool { summary, .. } = &mut said {
        *summary = "todo: 1/3 done".into();
    }
    let t = texts(&said.render(60, &Theme::nexo(), opts()));
    assert_eq!(t[0].matches("1/3 done").count(), 1, "said once: {}", t[0]);
    assert_eq!(t[1], "│ ● read the test");
    assert_eq!(t[2], "│ ◐ fix the conversion");
    assert_eq!(t[3], "└ ○ run the suite", "the guide ends in a corner on the last line");
    let done = b.render(60, &Theme::nexo(), opts())[1].spans[1].style;
    assert!(done.add_modifier.contains(Modifier::CROSSED_OUT));
}

#[test]
fn reasoning_notices_and_plain_results_read_as_markdown() {
    let th = Theme::dark();
    let r = Block::Reasoning {
        text: "**plan** the `fix`\n- one".into(),
        streaming: false,
        started: None,
        elapsed_ms: Some(10),
        folded: false,
    };
    let all = texts(&r.render(40, &th, opts())).join("\n");
    assert!(all.contains("plan the fix") && !all.contains("**") && !all.contains('`'), "{all}");
    let n = notice_rows("run `nexo login` first\n  **ok** done", 60).join("\n");
    assert!(n.contains("run nexo login first") && n.contains("ok done") && !n.contains("**"), "{n}");
    let plain = |content: &str| {
        let out = ToolOutput::ok(content).with_display(ToolDisplay::Plain);
        let b = Block::Tool {
            id: "w".into(),
            name: "web".into(),
            summary: "s".into(),
            args: Value::Null,
            status: ToolStatus::Done,
            progress: vec![],
            output: Some(out),
            started: None,
            elapsed_ms: None,
            folded: false,
        };
        texts(&b.render(60, &th, opts())).join("\n")
    };
    let md = plain("## Findings\nit is **fast**");
    assert!(md.contains("Findings") && !md.contains("##") && !md.contains("**"), "{md}");
}

#[test]
fn reasoning_hides_when_asked_and_folds_to_one_line() {
    let b = Block::Reasoning {
        text: "a\nb\nc".into(),
        streaming: false,
        started: None,
        elapsed_ms: Some(2100),
        folded: true,
    };
    let t = texts(&b.render(40, &Theme::dark(), opts()));
    assert_eq!(t, vec!["▸ thinking · 3 lines · 2.1s"]);
    let hidden = b.render(40, &Theme::dark(), RenderOpts { show_reasoning: false, ..opts() });
    assert!(hidden.is_empty());
}

fn remembered(scope: &str, items: &[&str], path: &str) -> Block {
    remembered_was(scope, items, path, None)
}

fn remembered_was(scope: &str, items: &[&str], path: &str, was: Option<&str>) -> Block {
    let display = ToolDisplay::Remembered {
        scope: scope.into(),
        items: items.iter().map(|s| s.to_string()).collect(),
        path: path.into(),
        was: was.map(str::to_string),
    };
    Block::Tool {
        id: "n".into(),
        name: "note".into(),
        summary: "note: Rule: x".into(),
        args: Value::Null,
        status: ToolStatus::Done,
        progress: vec![],
        output: Some(ToolOutput::ok("noted 1 line; 1 new rule saved").with_display(display)),
        started: None,
        elapsed_ms: Some(1),
        folded: true,
    }
}

#[test]
fn what_nexo_remembers_is_a_card_with_its_scope_the_line_and_a_link_to_the_file() {
    let b = remembered("project", &["the API runs on port 4100"], "/workspace/my app/AGENTS.md");
    for theme in [Theme::dark(), Theme::light()] {
        let t = texts(&b.render(60, &theme, opts()));
        assert_eq!(
            t,
            vec![
                "✦ remembered · this project",
                "│ • the API runs on port 4100",
                "└ file:///workspace/my%20app/AGENTS.md"
            ]
        );
        // the glyphs and the address are in colours of the theme, not the default
        let lines = b.render(60, &theme, opts());
        assert_eq!(lines[0].spans[0].style.fg, Some(theme.accent2));
        assert_eq!(lines[2].spans[1].style.fg, Some(theme.accent));
    }
    // folded or not, a finished save is not a tool card with a chevron
    let g =
        texts(&remembered("global", &["a", "b"], "C:\\Users\\me\\.nexo\\prompt.md").render(40, &Theme::dark(), opts()));
    assert_eq!(g[0], "✦ remembered · global");
    assert_eq!(&g[1..3], ["│ • a", "│ • b"]);
    assert_eq!(g[3], "└ file:///C:/Users/me/.nexo/prompt.md");
    // a long line wraps under its text; the address stays whole on its own row
    let long =
        texts(&remembered("global", &["one two three four five six seven eight nine ten"], "/h/prompt.md").render(
            20,
            &Theme::dark(),
            opts(),
        ));
    assert!(long.len() > 3 && long[1..long.len() - 1].iter().all(|l| width(l) <= 20), "{long:?}");
    assert!(long[2].starts_with("│   "), "{long:?}");
    assert_eq!(long.last().unwrap(), "└ file:///h/prompt.md");
}

#[test]
fn a_rewritten_or_removed_rule_names_the_old_line_on_its_card() {
    let b = remembered_was("project", &["we use spaces"], "/p/AGENTS.md", Some("we use tabs"));
    assert_eq!(
        texts(&b.render(60, &Theme::dark(), opts())),
        vec!["✦ remembered · this project", "│ replaced: we use tabs", "│ • we use spaces", "└ file:///p/AGENTS.md"]
    );
    let b = remembered_was("global", &[], "/p/prompt.md", Some("we use tabs"));
    assert_eq!(
        texts(&b.render(60, &Theme::dark(), opts())),
        vec!["✦ forgot · global", "│ removed: we use tabs", "└ file:///p/prompt.md"]
    );
}

#[test]
fn a_newer_nexo_shows_as_a_framed_card() {
    let t = texts(&Block::Update { behind: 4 }.render(70, &Theme::dark(), opts()));
    let all = t.join("\n");
    assert_eq!(t.len(), 4, "{all}");
    assert!(t[0].starts_with("╭─ ⬆ Update ready ") && t[0].ends_with('╮'), "{all}");
    assert_eq!(t[1].trim_end(), "│ 4 new commits, ready-built.         │", "{all}");
    assert!(t[2].contains("Run nexo update, then restart nexo.") && t[3].starts_with('╰'), "{all}");
    assert!(t.iter().all(|l| width(l) == width(&t[0])), "{all}");
    // too narrow for the frame: two plain lines that still say what to do
    let n = texts(&Block::Update { behind: 1 }.render(30, &Theme::dark(), opts()));
    assert!(n[0].trim_start().starts_with("⬆ Update ready · 1 new"), "{n:?}");
    assert!(n.iter().all(|l| width(l) <= 30), "{n:?}");
}

#[test]
fn ended_jobs_note_shows_as_a_compact_card() {
    let note = "[background jobs ended]\n- job 1 `cd /workspace/project && for t in a b c; do echo $t; done` done (exit 0) after 2 min 43 s, 40 lines of output\n- job 2 `false` done (exit 1) after 3 s, 1 lines of output\nRead the output with the `jobs` tool (action \"output\", the job's id).";
    let b = Block::User { text: note.into(), at: None, looped: None };
    let t = texts(&b.render(70, &Theme::dark(), opts()));
    let all = t.join("\n");
    assert!(
        !all.contains("[background jobs ended]") && all.contains("/jobs shows it") && !all.contains("Read the output"),
        "{all}"
    );
    assert!(!all.contains('▌'), "{all}");
    assert!(all.contains("for t in a b c; do echo $t; done"), "{all}");
    assert!(all.contains("✓") && all.contains("exit 0 · 2 min 43 s · 40 lines"), "{all}");
    assert!(all.contains("✗ 2  shell  false") && all.contains("exit 1 · 3 s · 1 line"), "{all}");
    assert!(t.iter().all(|l| width(l) <= 70), "{all}");
    assert_eq!(b.copy_text().as_deref(), Some(note));
}

#[test]
fn ended_jobs_show_when_output_is_missing_with_or_without_reports() {
    let rows = "[background jobs ended]\n- job 1 `echo hi` done (exit 0) after 1 s, 1 lines of output\n- job 2 sub-agent \"review\" done (reported) after 2 s, 1 lines of output";
    let instruction = "Read the output with the `jobs` tool (action \"output\", the job's id).";
    for report in ["", "\n\n--- report of job 2 ---\nReview complete."] {
        let note = format!("{rows}{report}\n{instruction}");
        let block = Block::User { text: note.clone(), at: None, looped: None };
        for w in [20, 40, 80] {
            let rendered = block.render(w, &Theme::dark(), opts());
            let text = texts(&rendered).join(" ");
            assert!(text.contains("Some output is left out: /jobs shows it."), "{text}");
            assert!(!text.contains("job's id") && !text.contains("action"), "the tool syntax is for the agent: {text}");
            assert!(rendered.iter().all(|l| width(&markdown::text_of(l)) <= w), "{text}");
            if !report.is_empty() {
                assert!(text.contains("Review complete."), "{text}");
            }
        }
        assert_eq!(block.copy_text().as_deref(), Some(note.as_str()));
    }
    let complete = format!("{rows}\n\n--- report of job 1 ---\nDone.\n\n--- report of job 2 ---\nReview complete.");
    let text =
        texts(&Block::User { text: complete, at: None, looped: None }.render(80, &Theme::dark(), opts())).join(" ");
    assert!(!text.contains("not included") && !text.contains("Read the output"), "{text}");
}

#[test]
fn a_sub_agent_that_reported_is_a_tick_and_a_failure_says_why() {
    let note = "[background jobs ended]\n- job 9 sub-agent \"Vista de workflows\" done (reported) after 2 min 9 s, 43 lines of output\n- job 10 sub-agent \"x\" failed (error) after 3 s, 1 lines of output\n- job 11 workflow `w` failed (reported an error) after 3 s, 2 lines of output\n- job 12 `echo failed (1) done (exit 0)` done (exit 0) after 1 s, 1 lines of output\n- job 13 `make` failed (exit 2) after 1 s, 3 lines of output\n\n--- report of job 9 ---\nall good";
    let t = texts(&Block::User { text: note.into(), at: None, looped: None }.render(90, &Theme::dark(), opts()));
    let all = t.join("\n");
    assert!(
        t[1].starts_with("✓  9  agent  Vista de workflows") && t[1].ends_with("reported · 2 min 9 s · 43 lines"),
        "{all}"
    );
    assert!(t[2].starts_with("✗ 10  agent  x") && t[2].ends_with("failed: error · 3 s · 1 line"), "{all}");
    assert!(t[3].starts_with("✗ 11") && t[3].contains("failed: reported an error · 3 s"), "{all}");
    assert!(
        t[4].starts_with("✓ 12") && t[4].contains("exit 0 · 1 s") && t[4].contains("echo failed (1) done (exit 0)"),
        "{all}"
    );
    assert!(t[5].starts_with("✗ 13  shell  make") && t[5].contains("exit 2 · 1 s"), "{all}");
}

#[test]
fn job_reports_render_markdown_and_wrap_without_losing_words() {
    let note = "[background jobs ended]\n- job 16 sub-agent \"review\" done (reported) after 23 s, 28 lines of output\n\n--- report of job 16 ---\n### Hallazgos priorizados\n\n**Importante**: una frase larga con palabras que deben permanecer visibles hasta el final.\n\n- primer elemento\n- segundo elemento";
    let block = Block::User { text: note.into(), at: None, looped: None };
    for w in [20, 40, 80] {
        let rendered = block.render(w, &Theme::dark(), opts());
        let all = texts(&rendered).join("\n");
        assert!(rendered.iter().all(|l| width(&markdown::text_of(l)) <= w), "{all}");
        assert!(!all.contains("###") && !all.contains("**"), "{all}");
        assert!(all.contains("Hallazgos") && all.contains("Importante") && all.contains("final."), "{all}");
        assert!(all.contains("primer elemento") && all.contains("segundo elemento"), "{all}");
        assert!(
            rendered
                .iter()
                .flat_map(|l| &l.spans)
                .any(|s| s.content.contains("Importante") && s.style.add_modifier.contains(Modifier::BOLD)),
            "{all}"
        );
        assert_eq!(block.copy_text().as_deref(), Some(note));
    }
}

#[test]
fn a_long_diff_row_is_shortened_with_an_ellipsis_not_cut_by_the_edge() {
    let out = ToolOutput::ok("ok").with_display(ToolDisplay::Diff {
        path: "a.rs".into(),
        old: "a\n".into(),
        new: format!("a\n{}\n", "x".repeat(150)),
        start_line: 1,
    });
    let b = Block::Tool {
        id: "e".into(),
        name: "edit".into(),
        summary: "a.rs".into(),
        args: Value::Null,
        status: ToolStatus::Done,
        progress: vec![],
        output: Some(out),
        started: None,
        elapsed_ms: None,
        folded: false,
    };
    let t = texts(&b.render(60, &Theme::dark(), opts()));
    let all = t.join("\n");
    assert!(t.iter().all(|l| width(l) <= 60), "{all}");
    assert!(t.iter().any(|l| l.contains("+ xxx") && l.ends_with('…')), "{all}");
}

#[test]
fn diff_cards_show_counts_and_user_lines_carry_the_bar() {
    let out = ToolOutput::ok("ok").with_display(ToolDisplay::Diff {
        path: "a.rs".into(),
        old: "x\ny\n".into(),
        new: "x\nz\nw\n".into(),
        start_line: 1,
    });
    let b = Block::Tool {
        id: "e".into(),
        name: "edit".into(),
        summary: "a.rs".into(),
        args: Value::Null,
        status: ToolStatus::Done,
        progress: vec![],
        output: Some(out),
        started: None,
        elapsed_ms: None,
        folded: false,
    };
    let t = texts(&b.render(60, &Theme::dark(), opts()));
    assert!(t[0].contains("+2 −1"), "{}", t[0]);
    assert!(t.iter().any(|l| l.contains("- y")));
    let u = Block::User { text: "hello\nworld".into(), at: None, looped: None };
    assert_eq!(texts(&u.render(20, &Theme::dark(), opts())), vec!["▌ hello", "▌ world"]);
    let u = Block::User { text: "hello".into(), at: Some("12:34".into()), looped: None };
    let t = texts(&u.render(20, &Theme::dark(), opts()));
    assert_eq!(t, vec!["▌ hello        12:34"]);
    let u = Block::User { text: "a line that fills everything".into(), at: Some("12:34".into()), looped: None };
    assert!(!texts(&u.render(30, &Theme::dark(), opts()))[0].contains("12:34"), "no room, no stamp");
    let off = RenderOpts { timestamps: false, ..opts() };
    let u = Block::User { text: "hello".into(), at: Some("12:34".into()), looped: None };
    assert_eq!(texts(&u.render(20, &Theme::dark(), off)), vec!["▌ hello"], "off: no stamp");
    let r = Block::Assistant {
        text: "hi".into(),
        streaming: false,
        at: Some("14:32".into()),
        started: None,
        took_ms: Some(64_000),
    };
    assert_eq!(texts(&r.render(30, &Theme::dark(), opts())), vec!["◆ hi             14:32 · 1m04s"]);
    assert_eq!(texts(&r.render(30, &Theme::dark(), off)), vec!["◆ hi"]);
    assert_eq!(fmt_k(1234), "1.2k");
    assert_eq!(fmt_k(2_500_000), "2.50M");
    assert_eq!(fmt_k(3_100_000_000), "3.10B");
    assert_eq!(fmt_ms(61_000), "1m01s");
}

#[test]
fn a_loop_message_wears_the_loops_colour_and_number_and_the_persons_wears_theirs() {
    let th = Theme::nexo();
    let fg = |l: &Line, s: &str| l.spans.iter().find(|sp| sp.content.contains(s)).and_then(|sp| sp.style.fg);
    let bg = |l: &Line| l.spans.first().and_then(|sp| sp.style.bg);
    let looped = Block::User { text: "check the queue".into(), at: None, looped: Some(7) }.render(60, &th, opts());
    let t = texts(&looped);
    assert!(t[0].contains("loop #7"), "a header names the loop: {t:?}");
    assert!(t[1].contains("check the queue"), "{t:?}");
    for l in &looped {
        assert_eq!(fg(l, "▌"), Some(th.accent2), "the rail is the loop's colour: {t:?}");
        assert_eq!(bg(l), th.band_of(th.accent2).bg, "on a band of the loop's colour");
    }
    assert_eq!(fg(&looped[0], "loop #7"), Some(th.accent2));
    let person = Block::User { text: "check the queue".into(), at: None, looped: None }.render(60, &th, opts());
    let p = texts(&person);
    assert_eq!(p.len(), 1, "no header on the person's words: {p:?}");
    assert!(!p[0].contains("loop"), "{p:?}");
    assert_eq!(fg(&person[0], "▌"), Some(th.user), "the person's own rail");
    assert_eq!(bg(&person[0]), th.user_band().bg);
    assert_ne!(th.user, th.accent2, "the two rails differ in the nexo theme");
}
