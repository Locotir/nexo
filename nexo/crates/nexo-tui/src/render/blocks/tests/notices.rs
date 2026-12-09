use super::*;

#[test]
fn goal_signal_is_hidden() {
    use nexo_core::agent::GoalSignalKind;
    for (input, body, kind, note) in [
        ("All set.\n\nGOAL DONE\n", "All set.", GoalSignalKind::Done, None),
        ("Waiting on you.\n**GOAL WAIT**", "Waiting on you.", GoalSignalKind::Wait, None),
        ("GOAL WAIT: falta el código\nSee you.", "See you.", GoalSignalKind::Wait, Some("falta el código")),
        ("GOAL DONE — all tests pass", "", GoalSignalKind::Done, Some("all tests pass")),
    ] {
        let (actual, signal) = goal_signal(input, false);
        assert_eq!(actual, body);
        let signal = signal.unwrap();
        assert_eq!(signal.kind, kind);
        assert_eq!(signal.note, note);
    }
    assert_eq!(goal_signal("text\nGOAL W", true).0, "text");
    assert_eq!(goal_signal("text\nGOAL W", false).0, "text\nGOAL W");
    let hedge = "GOAL DONE once the build passes";
    assert_eq!(goal_signal(hedge, false), (hedge.to_string(), None));
}

#[test]
fn goal_badge_shows_note_without_machine_marker() {
    let b = Block::Assistant {
        text: "Please enter the code.\nGOAL WAIT: falta el código\nThank you.".into(),
        streaming: false,
        at: None,
        started: None,
        took_ms: None,
    };
    let rendered = texts(&b.render(80, &Theme::nexo(), opts())).join(" ");
    assert!(rendered.contains("waiting for you · falta el código"), "{rendered}");
    assert!(rendered.contains("Thank you."), "{rendered}");
    assert!(!rendered.contains("GOAL WAIT"), "{rendered}");
}

#[test]
fn goal_pause_acknowledgements_are_dim_but_warnings_keep_their_color() {
    let theme = Theme::nexo();
    let text = "the goal is already paused · /goal resume goes on";
    for cols in [24, 80] {
        // the icon and the label say it is the goal's; the words after them stay dim
        let b = Block::Notice { level: Level::Info, text: text.into() };
        let rows = b.render(cols, &theme, opts());
        assert!(texts(&rows).join(" ").contains("/goal resume"));
        assert!(texts(&rows)[0].starts_with("◎ goal  "), "{:?}", texts(&rows));
        let spans: Vec<&Span> = rows.iter().flat_map(|l| &l.spans).filter(|s| !s.content.trim().is_empty()).collect();
        assert_eq!((spans[0].style, spans[1].style), (theme.style(theme.accent), theme.bold(theme.accent)));
        assert!(spans[2..].iter().all(|s| s.style.fg == Some(theme.dim)));
        // a warning: its colour on the icon and the label, its words in the text colour
        let b = Block::Notice { level: Level::Warn, text: text.into() };
        let rows = b.render(cols, &theme, opts());
        assert!(texts(&rows)[0].starts_with("▲ goal  "), "{:?}", texts(&rows));
        let spans: Vec<&Span> = rows.iter().flat_map(|l| &l.spans).filter(|s| !s.content.trim().is_empty()).collect();
        assert_eq!((spans[0].style, spans[1].style), (theme.style(theme.warn), theme.bold(theme.warn)));
        assert!(spans[2..].iter().all(|s| s.style.fg == Some(theme.fg) || s.content.trim() == "·"));
    }
}

#[test]
fn clocks_grow_into_minutes_and_hours() {
    let cases = [
        (0, "0s"),
        (59, "59s"),
        (60, "1m00s"),
        (185, "3m05s"),
        (3599, "59m59s"),
        (3600, "1h00m"),
        (3720, "1h02m"),
        (90_061, "25h01m"),
    ];
    for (s, want) in cases {
        assert_eq!(fmt_secs(s), want, "{s} s");
    }
    assert_eq!(fmt_ms(450), "450ms");
    assert_eq!(fmt_ms(12_340), "12.3s");
    assert_eq!(fmt_ms(185_000), "3m05s");
    assert_eq!(fmt_ms(5_400_000), "1h30m");
}

const CURATOR_NOTICE: &str = "the curator kept the view at 7.4k tokens (history 14.9k)";

/// The notice as the transcript paints it at `cols` columns, one string per row.

#[test]
fn the_compaction_notice_does_not_name_the_curator_at_80x24() {
    let rows = notice_rows(CURATOR_NOTICE, 78);
    assert_eq!(rows, ["◇ context trimmed to 7.4k tokens (history 14.9k)"]);
}

#[test]
fn the_compaction_notice_does_not_name_the_curator_at_40x12() {
    let rows = notice_rows(CURATOR_NOTICE, 38);
    assert!(rows.len() > 1 && rows.iter().all(|r| !r.contains("curator") && width(r) <= 38), "{rows:?}");
    assert_eq!(rows[0], "◇ context trimmed to 7.4k tokens");
    assert_eq!(rows.join(" ").replace("   ", " "), "◇ context trimmed to 7.4k tokens (history 14.9k)");
    // other notices pass through untouched
    assert_eq!(notice_rows("hello", 38), ["◇ hello"]);
}

#[test]
fn the_usage_line_never_cuts_a_figure_in_a_narrow_pane() {
    let usage = nexo_core::stream::Usage { input: 1800, output: 412, cache_read: 12300, ..Default::default() };
    let b = Block::Usage {
        usage,
        cost_usd: 0.0042,
        elapsed_ms: 14300,
        tally: Default::default(),
        plan: false,
        folded: true,
    };
    // the line drops its least useful pieces first and stays on one row
    let rows = texts(&b.render(28, &Theme::dark(), opts()));
    assert!(rows.len() == 1 && width(&rows[0]) <= 28, "{rows:?}");
    assert!(rows[0].contains("14.3s") && rows[0].contains('↑') && rows[0].contains('↓'), "{rows:?}");
    // under its shortest form it wraps instead of cutting the last figure
    let rows = texts(&b.render(16, &Theme::dark(), opts()));
    assert!(rows.len() > 1 && rows.iter().all(|r| width(r) <= 16), "{rows:?}");
    let all = rows.join(" ");
    assert!(all.contains("14.3s") && all.contains("412"), "{rows:?}");
}
