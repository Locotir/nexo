use super::*;

const GOOD: &str = r#"
description = "Find bugs in the changed files, then check each finding"
max_parallel = 3
max_agents = 20
max_tokens = 1000

[[phase]]
title = "Find"
  [[phase.step]]
  id = "find"
  agent = "explore"
  prompt = "List the bugs in {{args}}."
  returns = "list"

[[phase]]
title = "Check"
  [[phase.step]]
  id = "check"
  each = "find"
  votes = 3
  prompt = "Refute this: {{item}}. Context: {{steps.find.report}}"
"#;

fn problems(raw: &str) -> Vec<Problem> {
    parse("t", raw).expect_err("the file should be refused")
}

fn says(raw: &str, want: &str) {
    let p = problems(raw);
    assert!(p.iter().any(|p| p.text.contains(want)), "wanted `{want}` in {p:?}");
}

/// A one-step file with `extra` lines in the step.
fn one(extra: &str) -> String {
    format!("[[phase]]\ntitle = \"A\"\n[[phase.step]]\nid = \"a\"\nprompt = \"p\"\n{extra}\n")
}

#[test]
fn a_good_file_reads_back_as_written() {
    let w = parse("bugs", GOOD).unwrap();
    assert_eq!((w.max_parallel, w.max_agents, w.max_tokens), (3, 20, 1000));
    assert_eq!(w.phases.len(), 2);
    let f = &w.phases[0].steps[0];
    assert_eq!((f.id.as_str(), f.agent.as_deref(), f.list, f.votes), ("find", Some("explore"), true, 1));
    let c = &w.phases[1].steps[0];
    assert_eq!((c.each.as_deref(), c.votes, c.list), (Some("find"), 3, false));
    assert_eq!(w.plan(), Plan { certain: 1, at_most: 20 });
    let d = parse("d", &one("")).unwrap();
    assert_eq!((d.max_parallel, d.max_agents, d.max_tokens), (DEFAULT_PARALLEL, DEFAULT_AGENTS, DEFAULT_TOKENS));
}

#[test]
fn every_check_refuses_the_file_and_says_where() {
    says("surprise = 1\n[[phase]]\n[[phase.step]]\nid=\"a\"\nprompt=\"p\"", "unknown key `surprise`");
    says(&one("color = \"red\""), "unknown key `color`");
    says("[[phase]]\ntitle = \"A\"\nmood = 1\n[[phase.step]]\nid=\"a\"\nprompt=\"p\"", "unknown key `mood`");
    says("[[phase]]\ntitle = \"A\"\n[[phase.step]]\nprompt = \"p\"", "has no `id`");
    says("[[phase]]\n[[phase.step]]\nid = \"\"\nprompt = \"p\"", "empty `id`");
    says(&one("").replace("id = \"a\"", "id = \"Big Id\""), "not allowed");
    says(&one("").replace("id = \"a\"", &format!("id = \"{}\"", "x".repeat(33))), "not allowed");
    says("[[phase]]\n[[phase.step]]\nid = \"a\"", "has no `prompt`");
    says(&one("").replace("prompt = \"p\"", "prompt = \"  \""), "empty `prompt`");
    says(&one("").replace("prompt = \"p\"", &format!("prompt = \"{}\"", "x".repeat(MAX_PROMPT + 1))), "KiB");
    says("description = \"x\"", "no phase");
    says("[[phase]]\ntitle = \"A\"", "has no step");
    says(&format!("max_parallel = 9\n{}", one("")), "`max_parallel` is 9; the most is 8");
    says(&format!("max_parallel = 0\n{}", one("")), "`max_parallel` is 0");
    says(&format!("max_agents = 51\n{}", one("")), "`max_agents` is 51; the most is 50");
    says(&format!("max_tokens = 0\n{}", one("")), "`max_tokens` is 0");
    says(&one("votes = 6"), "`votes` is 6; the most is 5");
    says(&one("returns = \"json\""), "only \"list\" is known");
    says(&one("each = \"zzz\""), "not a step of an earlier phase");
    says(
        "[[phase]]\n[[phase.step]]\nid=\"a\"\nprompt=\"p\"\n[[phase.step]]\nid=\"a\"\nprompt=\"q\"",
        "two steps are called `a`",
    );
    says("this is = = not toml", "not valid TOML");
    says(&format!("# {}\n{}", "x".repeat(MAX_FILE), one("")), "the most is 64 KiB");
}

#[test]
fn each_needs_an_earlier_step_that_returns_a_list() {
    let two = |first: &str, second: &str| {
        format!(
            "[[phase]]\n[[phase.step]]\nid=\"a\"\nprompt=\"p\"\n{first}\n[[phase]]\n[[phase.step]]\nid=\"b\"\nprompt=\"q\"\n{second}"
        )
    };
    assert!(parse("t", &two("returns = \"list\"", "each = \"a\"")).is_ok());
    says(&two("", "each = \"a\""), "does not say `returns = \"list\"`");
    // the same phase is not earlier
    says(
        "[[phase]]\n[[phase.step]]\nid=\"a\"\nprompt=\"p\"\nreturns=\"list\"\n[[phase.step]]\nid=\"b\"\nprompt=\"q\"\neach=\"a\"",
        "not a step of an earlier phase",
    );
}

#[test]
fn placeholders_are_checked_at_load() {
    says(&one("").replace("\"p\"", "\"see {{nope}}\""), "unknown placeholder `{{nope}}`");
    says(&one("").replace("\"p\"", "\"see {{item}}\""), "needs `each`");
    says(&one("").replace("\"p\"", "\"see {{steps.a.report}}\""), "not in an earlier phase");
    says(&one("").replace("\"p\"", "\"see {{steps.zz.report}}\""), "is not a step");
    says(&one("").replace("\"p\"", "\"see {{args\""), "never closed");
    assert!(parse("t", &one("").replace("\"p\"", "\"see {{args}} and {{ args }}\"")).is_ok());
}

#[test]
fn the_certain_steps_alone_may_not_pass_max_agents() {
    let three =
        "[[phase]]\n[[phase.step]]\nid=\"a\"\nprompt=\"p\"\nvotes=2\n[[phase.step]]\nid=\"b\"\nprompt=\"p\"\nvotes=2";
    says(&format!("max_agents = 3\n{three}"), "start 4 sub-agents at least");
    assert!(parse("t", &format!("max_agents = 4\n{three}")).is_ok());
}

#[test]
fn all_the_problems_come_back_together_with_their_lines() {
    let raw = "max_parallel = 99\n\n[[phase]]\ntitle = \"A\"\n[[phase.step]]\nid = \"a\"\nprompt = \"p\"\nvotes = 9\n";
    let p = problems(raw);
    assert_eq!(p.len(), 2, "{p:?}");
    assert_eq!(p[0].line, Some(1));
    assert_eq!(p[1].line, Some(8));
    assert!(problem_lines(&p).contains("line 8: `votes` is 9"));
}

#[test]
fn an_agent_kind_the_task_tool_does_not_know_is_a_problem() {
    let w = parse("t", &one("agent = \"nobody\"")).unwrap();
    let kinds = vec!["explore".to_string(), "general".to_string()];
    let p = w.check_agents(&kinds);
    assert_eq!(p.len(), 1);
    assert!(p[0].text.contains("no sub-agent kind `nobody`") && p[0].line.is_some(), "{p:?}");
    assert!(parse("t", &one("agent = \"general\"")).unwrap().check_agents(&kinds).is_empty());
}

#[test]
fn text_for_the_person_is_short_and_has_no_control_character() {
    let top = |extra: &str| format!("{extra}\n{}", one(""));
    assert!(parse("t", &top(&format!("description = \"{}\"", "d".repeat(MAX_DESCRIPTION)))).is_ok());
    says(&top(&format!("description = \"{}\"", "d".repeat(MAX_DESCRIPTION + 1))), "`description` is 201 characters");
    says(&top("description = \"a\\u001b[2Jb\""), "`description` has a control character");
    let titled = |t: &str| one("").replace("title = \"A\"", &format!("title = \"{t}\""));
    assert!(parse("t", &titled(&"t".repeat(MAX_TITLE))).is_ok());
    says(&titled(&"t".repeat(MAX_TITLE + 1)), "`title` is 81 characters");
    says(&titled("a\\u001bb"), "`title` has a control character");
    says(&one("agent = \"a\\u0007b\""), "`agent` has a control character");
    says(&one("model = \"a\\u0007b\""), "`model` has a control character");
    // the id has its own rule, and the problem shows it escaped
    says(&one("").replace("id = \"a\"", "id = \"a\\u001bb\""), "not allowed");
    assert!(!problems(&one("").replace("id = \"a\"", "id = \"a\\u001bb\"")).iter().any(|p| p.text.contains('\u{1b}')));
}

#[test]
fn load_problems_are_listed_up_to_twenty_then_how_many_more() {
    let steps: String =
        (0..30).map(|n| format!("[[phase.step]]\nid = \"s{n}\"\nprompt = \"p\"\nvotes = 9\n")).collect();
    let p = problems(&format!("max_agents = 50\n[[phase]]\ntitle = \"A\"\n{steps}"));
    assert_eq!(p.len(), 30, "{p:?}");
    let lines = problem_lines(&p);
    assert_eq!(lines.lines().count(), MAX_PROBLEMS + 1, "{lines}");
    assert!(lines.ends_with("+10 more"), "{lines}");
    assert!(!problem_lines(&p[..20]).contains("more"));
}

#[test]
fn answers_are_two_to_five_short_entries_and_only_with_votes() {
    let ok = |extra: &str| parse("t", &one(extra)).unwrap().phases[0].steps[0].answers.clone();
    assert_eq!(ok("votes = 3\nanswers = [\"REAL\", \"NOT REAL\"]"), ["REAL", "NOT REAL"]);
    assert!(ok("votes = 3").is_empty());
    says(&one("votes = 3\nanswers = [\"A\"]"), "has 1 entries; use 2 to 5");
    says(&one("votes = 3\nanswers = [\"a\",\"b\",\"c\",\"d\",\"e\",\"f\"]"), "has 6 entries");
    says(&one("votes = 3\nanswers = [\"a\", \"\"]"), "has 0 characters; use 1 to 24");
    says(&one(&format!("votes = 3\nanswers = [\"a\", \"{}\"]", "x".repeat(25))), "has 25 characters; use 1 to 24");
    says(&one("votes = 3\nanswers = [\"a\", \"b\\u001bc\"]"), "control character");
    says(&one("votes = 3\nanswers = [\"a\", 1]"), "must be text in quotes");
    says(&one("votes = 3\nanswers = \"a\""), "must be a list of text");
    says(&one("answers = [\"a\", \"b\"]"), "needs `votes` above 1");
    says(&one("votes = 1\nanswers = [\"a\", \"b\"]"), "needs `votes` above 1");
}

#[test]
fn an_answer_with_no_letter_or_digit_and_two_that_read_the_same_are_refused_at_load() {
    // no report can begin with "???": the first letter or digit is where the comparison starts
    says(&one("votes = 3\nanswers = [\"???\", \"REAL\"]"), "no letter or digit");
    // case and leading symbols do not tell answers apart, as the count reads them
    says(&one("votes = 3\nanswers = [\"REAL\", \"real\"]"), "read the same");
    says(&one("votes = 3\nanswers = [\"- REAL\", \"Real\"]"), "read the same");
    // different words are fine, and so is one that only begins with another
    assert!(parse("t", &one("votes = 3\nanswers = [\"REAL\", \"REAL ESTATE\", \"NOT REAL\"]")).is_ok());
}

#[test]
fn the_subject_of_a_saved_file_is_its_name_and_the_start_of_its_hash() {
    // SHA-256 of "abc" begins ba7816bf8f01cfea414140de5dae2223: 16 bytes, 32 hex, so padding a file to match a
    // rule is out of reach
    assert_eq!(subject("bugs", "abc"), "bugs@ba7816bf8f01cfea414140de5dae2223");
    assert_ne!(subject("bugs", "abc"), subject("bugs", "abd"));
    assert_ne!(subject("bugs", "abc"), subject("other", "abc"));
}

#[test]
fn expansion_is_one_pass() {
    let report = |id: &str| format!("the report of {id} says {{{{args}}}}");
    let got = expand("A={{args}} I={{item}} R={{steps.x.report}}", "{{item}}", Some("{{args}}"), &report);
    assert_eq!(got, "A={{item}} I={{args}} R=the report of x says {{args}}");
}

#[test]
fn a_projects_workflows_are_listed_only_when_it_is_trusted() {
    let proj = tempfile::tempdir().unwrap();
    let cfg = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(proj.path().join(".nexo/workflows")).unwrap();
    std::fs::write(proj.path().join(".nexo/workflows/mine.toml"), one("")).unwrap();
    std::fs::write(proj.path().join(".nexo/workflows/Bad Name.toml"), one("")).unwrap();
    std::fs::write(proj.path().join(".nexo/workflows/notes.md"), "x").unwrap();
    std::fs::create_dir_all(cfg.path().join("workflows")).unwrap();
    std::fs::write(cfg.path().join("workflows/mine.toml"), "# the person's own").unwrap();
    std::fs::write(cfg.path().join("workflows/own.toml"), one("")).unwrap();
    let trust = cfg.path().join("trusted-projects");
    let names = |v: Vec<Saved>| v.into_iter().map(|s| s.name).collect::<Vec<_>>();
    assert_eq!(names(saved_from(proj.path(), cfg.path(), &trust)), vec!["mine", "own"]);
    assert!(saved_from(proj.path(), cfg.path(), &trust)[0].text.contains("the person's own"));
    nexo_core::config::trust_project(proj.path(), &trust).unwrap();
    let all = saved_from(proj.path(), cfg.path(), &trust);
    assert_eq!(names(all.clone()), vec!["own", "mine"]);
    // the project's file replaces the person's of the same name
    assert!(all[1].text.contains("[[phase]]"));
}
