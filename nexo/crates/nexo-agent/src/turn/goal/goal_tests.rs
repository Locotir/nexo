use super::*;
use serde_json::json;

#[test]
fn a_file_that_cannot_be_read_is_not_recorded_as_missing() {
    let d = tempfile::tempdir().unwrap();
    assert_eq!(pre_image(&d.path().join("nope")), Some(None));
    std::fs::write(d.path().join("f"), "x").unwrap();
    assert_eq!(pre_image(&d.path().join("f")), Some(Some(b"x".to_vec())));
    // a folder where a file is expected: unreadable, not absent
    assert_eq!(pre_image(d.path()), None);
}

#[test]
fn the_view_window_follows_the_providers_count() {
    // before any count: 15% to spare
    assert_eq!(view_window(10_000, None), 8_500);
    // code counted 1.4 tokens an estimated token: the view gets 0.95/1.4 of the room
    let r = learn_ratio(None, 12_827, 18_158);
    assert!((r.unwrap() - 1.4156).abs() < 0.001);
    assert_eq!(view_window(10_000, r), 6_710);
    // a larger ratio is taken at once, a smaller one slowly
    let up = learn_ratio(Some(1.2), 10_000, 15_000).unwrap();
    assert!((up - 1.5).abs() < 1e-9);
    let down = learn_ratio(Some(1.5), 10_000, 10_000).unwrap();
    assert!((down - 1.4).abs() < 1e-9);
    // tiny requests and missing counts teach nothing; wild counts are bounded
    assert_eq!(learn_ratio(Some(1.3), 200, 900), Some(1.3));
    assert_eq!(learn_ratio(None, 10_000, 0), None);
    assert_eq!(learn_ratio(None, 1_000, 90_000), Some(3.0));
}

#[test]
fn goal_done_reads_the_last_line() {
    assert!(goal_done("all fixed\n\nGOAL DONE\n"));
    assert!(goal_done("done.\ngoal done."));
    assert!(goal_done("all set\nGOAL DONE. Thanks for the task!"), "words after the line count");
    assert!(!goal_done(&format!("GOAL DONE is what I will say later\n{}", "still working. ".repeat(20))));
    assert!(!goal_done(""));
}

#[test]
fn a_goal_word_inside_a_sentence_is_no_signal() {
    assert!(!goal_done("Not GOAL DONE yet: sections 3 and 4 remain."));
    assert!(!goal_done("I'll write GOAL DONE once saved"));
    assert!(!goal_done("GOAL DONE once the build passes"));
    assert!(!goal_done("GOAL DONE, cuando acabe la build"));
    assert!(!goal_done("Aún no: GOAL DONE cuando termine"));
    assert!(!goal_wait("No GOAL WAIT needed, carrying on."));
}

#[test]
fn a_goal_word_far_from_the_end_is_no_signal() {
    assert!(!goal_done("GOAL DONE\na\nb\nc\nd"));
    assert!(!goal_wait("GOAL WAIT\na\nb\n\nc\nd"));
    // blank lines do not count as lines
    assert!(goal_done("GOAL DONE\n\n\na\n\nb"));
}

#[test]
fn a_goal_word_on_its_own_line_still_counts() {
    assert!(goal_done("all set\nGOAL DONE. Thanks for the task!"));
    assert!(goal_done("**GOAL DONE**"));
    assert!(goal_done("done\nGOAL DONE\n\nLet me know if you need more."));
    assert!(!goal_wait("GOAL WAIT: which port should I use"));
}

#[test]
fn a_goal_word_with_a_dash_bracket_or_emoji_still_counts() {
    assert!(goal_done("GOAL DONE — all tests pass"));
    assert!(goal_done("GOAL DONE - summary"));
    assert!(goal_done("GOAL DONE (42 green)"));
    assert!(goal_done("GOAL DONE ✅"));
    assert!(!goal_done("GOAL DONE once the build passes"));
    assert!(!goal_done("GOAL DONE — once the build passes"));
    assert!(!goal_done("GOAL DONE, aún no"));
    assert!(!goal_done("GOAL DONEX"));
    assert!(!goal_done("GOAL DONE2"));
}

#[test]
fn goal_wait_reads_a_question_but_not_the_old_wait_line() {
    assert!(goal_wait("Which branch should I use?"));
    assert!(goal_wait("Two ways.\n\n**Should I drop the old table?**\n"));
    assert!(goal_wait("¿Lo borro (`rm -rf build`)?"));
    assert!(!goal_wait("I need the staging key.\nGOAL WAIT"));
    assert!(!goal_wait("I need the staging key.\n\nGOAL WAIT. I will go on once I have it."));
    assert!(!goal_wait("Fixed it. Want more? Not needed: all tests pass."));
    assert!(!goal_wait("```\nwhat?\n```"), "a fence closes the reply, not a question");
    assert!(!goal_wait("all set\nGOAL DONE"));
    assert!(!goal_wait(""));
}

#[test]
fn fresh_lines_tells_an_output_that_brings_a_line_not_seen_before() {
    let out = |text: &str| vec![Part::tool_result("c", text, false)];
    let mut known = known_lines(&[Message::tool_results(out("fn main() {\n    run();\n}"))]);
    // a slice of what was already read, other spacing aside, brings nothing
    assert_eq!(fresh_lines(&mut known, &out("run();\n}")), Some(false));
    // one new line is enough, and it is known from then on
    assert_eq!(fresh_lines(&mut known, &out("fn main() {\nfn exit() {")), Some(true));
    assert_eq!(fresh_lines(&mut known, &out("fn exit() {")), Some(false));
    // blank lines and short markers tell nothing: the round brought no line at all
    assert_eq!(fresh_lines(&mut known, &out("\n}\nok\n...")), None);
}

#[test]
fn looping_sees_a_block_of_rounds_that_brings_nothing_new() {
    // the same round three times: a command run over and over with the same output
    assert_eq!(looping(&[9, 1, 1, 1], 3), Some(1));
    assert_eq!(looping(&[9, 1, 1], 3), None, "twice is not yet a loop");
    // a cycle of three reads that comes back three times
    assert_eq!(looping(&[5, 1, 2, 3, 1, 2, 3, 1, 2, 3], 3), Some(3));
    assert_eq!(looping(&[1, 2, 3, 1, 2, 3, 1, 2], 3), None, "the third time is not over");
    assert_eq!(looping(&[1, 2, 3, 1, 2, 4, 1, 2, 3], 3), None, "an output that changed is progress");
    assert_eq!(looping(&[1, 1, 1, 1], 0), None, "0 turns the guard off");
    // rounds differ by what came back, not by the call ids
    let ask = vec![("bash".to_string(), "{\"command\":\"make test\"}".to_string())];
    let out = |id: &str, text: &str| vec![Part::tool_result(id, text, false)];
    assert_eq!(round_hash(&ask, &out("a", "1 failed")), round_hash(&ask, &out("b", "1 failed")));
    assert_ne!(round_hash(&ask, &out("a", "1 failed")), round_hash(&ask, &out("a", "all passed")));
}

#[test]
fn rounds_default_and_parse() {
    assert_eq!(parse_rounds(None), GOAL_ROUNDS);
    assert_eq!(parse_rounds(Some(" 2 ".into())), 2);
    assert_eq!(parse_rounds(Some("many".into())), GOAL_ROUNDS);
}

#[test]
fn the_goal_is_pinned_at_the_end() {
    assert_eq!(with_goal("base", None, None), "base");
    let s = with_goal("base", Some("ship it"), None);
    assert!(s.starts_with("base\n\nGoal, in the person's words: ship it\n") && s.contains("with action done"));
    assert!(s.contains("with action wait") && !s.contains("goal_brief"));
    assert!(s.contains("`[goal: continue]` comes from the loop"));
}

#[test]
fn the_goals_request_carries_the_mark_and_not_the_words() {
    let mut m = vec![Message::user("[goal set] make the tests pass")];
    bare_goal_set(&mut m, "make the tests pass");
    assert_eq!(m[0].text(), "[goal set]");
    // what nexo put around the request stays: a note before it, the start note and a file after it
    let around = "[background jobs ended]\njob 1 done\n\n[goal set] make the tests pass\n\n\
                      [project at the start of this request]\nGit: clean\n\n\
                      @notes.md (attached in full, as it is now):\n```md\nmake the tests pass\n```";
    let mut m = vec![Message::user(around)];
    bare_goal_set(&mut m, "make the tests pass");
    let want = around.replacen("[goal set] make the tests pass", "[goal set]", 1);
    assert_eq!(m[0].text(), want);
    assert!(m[0].text().contains("```md\nmake the tests pass\n```"), "a file's own words are not the goal's");
    // words of several paragraphs go whole
    let mut m = vec![Message::user("[goal set] fix x\n\nand then y\n\n[project at the start of this request]\nc")];
    bare_goal_set(&mut m, "fix x\n\nand then y");
    assert_eq!(m[0].text(), "[goal set]\n\n[project at the start of this request]\nc");
    // a summary's kept request of the goal: the mark stays, the words go; another kept request stays whole
    let mut m = vec![Message::new(
        Role::User,
        vec![Part::text("[request] [goal set] make the tests pass"), Part::text("[request] [goal set] an older goal")],
    )];
    bare_goal_set(&mut m, "make the tests pass");
    let texts: Vec<String> = m[0].content.iter().filter_map(|p| p.as_text().map(str::to_string)).collect();
    assert_eq!(texts, ["[request] [goal set]", "[request] [goal set] an older goal"]);
}

#[test]
fn an_older_goals_request_and_other_messages_keep_their_words() {
    let mut m = vec![
        Message::user("[goal set] first goal"),
        Message::assistant("[goal set] first goal"),
        Message::user("please [goal set] first goal"),
        Message::user("[goal: continue]"),
        Message::user("[goal set] second goal"),
    ];
    let history = m.clone();
    bare_goal_set(&mut m, "second goal");
    let shared = |i: usize| history[i].content.as_ptr() == m[i].content.as_ptr();
    assert!((0..4).all(shared) && !shared(4), "only the request that changes is copied");
    let texts: Vec<String> = m.iter().map(Message::text).collect();
    let want = [
        "[goal set] first goal",
        "[goal set] first goal",
        "please [goal set] first goal",
        "[goal: continue]",
        "[goal set]",
    ];
    assert_eq!(texts, want);
    // the words of the goal must be the whole request: a request that only starts with them is another
    let mut m = vec![Message::user("[goal set] fix the parser and the lexer")];
    bare_goal_set(&mut m, "fix the parser");
    assert_eq!(m[0].text(), "[goal set] fix the parser and the lexer");
}

#[test]
fn a_goal_from_disk_shows_as_the_words_it_was_saved_in() {
    let log = |goal, original, history: &[Message]| resumed_log(goal, original, GoalProgress::default(), history);
    let want = "Want: green\nWhy: x\nHow: y\nDone when: z";
    assert_eq!(log(None, None, &[]), GoalLog::default());
    let own = log(Some("tests green pls"), None, &[]);
    assert_eq!((own.original.as_deref(), own.brief), (Some("tests green pls"), None));
    // a restated goal: the person's words are the ones saved beside it
    let saved = log(Some(want), Some("tests green pls"), &[]);
    assert_eq!((saved.original.as_deref(), saved.brief.as_deref()), (Some("tests green pls"), None));
    // a file saved before the words were kept: the last `[goal set]` request holds them, without its start note
    let note = crate::session::START_NOTE_HEAD;
    let asked = |w: &str| Message::user(format!("{GOAL_SET_MARK} {w}\n\n{note}\nGit: 2 files"));
    let history =
        [asked("older goal"), Message::user("thanks"), asked("tests green pls"), Message::user(GOAL_CONTINUE_MARK)];
    let old = log(Some(want), None, &history);
    assert_eq!((old.original.as_deref(), old.brief.as_deref()), (Some("tests green pls"), None));
    // nor the files after them, with no start note between
    let filed = format!("{GOAL_SET_MARK} sum it up\n\n@notes.md {}\n```md\nx\n```", nexo_core::agent::ATTACHED);
    assert_eq!(log(Some(want), None, &[Message::user(filed)]).original.as_deref(), Some("sum it up"));
    // nothing left of that request (a compaction took it): the restatement is all there is
    let gone = log(Some(want), None, &[Message::user("thanks")]);
    assert_eq!((gone.original, gone.brief.as_deref()), (None, Some(want)));
    // the progress saved with the goal comes back
    let stop = GoalStop { at_ms: 9, why: "Esc".into() };
    let p = GoalProgress { started_ms: 5, steps: 3, stops: vec![stop] };
    let back = resumed_log(Some("tests green pls"), None, p.clone(), &[]);
    assert_eq!((back.started_ms, back.steps, back.progress()), (5, 3, p));
    assert_eq!(own.started_ms, 0, "a file without progress does not know when it was set");
}

#[test]
fn the_counts_line_names_the_spend_only_when_it_shows_in_cents() {
    let call = |name: &str, args: Value| (format!("{name}-id"), name.to_string(), args);
    let kind = |n: &str, _: &Value| match n {
        "read" => Some(ToolKind::Read),
        "edit" => Some(ToolKind::Write),
        _ => Some(ToolKind::Exec),
    };
    let mut c = GoalCounts::new(1.0);
    assert_eq!(c.line(0, 1.0), None, "nothing is counted before the first call");
    let calls = [
        call("read", json!({"path": "a.rs"})),
        call("edit", json!({"files": [{"path": "a.rs"}, {"path": "b.rs"}]})),
        call("read", json!({"path": "c.rs"})),
        call("bash", json!({"command": "make"})),
    ];
    c.round(&calls, &[true, true, true, false], kind);
    assert_eq!(
            c.line(2, 1.004).as_deref(),
            Some("[nexo, not the person: goal so far: 0 min, round 3, 4 tool calls; read 2 files (1 since the last edit), edited 2; ran 1 command, 1 failed.]")
        );
    assert!(c.line(2, 2.84).unwrap().ends_with("1 failed; $1.84.]"));
}
