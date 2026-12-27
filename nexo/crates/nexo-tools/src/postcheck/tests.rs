use super::*;

#[test]
fn zero_tests_are_said_in_one_sentence() {
    let out = "running 0 tests\n\ntest result: ok. 0 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out\n";
    let r = report("cargo test -q", Some(0), false, 1.0, Duration::from_secs(45), out);
    assert_eq!(r, "\ncheck: cargo test -q | exit 0 | 1.0 s\n0 tests ran: it compiles, nothing exercised");
    // tests that ran are shown as they are, and so is a failure
    let ran = "running 2 tests\n\ntest result: ok. 2 passed; 0 failed; 0 ignored\n";
    assert!(report("cargo test", Some(0), false, 1.0, Duration::from_secs(45), ran).contains("2 passed"));
    let bad = "running 0 tests\nerror: could not compile\n";
    assert!(!report("cargo test", Some(101), false, 1.0, Duration::from_secs(45), bad).contains("0 tests ran"));
}

#[tokio::test]
async fn post_write_check_skips_a_command_that_exceeded_the_cap_before() {
    if cfg!(windows) {
        return;
    }
    let d = tempfile::tempdir().unwrap();
    let g = Guard::new();
    let cap = Duration::from_secs(1);
    let cancel = CancellationToken::new();
    let first = g.run("sleep 5; echo late", d.path(), cap, &cancel).await;
    assert!(first.starts_with("\ncheck: sleep 5; echo late | exit killed at the 1 s cap | 1."), "{first}");
    let again = g.run("sleep 5; echo late", d.path(), cap, &cancel).await;
    assert!(again.contains("| skipped | tests not run here: the last run took over 1 s"), "{again}");
    // another command is not affected, and a fast one reports its exit code and output
    let ok = g.run("echo fine", d.path(), cap, &cancel).await;
    assert!(ok.starts_with("\ncheck: echo fine | exit 0 | 0.") && ok.ends_with("\nfine"), "{ok}");
}

#[test]
fn a_report_keeps_the_tail_and_a_repeat_of_the_check_gets_the_record() {
    let long: String = (1..=100).map(|i| format!("line {i}\n")).collect();
    let t = tail(&long);
    assert!(t.starts_with("… 60 earlier lines\nline 61") && t.ends_with("line 100"), "{t}");
    let wide = "x".repeat(10_000);
    assert!(tail(&wide).len() <= TAIL_CHARS + 30);
    let g = Guard::new();
    g.remember("cargo test -q", 7, "RECORDED");
    assert_eq!(g.recorded("cargo  test -q 2>&1", 7).as_deref(), Some("RECORDED"));
    assert_eq!(g.recorded("cargo test -q", 8), None, "files changed");
    assert_eq!(g.recorded("cargo test", 7), None, "another command");
}

#[test]
fn a_snapshot_sees_changed_new_and_removed_source_files_only() {
    let d = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(d.path().join("src")).unwrap();
    std::fs::create_dir_all(d.path().join("target")).unwrap();
    std::fs::write(d.path().join("src/a.rs"), "a").unwrap();
    std::fs::write(d.path().join("src/b.rs"), "b").unwrap();
    std::fs::write(d.path().join("notes.txt"), "n").unwrap();
    let before = snapshot(d.path());
    assert_eq!(before.len(), 2);
    std::fs::write(d.path().join("src/a.rs"), "aa").unwrap();
    std::fs::remove_file(d.path().join("src/b.rs")).unwrap();
    std::fs::write(d.path().join("src/c.rs"), "c").unwrap();
    std::fs::write(d.path().join("target/x.rs"), "x").unwrap();
    std::fs::write(d.path().join("notes.txt"), "changed").unwrap();
    let after = snapshot(d.path());
    let names: Vec<String> =
        changed(&before, &after).iter().map(|p| p.file_name().unwrap().to_string_lossy().into_owned()).collect();
    assert_eq!(names, ["a.rs", "b.rs", "c.rs"]);
    assert_ne!(fingerprint(&before), fingerprint(&after));
    assert_eq!(fingerprint(&after), fingerprint(&snapshot(d.path())));
}

const CARGO_FAIL: &str = "\nrunning 2 tests\n.F\nfailures:\n\n---- adds stdout ----\nthread 'adds' panicked at src/lib.rs:9:9:\nassertion `left == right` failed\n\nfailures:\n    adds\n\ntest result: FAILED. 1 passed; 1 failed; 0 ignored; 0 measured; 0 filtered out\n\nrunning 1 test\nF\nfailures:\n\n---- subs stdout ----\npanicked\n\nfailures:\n    subs\n\ntest result: FAILED. 0 passed; 1 failed; 0 ignored; 0 measured; 0 filtered out\n";

#[test]
fn a_failing_report_says_how_many_failed_and_which() {
    let r = report("cargo test -q --no-fail-fast", Some(101), false, 2.3, Duration::from_secs(45), CARGO_FAIL);
    assert!(
        r.starts_with("\ncheck: cargo test -q --no-fail-fast | exit 101 | 2.3 s | failed 2 of 3: adds, subs\n"),
        "{r}"
    );
    let ok =
        report("cargo test -q", Some(0), false, 1.0, Duration::from_secs(45), "test result: ok. 3 passed; 0 failed");
    assert!(ok.starts_with("\ncheck: cargo test -q | exit 0 | 1.0 s\n"), "{ok}");
    let py = "FAILED tests/test_a.py::test_one - assert 1 == 2\nFAILED tests/test_a.py::test_two - x\n2 failed, 5 passed in 0.1s";
    let r = report("pytest -q -x", Some(1), false, 0.2, Duration::from_secs(45), py);
    assert!(r.contains("| failed 2 of 7: tests/test_a.py::test_one, tests/test_a.py::test_two\n"), "{r}");
    let go = "--- FAIL: TestA (0.00s)\n--- FAIL: TestB (0.00s)\nFAIL";
    let r = report("go test ./...", Some(1), false, 0.2, Duration::from_secs(45), go);
    assert!(r.contains("| failed 2: TestA, TestB\n"), "{r}");
    let names: String = (1..=12).map(|i| format!("--- FAIL: T{i} (0s)\n")).collect();
    let r = report("go test ./...", Some(1), false, 0.2, Duration::from_secs(45), &names);
    assert!(r.contains("failed 12: T1, T2, T3, T4, T5, T6, T7, T8, +4 more\n"), "{r}");
}

#[test]
fn identical_check_output_is_said_once() {
    let g = Guard::new();
    let cap = Duration::from_secs(45);
    let first = g.report("cargo test -q", Some(101), false, 1.0, cap, CARGO_FAIL);
    assert!(first.contains("---- adds stdout ----"), "{first}");
    let again = g.report("cargo test -q", Some(101), false, 1.2, cap, CARGO_FAIL);
    assert!(again.contains("| failed 2 of 3: adds, subs\nsame output as the check above"), "{again}");
    assert!(!again.contains("---- adds stdout ----"));
    // another output is shown, and a new turn starts again
    let other = g.report("cargo test -q", Some(101), false, 1.0, cap, &CARGO_FAIL.replace("adds", "adds2"));
    assert!(other.contains("adds2 stdout"), "{other}");
    let _ = g.report("cargo test -q", Some(101), false, 1.0, cap, CARGO_FAIL);
    g.new_turn();
    assert!(g.report("cargo test -q", Some(101), false, 1.0, cap, CARGO_FAIL).contains("adds stdout"));
    // the same command with or without the flag finds the record
    g.remember("cargo test -q --no-fail-fast", 3, "R");
    assert_eq!(g.recorded("cargo test -q", 3).as_deref(), Some("R"));
}

#[tokio::test]
async fn a_start_check_over_the_cap_is_skipped_by_a_new_guard_on_the_same_store() {
    if cfg!(windows) {
        return;
    }
    let d = tempfile::tempdir().unwrap();
    let store = d.path().join("state/start_slow");
    let cap = Duration::from_secs(1);
    let cancel = CancellationToken::new();
    let g = Guard::with_store(store.clone());
    assert!(!g.start_skip("cargo test -q", d.path()));
    g.run_start("sleep 5", d.path(), cap, &cancel).await;
    assert!(g.start_skip("sleep 5", d.path()));
    let later = Guard::with_store(store);
    assert!(later.start_skip("sleep 5", d.path()), "the record outlives the guard");
    assert!(!later.start_skip("echo fine", d.path()));
}

#[tokio::test]
async fn a_check_ended_by_a_signal_says_which() {
    if cfg!(windows) {
        return;
    }
    let d = tempfile::tempdir().unwrap();
    let cap = Duration::from_secs(20);
    for (command, said) in [("kill -9 $$", ""), ("echo begun; kill -9 $$", "begun\n")] {
        let r = Guard::new().run_start(command, d.path(), cap, &CancellationToken::new()).await;
        assert!(r.contains("| exit none |"), "{r}");
        assert!(r.contains(&format!("\n{said}[killed by a signal: 9")), "{r}");
    }
}

#[tokio::test]
async fn a_start_check_over_the_cap_leaves_skip_note_empty() {
    if cfg!(windows) {
        return;
    }
    let d = tempfile::tempdir().unwrap();
    let g = Guard::new();
    let cap = Duration::from_secs(1);
    g.run_start("sleep 5", d.path(), cap, &CancellationToken::new()).await;
    assert!(g.skip_note("sleep 5", d.path(), cap).is_none(), "the post-write record is a different one");
}

#[tokio::test]
async fn a_fast_run_clears_the_start_record() {
    if cfg!(windows) {
        return;
    }
    let d = tempfile::tempdir().unwrap();
    let store = d.path().join("start_slow");
    let g = Guard::with_store(store.clone());
    g.set_start_slow("cargo test", d.path(), true);
    assert!(g.start_skip("cargo test --no-fail-fast", d.path()), "flags that only change collection are one command");
    g.ran("cargo test", d.path(), 30.0);
    assert!(g.start_skip("cargo test", d.path()), "a run over the start cap keeps the record");
    g.ran("cargo test", d.path(), 1.0);
    assert!(!g.start_skip("cargo test", d.path()));
    assert!(!Guard::with_store(store).start_skip("cargo test", d.path()), "the clearing is written");
}

#[test]
fn a_record_older_than_the_expiry_is_ignored_on_load() {
    let d = tempfile::tempdir().unwrap();
    let store = d.path().join("start_slow");
    let old = now_secs() - 15 * 86_400;
    let fresh = now_secs() - 86_400;
    let text = format!("{old}\t{dir}\tcargo test\n{fresh}\t{dir}\tcargo build\n", dir = d.path().display());
    std::fs::write(&store, text).unwrap();
    let g = Guard::with_store(store);
    assert!(!g.start_skip("cargo test", d.path()), "15 days old: the start check runs again");
    assert!(g.start_skip("cargo build", d.path()), "1 day old: still kept");
}

#[test]
fn a_check_report_holds_no_key_also_where_its_output_is_cut() {
    nexo_core::secrets::on_for_tests();
    let key = format!("gh{}{}", "p_", "a7Kd9Qx2Lm4Zr8Tb6Wn3".repeat(2));
    for pad in 0..60 {
        let out = format!("{} {key} {}\nerror: it failed", "a".repeat(9000), "b".repeat(TAIL_CHARS - 70 + pad));
        let r = report("make test", Some(1), false, 1.0, Duration::from_secs(45), &out);
        assert!(r.contains("it failed") && !r.contains(&key[..12]) && !r.contains(&key[30..]), "{pad}: {r}");
    }
}
