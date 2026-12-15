use super::*;
use nexo_core::tool::ToolOutput;
use std::time::Duration;

fn call(name: &str, status: ToolStatus) -> Block {
    Block::Tool {
        id: "c".into(),
        name: name.into(),
        summary: name.into(),
        args: serde_json::Value::Null,
        status,
        progress: vec![],
        output: None,
        started: None,
        elapsed_ms: None,
        folded: true,
    }
}

fn done(name: &str) -> Block {
    call(name, ToolStatus::Done)
}

fn text(l: &Line<'_>) -> String {
    l.spans.iter().map(|s| s.content.as_ref()).collect()
}

#[test]
fn the_summary_is_grey_and_an_edit_reads_green_and_red() {
    let theme = Theme::dark();
    let spans = tinted("1 run, 2 edit +83 -5, 1 read", &theme);
    let text: String = spans.iter().map(|s| s.content.as_ref()).collect();
    assert_eq!(text, "1 run, 2 edit +83 -5, 1 read");
    let of = |w: &str| spans.iter().find(|s| s.content == w).map(|s| s.style).unwrap();
    assert_eq!(of("+83"), theme.style(theme.success));
    assert_eq!(of("-5"), theme.style(theme.error));
    assert!(spans.iter().filter(|s| s.content != "+83" && s.content != "-5").all(|s| s.style == theme.dim()));
    let minus = tinted("Made 1 edit +1 \u{2212}2…", &theme);
    assert!(minus.iter().any(|s| s.content == "\u{2212}2" && s.style == theme.style(theme.error)));
}

#[test]
fn phrases_are_plural_aware_and_ordered_by_first_use() {
    let m = [done("read"), done("edit"), done("read"), done("ls"), done("bash"), done("bash"), done("bash")];
    assert_eq!(sentence(&m), "Read 2 files, made 1 edit, listed 1 directory, ran 3 shell commands");
    let m = [done("ls"), done("ls"), done("grep"), done("glob"), done("web_search"), done("web_fetch"), done("task")];
    assert_eq!(
        sentence(&m),
        "Listed 2 directories, searched 2 patterns, searched the web 1 time, fetched 1 page, ran 1 agent"
    );
}

#[test]
fn a_running_kind_reads_in_the_present_and_the_others_in_the_past() {
    let m = [done("read"), call("read", ToolStatus::Running), done("bash"), call("bash", ToolStatus::Pending)];
    assert_eq!(sentence(&m), "Reading 2 files…, running 2 shell commands…");
    let m = [done("read"), done("read"), call("bash", ToolStatus::Running)];
    assert_eq!(sentence(&m), "Read 2 files, running 1 shell command…");
}

#[test]
fn edit_totals_come_from_the_diff_display_only() {
    let mut e = done("edit");
    if let Block::Tool { output, .. } = &mut e {
        *output = Some(ToolOutput::ok("edited a.rs").with_display(ToolDisplay::Diff {
            path: "a.rs".into(),
            old: "a\nb\nc\n".into(),
            new: "a\nx\ny\nz\n".into(),
            start_line: 1,
        }));
    }
    assert_eq!(sentence(&[e.clone(), done("read")]), "Made 1 edit +3 −2, read 1 file");
    // a call that returned no counts shows none: nothing is read from the disk
    assert_eq!(sentence(&[done("edit"), done("read")]), "Made 1 edit, read 1 file");
    // a replayed result says it in its text
    let mut r = done("write");
    if let Block::Tool { output, .. } = &mut r {
        *output = Some(ToolOutput::ok("wrote b.rs: +29 −3 lines"));
    }
    assert_eq!(sentence(&[e, r]), "Made 2 edits +32 −5");
}

fn edit_with(id: &str, path: &str, old: &str, new: &str) -> Block {
    let mut e = done("edit");
    if let Block::Tool { output, id: i, .. } = &mut e {
        *i = id.into();
        *output = Some(ToolOutput::ok("edited").with_display(ToolDisplay::Diff {
            path: path.into(),
            old: old.into(),
            new: new.into(),
            start_line: 1,
        }));
    }
    e
}

#[test]
fn a_folded_header_shows_edit_totals_and_drops_them_first_when_narrow() {
    let theme = Theme::dark();
    let q = nexo_core::config::Detail::Full;
    let head = |m: &[Block], w| text(&header_for(m, true, 0, w, &theme, q));
    // 0 edits: no totals
    let none = [done("read"), done("read")];
    for w in [40, 80, 160] {
        assert!(!head(&none, w).contains(" in "), "{}", head(&none, w));
    }
    // 1 edit
    let one = [edit_with("t1", "a.rs", "a\n", "b\nc\n"), done("read")];
    assert!(head(&one, 80).contains(" · +2 −1 a.rs"), "{}", head(&one, 80));
    // 3 edits in 2 files
    let three = [
        edit_with("t2", "a.rs", "a\n", "b\n"),
        edit_with("t3", "a.rs", "a\n", "b\n"),
        edit_with("t4", "b.rs", "", "x\n"),
        done("read"),
    ];
    let t80 = head(&three, 80);
    assert!(t80.contains(" · +3 −2 a.rs, b.rs") && t80.ends_with('▸'), "{t80}");
    assert!(head(&three, 160).contains("+3 −2 a.rs, b.rs"));
    // narrow: the totals go, the sentence's own numbers stay out, the chevron stays
    let t40 = head(&three, 40);
    assert!(!t40.contains("+3 −2") && t40.ends_with('▸'), "{t40}");
    assert!(text(&header_for(&three, true, 0, 80, &theme, nexo_core::config::Detail::Quiet))
        .contains(" · +3 −2 a.rs, b.rs"));
    eprintln!("{t80}\n{}\n{}", head(&one, 80), head(&none, 80));
}

#[test]
fn mcp_calls_read_called_x_n_times() {
    let m = [done("mcp__slack__post"), done("mcp__slack__read"), done("mcp__slack__post"), done("todo")];
    assert_eq!(sentence(&m), "Called slack 3 times, called todo 1 time");
    let m = [done("todo"), call("todo", ToolStatus::Running)];
    assert_eq!(sentence(&m), "Calling todo 2 times…");
}

#[test]
fn elapsed_is_wall_span_not_sum() {
    let t0 = Instant::now() - Duration::from_secs(60);
    let mk = |start: u64, took: u64| {
        let mut b = done("bash");
        if let Block::Tool { started, elapsed_ms, .. } = &mut b {
            *started = Some(t0 + Duration::from_secs(start));
            *elapsed_ms = Some(took * 1000);
        }
        b
    };
    // two parallel calls of 4 s that overlap, then one later: 0..4, 1..5, 6..7
    let m = [mk(0, 4), mk(1, 4), mk(6, 1)];
    assert_eq!(elapsed_ms(&m), Some(7000));
    // none timed (a replay): no clock
    assert_eq!(elapsed_ms(&[done("bash")]), None);
    // running: from the first start to now
    let mut r = mk(0, 1);
    if let Block::Tool { status, elapsed_ms, .. } = &mut r {
        *status = ToolStatus::Running;
        *elapsed_ms = None;
    }
    let e = elapsed_ms(&[mk(0, 1), r]).unwrap();
    assert!((59_000..70_000).contains(&e), "{e}");
}

#[test]
fn failed_count_in_error_colour_never_cut_at_narrow_width() {
    let theme = Theme::dark();
    let m = [done("read"), call("bash", ToolStatus::Failed), done("edit"), call("bash", ToolStatus::Denied)];
    let h = header(&m, true, 0, 80, &theme);
    let t = text(&h);
    assert!(t.starts_with("✓ Read 1 file, ran 2 shell commands, made 1 edit"), "{t}");
    assert!(t.contains(" · 1 failed") && t.contains(" · 1 denied") && t.ends_with('▸'), "{t}");
    let amber = h.spans.iter().find(|s| s.content.contains("1 failed")).unwrap();
    assert_eq!(amber.style.fg, Some(theme.warn), "some failed is a note, not an error");
    for w in [30usize, 40, 50] {
        let t = text(&header(&m, true, 0, w, &theme));
        assert!(width(&t) <= w, "{w}: {t:?} is {}", width(&t));
        assert!((t.contains("failed") || t.contains("✗1")) && (t.contains("1 denied") || t.contains("⊘1")), "{w}: {t}");
    }
}

#[test]
fn edit_chip_cuts_names_then_falls_back_to_a_count() {
    let f = |v: &[&str]| v.iter().map(|s| s.to_string()).collect::<Vec<_>>();
    assert_eq!(edit_chip(3, 2, &f(&["src/a.rs", "b.rs"]), 40), " · +3 −2 a.rs, b.rs");
    let cut = edit_chip(3, 2, &f(&["src/parser_long_name.rs", "src/lexer_long_name.rs"]), 24);
    assert!(cut.starts_with(" · +3 −2 parser_long") && cut.ends_with('…') && width(&cut) <= 24, "{cut}");
    assert_eq!(edit_chip(3, 2, &f(&["src/parser_long_name.rs"]), 18), " · +3 −2 parser_l…");
    assert_eq!(edit_chip(3, 2, &f(&["", "b.rs"]), 40), " · +3 −2 in 2 files");
    assert_eq!(edit_chip(3, 2, &f(&["a.rs"]), 6), "");
}

#[test]
fn a_failed_run_is_named_on_the_folded_line() {
    let theme = Theme::dark();
    let mut bad = call("bash", ToolStatus::Failed);
    if let Block::Tool { summary, .. } = &mut bad {
        *summary = "bash: cargo test -p parser".into();
    }
    let m = [done("read"), bad, done("bash")];
    let t = text(&header(&m, true, 0, 80, &theme));
    assert!(t.contains(" · 1 failed: cargo test -p parser") && t.ends_with('▸'), "{t}");
    for w in [24usize, 40, 50] {
        let t = text(&header(&m, true, 0, w, &theme));
        assert!(width(&t) <= w && (t.contains("failed") || t.contains("✗1")) && t.ends_with('▸'), "{w}: {t}");
    }
}

#[test]
fn one_failure_among_many_keeps_the_good_icon() {
    let theme = Theme::dark();
    let mut m: Vec<Block> = (0..11).map(|_| done("read")).collect();
    m.push(call("bash", ToolStatus::Failed));
    let h = header(&m, true, 0, 80, &theme);
    let t = text(&h);
    assert!(t.starts_with("✓ ") && t.contains(" · 1 failed") && t.ends_with('▸'), "{t}");
    assert_eq!(h.spans[0].style.fg, Some(theme.success));
    let amber = h.spans.iter().find(|s| s.content.contains("1 failed")).unwrap();
    assert_eq!(amber.style.fg, Some(theme.warn));
    let t = text(&header(&m, true, 0, 24, &theme));
    assert!((t.contains(" · 1 failed") || t.contains(" ✗1")) && width(&t) <= 24, "{t}");
}

#[test]
fn a_group_where_every_call_failed_is_the_error() {
    let theme = Theme::dark();
    let m = [call("bash", ToolStatus::Failed), call("read", ToolStatus::Failed)];
    let h = header(&m, true, 0, 80, &theme);
    let t = text(&h);
    assert!(t.starts_with("✗ ") && t.contains(" · 2 failed"), "{t}");
    assert_eq!(h.spans[0].style.fg, Some(theme.error));
    let red = h.spans.iter().find(|s| s.content.contains("2 failed")).unwrap();
    assert_eq!(red.style.fg, Some(theme.error));
    // all denied is the warning, and a failure beside a denial is still no success
    let t = text(&header(&[call("bash", ToolStatus::Denied)], true, 0, 80, &theme));
    assert!(t.starts_with("⊘ ") && t.contains("1 denied"), "{t}");
    let t = text(&header(&[call("bash", ToolStatus::Denied), call("bash", ToolStatus::Failed)], true, 0, 80, &theme));
    assert!(t.starts_with("✗ "), "{t}");
}

#[test]
fn a_live_group_shows_the_description_of_the_call_running_now() {
    let theme = Theme::dark();
    let mut a = running("bash: ssh server docker ps", 5);
    if let Block::Tool { args, .. } = &mut a {
        *args = serde_json::json!({"command": "ssh server docker ps", "description": "Listing containers"});
    }
    let t = text(&header(&[done("bash"), a.clone()], true, 0, 100, &theme));
    assert!(t.contains("· Listing containers") && !t.contains("docker ps"), "{t}");
    let q = text(&header_for(&[a.clone()], true, 0, 100, &theme, nexo_core::config::Detail::Quiet));
    assert!(q.contains("· Listing containers"), "{q}");
    // not yet approved: the real command, never the description
    if let Block::Tool { status, .. } = &mut a {
        *status = ToolStatus::Pending;
    }
    let t = text(&header(&[a], true, 0, 100, &theme));
    assert!(t.contains("docker ps") && !t.contains("Listing"), "{t}");
}

#[test]
fn both_markers_fit_a_very_narrow_pane() {
    let theme = Theme::dark();
    let m = [done("read"), call("bash", ToolStatus::Failed), call("bash", ToolStatus::Denied)];
    for w in [22usize, 24, 26] {
        let t = text(&header(&m, true, 0, w, &theme));
        assert!(width(&t) <= w, "{w}: {t:?}");
        assert!(t.contains("✗1") && t.contains("⊘1") && t.ends_with('▸'), "{w}: {t}");
    }
}

#[test]
fn the_icon_follows_the_state_and_the_chevron_the_fold() {
    let theme = Theme::dark();
    let t = text(&header(&[done("read"), done("read")], false, 0, 60, &theme));
    assert_eq!(t, "✓ Read 2 files ▾");
    let t = text(&header(&[done("read"), call("bash", ToolStatus::Running)], true, 0, 60, &theme));
    assert!(
        t.starts_with(&format!("{} Read 1 file, running", crate::fx::spinner::CALL.on_beat(0, crate::ascii::wanted()))),
        "{t}"
    );
}

fn running(summary: &str, start_ago: u64) -> Block {
    let mut b = call("bash", ToolStatus::Running);
    if let Block::Tool { summary: s, started, .. } = &mut b {
        *s = summary.into();
        *started = Some(Instant::now() - Duration::from_secs(start_ago));
    }
    b
}

#[test]
fn a_live_group_shows_the_call_running_now_dim() {
    let theme = Theme::dark();
    let m = [done("bash"), running("old call", 30), running("ssh server docker ps", 5)];
    let h = header(&m, true, 0, 100, &theme);
    let t = text(&h);
    assert!(t.contains("Running 3 shell commands… · ssh server docker ps  "), "{t}");
    assert!(t.ends_with('▸'), "{t}");
    let dim = h.spans.iter().find(|s| s.content.contains("docker ps")).unwrap();
    assert_eq!(dim.style, theme.dim());
    // open and quiet too
    assert!(text(&header(&m, false, 0, 100, &theme)).contains("· ssh server docker ps"));
    let q = text(&header_for(&m, true, 0, 100, &theme, nexo_core::config::Detail::Quiet));
    assert!(q.contains("· ssh server docker ps"), "{q}");
}

#[test]
fn a_live_group_shows_the_newest_progress_line_dim_under_its_head() {
    let theme = Theme::dark();
    let mut a = running("jobs: waiting for shell job 46 · cargo test · up to 600 s", 5);
    if let Block::Tool { progress, .. } = &mut a {
        *progress = vec!["compiling a".into(), "".into(), "running 12 tests".into()];
    }
    let l = live_tail(&[done("bash"), a.clone()], 60, &theme).unwrap();
    assert_eq!(text(&l), "  ⎿ running 12 tests");
    assert_eq!(l.spans[0].style, theme.dim());
    assert_eq!(text(&live_tail(&[a.clone()], 12, &theme).unwrap()).chars().count(), 12);
    // nothing said yet, or nothing running: no line
    assert!(live_tail(&[running("x", 1)], 60, &theme).is_none());
    if let Block::Tool { status, .. } = &mut a {
        *status = ToolStatus::Done;
    }
    assert!(live_tail(&[a], 60, &theme).is_none());
}

#[test]
fn a_head_over_the_calls_own_row_keeps_only_sentence_spinner_and_time() {
    let theme = Theme::dark();
    let mut a = running("jobs: waiting for shell job 1 · for i in 1 2 3; do echo step $i; done", 3);
    if let Block::Tool { progress, .. } = &mut a {
        *progress = vec!["step 2".into()];
    }
    let m = [a];
    let q = nexo_core::config::Detail::Quiet;
    let tail = |show_call, spend| HeadTail {
        show_call,
        live_headline: false,
        spend,
        icons: nexo_core::config::IconMode::Unicode,
    };
    let own = text(&header_with(&m, true, 0, 100, &theme, q, tail(false, "")));
    assert!(text(&header_with(&m, true, 0, 100, &theme, q, tail(false, " · $0.0391"))).contains("$0.0391 ▸"));
    assert!(!own.contains("waiting for shell job") && !own.contains("step") && own.ends_with('▸'), "{own}");
    assert!(own.contains("3.0s"), "{own}");
    // the row is not drawn (folded away): the head still names the call
    let hidden = text(&header_with(&m, true, 0, 100, &theme, q, tail(true, "")));
    assert!(hidden.contains("waiting for shell job 1"), "{hidden}");
    assert!(live_tail(&m, 60, &theme).is_some());
}

#[test]
fn a_finished_group_is_unchanged() {
    let theme = Theme::dark();
    let m = [done("bash"), done("bash"), done("read")];
    assert_eq!(text(&header(&m, true, 0, 80, &theme)), "✓ Ran 2 shell commands, read 1 file ▸");
}

#[test]
fn a_narrow_width_drops_the_call_before_the_time_and_the_chevron() {
    let theme = Theme::dark();
    let mut a = running("ssh server docker ps --format json", 400);
    if let Block::Tool { summary, .. } = &mut a {
        summary.push_str(" and more");
    }
    let m = [a];
    let full = text(&header(&m, true, 0, 200, &theme));
    let base = full.split(" · ").next().unwrap().to_string();
    for w in 20..90usize {
        let t = text(&header(&m, true, 0, w, &theme));
        assert!(width(&t) <= w, "{w}: {t:?}");
        if !t.contains(" · ") {
            assert!(t.ends_with('▸'), "{w}: {t}");
        }
        if t.contains("docker") {
            assert!(t.contains(&base) && t.contains("6m4") && t.ends_with('▸'), "{w}: {t}");
        }
    }
    // some width keeps the time and chevron with the call already gone
    let t = text(&header(&m, true, 0, 40, &theme));
    assert!(!t.contains("ssh") && t.contains("6m4") && t.ends_with('▸'), "{t}");
}

#[test]
fn a_multi_line_summary_shows_its_first_line_only() {
    let theme = Theme::dark();
    let t = text(&header(&[running("echo one\necho two", 3)], true, 0, 100, &theme));
    assert!(t.contains("· echo one") && !t.contains("two"), "{t}");
}

fn fg_of_chevron(l: &Line<'_>) -> Option<ratatui::style::Color> {
    l.spans.last().and_then(|s| s.style.fg)
}

#[test]
fn a_running_folded_group_breathes_between_dim_and_normal_and_keeps_its_width() {
    let theme = Theme::dark();
    let m = [done("read"), call("bash", ToolStatus::Running)];
    let mut seen = std::collections::BTreeSet::new();
    for w in [40usize, 80, 160] {
        let base = header(&m, true, 0, w, &theme);
        for beat in 0..BREATH_BEATS {
            let mut l = base.clone();
            breathe(&mut l, beat, &theme);
            assert_eq!(text(&l), text(&base), "{w}/{beat}: the text never moves");
            seen.insert(format!("{:?}", fg_of_chevron(&l)));
        }
    }
    assert!(seen.len() > 3, "the header colour differs across phases: {seen:?}");
    let mut a = header(&m, true, 0, 80, &theme);
    breathe(&mut a, 0, &theme);
    assert_eq!(fg_of_chevron(&a), Some(theme.dim), "at rest it is dim");
    let mut b = header(&m, true, 0, 80, &theme);
    breathe(&mut b, BREATH_BEATS / 2, &theme);
    assert_eq!(fg_of_chevron(&b), Some(theme.fg), "at the top of the breath it is normal");
}

#[test]
fn a_mono_theme_does_not_breathe() {
    let mut theme = Theme::dark();
    theme.mono = true;
    let m = [call("bash", ToolStatus::Running)];
    let base = header(&m, true, 0, 80, &theme);
    let mut l = base.clone();
    breathe(&mut l, 5, &theme);
    assert_eq!(l, base);
}

#[test]
fn a_finished_or_failed_folded_group_shows_its_mark_and_failures_at_every_width() {
    let theme = Theme::dark();
    let done_g = header(&[done("read"), done("bash")], true, 0, 80, &theme);
    assert!(text(&done_g).starts_with("✓ "), "{}", text(&done_g));
    let m = [done("read"), call("bash", ToolStatus::Failed)];
    for w in [40usize, 80, 160] {
        let t = text(&header(&m, true, 0, w, &theme));
        assert!(t.contains("1 failed") || t.contains("✗1"), "{w}: {t}");
        assert!(t.ends_with('▸'), "{w}: {t}");
    }
}

#[test]
fn a_folded_group_during_the_turn_leads_with_the_icon_of_its_last_call() {
    use nexo_core::config::IconMode as M;
    let theme = Theme::dark();
    let bash = |args: serde_json::Value| Block::Tool {
        id: "c".into(),
        name: "bash".into(),
        summary: format!("bash: {}", args["command"].as_str().unwrap()),
        args,
        status: ToolStatus::Done,
        progress: vec![],
        output: None,
        started: None,
        elapsed_ms: None,
        folded: true,
    };
    let head = |m: &[Block], icons| {
        let tail = HeadTail { show_call: true, live_headline: true, spend: "", icons };
        text(&header_with(m, true, 0, 100, &theme, nexo_core::config::Detail::Full, tail))
    };
    let cmd = [done("read"), bash(serde_json::json!({"command": "python3 tool.py"}))];
    // the same lead as the call's own folded row
    assert!(head(&cmd, M::Nerd).starts_with("\u{e73c} tool.py"), "{}", head(&cmd, M::Nerd));
    assert!(head(&cmd, M::Unicode).starts_with("▸ python3 tool.py"), "{}", head(&cmd, M::Unicode));
    assert!(head(&cmd, M::Ascii).starts_with("> python3 tool.py"), "{}", head(&cmd, M::Ascii));
    // a description is not a command: the shell icon, the words untouched
    let said = [done("read"), bash(serde_json::json!({"command": "python3 tool.py", "description": "Run the tool"}))];
    assert!(head(&said, M::Nerd).starts_with("\u{f489} Run the tool"), "{}", head(&said, M::Nerd));
}
