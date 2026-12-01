use super::*;

const SRC: &str = "use std::fmt;\n\n/// Adds.\n#[inline]\npub fn add(a: i32, b: i32) -> i32 {\n    a + b\n}\n\n/// A point.\n#[derive(Debug, Clone)]\npub struct Point {\n    x: i32,\n}\n\nimpl Point {\n    /// New.\n    pub fn new(x: i32) -> Self {\n        Point { x }\n    }\n    fn same(&self) {}\n}\n\nimpl Other {\n    fn same(&self) {}\n}\n\nfn twice() {}\nmod m {\n    fn twice() {}\n}\n";

fn setup(src: &str, name: &str) -> (tempfile::TempDir, ToolContext) {
    let d = tempfile::tempdir().unwrap();
    std::fs::write(d.path().join(name), src).unwrap();
    let c = ToolContext::new(d.path().to_path_buf());
    (d, c)
}

fn lines(s: &str, a: usize, b: usize) -> String {
    s.split_inclusive('\n').skip(a - 1).take(b - a + 1).collect()
}

#[tokio::test]
async fn a_free_fn_is_replaced_with_its_docs_and_attributes_and_the_rest_is_untouched() {
    let (d, c) = setup(SRC, "a.rs");
    let new = "/// Adds three.\npub fn add(a: i32, b: i32) -> i32 {\n    a + b + 3\n}";
    let out = Edit.run(json!({"path": "a.rs", "symbol": "add", "new_string": new}), &c).await;
    assert!(!out.is_error, "{}", out.content);
    let now = std::fs::read_to_string(d.path().join("a.rs")).unwrap();
    assert_eq!(now, SRC.replace("/// Adds.\n#[inline]\npub fn add(a: i32, b: i32) -> i32 {\n    a + b\n}", new));
    assert!(out.content.contains("applied and verified"), "{}", out.content);
}

#[tokio::test]
async fn a_method_is_found_as_type_method() {
    let (d, c) = setup(SRC, "a.rs");
    let new = "    pub fn new(x: i32) -> Self {\n        Point { x: x + 1 }\n    }";
    let out = Edit.run(json!({"path": "a.rs", "symbol": "Point::new", "new_string": new}), &c).await;
    assert!(!out.is_error, "{}", out.content);
    let now = std::fs::read_to_string(d.path().join("a.rs")).unwrap();
    // the doc comment belongs to the range, so the new text carries it or loses it
    assert!(
        now.contains("impl Point {\n    pub fn new(x: i32) -> Self {\n        Point { x: x + 1 }\n    }\n    fn same"),
        "{now}"
    );
    // `Type::method` tells two methods of one name apart
    let out =
        Edit.run(json!({"path": "a.rs", "symbol": "Other::same", "new_string": "    fn same(&self) { 1; }"}), &c).await;
    assert!(!out.is_error, "{}", out.content);
}

#[tokio::test]
async fn a_struct_with_derive_and_docs_is_replaced_whole_and_the_outside_is_byte_identical() {
    let (d, c) = setup(SRC, "a.rs");
    let new = "/// A point.\n#[derive(Debug)]\npub struct Point {\n    x: i64,\n}";
    let out = Edit.run(json!({"path": "a.rs", "symbol": "Point", "new_string": new}), &c).await;
    assert!(!out.is_error, "{}", out.content);
    let now = std::fs::read_to_string(d.path().join("a.rs")).unwrap();
    assert_eq!(lines(&now, 1, 8), lines(SRC, 1, 8));
    assert_eq!(lines(&now, 9, 13), format!("{new}\n"));
    assert_eq!(
        now.split_inclusive('\n').skip(13).collect::<String>(),
        SRC.split_inclusive('\n').skip(13).collect::<String>()
    );
    // an impl block by its own name
    let out = Edit.run(json!({"path": "a.rs", "symbol": "impl Other", "new_string": "impl Other {}"}), &c).await;
    assert!(!out.is_error, "{}", out.content);
}

#[tokio::test]
async fn an_ambiguous_name_lists_the_ranges() {
    let (d, c) = setup(SRC, "a.rs");
    let out = Edit.run(json!({"path": "a.rs", "symbol": "same", "new_string": "fn same() {}"}), &c).await;
    assert!(
        out.is_error && out.content.contains("ambiguous") && out.content.contains("lines 20-20, 24-24"),
        "{}",
        out.content
    );
    assert_eq!(std::fs::read_to_string(d.path().join("a.rs")).unwrap(), SRC);
}

#[tokio::test]
async fn a_missing_name_suggests_close_ones() {
    let (_d, c) = setup(SRC, "a.rs");
    let out = Edit.run(json!({"path": "a.rs", "symbol": "Add", "new_string": "fn x() {}"}), &c).await;
    assert!(out.is_error && out.content.contains("not found in a.rs; close: add"), "{}", out.content);
    let out = Edit.run(json!({"path": "a.rs", "symbol": "zzzzzz", "new_string": "fn x() {}"}), &c).await;
    assert!(out.is_error && out.content.ends_with("not found in a.rs"), "{}", out.content);
}

#[tokio::test]
async fn other_files_unparsable_files_and_mixed_entries_are_refused() {
    let (d, c) = setup("def f(): pass\n", "a.py");
    let out = Edit.run(json!({"path": "a.py", "symbol": "f", "new_string": "x"}), &c).await;
    assert!(out.is_error && out.content.contains("Rust (.rs) files only"), "{}", out.content);
    std::fs::write(d.path().join("b.rs"), "fn f( {\n").unwrap();
    let out = Edit.run(json!({"path": "b.rs", "symbol": "f", "new_string": "x"}), &c).await;
    assert!(
        out.is_error && out.content.contains("cannot parse") && out.content.contains("old_string"),
        "{}",
        out.content
    );
    let out = Edit.run(json!({"path": "b.rs", "symbol": "f", "old_string": "f", "new_string": "x"}), &c).await;
    assert!(out.is_error && out.content.contains("either `symbol` or `old_string`"), "{}", out.content);
    assert_eq!(std::fs::read_to_string(d.path().join("b.rs")).unwrap(), "fn f( {\n");
}

#[tokio::test]
async fn a_symbol_and_an_old_string_change_share_one_call() {
    let (d, c) = setup("fn a() -> i32 {\n    1\n}\nfn b() -> i32 {\n    2\n}\n", "a.rs");
    let out = Edit
        .run(
            json!({"path": "a.rs", "edits": [
                {"symbol": "a", "new_string": "fn a() -> i32 {\n    10\n}"},
                {"old_string": "    2", "new_string": "    20"}
            ]}),
            &c,
        )
        .await;
    assert!(!out.is_error, "{}", out.content);
    assert!(out.content.contains("(2 changes)"), "{}", out.content);
    assert_eq!(
        std::fs::read_to_string(d.path().join("a.rs")).unwrap(),
        "fn a() -> i32 {\n    10\n}\nfn b() -> i32 {\n    20\n}\n"
    );
}

#[test]
fn resolving_a_symbol_gives_the_items_real_text_not_a_marker() {
    let new = "    pub fn new(x: i32) -> Self {\n        Point { x: 0 }\n    }";
    let r = resolve(&json!({"symbol": "Point::new", "new_string": new}), SRC, "a.rs").unwrap();
    assert_eq!(
        r.changes,
        vec![(
            "    /// New.\n    pub fn new(x: i32) -> Self {\n        Point { x }\n    }".to_string(),
            new.to_string(),
            false
        )]
    );
    assert!(r.edited.contains("Point { x: 0 }") && r.edited.contains("fn same(&self) {}"));
    assert!(resolve(&json!({"symbol": "nope", "new_string": "x"}), SRC, "a.rs").is_err());
}

#[tokio::test]
async fn a_file_changed_after_the_preview_is_refused_not_misapplied() {
    let (d, c) = setup(SRC, "a.rs");
    let path = d.path().join("a.rs");
    c.seen.mark(&path);
    // the preview: what the item is now
    let before = resolve(&json!({"symbol": "add", "new_string": "fn add() {}"}), SRC, "a.rs").unwrap();
    assert!(before.changes[0].0.contains("a + b"));
    // the file moves on before the call runs
    std::fs::write(&path, format!("{SRC}// changed elsewhere\n")).unwrap();
    let out = Edit.run(json!({"path": "a.rs", "symbol": "add", "new_string": "fn add() {}"}), &c).await;
    assert!(out.is_error && out.content.contains("changed since you last read it"), "{}", out.content);
    assert_eq!(std::fs::read_to_string(&path).unwrap(), format!("{SRC}// changed elsewhere\n"));
}
