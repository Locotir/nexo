use super::*;

#[test]
fn a_file_is_one_entry_however_its_path_is_spelled() {
    let d = tempfile::tempdir().unwrap();
    std::fs::create_dir(d.path().join("sub")).unwrap();
    let p = d.path().join("a.txt");
    std::fs::write(&p, "one\n").unwrap();
    // the path a tool call builds (not canonical) and the one a named file resolves to (canonical)
    let spelled = d.path().join("sub").join("..").join("a.txt");
    let real = p.canonicalize().unwrap();
    let mut r = Reads::default();
    r.after_change(&spelled, "w1", true);
    r.note_view(&[result("w1", "wrote a.txt")]);
    assert!(r.met_unchanged(&real));
    assert!(r.held_whole(&real, b"one\n", false).is_some_and(|how| how.contains("call w1")));
    assert!(r.held_whole(&spelled, b"one\n", false).is_some());
}

#[test]
fn a_file_read_only_in_part_is_not_met_whole() {
    let d = tempfile::tempdir().unwrap();
    let p = d.path().join("a.txt");
    std::fs::write(&p, "one\ntwo\nthree\nfour\n").unwrap();
    let mut r = Reads::default();
    r.after_read(&p, "a.txt", Some(1), 1, "c1", usize::MAX);
    assert!(!r.met_unchanged(&p), "the model saw 1 line of 4");
}

pub(super) fn result(id: &str, text: &str) -> Message {
    Message::tool_results(vec![Part::ToolResult {
        call_id: id.into(),
        name: Some("read".into()),
        content: vec![Part::text(text)],
        is_error: false,
    }])
}

#[test]
fn a_second_read_of_an_unchanged_file_in_view_gets_a_note_once() {
    let d = tempfile::tempdir().unwrap();
    let p = d.path().join("a.txt");
    std::fs::write(&p, "one\ntwo\nthree\n").unwrap();
    let mut r = Reads::default();
    assert!(r.after_read(&p, "a.txt", None, 2000, "c1", usize::MAX).is_none());
    r.note_view(&[result("c1", "     1│ one")]);
    let note = r.after_read(&p, "a.txt", Some(2), 1, "c2", usize::MAX).unwrap();
    assert!(note.contains("not repeated"), "{note}");
    // asked again right after the note: the model wants the lines
    assert!(r.after_read(&p, "a.txt", None, 2000, "c3", usize::MAX).is_none());
}

#[test]
fn a_changed_file_or_one_out_of_view_is_read_in_full() {
    let d = tempfile::tempdir().unwrap();
    let p = d.path().join("a.txt");
    std::fs::write(&p, "one\ntwo\n").unwrap();
    let mut r = Reads::default();
    r.after_read(&p, "a.txt", None, 2000, "c1", usize::MAX);
    // the curator left the result out
    r.note_view(&[result("c1", "[curator] read output omitted as no longer needed")]);
    assert!(r.after_read(&p, "a.txt", None, 2000, "c2", usize::MAX).is_none());
    // source code mentioning "[curator]" inline (e.g. numbered read lines) is NOT an omission
    r.note_view(&[result("c2", "     1│ const OMITTED: &str = \"[curator]\";\n     2│ two")]);
    assert!(r.after_read(&p, "a.txt", None, 2000, "c2b", usize::MAX).is_some());
    r.note_view(&[result("c2", "     1│ one")]);
    std::fs::write(&p, "one\nTWO\n").unwrap();
    assert!(r.after_read(&p, "a.txt", None, 2000, "c3", usize::MAX).is_none());
}

#[test]
fn a_part_does_not_cover_more_lines() {
    let d = tempfile::tempdir().unwrap();
    let p = d.path().join("a.txt");
    std::fs::write(&p, "1\n2\n3\n4\n").unwrap();
    let mut r = Reads::default();
    r.after_read(&p, "a.txt", Some(1), 2, "c1", usize::MAX);
    r.note_view(&[result("c1", "x")]);
    assert!(r.after_read(&p, "a.txt", None, 2000, "c2", usize::MAX).is_none());
}

#[test]
fn an_attached_file_counts_as_read() {
    let d = tempfile::tempdir().unwrap();
    let p = d.path().join("a.txt");
    std::fs::write(&p, "one\n").unwrap();
    let mut r = Reads::default();
    let header = attached_header("a.txt");
    r.attached(p.clone(), b"one\n", header.clone());
    r.note_view(&[Message::user(format!("look\n\n{header}\n```txt\none\n```"))]);
    let note = r.after_read(&p, "a.txt", None, 2000, "c1", usize::MAX).unwrap();
    assert!(note.contains("attached"), "{note}");
}

#[test]
fn an_attachment_counts_as_shown_only_while_unchanged_and_in_view() {
    let d = tempfile::tempdir().unwrap();
    let p = d.path().join("a.txt");
    std::fs::write(&p, "one\n").unwrap();
    let mut r = Reads::default();
    let header = included_header("a.txt");
    assert!(!r.shown_unchanged(&p, b"one\n"), "never attached");
    r.attached(p.clone(), b"one\n", header.clone());
    // just attached: the next request carries it
    assert!(r.shown_unchanged(&p, b"one\n"));
    r.note_view(&[Message::user(format!("{header}\n```txt\none\n```"))]);
    assert!(r.shown_unchanged(&p, b"one\n"));
    // the file is not what the copy says
    assert!(!r.shown_unchanged(&p, b"two\n"));
    // a cut left the header out of the view
    r.note_view(&[Message::user("something else".to_string())]);
    assert!(!r.shown_unchanged(&p, b"one\n"));
    // an edit of the file leaves the result of the call, which is not an attachment
    r.note_view(&[Message::user(format!("{header}\n```txt\none\n```")), result("e1", "edited")]);
    std::fs::write(&p, "newer\n").unwrap();
    r.after_change(&p, "e1", false);
    assert!(!r.shown_unchanged(&p, b"newer\n"));
}

#[test]
fn a_whole_read_after_an_edit_counts_as_shown_and_the_edit_result_does_not() {
    let d = tempfile::tempdir().unwrap();
    let p = d.path().join("long.txt");
    let old: String = (1..=100).map(|n| format!("line {n}\n")).collect();
    std::fs::write(&p, &old).unwrap();
    let mut r = Reads::default();
    r.attached(p.clone(), old.as_bytes(), included_header("long.txt"));
    let new = old.replace("line 5\n", "line five\n");
    std::fs::write(&p, &new).unwrap();
    r.after_change(&p, "e1", false);
    r.note_view(&[result("e1", "edited")]);
    assert!(!r.shown_unchanged(&p, new.as_bytes()), "the result of an edit is not the file");
    assert!(r.after_read(&p, "long.txt", None, 2000, "c2", usize::MAX).is_none());
    r.note_view(&[result("e1", "edited"), result("c2", "     1│ line 1")]);
    assert!(r.shown_unchanged(&p, new.as_bytes()), "a whole read of it is in view");
    r.note_view(&[result("e1", "edited")]);
    assert!(!r.shown_unchanged(&p, new.as_bytes()), "a cut left the read out");
}

#[test]
fn a_file_nexo_included_counts_as_read_and_is_not_called_attached() {
    let d = tempfile::tempdir().unwrap();
    let p = d.path().join("a.txt");
    std::fs::write(&p, "one\n").unwrap();
    let mut r = Reads::default();
    let header = included_header("a.txt");
    assert_ne!(header, attached_header("a.txt"));
    assert!(!header.starts_with('@'), "{header}");
    r.attached(p.clone(), b"one\n", header.clone());
    assert!(r.met_unchanged(&p));
    r.note_view(&[Message::user(format!("[project at the start of this request]\n{header}\n```txt\none\n```"))]);
    let note = r.after_read(&p, "a.txt", None, 2000, "c1", usize::MAX).unwrap();
    assert!(note.contains("nexo included it in full") && !note.contains("attached"), "{note}");
}

#[test]
fn parts_read_in_several_calls_together_cover_a_range() {
    let d = tempfile::tempdir().unwrap();
    let p = d.path().join("a.txt");
    std::fs::write(&p, (1..=30).map(|i| format!("{i}\n")).collect::<String>()).unwrap();
    let mut r = Reads::default();
    assert!(r.after_lines(&p, "a.txt", Span::From(1, Some(12)), "c1", usize::MAX).is_none());
    assert!(r.after_lines(&p, "a.txt", Span::From(10, Some(30)), "c2", usize::MAX).is_none());
    r.note_view(&[result("c1", "x"), result("c2", "y")]);
    let note = r.after_lines(&p, "a.txt", Span::From(5, Some(20)), "c3", usize::MAX).unwrap();
    assert!(note.contains("lines 5-20") && note.contains("1-12, 10-30"), "{note}");
    // the last lines, already seen
    r.note_view(&[result("c1", "x"), result("c2", "y")]);
    assert!(r.after_lines(&p, "a.txt", Span::Last(5), "c4", usize::MAX).is_none(), "one note, then the lines");
    r.note_view(&[result("c1", "x"), result("c2", "y"), result("c4", "z")]);
    assert!(r.after_lines(&p, "a.txt", Span::Last(5), "c5", usize::MAX).is_some());
    // one of the two parts out of view: the lines come in full
    r.note_view(&[result("c2", "y")]);
    assert!(r.after_lines(&p, "a.txt", Span::From(5, Some(20)), "c6", usize::MAX).is_none());
}

#[test]
fn an_output_cut_short_does_not_count_as_holding_the_lines() {
    let d = tempfile::tempdir().unwrap();
    let p = d.path().join("a.log");
    let body: String = (1..=300).map(|i| format!("line {i} {}\n", "x".repeat(100))).collect();
    std::fs::write(&p, &body).unwrap();
    let mut r = Reads::default();
    // the tool kept the head and the tail of the output only
    assert!(r.after_lines(&p, "a.log", Span::From(1, None), "c1", 3_000).is_none());
    r.note_view(&[result("c1", "head … [characters omitted] … tail")]);
    assert!(r.after_lines(&p, "a.log", Span::From(150, Some(160)), "c2", 2_000).is_none(), "lines never sent");
    // a whole output does
    r.note_view(&[result("c2", "lines 150-160")]);
    assert!(r.after_lines(&p, "a.log", Span::From(152, Some(155)), "c3", 500).is_some());
}

#[test]
fn numbered_lines_do_not_hide_a_cut() {
    let d = tempfile::tempdir().unwrap();
    let p = d.path().join("a.rs");
    let body: String = (1..=900).map(|i| format!("let value_{i:04} = compute({i});\n")).collect();
    std::fs::write(&p, &body).unwrap();
    // `cat -n`: about 7 more characters a line, capped in the middle by the shell tool
    let numbered: String = body.lines().enumerate().map(|(i, l)| format!("{:>6}\t{l}\n", i + 1)).collect();
    let n = numbered.chars().count();
    assert!(n > 31_000 && body.chars().count() < 30_000, "{n}");
    let head: String = numbered.chars().take(15_000).collect();
    let tail: String = numbered.chars().skip(n - 15_000).collect();
    let capped = format!("{head}\n… [{} characters omitted] …\n\n{tail}", n - 30_000);
    let mut r = Reads::default();
    let out = ToolOutput::ok(capped);
    assert!(r.after_lines(&p, "a.rs", Span::From(1, None), "c1", printed(&out)).is_none());
    r.note_view(&[result("c1", "numbered lines")]);
    assert!(r.after_lines(&p, "a.rs", Span::From(400, Some(450)), "c2", 2_000).is_none(), "lines never sent");
    // a `read` whose long line was cut: its numbers do not make up for it
    let q = d.path().join("b.txt");
    std::fs::write(&q, format!("short\n{}\n", "y".repeat(2_005))).unwrap();
    let shown = format!("     1│ short\n     2│ {}…\n", "y".repeat(1_999));
    let text = format!("short\n{}…\n", "y".repeat(1_999));
    let out = ToolOutput::ok(shown).with_display(ToolDisplay::File { path: "b.txt".into(), text, start_line: 1 });
    assert!(r.after_read(&q, "b.txt", None, 2000, "c3", printed(&out)).is_none());
    r.note_view(&[result("c3", "the read")]);
    assert!(r.after_read(&q, "b.txt", None, 2000, "c4", 10_000).is_none(), "the long line was never sent whole");
}

#[test]
fn shell_commands_that_only_print_a_file_are_read() {
    let p = |s: &str| shell_print(s);
    assert_eq!(
        p("cd material; sed -n 60,150p assembly-A.txt"),
        Some(("material/assembly-A.txt".into(), Span::From(60, Some(150))))
    );
    assert_eq!(p("sed -n '7p' a.rs"), Some(("a.rs".into(), Span::From(7, Some(7)))));
    assert_eq!(p("cat -n src/app.ts"), Some(("src/app.ts".into(), Span::From(1, None))));
    assert_eq!(p("cd data && head -n 50 sales.csv"), Some(("data/sales.csv".into(), Span::From(1, Some(50)))));
    assert_eq!(p("head -20 x.log"), Some(("x.log".into(), Span::From(1, Some(20)))));
    assert_eq!(p("tail -n +40 x.log"), Some(("x.log".into(), Span::From(40, None))));
    assert_eq!(p("tail -5 x.log"), Some(("x.log".into(), Span::Last(5))));
    // anything more than printing: not a read
    for cmd in [
        "cat a.txt | grep x",
        "sed -n 1,5p a.txt > b.txt",
        "cat *.txt",
        "cat a.txt b.txt",
        "sed -i 1,5d a.txt",
        "rm a.txt; cat b.txt",
        "cat $HOME/a",
        "sleep 1 & cat a.txt",
        "sed -n '/x/p' a.txt",
        "cat 'my file.txt'",
    ] {
        assert_eq!(p(cmd), None, "{cmd}");
    }
}

/// Two files in a temp dir: `a.txt` with five lines, `b.txt` with four.
fn two_files() -> (tempfile::TempDir, String, String) {
    let d = tempfile::tempdir().unwrap();
    let a: String = (1..=5).map(|i| format!("alpha {i}\n")).collect();
    let b: String = (1..=4).map(|i| format!("beta {i}\n")).collect();
    std::fs::write(d.path().join("a.txt"), &a).unwrap();
    std::fs::write(d.path().join("b.txt"), &b).unwrap();
    (d, a, b)
}

#[test]
fn two_repeated_prints_chained_with_an_echo_each_get_a_note_and_the_echo_stays() {
    let (d, a, b) = two_files();
    let cmd = "cat a.txt; echo ----; cat b.txt";
    let out = format!("{a}----\n{b}");
    let mut r = Reads::default();
    assert!(r.after_chain(d.path(), cmd, &out, "c1").is_none(), "first time: nothing is repeated");
    r.note_view(&[result("c1", &out)]);
    let sent = r.after_chain(d.path(), cmd, &out, "c2").unwrap();
    assert_eq!(sent.matches("not repeated").count(), 2, "{sent}");
    assert!(sent.contains("a.txt: unchanged since shown above (5 lines)"), "{sent}");
    assert!(sent.contains("b.txt: unchanged since shown above (4 lines)"), "{sent}");
    assert!(sent.contains("\n----\n") && !sent.contains("alpha") && !sent.contains("beta"), "{sent}");
}

#[test]
fn a_print_chained_with_a_grep_gets_a_note_and_the_grep_output_is_untouched() {
    let (d, a, _) = two_files();
    let cmd = "sed -n 2,4p a.txt && grep -n beta b.txt";
    let out = "alpha 2\nalpha 3\nalpha 4\n1:beta 1\n2:beta 2\n[exit code 0]";
    let mut r = Reads::default();
    assert!(r.after_lines(&d.path().join("a.txt"), "a.txt", Span::From(1, None), "c1", a.len()).is_none());
    r.note_view(&[result("c1", &a)]);
    let sent = r.after_chain(d.path(), cmd, out, "c2").unwrap();
    assert!(sent.starts_with("a.txt: unchanged since shown above (3 lines)"), "{sent}");
    assert!(sent.ends_with("\n1:beta 1\n2:beta 2\n[exit code 0]"), "{sent}");
    // a grep that found nothing ends the command with an error; the print is still what it is
    let failed = "alpha 2\nalpha 3\nalpha 4\n[exit code 1]";
    let mut r = Reads::default();
    assert!(r.after_lines(&d.path().join("a.txt"), "a.txt", Span::From(1, None), "c1", a.len()).is_none());
    r.note_view(&[result("c1", &a)]);
    let cmd = "sed -n 2,4p a.txt; grep nope b.txt";
    let sent = r.after_chain(d.path(), cmd, failed, "c3").unwrap();
    assert!(sent.contains("not repeated") && sent.ends_with("\n[exit code 1]"), "{sent}");
}

#[test]
fn a_print_after_a_sed_in_place_of_the_same_file_in_the_command_gets_no_note() {
    let (d, a, _) = two_files();
    let p = d.path().join("a.txt");
    let mut r = Reads::default();
    assert!(r.after_lines(&p, "a.txt", Span::From(1, None), "c1", a.len()).is_none());
    r.note_view(&[result("c1", &a)]);
    // what `sed -i s/alpha/gamma/ a.txt; cat a.txt` leaves behind
    let after = a.replace("alpha", "gamma");
    std::fs::write(&p, &after).unwrap();
    assert!(r.after_chain(d.path(), "sed -i s/alpha/gamma/ a.txt; cat a.txt", &after, "c2").is_none());
    // a print before the change shows what the file held then, which is not what it holds now
    let now = after.replace("gamma", "delta");
    std::fs::write(&p, &now).unwrap();
    assert!(r.after_chain(d.path(), "cat a.txt; sed -i s/gamma/delta/ a.txt", &after, "c3").is_none());
}

#[test]
fn a_semicolon_inside_quotes_is_not_a_split_point() {
    let one = |cmd: &str| shell_chain(cmd).unwrap();
    assert_eq!(
        one("echo 'x; cat a.txt'; cat b.txt"),
        vec![Print { path: "b.txt".into(), span: Span::From(1, None), numbered: false }]
    );
    assert_eq!(one("echo \"cat a.txt && cat c.txt\" ; sed -n 3,4p b.txt").len(), 1);
    // the quoted text alone holds no print
    assert!(shell_chain("echo 'cat a.txt; cat b.txt'").is_none());
    // `cd` carries to the prints after it, and only to those
    assert_eq!(
        one("cat top.txt; cd sub && head -n 3 x.log"),
        vec![
            Print { path: "top.txt".into(), span: Span::From(1, None), numbered: false },
            Print { path: "sub/x.log".into(), span: Span::From(1, Some(3)), numbered: false },
        ]
    );
}

#[test]
fn what_the_scan_cannot_follow_is_left_as_it_is_today() {
    for cmd in [
        "cat a.txt; echo $(date)",
        "cat a.txt; echo `date`",
        "cat a.txt; cat <<EOF\nx\nEOF",
        "cat a.txt; cat <<EOF",
        "cat a.txt\ncat b.txt",
        "cat a.txt || echo none",
        "cat a.txt; (cd x; ls)",
        "cat a.txt; { ls; }",
        "sleep 1 & cat a.txt",
        "cat a.txt; echo \"$(date)\"",
        "cat a.txt; echo 'open",
    ] {
        assert!(shell_chain(cmd).is_none(), "{cmd}");
    }
    let (d, a, b) = two_files();
    let cmd = "cat a.txt; echo $(date); cat b.txt";
    let out = format!("{a}now\n{b}");
    let mut r = Reads::default();
    assert!(r.after_chain(d.path(), cmd, &out, "c1").is_none());
    r.note_view(&[result("c1", &out)]);
    assert!(r.after_chain(d.path(), cmd, &out, "c2").is_none());
}

#[test]
fn one_repeated_and_one_new_print_give_one_note_and_the_new_lines_are_remembered() {
    let (d, a, b) = two_files();
    let mut r = Reads::default();
    let first = format!("{a}[exit code 0]");
    assert!(r.after_chain(d.path(), "cat a.txt; true", &first, "c1").is_none());
    r.note_view(&[result("c1", &first)]);
    let cmd = "cat a.txt; echo ----; cat b.txt";
    let out = format!("{a}----\n{b}");
    let sent = r.after_chain(d.path(), cmd, &out, "c2").unwrap();
    assert_eq!(sent.matches("not repeated").count(), 1, "{sent}");
    assert!(sent.contains("a.txt: unchanged") && sent.ends_with(&format!("----\n{b}")), "{sent}");
    // the lines of b.txt went to the model, so a later single print of them gets the note
    r.note_view(&[result("c1", &first), result("c2", &sent)]);
    let note = r.after_lines(&d.path().join("b.txt"), "b.txt", Span::From(2, Some(3)), "c3", 100).unwrap();
    assert!(note.contains("b.txt: unchanged since shown above (2 lines)"), "{note}");
}

#[test]
fn a_numbered_print_inside_a_chain_is_matched_with_its_numbers() {
    let (d, a, _) = two_files();
    let numbered: String = a.lines().enumerate().map(|(i, l)| format!("{:>6}\t{l}\n", i + 1)).collect();
    let cmd = "cat -n a.txt; git status --short";
    let out = format!("{numbered}?? new.rs\n");
    let mut r = Reads::default();
    assert!(r.after_chain(d.path(), cmd, &out, "c1").is_none());
    r.note_view(&[result("c1", &out)]);
    let sent = r.after_chain(d.path(), cmd, &out, "c2").unwrap();
    assert!(sent.starts_with("a.txt: unchanged since shown above (5 lines)"), "{sent}");
    assert!(sent.ends_with("\n?? new.rs\n") && !sent.contains("alpha"), "{sent}");
    // the same lines without numbers are not what `cat -n` printed
    assert!(r.after_chain(d.path(), cmd, &format!("{a}?? new.rs\n"), "c3").is_none());
}

#[test]
fn a_print_cut_short_or_followed_by_other_text_on_its_last_line_is_left_as_it_is() {
    let (d, a, _) = two_files();
    let cmd = "cat a.txt; echo end";
    let mut r = Reads::default();
    let out = format!("{a}end\n");
    assert!(r.after_chain(d.path(), cmd, &out, "c1").is_none());
    r.note_view(&[result("c1", &out)]);
    // the output lost its middle: no piece of it is found whole
    let cut = "alpha 1\nalpha 2\n… [30 characters omitted] …\n\nalpha 5\nend\n";
    assert!(r.after_chain(d.path(), cmd, cut, "c2").is_none());
    // a file with no final newline, whose last line runs into the next output
    std::fs::write(d.path().join("c.txt"), "x\ny").unwrap();
    assert!(r.after_chain(d.path(), "cat c.txt; echo end", "x\nyend\n", "c3").is_none());
}

#[test]
fn a_print_whose_lines_another_command_wrote_too_is_not_guessed_at() {
    let (d, a, _) = two_files();
    // plain grep on one file writes the same line `sed -n 2p` does, and comes first
    let cmd = "grep alpha a.txt; sed -n 2p a.txt";
    let out = format!("{a}alpha 2\n");
    let mut r = Reads::default();
    assert!(r.after_lines(&d.path().join("a.txt"), "a.txt", Span::From(2, Some(2)), "c1", 8).is_none());
    r.note_view(&[result("c1", "alpha 2\n")]);
    assert!(r.after_chain(d.path(), cmd, &out, "c2").is_none(), "two places, one print: no note anywhere");
    // the same print twice finds its two places in order, and a third copy from an echo spoils both
    let twice = "sed -n 2p a.txt; echo x; sed -n 2p a.txt";
    let sent = r.after_chain(d.path(), twice, "alpha 2\nx\nalpha 2\n", "c3").unwrap();
    assert_eq!(sent.matches("not repeated").count(), 2, "each of the two prints finds its own place: {sent}");
    assert!(r.after_chain(d.path(), twice, "alpha 2\nx\nalpha 2\nalpha 2\n", "c4").is_none());
}

#[test]
fn a_print_under_a_loop_a_branch_or_a_comment_is_not_followed() {
    for cmd in [
        "for i in 1 2; do sed -n 2p a.txt; done; cat b.txt",
        "if grep -q alpha a.txt; then sed -n 2p a.txt; fi; cat b.txt",
        "while false; do cat a.txt; done; cat b.txt",
        "cat b.txt; # sed -n 2p a.txt",
        "cat b.txt; cat a.txt # kept out",
    ] {
        assert!(shell_chain(cmd).is_none(), "{cmd}");
    }
    assert!(shell_chain("cat b.txt; sed -n 2p a.txt").is_some());
}

#[test]
fn a_device_a_directory_or_a_huge_file_is_never_read_for_a_print() {
    let d = tempfile::tempdir().unwrap();
    assert!(read_regular(Path::new("/dev/zero")).is_none());
    assert!(read_regular(d.path()).is_none());
    let big = d.path().join("big.bin");
    std::fs::write(&big, vec![b'x'; (MAX_FILE + 1) as usize]).unwrap();
    assert!(read_regular(&big).is_none());
    std::fs::write(d.path().join("ok.txt"), "one\n").unwrap();
    assert_eq!(read_regular(&d.path().join("ok.txt")).unwrap(), b"one\n");
    // the chain skips the device and goes on with the rest
    let mut r = Reads::default();
    assert!(r.after_chain(d.path(), "head -n 3 /dev/zero; cat ok.txt", "\0\0\none\n", "c1").is_none());
    assert!(r.after_lines(Path::new("/dev/zero"), "/dev/zero", Span::From(1, Some(3)), "c2", 3).is_none());
}

#[test]
fn a_result_with_a_note_among_other_output_is_not_a_read_stub() {
    let (d, a, _) = two_files();
    let cmd = "cat a.txt; grep -n beta b.txt";
    let out = format!("{a}1:beta 1\n");
    let mut r = Reads::default();
    assert!(r.after_chain(d.path(), cmd, &out, "c1").is_none());
    r.note_view(&[result("c1", &out)]);
    let sent = r.after_chain(d.path(), cmd, &out, "c2").unwrap();
    assert!(sent.contains("not repeated") && sent.ends_with("1:beta 1\n"), "{sent}");
    assert!(!is_unchanged_note(&sent), "the grep lines are content the curator must keep");
    // a note alone, or notes alone one per line, are stubs
    let (first, second) = sent.split_once('\n').unwrap();
    assert!(is_unchanged_note(first) && is_unchanged_note(&format!("{first}\n{first}\n")));
    assert!(!is_unchanged_note(second) && !is_unchanged_note(""));
}
