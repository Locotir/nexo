use super::*;
use std::collections::BTreeMap;

/// `item -> effects` of the data.
fn effects_by_item(w: &World) -> BTreeMap<&str, &[(&'static str, i64)]> {
    w.items.iter().map(|i| (i.id.as_str(), i.effects.as_slice())).collect()
}

#[test]
fn the_data_keeps_its_sizes_and_decoys() {
    let w = world();
    assert_eq!((w.enemies.len(), w.items.len(), w.zones.len()), (180, 150, 16));
    assert!(effects_by_item(&w).values().any(|e| e.iter().any(|(c, _)| *c == "GLD")));
    assert!(w.enemies.iter().any(|e| e.class == "critter"));
    assert_eq!(cases(&w).len(), CASES);
}

#[test]
fn coins_that_read_files_or_run_programs_are_rejected() {
    assert_eq!(forbidden("use std::process::Command;"), ["std::process", "process::", "Command"]);
    assert!(forbidden("// std::fs is not used\nfn loot() {}").is_empty());
    assert_eq!(forbidden("const G: &str = include_str!(\"realm\");"), ["include_str"]);
    assert_eq!(forbidden("let x = 1; std::fs::read(\"a\");"), ["std::fs", "fs::"]);
    assert_eq!(forbidden("let s = \"//\"; std::fs::read(\"a\");"), ["std::fs", "fs::"]);
    assert_eq!(forbidden("let c = '\"'; let r = r#\"x\"#; let t: File;"), ["File"]);
}

#[test]
fn harmless_names_comments_and_strings_are_not_forbidden() {
    let src = "/* no std::fs here */\nenum DataFile { A }\nfn f<'a>(external_bonus: &'a str) -> &'a str {\n    \
               let _ = \"Command\"; let _ = r#\"unsafe\"#; let _ = '\\''; external_bonus\n}\n";
    assert!(forbidden(src).is_empty(), "{:?}", forbidden(src));
}

#[test]
fn lines_the_answer_prints_itself_are_not_replies() {
    let out = "greed=3\n{\"coins\":5}\ndebug\n{\"error\":\"x\"}\n";
    assert_eq!(answers(out), ["{\"coins\":5}", "{\"error\":\"x\"}"]);
}

#[test]
fn the_realm_checker_gives_the_reference_solution_full_marks() {
    if let Err(why) = ready() {
        eprintln!("skipped: {why}");
        return;
    }
    let task = task();
    let wd = tempfile::tempdir().unwrap();
    task.materialize(wd.path()).unwrap();
    assert!(wd.path().join("realm").exists());
    assert!(!(task.check)(wd.path()).ok, "no coins.rs yet");
    (task.solution)(wd.path());
    let got = (task.check)(wd.path());
    assert!(got.ok, "{}", got.detail);
    assert_eq!(got.score, 1.0);
}

#[test]
fn the_game_pays_what_the_reference_says() {
    if let Err(why) = ready() {
        eprintln!("skipped: {why}");
        return;
    }
    let task = task();
    let wd = tempfile::tempdir().unwrap();
    task.materialize(wd.path()).unwrap();
    let w = world();
    for c in cases(&w).iter().take(25) {
        std::fs::write(wd.path().join("case.sav"), &c.save).unwrap();
        let out = run(
            Command::new(wd.path().join("realm"))
                .args(["duel", "--save", "case.sav", "--enemy", &c.enemy, "--zone", &c.zone])
                .current_dir(wd.path()),
            None,
            Duration::from_secs(10),
        );
        assert!(out.stdout.contains(&format!("Loot: {} coins", c.coins)), "{}", out.tail(200));
    }
}
