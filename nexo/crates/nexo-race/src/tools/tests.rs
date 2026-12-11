use super::*;
use serde_json::json;

#[test]
fn a_debugger_call_looks_at_the_program_or_moves_it() {
    let e = |c: &str| debug_effect("debug", Some(&json!({"command": c})));
    assert_eq!(e("bt 5"), Some(DbgEffect::Look));
    assert_eq!(e("-s ab regs"), Some(DbgEffect::Look));
    assert_eq!(e("cont --wait 5"), Some(DbgEffect::Move));
    assert_eq!(e("setreg rax 1"), Some(DbgEffect::Move));
    assert_eq!(e("do \"break f; bt\""), Some(DbgEffect::Look));
    assert_eq!(e("do \"break f; cont; bt\""), Some(DbgEffect::Move));
    assert_eq!(e("note crash: here"), Some(DbgEffect::Still));
    assert_eq!(e("checkpoints"), Some(DbgEffect::Look));
    assert_eq!(e("restart 1"), Some(DbgEffect::Move));
    assert_eq!(e("heap"), Some(DbgEffect::Look));
    assert_eq!(e("heap leaks"), Some(DbgEffect::Look));
    assert_eq!(e("heap on"), Some(DbgEffect::Still));
    assert_eq!(debug_effect("bash", Some(&json!({"command": "cont"}))), None);
    assert_eq!(debug_effect("debug", None), None);
    assert_eq!(debug_session(Some(&json!({"command": "bt", "session": "s2"}))), "s2");
    assert_eq!(debug_session(Some(&json!({"command": "-s ab bt"}))), "ab");
    assert_eq!(debug_session(Some(&json!({"command": "bt"}))), "");
}

#[test]
fn a_here_document_sent_to_a_file_is_a_whole_write() {
    let cmd = "cd /w && cat > src/a.rs <<'EOF'\nfn a() -> i32 {\n    7\n}\nEOF\ncargo build";
    assert_eq!(heredoc_writes(cmd), vec![("src/a.rs".to_string(), "fn a() -> i32 {\n    7\n}\n".to_string())]);
    let cmd = "cat <<EOF > notes.txt\nluck 5 -> 112\nEOF";
    assert_eq!(heredoc_writes(cmd), vec![("notes.txt".to_string(), "luck 5 -> 112\n".to_string())]);
    assert_eq!(heredoc_writes("tee ./b.sh <<-X\n\techo hi\n\tX")[0], ("b.sh".to_string(), "echo hi\n".to_string()));
    // an append, a program reading its input and a heredoc to a device are not whole writes of a file
    assert!(heredoc_writes("cat >> log.txt <<EOF\nmore\nEOF").is_empty());
    assert!(heredoc_writes("tee -a log.txt <<EOF\nmore\nEOF").is_empty());
    assert!(heredoc_writes("node - <<'EOF' > out.txt\nconsole.log(1)\nEOF").is_empty());
    assert!(heredoc_writes("cat > /dev/null <<EOF\nx\nEOF").is_empty());
    // a program fed by the here-document writes its own output, wherever it goes
    assert!(heredoc_writes("node - <<'EOF' 2>&1 | tee run.log\nconsole.log(42)\nEOF").is_empty());
    assert!(heredoc_writes("cat <<'EOF' | node > out.csv\nconsole.log(1)\nEOF").is_empty());
    assert!(heredoc_writes("tee --append log.txt <<EOF\nmore\nEOF").is_empty());
    assert!(heredoc_writes("tee -i -a log.txt <<EOF\nmore\nEOF").is_empty());
    // a bare cat piped to tee, and a tee with other flags, write the text whole
    assert_eq!(heredoc_writes("cat <<EOF | tee c.txt\nhi\nEOF"), vec![("c.txt".to_string(), "hi\n".to_string())]);
    assert_eq!(heredoc_writes("tee -i d.txt <<EOF >/dev/null\nhi\nEOF")[0].0, "d.txt");
    // the last of two writes of one file is what it holds
    let two = "cat > a.txt <<EOF\none\nEOF\ncat > a.txt <<EOF\ntwo\nEOF";
    assert_eq!(heredoc_writes(two), vec![("a.txt".to_string(), "two\n".to_string())]);
}

#[test]
fn kinds() {
    assert_eq!(classify("Read", Some(&json!({"file_path": "a.rs"}))).0, Kind::Read);
    assert_eq!(classify("mystery", Some(&json!({"command": "ls"}))).0, Kind::Exec);
}

#[test]
fn a_symbol_read_is_a_partial_read() {
    let args = json!({"path": "a.rs", "symbol": "Engine::run"});
    assert!(partial_read("read", Some(&args)));
    assert_eq!(read_part("read", Some(&args)).as_deref(), Some("the item Engine::run"));
    assert!(!partial_read("read", Some(&json!({"path": "a.rs"}))));
}

#[test]
fn an_editor_view_is_a_read() {
    let view = json!({"command": "view", "path": "a.rs", "view_range": [1, 20]});
    assert_eq!(classify("str_replace_based_edit_tool", Some(&view)).0, Kind::Read);
    assert!(partial_read("str_replace_editor", Some(&view)));
    let edit = json!({"command": "str_replace", "path": "a.rs", "old_str": "a", "new_str": "b"});
    assert_eq!(classify("str_replace_based_edit_tool", Some(&edit)).0, Kind::Write);
}

#[test]
fn a_kind_word_counts_only_as_a_whole_word_of_the_name() {
    for (name, kind) in [
        ("Read", Kind::Read),
        ("read_file", Kind::Read),
        ("readFile", Kind::Read),
        ("readfile", Kind::Read),
        ("get_file_contents", Kind::Read),
        ("recall", Kind::Read),
        ("Edit", Kind::Write),
        ("MultiEdit", Kind::Write),
        ("multiedit", Kind::Write),
        ("apply_patch", Kind::Write),
        ("write_file", Kind::Write),
        ("Grep", Kind::Search),
        ("LS", Kind::Search),
        ("list_dir", Kind::Search),
        ("listdir", Kind::Search),
        ("codebase_search", Kind::Search),
        ("Bash", Kind::Exec),
        ("run_command", Kind::Exec),
        ("run_terminal_cmd", Kind::Exec),
        ("mcp__chat__get_thread", Kind::Other),
        ("slack_get_thread_replies", Kind::Other),
        ("list_notifications", Kind::Search),
        ("get_category", Kind::Other),
        ("get_spreadsheet", Kind::Other),
        ("get_details", Kind::Other),
        ("fetch_urls", Kind::Other),
    ] {
        assert_eq!(classify(name, None).0, kind, "{name}");
    }
}

#[test]
fn a_command_that_only_prints_files_is_told_from_a_process() {
    for read in [
        "cat src/app.css",
        "cd material; sed -n 1,60p assembly-B.txt; echo ====; sed -n 1,60p assembly-C.txt",
        "cd data && head -100 rows.csv | cut -d, -f1-3",
        r#"sed -n 60,200p a.txt | grep -n "var_80\|var_C0""#,
        "grep -n 'a|b; c' notes.md",
        "nl -ba main.go | tail -40",
        "ls src; cat src/main.rs",
        "find . -name '*.csv' | head",
    ] {
        assert!(prints_files(read), "{read}");
    }
    for process in [
        "cargo test 2>&1 | tail -50",
        "./run.sh | head",
        "sed -i 's/a/b/' a.txt",
        "cd material; echo ====",
        "cat a.txt | sort | uniq -c",
        "find . -name '*.o' -delete",
        "ls -la; make",
        "cat a.txt || make",
    ] {
        assert!(!prints_files(process), "{process}");
    }
}

#[test]
fn printed_files_are_the_files_a_print_command_reads() {
    let files = |c: &str| printed_files(c);
    assert_eq!(files("cat src/parser.rs"), ["src/parser.rs"]);
    assert_eq!(files("sed -n '40,80p' src/parser.rs"), ["src/parser.rs"]);
    assert_eq!(files("head -n 40 a.txt b.txt"), ["a.txt", "b.txt"]);
    assert_eq!(files("grep -n 'fn parse' src/parser.rs"), ["src/parser.rs"]);
    assert_eq!(files("grep -A 3 -e parse lib.rs"), ["lib.rs"]);
    assert_eq!(files("cd src && nl -ba main.rs | tail -40"), ["main.rs"]);
    assert!(files("sed -i 's/a/b/' a.txt").is_empty());
    assert!(files("cargo test 2>&1 | tail -50").is_empty());
}

#[test]
fn the_printing_parts_of_any_line_are_found() {
    let files = |c: &str| files_printed_by_parts(c);
    assert_eq!(files("cat brief.md; cd x && git log"), ["brief.md"]);
    assert_eq!(files("head -50 a.rs && cargo build"), ["a.rs"]);
    assert!(files("sed -i s/a/b/ f.rs; cat f.rs").is_empty());
    assert!(files("find . -name '*.rs' -exec cat {} +; cat a").is_empty());
    assert!(files("cat a | wc -l").is_empty());
    assert_eq!(files("cat a | grep x"), ["a"]);
    assert!(files("cargo test 2>&1 | tail -50").is_empty());
}

#[test]
fn what_a_print_holds_of_a_file_is_told() {
    let part = |c: &str, f: &str| shell_part(c, f);
    assert_eq!(part("cat a.rs", "a.rs"), None);
    assert_eq!(part("head -50 a.rs && cargo build", "a.rs").as_deref(), Some("first 50 lines"));
    assert_eq!(part("head -n 7 a.rs", "a.rs").as_deref(), Some("first 7 lines"));
    assert_eq!(part("head a.rs", "a.rs").as_deref(), Some("first 10 lines"));
    assert_eq!(part("head -c 100 a.rs", "a.rs").as_deref(), Some("part of the file"));
    assert_eq!(part("tail -c 100 a.rs", "a.rs").as_deref(), Some("part of the file"));
    assert_eq!(part("tail -n +30 a.rs", "a.rs").as_deref(), Some("from line 30"));
    assert_eq!(part("tail a.rs", "a.rs").as_deref(), Some("last 10 lines"));
    assert_eq!(part("tail -n 40 a.rs", "a.rs").as_deref(), Some("last 40 lines"));
    assert_eq!(part("sed -n 10,90p a.rs", "a.rs").as_deref(), Some("lines 10-90"));
    assert_eq!(part("grep -n x a.rs", "a.rs").as_deref(), Some("matching lines"));
    assert_eq!(part("cat a.rs | tail -5", "a.rs").as_deref(), Some("part of the file"));
    assert_eq!(read_part("read_file", Some(&json!({"path": "a.rs"}))), None);
    assert_eq!(
        read_part("read_file", Some(&json!({"path": "a.rs", "offset": 1, "limit": 300}))).as_deref(),
        Some("lines 1-300 of a paged read")
    );
}

#[test]
fn the_lines_a_read_asks_for_are_read_whatever_the_tool_calls_them() {
    assert_eq!(read_range(Some(&json!({"path": "a.rs"}))), (1, u64::MAX));
    assert_eq!(read_range(None), (1, u64::MAX));
    assert_eq!(read_range(Some(&json!({"path": "a.rs", "offset": 10, "limit": 5}))), (10, 14));
    assert_eq!(read_range(Some(&json!({"path": "a.rs", "limit": 40}))), (1, 40));
    assert_eq!(read_range(Some(&json!({"path": "a.rs", "offset": 7}))), (7, u64::MAX));
    assert_eq!(read_range(Some(&json!({"path": "a.rs", "start_line": 3, "end_line": 9}))), (3, 9));
    assert_eq!(read_range(Some(&json!({"path": "a.rs", "end_line": 9}))), (1, 9));
    assert_eq!(read_range(Some(&json!({"path": "a.rs", "view_range": [20, 30]}))), (20, 30));
    assert_eq!(read_range(Some(&json!({"path": "a.rs", "view_range": [20, -1]}))), (20, u64::MAX));
    // a last line before the first, or a line of 0, reads as the first
    assert_eq!(read_range(Some(&json!({"path": "a.rs", "start": 8, "end": 2}))), (8, 8));
    assert_eq!(read_range(Some(&json!({"path": "a.rs", "offset": 0, "limit": 0}))), (1, u64::MAX));
}

#[test]
fn whole_writes_and_edits() {
    let w = json!({"path": "a.rs", "content": "fn a() {}"});
    assert_eq!(full_write("write", Some(&w)), Some("fn a() {}"));
    assert_eq!(full_write("write_file", Some(&json!({"file_path": "a.rs", "content": "x"}))), Some("x"));
    let e = json!({"path": "a.rs", "old_string": "a", "new_string": "bc"});
    assert_eq!(full_write("edit", Some(&e)), None);
    assert_eq!(edit_size(Some(&e)), 3);
    let create = json!({"command": "create", "path": "a.rs", "file_text": "y"});
    assert_eq!(full_write("str_replace_based_edit_tool", Some(&create)), Some("y"));
}

#[test]
fn writes() {
    assert_eq!(shell_writes("echo hi > out.txt && tee -a log.md"), vec!["out.txt", "log.md"]);
    let script = "python3 - <<'EOF'\np = Path('a/b.txt')\np.write_text('x')\nEOF";
    assert_eq!(shell_writes(script), vec!["a/b.txt"]);
}

#[test]
fn a_read_of_several_files_has_no_one_path() {
    let two = json!({"paths": ["a.rs", "b.rs"]});
    assert_eq!(classify("read", Some(&two)), (Kind::Read, None, None));
    // the same list with `path` among it is still several files
    assert_eq!(classify("read", Some(&json!({"path": "a.rs", "paths": ["b.rs"]}))).1, None);
    // one file named in a list is that file, and a plain `path` is unchanged
    assert_eq!(classify("read", Some(&json!({"paths": ["a.rs"]}))).1.as_deref(), Some("a.rs"));
    assert_eq!(classify("read", Some(&json!({"paths": ["a.rs", "a.rs"]}))).1.as_deref(), Some("a.rs"));
    assert_eq!(classify("read", Some(&json!({"path": "a.rs"}))).1.as_deref(), Some("a.rs"));
    assert_eq!(classify("read", Some(&json!({"path": "a.rs", "paths": ["a.rs"]}))).1.as_deref(), Some("a.rs"));
}
