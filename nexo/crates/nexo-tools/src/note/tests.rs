use super::*;
use std::path::PathBuf;

#[test]
fn note_lines_are_recognised_with_list_markers_and_bold() {
    assert!(is_note_line("Finding: the rates are in cents."));
    assert!(is_note_line("  - Plan: port the invoices."));
    assert!(is_note_line("* **Rule:** never touch main."));
    assert!(is_note_line("**Finding**: x = 3"));
    assert!(!is_note_line("The rates are in cents."));
    assert!(!is_note_line("finding: lower case is a word, not a mark"));
}

/// `NEXO_CONFIG_DIR` is one variable for the whole process: the tests that point it somewhere take turns.
static CONFIG_DIR: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

fn repo() -> tempfile::TempDir {
    let d = tempfile::tempdir().unwrap();
    std::fs::create_dir(d.path().join(".git")).unwrap();
    d
}

#[tokio::test]
async fn a_project_rule_is_saved_once_dated_under_its_heading_and_a_session_rule_writes_nothing() {
    let d = repo();
    let f = d.path().join("AGENTS.md");
    let mine = "# Mine\n\nNever edit vendor/ by hand.\n";
    std::fs::write(&f, mine).unwrap();
    let cx = ToolContext::new(d.path().to_path_buf());
    let call = json!({"text": "Finding: a = 1\n- Rule: deploys go through `make ship`.", "scope": "project"});
    let first = Note.run(call.clone(), &cx).await;
    assert!(!first.is_error && first.content.contains("1 new rule saved"), "{}", first.content);
    // a saved rule ends by telling the model there is nothing to answer; a rule already there does not
    assert!(first.content.ends_with(SAVED_TAIL), "{}", first.content);
    let again = Note.run(call, &cx).await;
    assert!(
        again.content.contains("0 new rules saved")
            && again.display == ToolDisplay::Plain
            && !again.content.contains(SAVED_TAIL),
        "{}",
        again.content
    );
    let text = std::fs::read_to_string(&f).unwrap();
    let (old, new) = text.split_at(mine.len());
    assert_eq!(old, mine, "the person's text is untouched");
    let date =
        regex::Regex::new(r"^\n## Remembered by nexo\n- \d{4}-\d\d-\d\d: deploys go through `make ship`\.\n$").unwrap();
    assert!(date.is_match(new), "{new:?}");
    // a rule the file already says in other words is skipped
    let same = Note.run(json!({"text": "Rule: Never edit vendor/ by hand", "scope": "project"}), &cx).await;
    assert!(same.content.contains("0 new rules"), "{}", same.content);
    assert_eq!(std::fs::read_to_string(&f).unwrap(), text);
    let local = Note.run(json!({"text": "Rule: answer briefly"}), &cx).await;
    assert_eq!(local.content, "noted 1 line");
    assert_eq!(std::fs::read_to_string(&f).unwrap(), text);
    assert!(Note.run(json!({"text": "Rule: x", "scope": "galaxy"}), &cx).await.is_error);
}

#[tokio::test]
async fn a_project_without_instructions_gets_an_agents_file_at_its_root_and_says_what_was_saved() {
    let d = repo();
    std::fs::create_dir_all(d.path().join("src/deep")).unwrap();
    let cx = ToolContext::new(d.path().join("src/deep"));
    let out = Note.run(json!({"text": "Rule: the API is on port 4100", "scope": "project"}), &cx).await;
    let f = d.path().join("AGENTS.md");
    assert!(std::fs::read_to_string(&f).unwrap().starts_with("## Remembered by nexo\n- "));
    assert!(!d.path().join("src/deep/AGENTS.md").exists());
    assert_eq!(
        out.display,
        ToolDisplay::Remembered {
            scope: "project".into(),
            items: vec!["the API is on port 4100".into()],
            path: f.display().to_string(),
            was: None
        }
    );
}

#[tokio::test]
async fn a_global_rule_goes_to_the_prompt_file_made_from_the_template_and_never_to_the_real_home() {
    let _turn = CONFIG_DIR.lock().await;
    let (cfg, d) = (tempfile::tempdir().unwrap(), repo());
    std::env::set_var("NEXO_CONFIG_DIR", cfg.path());
    let cx = ToolContext::new(d.path().to_path_buf());
    let call = json!({"text": "Rule: my .bashrc is at ~/dotfiles/bashrc", "scope": "global"});
    let out = Note.run(call.clone(), &cx).await;
    // a second one lands under the same heading, after the first
    let two = Note.run(json!({"text": "Rule: answer in English", "scope": "global"}), &cx).await;
    let dup = Note.run(call, &cx).await;
    std::env::remove_var("NEXO_CONFIG_DIR");
    let f = cfg.path().join("prompt.md");
    let text = std::fs::read_to_string(&f).unwrap();
    assert!(!out.is_error && !two.is_error && dup.content.contains("0 new rules"), "{}", dup.content);
    assert!(text.starts_with(nexo_core::paths::PREFS_TEMPLATE), "{text}");
    assert_eq!(text.matches("## Remembered by nexo").count(), 1, "{text}");
    let (a, b) = (text.find("my .bashrc").unwrap(), text.find("answer in English").unwrap());
    assert!(a < b, "{text}");
    assert!(!d.path().join("AGENTS.md").exists());
    assert!(matches!(&out.display, ToolDisplay::Remembered { scope, path, .. }
            if scope == "global" && path == &f.display().to_string()));
}

#[tokio::test]
async fn a_rule_the_file_nearly_says_is_not_saved_again_and_the_result_shows_the_line_that_is_there() {
    let d = repo();
    let cx = ToolContext::new(d.path().to_path_buf());
    let first = json!({"text": "Rule: the staging database is on port 5433 of db-stage", "scope": "project"});
    assert!(Note.run(first, &cx).await.content.contains("1 new rule saved"));
    let f = d.path().join("AGENTS.md");
    let one = std::fs::read_to_string(&f).unwrap();
    let again = json!({"text": "Rule: staging database listens on port 5433 on host db-stage", "scope": "project"});
    let out = Note.run(again.clone(), &cx).await;
    assert!(!out.is_error && out.content.contains("0 new rules saved"), "{}", out.content);
    assert!(out.content.contains("the file already says nearly this"), "{}", out.content);
    assert!(out.content.contains(": the staging database is on port 5433 of db-stage\""), "{}", out.content);
    assert!(out.content.contains("`anyway`") && !out.content.contains(SAVED_TAIL), "{}", out.content);
    assert!(matches!(out.display, ToolDisplay::Plain), "nothing was saved, so no card");
    assert_eq!(std::fs::read_to_string(&f).unwrap(), one);
    // the model can insist when its line says something the other does not
    let mut anyway = again;
    anyway["anyway"] = json!(true);
    let out = Note.run(anyway, &cx).await;
    assert!(out.content.contains("1 new rule saved") && out.content.ends_with(SAVED_TAIL), "{}", out.content);
    let two = std::fs::read_to_string(&f).unwrap();
    assert!(two.starts_with(&one) && two.contains("listens on port 5433"), "{two}");
}

#[tokio::test]
async fn a_saved_rule_is_corrected_in_place_with_replaces_and_the_result_says_what_it_said() {
    let d = repo();
    let cx = ToolContext::new(d.path().to_path_buf());
    let first = json!({"text": "Rule: the staging database is on port 5433 of db-stage\nRule: never touch vendor/", "scope": "project"});
    assert!(Note.run(first, &cx).await.content.contains("2 new rules saved"));
    let f = d.path().join("AGENTS.md");
    let before = std::fs::read_to_string(&f).unwrap();
    // a correction in like words is a near-repeat: the answer names `replaces`, and nothing is written
    let fix = json!({"text": "Rule: the staging database is on port 5434 of db-stage", "scope": "project"});
    let out = Note.run(fix.clone(), &cx).await;
    assert!(out.content.contains("0 new rules saved") && out.content.contains("`replaces`"), "{}", out.content);
    assert_eq!(std::fs::read_to_string(&f).unwrap(), before);
    // with the old line named, that line is rewritten where it was and the other one stays
    let mut with = fix.clone();
    with["replaces"] = json!("the staging database is on port 5433 of db-stage");
    let out = Note.run(with.clone(), &cx).await;
    assert!(!out.is_error && out.content.contains("1 saved rule corrected in"), "{}", out.content);
    assert!(out.content.contains(": the staging database is on port 5433 of db-stage\")"), "{}", out.content);
    assert!(out.content.ends_with(SAVED_TAIL) && !out.content.contains("new rule"), "{}", out.content);
    assert!(
        matches!(&out.display, ToolDisplay::Remembered { items, was, .. } if items == &["the staging database is on port 5434 of db-stage"]
                && was.as_deref() == Some("the staging database is on port 5433 of db-stage")),
        "{:?}",
        out.display
    );
    let after = std::fs::read_to_string(&f).unwrap();
    assert_eq!(after, before.replace("port 5433", "port 5434"));
    assert_eq!(after.lines().filter(|l| l.starts_with("- ")).count(), 2, "{after}");
    // the right rule is in the file already: said, and the line named stays
    with["replaces"] = json!("never touch vendor/");
    let out = Note.run(with.clone(), &cx).await;
    assert!(
        out.content.contains("0 new rules saved") && out.content.contains("already has this rule"),
        "{}",
        out.content
    );
    assert_eq!(std::fs::read_to_string(&f).unwrap(), after);
    // a line that is not there: said, and the rule is saved as any other
    let lost = json!({"text": "Rule: backups run at 03:00 UTC", "scope": "project", "replaces": "the relay keeps events for seven days"});
    let out = Note.run(lost, &cx).await;
    assert!(
        out.content.contains("1 new rule saved") && out.content.contains("nothing was replaced"),
        "{}",
        out.content
    );
    let last = std::fs::read_to_string(&f).unwrap();
    assert!(last.starts_with(&after) && last.ends_with(": backups run at 03:00 UTC\n"), "{last}");
    assert_eq!(last.lines().filter(|l| l.starts_with("- ")).count(), 3, "{last}");
    // one rule at a time, and only for a saved scope; a secret is refused as ever
    for bad in [
        json!({"text": "Rule: a\nRule: b", "scope": "project", "replaces": "never touch vendor/"}),
        json!({"text": "Rule: never touch vendor or third_party", "replaces": "never touch vendor/"}),
        json!({"text": "Finding: x", "scope": "project", "replaces": "never touch vendor/"}),
    ] {
        let out = Note.run(bad, &cx).await;
        assert!(out.is_error && out.content.contains("exactly one `Rule:` line"), "{}", out.content);
    }
    let secret = json!({"text": "Rule: the deploy token is ghp_0123456789abcdefghijklmnopqrstuvwxyzAB", "scope": "project", "replaces": "never touch vendor/"});
    let out = Note.run(secret, &cx).await;
    assert!(out.is_error && out.content.contains("secret"), "{}", out.content);
    assert_eq!(std::fs::read_to_string(&f).unwrap(), last);
}

#[tokio::test]
async fn forget_takes_out_one_saved_line_and_nothing_else() {
    let d = repo();
    let cx = ToolContext::new(d.path().to_path_buf());
    let f = d.path().join("AGENTS.md");
    std::fs::write(&f, "# Mine\n\nWe use tabs here.\n").unwrap();
    let first = json!({"text": "Rule: we use tabs for indentation in every file\nRule: never touch vendor/", "scope": "project"});
    assert!(Note.run(first, &cx).await.content.contains("2 new rules saved"));
    let before = std::fs::read_to_string(&f).unwrap();
    // a vague quote names none, and says so
    let vague = Note.run(json!({"forget": "we use", "scope": "project"}), &cx).await;
    assert!(vague.is_error && vague.content.contains("nothing removed"), "{}", vague.content);
    // a line the person wrote is not nexo's to take out
    let theirs = Note.run(json!({"forget": "We use tabs here.", "scope": "project"}), &cx).await;
    assert!(theirs.is_error && theirs.content.contains("nothing removed"), "{}", theirs.content);
    assert_eq!(std::fs::read_to_string(&f).unwrap(), before);
    // no scope or a text with it: refused
    assert!(Note.run(json!({"forget": "never touch vendor/"}), &cx).await.is_error);
    let both = Note.run(json!({"forget": "never touch vendor/", "text": "Rule: x", "scope": "project"}), &cx).await;
    assert!(both.is_error && both.content.contains("no `text`"), "{}", both.content);
    // the named line goes, the result says which and from where, and the other stays
    let out = Note.run(json!({"forget": "never touch vendor/", "scope": "project"}), &cx).await;
    assert!(!out.is_error, "{}", out.content);
    assert!(out.content.contains("removed from") && out.content.contains("AGENTS.md: \"never touch vendor/\""));
    assert!(
        matches!(&out.display, ToolDisplay::Remembered { items, was, .. }
                if items.is_empty() && was.as_deref() == Some("never touch vendor/")),
        "{:?}",
        out.display
    );
    let after = std::fs::read_to_string(&f).unwrap();
    assert!(
        !after.contains("vendor")
            && after.contains("we use tabs for indentation")
            && after.contains("We use tabs here.")
    );
    assert_eq!(after.lines().filter(|l| l.starts_with("- ")).count(), 1, "{after}");
}

#[tokio::test]
async fn a_near_repeat_is_still_shown_when_another_rule_of_the_call_is_refused_and_a_long_or_secret_line_is_not_echoed_whole(
) {
    let d = repo();
    let cx = ToolContext::new(d.path().to_path_buf());
    let long = format!("the staging database is on port 5433 of db-stage {}", "and so on ".repeat(40));
    let f = d.path().join("AGENTS.md");
    std::fs::write(&f, format!("## Remembered by nexo\n- 2026-11-01: {long}\n- 2026-11-01: deploy key ghp_0123456789abcdefghijklmnopqrstuvwxyzAB opens the staging gate\n")).unwrap();
    let both = json!({"text": format!("Rule: staging database listens on port 5433 on host db-stage\nRule: {}", "x".repeat(MAX_RULE + 1)), "scope": "project"});
    let out = Note.run(both, &cx).await;
    assert!(
        !out.is_error && out.content.contains("nearly this") && out.content.contains("not saved: too long"),
        "{}",
        out.content
    );
    assert!(out.content.contains('…') && !out.content.contains(&long), "{}", out.content);
    let key = json!({"text": "Rule: the deploy key opens the staging gate and the prod gate", "scope": "project"});
    let out = Note.run(key, &cx).await;
    assert!(out.content.contains("nearly this") && !out.content.contains("ghp_0123456789"), "{}", out.content);
    // a new rule saved beside a near-repeat: the card is there, and the model is not told to go on yet
    let two = json!({"text": "Rule: staging database listens on port 5433 on host db-stage\nRule: never touch vendor/", "scope": "project"});
    let out = Note.run(two, &cx).await;
    assert!(out.content.contains("1 new rule saved") && !out.content.contains(SAVED_TAIL), "{}", out.content);
    assert!(matches!(out.display, ToolDisplay::Remembered { .. }));
}

#[tokio::test]
async fn a_secret_is_refused_with_the_reason_and_nothing_is_written() {
    let d = repo();
    let cx = ToolContext::new(d.path().to_path_buf());
    // fake values, built at run time so no file holds one that looks like a key
    let key = ["s", "k-", &"a1B2".repeat(8)].concat();
    for rule in [
        format!("Rule: my OpenAI key is {key}"),
        "Rule: the db password: hunter2hunter2".to_string(),
        format!("Rule: use {}", ["gh", "p_", &"A1b2".repeat(6)].concat()),
    ] {
        let out = Note.run(json!({"text": rule, "scope": "project"}), &cx).await;
        assert!(out.is_error && out.content.contains("secret"), "{rule}: {}", out.content);
        assert!(!out.content.contains(&key));
    }
    assert!(!d.path().join("AGENTS.md").exists());
    // the others of the same call are still saved, and the refusal is said
    let mixed = Note
        .run(json!({"text": format!("Rule: tabs, not spaces\nRule: token = {key}"), "scope": "project"}), &cx)
        .await;
    assert!(
        !mixed.is_error && mixed.content.contains("1 new rule saved") && mixed.content.contains("not saved"),
        "{}",
        mixed.content
    );
    let text = std::fs::read_to_string(d.path().join("AGENTS.md")).unwrap();
    assert!(text.contains("tabs, not spaces") && !text.contains(&key), "{text}");
    // a rule is a line
    let long = Note.run(json!({"text": format!("Rule: {}", "x ".repeat(300)), "scope": "project"}), &cx).await;
    assert!(long.is_error && long.content.contains("one line"), "{}", long.content);
    assert!(long.content.contains("too long: keep the exact fact, drop the filler"), "{}", long.content);
    // the limit is 200 characters: 200 are kept, 201 are refused
    assert!(unfit(&"a".repeat(MAX_RULE)).is_none());
    assert!(unfit(&"a".repeat(MAX_RULE + 1)).is_some_and(|m| m.starts_with("too long: keep the exact fact")));
    // an address with a user name only, and a query that names a secret parameter without a value, are plain facts
    assert!(unfit("Rule: clone with ssh://git@github.com/org/repo or https://user@host/x").is_none());
    assert!(unfit("Rule: the API takes `?key=` and `&sig=` in the query").is_none());
    assert!(unfit("Rule: the API takes ?key=$API_KEY in the query").is_none());
    assert!(unfit("Rule: clone with https://user:pw1234@host/x").is_some());
}

#[tokio::test]
async fn a_note_is_counted_and_a_bare_text_is_refused() {
    let cx = ToolContext::new(PathBuf::from("."));
    let ok = Note.run(json!({"text": "Finding: a = 1\nPlan: check b\nnot a note"}), &cx).await;
    assert!(!ok.is_error);
    assert_eq!(ok.content, "noted 2 lines (1 without a Finding:/Plan:/Rule: prefix left out)");
    let one = Note.run(json!({"text": "Rule: answer in Spanish"}), &cx).await;
    assert_eq!(one.content, "noted 1 line");
    assert!(Note.run(json!({"text": "just text"}), &cx).await.is_error);
    assert!(Note.run(json!({}), &cx).await.is_error);
    assert!(Note.run(json!({"text": format!("Finding: {}", "x".repeat(MAX_CHARS))}), &cx).await.is_error);
    assert_eq!(Note.summary(&json!({"text": "\nFinding: a = 1\nPlan: b"})), "note: Finding: a = 1");
}

#[tokio::test]
async fn compact_refuses_missing_whole_values_and_conflicting_assignments() {
    let d = repo();
    let file = d.path().join("AGENTS.md");
    let ctx = ToolContext::new(d.path().to_path_buf());
    let old = "River /opt/app 80 `run now` \"two words\" 2025-03-08 deadbeef https://example.org/a?id=7\n";
    std::fs::write(&file, old).unwrap();
    let out = Note.run(json!({"scope":"project", "compact":"/opt/apps 8080 `run`"}), &ctx).await;
    assert!(out.is_error);
    for value in [
        "River",
        "/opt/app",
        "80",
        "`run now`",
        "\"two words\"",
        "2025-03-08",
        "deadbeef",
        "https://example.org/a?id=7",
    ] {
        assert!(out.content.contains(value), "{}", out.content);
    }
    assert_eq!(std::fs::read_to_string(&file).unwrap(), old);
    let conflict = "- 2025-03-08: host=blue\n- host: green\n";
    std::fs::write(&file, conflict).unwrap();
    let out = Note.run(json!({"scope":"project", "compact":"2025-03-08 host=green"}), &ctx).await;
    assert!(out.is_error && out.content.contains("host in file lines 1 and 2"), "{}", out.content);
    assert_eq!(std::fs::read_to_string(file).unwrap(), conflict);
    assert_eq!(std::fs::read_dir(d.path()).unwrap().count(), 2);
}

#[tokio::test]
async fn compact_merges_reordered_rules_and_replaces_the_file_atomically_after_backup() {
    let d = repo();
    let file = d.path().join("AGENTS.md");
    let ctx = ToolContext::new(d.path().to_path_buf());
    let old = "## Remembered by nexo\n- River uses /opt/app\n- River uses port 80\n- River uses port 80\n";
    let new = "## Remembered by nexo\n- River: port 80 at /opt/app\n";
    std::fs::write(&file, old).unwrap();
    let mut before = std::fs::File::open(&file).unwrap();
    for invalid in [
        json!({"compact":new}),
        json!({"scope":"session", "compact":new}),
        json!({"scope":"user", "compact":new}),
        json!({"scope":"project", "compact":new,"forget":"x"}),
        json!({"scope":"project", "compact":new,"text":"Plan: ignore this"}),
        json!({"scope":"project", "compact":old}),
    ] {
        assert!(Note.run(invalid, &ctx).await.is_error);
    }
    let out = Note.run(json!({"scope":"project", "compact":new}), &ctx).await;
    assert!(!out.is_error && out.content.contains("4 -> 2 lines"), "{}", out.content);
    assert_eq!(std::fs::read_to_string(&file).unwrap(), new);
    assert_eq!(std::io::read_to_string(&mut before).unwrap(), old);
    let backup = out.content.split_once("; backup ").unwrap().1;
    assert_eq!(std::fs::read_to_string(backup).unwrap(), old);
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(std::fs::metadata(backup).unwrap().permissions().mode() & 0o777, 0o600);
    }
}

#[tokio::test]
async fn compact_checks_unicode_amounts_markdown_and_assignments_not_just_words() {
    let d = repo();
    let file = d.path().join("AGENTS.md");
    let ctx = ToolContext::new(d.path().to_path_buf());
    let old = "Zoë 東京 1.000, 1,000, 10.000 € «dos palabras»\n\
               |host|blue|\n|mode|green|\n|url|https://example.org/a(b)|\n\
               ~~~sh\nhost=dev\necho yes\n~~~\n\
               region=north west\n\
               [docs](https://example.org/a(b)).\n";
    std::fs::write(&file, old).unwrap();
    let shorter = old.split_once("[docs]").unwrap().0;
    for (from, to) in [
        ("Zoë", "Zo"),
        ("東京", "京"),
        ("1,000,", "1, 000,"),
        ("1.000,", "1.0000,"),
        ("10.000 €", "10.000"),
        ("«dos palabras»", "dos palabras"),
        ("echo yes", "echo no"),
        ("region=north west", "region=east"),
        ("region=north west", ""),
        ("|host|blue|\n|mode|green|", "|host|green|\n|mode|blue|"),
    ] {
        let out = Note.run(json!({"scope":"project", "compact":shorter.replace(from, to)}), &ctx).await;
        assert!(out.is_error, "{from} -> {to}");
    }
    assert_eq!(std::fs::read_to_string(&file).unwrap(), old);
    assert_eq!(std::fs::read_dir(d.path()).unwrap().count(), 2);
    let out = Note.run(json!({"scope":"project", "compact":shorter}), &ctx).await;
    assert!(!out.is_error, "{}", out.content);
}

#[cfg(unix)]
#[tokio::test]
async fn compact_does_not_follow_links_or_clobber_a_newer_file() {
    let d = repo();
    let file = d.path().join("AGENTS.md");
    let real = d.path().join("actual");
    let ctx = ToolContext::new(d.path().to_path_buf());
    std::fs::write(&real, "keep this line\nkeep this line\n").unwrap();
    let call = json!({"scope":"project", "compact":"keep this line\n"});
    std::os::unix::fs::symlink(&real, &file).unwrap();
    assert!(Note.run(call.clone(), &ctx).await.is_error);
    std::fs::remove_file(&file).unwrap();
    std::fs::hard_link(&real, &file).unwrap();
    assert!(Note.run(call, &ctx).await.is_error);
    std::fs::remove_file(&file).unwrap();
    std::fs::write(&file, "new").unwrap();
    assert!(crate::util::write_target(&file, b"short", Some(b"old")).await.is_err());
    assert_eq!(std::fs::read_to_string(&file).unwrap(), "new");
    assert_eq!(std::fs::read_to_string(&real).unwrap(), "keep this line\nkeep this line\n");
    assert_eq!(std::fs::read_dir(d.path()).unwrap().count(), 3);
}
