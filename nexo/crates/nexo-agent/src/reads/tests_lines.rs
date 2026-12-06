use super::tests::result;
use super::*;

/// What the tool shows of lines `from..=to` of `lines`: numbered, as `read` prints them.
fn shown_lines(lines: &[String], from: usize, to: usize) -> String {
    (from..=to).map(|i| format!("{:>6}│ {}\n", i, lines[i - 1])).collect()
}

/// The `text` of the display of such a read: the lines themselves, a newline each.
fn raw_text(lines: &[String], from: usize, to: usize) -> String {
    (from..=to).map(|i| format!("{}\n", lines[i - 1])).collect()
}

#[test]
fn a_read_cut_at_the_size_cap_still_registers_the_lines_it_showed() {
    let d = tempfile::tempdir().unwrap();
    let p = d.path().join("big.rs");
    let lines: Vec<String> = (1..=1500).map(|i| format!("let value_{i} = {i};")).collect();
    std::fs::write(&p, lines.join("\n") + "\n").unwrap();
    let mut r = Reads::default();
    // the tool stopped after 1000 lines: what it printed is less than the lines asked for
    let head = raw_text(&lines, 1, 1000);
    assert!(r.after_read_shown(&p, "big.rs", 1, 2000, "c1", head.chars().count(), &head).is_none());
    // lines past the cut were never shown
    r.note_view(&[result("c1", &shown_lines(&lines, 1, 1000))]);
    assert!(r.after_read(&p, "big.rs", Some(990), 30, "c3", usize::MAX).is_none());
    r.note_view(&[result("c1", &shown_lines(&lines, 1, 1000))]);
    let note = r.after_read(&p, "big.rs", Some(200), 60, "c2", usize::MAX).expect("lines 200-259 are in view");
    assert!(note.contains("not repeated"), "{note}");
}

#[test]
fn a_line_the_tool_shortened_is_not_registered() {
    let d = tempfile::tempdir().unwrap();
    let p = d.path().join("min.js");
    let mut lines: Vec<String> = (1..=6).map(|i| format!("line {i}")).collect();
    // one character over the limit: the tool prints 1999 of them and a `…`, so the printed size is still the asked size
    lines[2] = "x".repeat(2001);
    std::fs::write(&p, lines.join("\n") + "\n").unwrap();
    let mut shown = lines.clone();
    shown[2] = format!("{}…", "x".repeat(1999));
    let text = raw_text(&shown, 1, 6);
    let mut r = Reads::default();
    assert!(r.after_read_shown(&p, "min.js", 1, 2000, "c1", text.chars().count(), &text).is_none());
    r.note_view(&[result("c1", &shown_lines(&shown, 1, 6))]);
    // the lines before the cut one are held
    let note = r.after_read(&p, "min.js", Some(1), 2, "c2", usize::MAX).expect("in view");
    assert!(note.contains("not repeated"), "{note}");
    // the shortened line and what follows it are not: a print of them is sent in full
    r.note_view(&[result("c1", &shown_lines(&shown, 1, 6))]);
    assert!(r.after_read(&p, "min.js", Some(3), 1, "c3", usize::MAX).is_none());
    r.note_view(&[result("c1", &shown_lines(&shown, 1, 6))]);
    assert!(r.after_read(&p, "min.js", Some(4), 3, "c4", usize::MAX).is_none());
}

/// What `read` returns for `lines` from line `from` of a file, as its result.
fn read_out(lines: &[String], from: usize, to: usize) -> ToolOutput {
    ToolOutput::ok(shown_lines(lines, from, to)).with_display(ToolDisplay::File {
        path: "f".into(),
        text: raw_text(lines, from, to),
        start_line: from,
    })
}

#[test]
fn a_symbol_read_registers_the_lines_of_the_symbol_not_the_top_of_the_file() {
    let d = tempfile::tempdir().unwrap();
    let p = d.path().join("big.rs");
    let lines: Vec<String> = (1..=600).map(|i| format!("let value_{i} = {i};")).collect();
    std::fs::write(&p, lines.join("\n") + "\n").unwrap();
    let mut r = Reads::default();
    // `symbol` has no offset: the display says where the item starts
    let out = read_out(&lines, 500, 529);
    assert!(r.after_read_result(&p, "big.rs", None, 2000, true, "c1", &out).is_none());
    r.note_view(&[result("c1", &out.content)]);
    // lines 1-30 were never shown
    assert!(r.after_read(&p, "big.rs", Some(1), 30, "c2", usize::MAX).is_none());
    // the symbol's own lines were
    r.note_view(&[result("c1", &out.content)]);
    let note = r.after_read(&p, "big.rs", Some(510), 10, "c3", usize::MAX).expect("510-519 are in view");
    assert!(note.contains("not repeated"), "{note}");
    // the same symbol again is a repeat (an ask right after a note gets the lines, so one goes in between)
    assert!(r.after_read(&p, "big.rs", Some(1), 30, "c5", usize::MAX).is_none());
    r.note_view(&[result("c1", &out.content)]);
    let again = r.after_read_result(&p, "big.rs", None, 2000, true, "c4", &out).expect("the symbol repeats");
    assert!(again.contains("not repeated"), "{again}");
}

#[test]
fn a_notebook_read_registers_nothing() {
    let d = tempfile::tempdir().unwrap();
    let p = d.path().join("nb.ipynb");
    // the file's lines are JSON; a read shows the cells as text, so even text that looks alike is not those lines
    let json: Vec<String> = (1..=40).map(|i| format!("  \"key{i}\": {i},")).collect();
    std::fs::write(&p, json.join("\n") + "\n").unwrap();
    let out = read_out(&json, 1, 6);
    let mut r = Reads::default();
    assert!(r.after_read_result(&p, "nb.ipynb", None, 2000, false, "c1", &out).is_none());
    r.note_view(&[result("c1", &out.content)]);
    assert!(r.after_read(&p, "nb.ipynb", Some(1), 6, "c2", usize::MAX).is_none(), "JSON lines 1-6 were not shown");
}

#[test]
fn a_read_of_a_whole_file_is_registered_from_its_display() {
    let d = tempfile::tempdir().unwrap();
    let p = d.path().join("a.txt");
    let lines: Vec<String> = (1..=12).map(|i| format!("alpha {i}")).collect();
    std::fs::write(&p, lines.join("\n") + "\n").unwrap();
    let out = read_out(&lines, 3, 12);
    let mut r = Reads::default();
    assert!(r.after_read_result(&p, "a.txt", Some(3), 2000, false, "c1", &out).is_none());
    r.note_view(&[result("c1", &out.content)]);
    assert!(r.after_read(&p, "a.txt", Some(1), 5, "c2", usize::MAX).is_none(), "lines 1-2 were not shown");
    r.note_view(&[result("c1", &out.content)]);
    let note = r.after_read(&p, "a.txt", Some(4), 5, "c3", usize::MAX).expect("4-8 are in view");
    assert!(note.contains("not repeated"), "{note}");
}

#[test]
fn a_paths_call_of_one_file_is_a_read_of_that_file() {
    let one = |v: serde_json::Value| one_read_path(&v);
    assert_eq!(one(serde_json::json!({"path": "a.rs"})).as_deref(), Some("a.rs"));
    assert_eq!(one(serde_json::json!({"paths": ["a.rs"]})).as_deref(), Some("a.rs"));
    assert_eq!(one(serde_json::json!({"paths": ["a.rs"], "path": "a.rs"})).as_deref(), Some("a.rs"));
    assert_eq!(one(serde_json::json!({"paths": ["a.rs", "b.rs"]})), None);
    assert_eq!(one(serde_json::json!({"paths": ["a.rs"], "path": "b.rs"})), None);
    assert_eq!(one(serde_json::json!({})), None);
}

#[test]
fn the_sections_keep_the_text_of_their_lines() {
    let la: Vec<String> = (1..=3).map(|i| format!("alpha {i}")).collect();
    let secs = sections(&many(&[("a.txt", &la)]));
    assert_eq!(secs.len(), 1);
    assert_eq!(secs[0].texts, la);
    assert_eq!(secs[0].shown.map(|(first, n, _)| (first, n)), Some((1, 3)));
}

#[test]
fn a_shortened_line_in_a_multi_file_read_is_not_registered() {
    let d = tempfile::tempdir().unwrap();
    let (a, b) = (d.path().join("a.txt"), d.path().join("b.txt"));
    let mut la: Vec<String> = (1..=8).map(|i| format!("alpha {i}")).collect();
    la[3] = "x".repeat(2001);
    let lb: Vec<String> = (1..=8).map(|i| format!("beta {i}")).collect();
    std::fs::write(&a, la.join("\n") + "\n").unwrap();
    std::fs::write(&b, lb.join("\n") + "\n").unwrap();
    let mut sa = la.clone();
    sa[3] = format!("{}…", "x".repeat(1999));
    let content = many(&[("a.txt", &sa), ("b.txt", &lb)]);
    let paths = vec![a.to_string_lossy().into_owned(), b.to_string_lossy().into_owned()];
    let mut r = Reads::default();
    assert!(r.after_paths(d.path(), &paths, None, 2000, &content, "c1").is_none());
    r.note_view(&[result("c1", &content)]);
    assert!(r.after_read(&a, "a.txt", Some(5), 2, "c2", usize::MAX).is_none(), "past the shortened line");
    r.note_view(&[result("c1", &content)]);
    assert!(r.after_read(&a, "a.txt", Some(4), 1, "c3", usize::MAX).is_none(), "the shortened line itself");
    r.note_view(&[result("c1", &content)]);
    let note = r.after_read(&a, "a.txt", Some(1), 3, "c4", usize::MAX).expect("1-3 are in view");
    assert!(note.contains("not repeated"), "{note}");
}

fn many(files: &[(&str, &[String])]) -> String {
    files.iter().map(|(n, l)| format!("=== {n} ===\n{}", shown_lines(l, 1, l.len()))).collect()
}

#[test]
fn the_files_of_a_multi_file_read_are_registered() {
    let d = tempfile::tempdir().unwrap();
    let (a, b) = (d.path().join("a.txt"), d.path().join("b.txt"));
    let la: Vec<String> = (1..=12).map(|i| format!("alpha {i}")).collect();
    let lb: Vec<String> = (1..=12).map(|i| format!("beta {i}")).collect();
    std::fs::write(&a, la.join("\n") + "\n").unwrap();
    std::fs::write(&b, lb.join("\n") + "\n").unwrap();
    let content = many(&[("a.txt", &la), ("b.txt", &lb)]);
    let paths = vec![a.to_string_lossy().into_owned(), b.to_string_lossy().into_owned()];
    let mut r = Reads::default();
    // the answer itself is not touched: nothing of it was in view before
    assert!(r.after_paths(d.path(), &paths, None, 2000, &content, "c1").is_none());
    r.note_view(&[result("c1", &content)]);
    let note = r.after_read(&a, "a.txt", Some(3), 2, "c2", usize::MAX).expect("a.txt is in view");
    assert!(note.contains("not repeated"), "{note}");
    // a repeated multi-file call gets a note in each section; the first one was asked on its own just now
    r.note_view(&[result("c1", &content)]);
    let again = r.after_paths(d.path(), &paths, None, 2000, &content, "c3").expect("sections repeat");
    assert!(again.contains("=== b.txt ==="), "{again}");
    assert!(again.contains("not repeated"), "{again}");
    assert!(!again.contains("beta 7"), "{again}");
}

#[test]
fn a_file_read_alone_is_not_sent_again_in_a_later_multi_file_read() {
    let d = tempfile::tempdir().unwrap();
    let (a, b) = (d.path().join("a.txt"), d.path().join("b.txt"));
    let la: Vec<String> = (1..=12).map(|i| format!("alpha {i}")).collect();
    let lb: Vec<String> = (1..=12).map(|i| format!("beta {i}")).collect();
    std::fs::write(&a, la.join("\n") + "\n").unwrap();
    std::fs::write(&b, lb.join("\n") + "\n").unwrap();
    let mut r = Reads::default();
    assert!(r.after_read(&a, "a.txt", None, 2000, "c1", usize::MAX).is_none());
    r.note_view(&[result("c1", &shown_lines(&la, 1, 12))]);
    let content = many(&[("a.txt", &la), ("b.txt", &lb)]);
    let paths = vec![a.to_string_lossy().into_owned(), b.to_string_lossy().into_owned()];
    let out = r.after_paths(d.path(), &paths, None, 2000, &content, "c2").expect("a.txt repeats");
    assert!(out.contains("a.txt: unchanged since shown above"), "{out}");
    assert!(!out.contains("alpha 7"), "{out}");
    assert!(out.contains("beta 7"), "b.txt was not seen: {out}");
}
