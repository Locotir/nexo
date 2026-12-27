use super::*;

fn fixture() -> (tempfile::TempDir, ToolContext) {
    let d = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(d.path().join("src")).unwrap();
    std::fs::write(d.path().join("src/a.rs"), "fn alpha() {}\nlet x = 1;\nfn beta() {}\n").unwrap();
    std::fs::write(d.path().join("notes.md"), "Alpha and omega\n").unwrap();
    std::fs::write(d.path().join("blob.bin"), b"fn \x00alpha").unwrap();
    let c = ToolContext::new(d.path().to_path_buf());
    (d, c)
}

#[tokio::test]
async fn files_that_hold_keys_are_searched_only_when_named() {
    let (d, c) = fixture();
    std::fs::write(d.path().join(".env"), "TOKEN=alpha-secret\n").unwrap();
    std::fs::create_dir_all(d.path().join("certs")).unwrap();
    std::fs::write(d.path().join("certs/server.key"), "alpha-key\n").unwrap();
    let out = Grep.run(json!({"pattern": "alpha"}), &c).await;
    assert!(!out.content.contains("secret") && !out.content.contains("alpha-key"), "{}", out.content);
    assert!(out.content.contains("src/a.rs:1:"), "{}", out.content);
    assert!(out.content.contains("[2 files that may hold keys"), "{}", out.content);
    let out = Grep.run(json!({"pattern": "alpha", "path": ".env"}), &c).await;
    assert_eq!(out.content, ".env:1: TOKEN=alpha-secret");
}

#[tokio::test]
async fn finds_lines_with_options() {
    let (_d, c) = fixture();
    let out = Grep.run(json!({"pattern": "fn \\w+"}), &c).await;
    assert_eq!(out.content, "src/a.rs:1: fn alpha() {}\nsrc/a.rs:3: fn beta() {}");
    let out = Grep.run(json!({"pattern": "alpha", "case_insensitive": true}), &c).await;
    assert_eq!(out.content.lines().count(), 2, "{}", out.content);
    let out = Grep.run(json!({"pattern": "alpha", "glob": "*.md"}), &c).await;
    assert!(out.content.contains("no match"));
    let out = Grep.run(json!({"pattern": "alpha", "glob": "*.md", "case_insensitive": true}), &c).await;
    assert_eq!(out.content, "notes.md:1: Alpha and omega");
    let out = Grep.run(json!({"pattern": "x = 1", "context": 1}), &c).await;
    assert_eq!(out.content, "src/a.rs-1- fn alpha() {}\nsrc/a.rs:2: let x = 1;\nsrc/a.rs-3- fn beta() {}\n--");
    let out = Grep.run(json!({"pattern": "fn", "files_only": true, "case_insensitive": true}), &c).await;
    assert_eq!(out.content, "2 matches in 1 file\nsrc/a.rs");
    let out = Grep.run(json!({"pattern": "fn", "max_results": 1}), &c).await;
    assert!(out.content.contains("1 more match in 1 file (2 in all)"), "{}", out.content);
    let out = Grep.run(json!({"pattern": "beta", "path": "src/a.rs"}), &c).await;
    assert_eq!(out.content, "src/a.rs:3: fn beta() {}");
    assert!(Grep.run(json!({"pattern": "("}), &c).await.is_error);
    let out = Grep.run(json!({"pattern": "(a{1000}){1000}"}), &c).await;
    assert!(
        out.is_error && out.content.contains("bad pattern"),
        "a pattern too large to compile is refused: {}",
        out.content
    );
    let big = std::fs::File::create(_d.path().join("huge.log")).unwrap();
    big.set_len(MAX_FILE_BYTES + 1).unwrap(); // sparse
    let out = Grep.run(json!({"pattern": "alpha", "path": "huge.log"}), &c).await;
    assert!(out.is_error && out.content.contains("too large"), "a huge file named is refused: {}", out.content);
    let out = Grep.run(json!({"pattern": "alpha"}), &c).await;
    assert!(out.content.contains("[1 file over 8 MiB not searched"), "{}", out.content);
    assert!(Grep.run(json!({"pattern": "a", "path": "nope"}), &c).await.is_error);
    assert_eq!(Grep.summary(&json!({"pattern": "fn", "path": "src"})), "grep /fn/ in src");
}

#[tokio::test]
async fn multiline_matches_across_lines_and_a_failed_newline_pattern_says_why() {
    let (_d, c) = fixture();
    for pat in ["alpha\\(\\) \\{\\}\\nlet", "alpha\\(\\) \\{\\}\nlet"] {
        let out = Grep.run(json!({"pattern": pat}), &c).await;
        assert!(out.content.contains("no match") && out.content.contains("multiline: true"), "{}", out.content);
    }
    let out = Grep.run(json!({"pattern": "zzz"}), &c).await;
    assert_eq!(out.content, "grep: no match for `zzz` in .");
    let out = Grep.run(json!({"pattern": "alpha\\(\\) \\{\\}\\nlet x", "multiline": true}), &c).await;
    assert_eq!(out.content, "src/a.rs:1: fn alpha() {}\nsrc/a.rs:2: let x = 1;");
    let out = Grep.run(json!({"pattern": "fn alpha.*beta", "multiline": true, "path": "src"}), &c).await;
    assert_eq!(out.content, "src/a.rs:1: fn alpha() {}\nsrc/a.rs:2: let x = 1;\nsrc/a.rs:3: fn beta() {}");
    let out = Grep.run(json!({"pattern": "^let", "multiline": true, "files_only": true}), &c).await;
    assert_eq!(out.content, "1 match in 1 file\nsrc/a.rs");
}

#[tokio::test]
async fn multiline_anchors_match_lines_that_end_in_crlf() {
    let (d, c) = fixture();
    std::fs::write(d.path().join("win.txt"), "alpha\r\nfoo\r\nbar\r\n").unwrap();
    let out = Grep.run(json!({"pattern": "^foo$", "multiline": true, "glob": "win.txt"}), &c).await;
    assert_eq!(out.content, "win.txt:2: foo", "{}", out.content);
}

#[tokio::test]
async fn patterns_that_spell_out_the_carriage_return_still_match_before_the_line_end() {
    let (d, c) = fixture();
    std::fs::write(d.path().join("win.txt"), "alpha\r\nfoo\r\nbar\r\n").unwrap();
    for pattern in ["foo\\r$", "foo\\x0d$", "foo\\r\\n"] {
        let out = Grep.run(json!({"pattern": pattern, "multiline": true, "glob": "win.txt"}), &c).await;
        assert_eq!(out.content, "win.txt:2: foo", "{pattern}: {}", out.content);
    }
}

#[tokio::test]
async fn a_glob_with_a_directory_part_matches_the_path() {
    let (_d, c) = fixture();
    let out = Grep.run(json!({"pattern": "beta", "glob": "src/**/*.rs"}), &c).await;
    assert_eq!(out.content, "src/a.rs:3: fn beta() {}");
    let out = Grep.run(json!({"pattern": "beta", "glob": "**/*.rs"}), &c).await;
    assert_eq!(out.content, "src/a.rs:3: fn beta() {}");
    let out = Grep.run(json!({"pattern": "beta", "glob": "lib/**/*.rs"}), &c).await;
    assert!(out.content.contains("no match"), "{}", out.content);
}

#[tokio::test]
async fn files_only_lists_at_most_max_results_files() {
    let (d, c) = fixture();
    for i in 0..5 {
        std::fs::write(d.path().join(format!("f{i}.txt")), "hit\n").unwrap();
    }
    let out = Grep.run(json!({"pattern": "hit", "files_only": true, "max_results": 2}), &c).await;
    assert_eq!(out.content, "5 matches in 5 files\nf0.txt\nf1.txt\n… 3 more files", "{}", out.content);
}

/// Three files with 30, 25 and 2 matching lines (`hit 0` ...), so one file can crowd out the others.
fn crowded() -> (tempfile::TempDir, ToolContext) {
    let d = tempfile::tempdir().unwrap();
    for (name, n) in [("a.txt", 30), ("b.txt", 25), ("c.txt", 2)] {
        let body: String = (0..n).map(|i| format!("hit {i}\n")).collect();
        std::fs::write(d.path().join(name), body).unwrap();
    }
    let c = ToolContext::new(d.path().to_path_buf());
    (d, c)
}

#[tokio::test]
async fn one_file_shows_at_most_twenty_matches_and_says_how_many_it_left() {
    let (_d, c) = crowded();
    let out = Grep.run(json!({"pattern": "hit"}), &c).await;
    let lines: Vec<&str> = out.content.lines().collect();
    assert_eq!(lines.iter().filter(|l| l.starts_with("a.txt:")).count(), 20, "{}", out.content);
    assert_eq!(lines.iter().filter(|l| l.starts_with("b.txt:")).count(), 20, "{}", out.content);
    assert_eq!(lines.iter().filter(|l| l.starts_with("c.txt:")).count(), 2, "{}", out.content);
    let a_note = lines.iter().position(|l| *l == "… 10 more in this file").unwrap();
    assert_eq!(lines[a_note - 1], "a.txt:20: hit 19", "the note sits under its own file");
    let b_note = lines.iter().position(|l| *l == "… 5 more in this file").unwrap();
    assert_eq!(lines[b_note - 1], "b.txt:20: hit 19");
    assert_eq!(
        *lines.last().unwrap(),
        "… 15 more matches in 2 files (57 in all); narrow the pattern or the path",
        "{}",
        out.content
    );
}

#[tokio::test]
async fn max_per_file_raises_or_lowers_the_cap_per_file() {
    let (_d, c) = crowded();
    let out = Grep.run(json!({"pattern": "hit", "max_per_file": 30}), &c).await;
    assert_eq!(out.content.lines().filter(|l| l.starts_with("a.txt:")).count(), 30, "{}", out.content);
    assert!(!out.content.contains("more"), "{}", out.content);
    let out = Grep.run(json!({"pattern": "hit", "max_per_file": 100}), &c).await;
    assert!(!out.content.contains("more"), "nothing is left when the cap is above every file: {}", out.content);
    assert_eq!(out.content.lines().count(), 57);
    let out = Grep.run(json!({"pattern": "hit", "max_per_file": 1}), &c).await;
    assert_eq!(
        out.content,
        "a.txt:1: hit 0\n… 29 more in this file\nb.txt:1: hit 0\n… 24 more in this file\nc.txt:1: hit 0\n… 1 more in this file\n… 54 more matches in 3 files (57 in all); narrow the pattern or the path"
    );
}

#[tokio::test]
async fn max_results_counts_the_files_it_left_without_a_note_under_a_file_it_did_not_show() {
    let (_d, c) = crowded();
    let out = Grep.run(json!({"pattern": "hit", "max_results": 22}), &c).await;
    let lines: Vec<&str> = out.content.lines().collect();
    assert_eq!(lines.iter().filter(|l| l.starts_with("a.txt:")).count(), 20, "{}", out.content);
    assert_eq!(lines.iter().filter(|l| l.starts_with("b.txt:")).count(), 2, "{}", out.content);
    assert!(!lines.iter().any(|l| l.starts_with("c.txt:")), "{}", out.content);
    assert_eq!(
        *lines.last().unwrap(),
        "… 35 more matches in 3 files (57 in all); narrow the pattern or the path",
        "{}",
        out.content
    );
    assert!(lines.contains(&"… 10 more in this file") && lines.contains(&"… 23 more in this file"), "{}", out.content);
}

#[tokio::test]
async fn files_only_ignores_the_per_file_cap() {
    let (_d, c) = crowded();
    let out = Grep.run(json!({"pattern": "hit", "files_only": true, "max_per_file": 1}), &c).await;
    assert_eq!(out.content, "57 matches in 3 files\na.txt\nb.txt\nc.txt");
}

#[tokio::test]
async fn files_searched_together_come_back_in_path_order_every_time() {
    let d = tempfile::tempdir().unwrap();
    // more files than one batch, in folders, written in the opposite order of their names
    for i in (0..300).rev() {
        let dir = d.path().join(format!("d{}", i % 7));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join(format!("f{i:03}.txt")), format!("needle {i}\nhay\n")).unwrap();
    }
    let c = ToolContext::new(d.path().to_path_buf());
    let first = Grep.run(json!({"pattern": "needle", "max_results": 300}), &c).await.content;
    let paths: Vec<&str> = first.lines().map(|l| l.split(':').next().unwrap()).collect();
    assert_eq!(paths.len(), 300, "{first}");
    let mut sorted = paths.clone();
    sorted.sort();
    assert_eq!(paths, sorted, "the answer is in path order");
    for _ in 0..3 {
        assert_eq!(Grep.run(json!({"pattern": "needle", "max_results": 300}), &c).await.content, first);
    }
}

#[tokio::test]
async fn counting_stops_between_batches_once_enough_is_left_and_the_answer_says_so() {
    let d = tempfile::tempdir().unwrap();
    for i in 0..300 {
        let body: String = (0..30).map(|j| format!("hit {j}\n")).collect();
        std::fs::write(d.path().join(format!("f{i:03}.txt")), body).unwrap();
    }
    let c = ToolContext::new(d.path().to_path_buf());
    let out = Grep.run(json!({"pattern": "hit"}), &c).await.content;
    // 10 files show 20 matches each; the first batch (128 files) holds 3840 matches, 3640 of them left
    assert_eq!(
        out.lines().last().unwrap(),
        "… at least 3640 more matches in at least 128 files (at least 3840 in all; counting stopped after 128 of 300 files); narrow the pattern or the path",
        "{out}"
    );
    assert_eq!(out.lines().filter(|l| l.contains(":")).count(), 200, "{out}");
    assert_eq!(Grep.run(json!({"pattern": "hit"}), &c).await.content, out, "the same on every run");
    // files_only counts every file
    let out = Grep.run(json!({"pattern": "hit", "files_only": true, "max_results": 1}), &c).await.content;
    assert!(out.starts_with("9000 matches in 300 files\n"), "{out}");
}

#[tokio::test]
async fn a_compiled_program_that_holds_the_pattern_is_named_with_the_call_that_searches_it() {
    let (d, mut c) = fixture();
    std::fs::write(d.path().join("prog"), nexo_bin::fixtures::elf64(false).bytes).unwrap();
    // a name of its symbol table
    let pat = "helper";
    let out = Grep.run(json!({"pattern": pat}), &c).await;
    let what = nexo_binmagic::kind_at(&d.path().join("prog")).unwrap().facts(None);
    assert_eq!(
        out.content,
        format!("grep: no match for `{pat}` in .\n[prog holds a match and is not text: {what}; nexo bin strings prog --grep {pat} lists it]")
    );
    c.tool_names = std::sync::Arc::new(vec!["bin".into()]);
    let out = Grep.run(json!({"pattern": pat, "path": "prog"}), &c).await;
    assert!(
        out.content.ends_with(&format!("; bin {{\"command\": \"strings prog --grep {pat}\"}} lists it]")),
        "{}",
        out.content
    );
    // a pattern the program does not hold, and binary data that is no program, add nothing
    let out = Grep.run(json!({"pattern": "zq_not_in_any_file_zq"}), &c).await;
    assert_eq!(out.content, "grep: no match for `zq_not_in_any_file_zq` in .");
    let out = Grep.run(json!({"pattern": "alpha"}), &c).await;
    assert!(!out.content.contains("not text"), "{}", out.content);
}

#[cfg(unix)]
#[tokio::test]
async fn a_no_match_answer_says_how_many_symlinks_were_not_followed() {
    // the targets live outside the searched tree, as a shared folder or a vendored checkout does
    let outside = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(outside.path().join("shared")).unwrap();
    std::fs::write(outside.path().join("shared/lib.rs"), "fn gamma() {}\n").unwrap();
    std::fs::write(outside.path().join("real.rs"), "fn gamma() {}\n").unwrap();
    let d = tempfile::tempdir().unwrap();
    let c = ToolContext::new(d.path().to_path_buf());
    std::os::unix::fs::symlink(outside.path().join("shared"), d.path().join("vendor")).unwrap();
    std::os::unix::fs::symlink(outside.path().join("real.rs"), d.path().join("link.rs")).unwrap();
    std::os::unix::fs::symlink(outside.path().join("real.rs"), d.path().join("link.txt")).unwrap();
    let note = "[3 symlinks (1 to a directory) not followed; give the link's target as `path` to search it]";
    let out = Grep.run(json!({"pattern": "gamma"}), &c).await;
    assert!(out.content.starts_with("grep: no match for `gamma`") && out.content.ends_with(note), "{}", out.content);
    // a glob counts only the file links it would have searched, so link.txt drops out
    let out = Grep.run(json!({"pattern": "gamma", "glob": "*.rs"}), &c).await;
    assert!(
        out.content
            .ends_with("[2 symlinks (1 to a directory) not followed; give the link's target as `path` to search it]"),
        "{}",
        out.content
    );
    let out = Grep.run(json!({"pattern": "gamma", "path": "vendor"}), &c).await;
    assert!(out.content.contains("gamma"), "{}", out.content);
}

#[cfg(unix)]
#[tokio::test]
async fn a_match_answer_also_says_how_many_symlinks_were_not_followed() {
    let outside = tempfile::tempdir().unwrap();
    std::fs::write(outside.path().join("b.txt"), "hit\n").unwrap();
    let d = tempfile::tempdir().unwrap();
    let c = ToolContext::new(d.path().to_path_buf());
    std::fs::write(d.path().join("a.txt"), "hit\n").unwrap();
    std::os::unix::fs::symlink(outside.path(), d.path().join("l")).unwrap();
    let out = Grep.run(json!({"pattern": "hit"}), &c).await;
    assert!(out.content.starts_with("a.txt:1: hit"), "{}", out.content);
    assert_eq!(out.content.matches("a.txt:").count(), 1, "{}", out.content);
    assert!(out.content.contains("symlink") && out.content.contains("not followed"), "{}", out.content);
}

#[tokio::test]
async fn a_match_far_into_a_long_line_is_shown_with_its_column() {
    let d = tempfile::tempdir().unwrap();
    let c = ToolContext::new(d.path().to_path_buf());
    let line = format!("{}NEEDLE{}", "x".repeat(900), "x".repeat(94));
    assert_eq!(line.chars().count(), 1000);
    std::fs::write(d.path().join("long.txt"), format!("{line}\n")).unwrap();
    let out = Grep.run(json!({"pattern": "NEEDLE"}), &c).await;
    assert!(out.content.contains("NEEDLE"), "{}", out.content);
    assert!(out.content.contains("match at char 901"), "{}", out.content);
    assert!(out.content.contains("1000 chars"), "{}", out.content);
    // a match inside the head keeps the head cut
    let near = format!("NEEDLE{}", "x".repeat(994));
    std::fs::write(d.path().join("near.txt"), format!("{near}\n")).unwrap();
    let out = Grep.run(json!({"pattern": "NEEDLE", "path": "near.txt"}), &c).await;
    assert!(out.content.starts_with("near.txt:1: NEEDLE") && !out.content.contains("match at char"), "{}", out.content);
    // a match that starts inside the head cut but ends beyond it is not shown cut in half
    let straddle = format!("{}NEEDLE{}", "x".repeat(297), "x".repeat(700));
    std::fs::write(d.path().join("straddle.txt"), format!("{straddle}\n")).unwrap();
    let out = Grep.run(json!({"pattern": "NEEDLE", "path": "straddle.txt"}), &c).await;
    assert!(out.content.contains("NEEDLE") && out.content.contains("match at char 298"), "{}", out.content);
}

#[tokio::test]
async fn a_multiline_search_also_windows_a_far_match_in_a_long_line() {
    let d = tempfile::tempdir().unwrap();
    let c = ToolContext::new(d.path().to_path_buf());
    let line = format!("{}NEEDLE{}", "x".repeat(900), "x".repeat(94));
    std::fs::write(d.path().join("long.txt"), format!("{line}\n")).unwrap();
    let out = Grep.run(json!({"pattern": "NEEDLE", "multiline": true}), &c).await;
    assert!(out.content.contains("NEEDLE") && out.content.contains("match at char 901"), "{}", out.content);
}

#[tokio::test]
async fn the_window_of_a_long_line_shows_no_half_of_a_key() {
    nexo_core::secrets::on_for_tests();
    let key = format!("gh{}{}", "p_", "a7Kd9Qx2Lm4Zr8Tb6Wn3".repeat(2));
    let d = tempfile::tempdir().unwrap();
    let c = ToolContext::new(d.path().to_path_buf());
    for gap in 45..80 {
        let line = format!("{} {key} {}NEEDLE {}", "a ".repeat(200), "b ".repeat(gap), "c ".repeat(200));
        std::fs::write(d.path().join("long.txt"), line).unwrap();
        let out = Grep.run(json!({"pattern": "NEEDLE"}), &c).await.content;
        assert!(out.contains("NEEDLE") && !out.contains(&key[..12]) && !out.contains(&key[30..]), "{gap}: {out}");
    }
}
