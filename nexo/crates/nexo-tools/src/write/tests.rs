use super::*;

#[tokio::test]
async fn a_binary_file_is_not_overwritten() {
    let d = tempfile::tempdir().unwrap();
    let c = ToolContext::new(d.path().to_path_buf());
    std::fs::write(d.path().join("x.bin"), [1u8, 0, 2]).unwrap();
    let out = Write.run(json!({"path": "x.bin", "content": "b\n"}), &c).await;
    assert_eq!(out.content, "write: x.bin is a binary file; not overwriting it");
    assert_eq!(std::fs::read(d.path().join("x.bin")).unwrap(), [1u8, 0, 2]);
}

#[tokio::test]
async fn a_file_the_model_has_not_seen_as_it_is_is_not_replaced() {
    use crate::{edit::Edit, read::Read};
    let d = tempfile::tempdir().unwrap();
    let c = ToolContext::new(d.path().to_path_buf());
    let f = d.path().join("notes.md");
    std::fs::write(&f, "the person notes\n").unwrap();
    let out = Write.run(json!({"path": "notes.md", "content": "x\n"}), &c).await;
    assert!(out.is_error && out.content.contains("have not read it"), "{}", out.content);
    assert_eq!(std::fs::read_to_string(&f).unwrap(), "the person notes\n");
    // read, then written: fine; written again by the model: fine
    assert!(!Read.run(json!({"path": "notes.md"}), &c).await.is_error);
    assert!(!Write.run(json!({"path": "notes.md", "content": "x\n"}), &c).await.is_error);
    assert!(!Write.run(json!({"path": "notes.md", "content": "y\n"}), &c).await.is_error);
    // changed behind its back (an editor, a formatter): read it again first
    std::fs::write(&f, "y\nand a line the person added\n").unwrap();
    let out = Write.run(json!({"path": "notes.md", "content": "z\n"}), &c).await;
    assert!(out.is_error && out.content.contains("changed since"), "{}", out.content);
    // a new file, and one the model edited, need no read
    assert!(!Write.run(json!({"path": "new/a.txt", "content": "a\n"}), &c).await.is_error);
    // the same content again: nothing to write, the file is left as it is
    let same = Write.run(json!({"path": "new/a.txt", "content": "a\n"}), &c).await;
    assert!(same.is_error && same.content.contains("already has this content"), "{}", same.content);
    // read again after the outside change: the write goes through
    assert!(!crate::read::Read.run(json!({"path": "notes.md"}), &c).await.is_error);
    assert!(!Write.run(json!({"path": "notes.md", "content": "z\n"}), &c).await.is_error);
    std::fs::write(d.path().join("e.txt"), "one\n").unwrap();
    let e = Edit.run(json!({"path": "e.txt", "old_string": "one", "new_string": "two"}), &c).await;
    assert!(!e.is_error, "{}", e.content);
    assert!(!Write.run(json!({"path": "e.txt", "content": "three\n"}), &c).await.is_error);
}

#[tokio::test]
async fn a_file_with_invalid_bytes_is_refused_even_for_its_replacement_form() {
    let d = tempfile::tempdir().unwrap();
    let c = ToolContext::new(d.path().to_path_buf());
    let f = d.path().join("b.txt");
    std::fs::write(&f, [b'a', 0xFF, b'b']).unwrap();
    assert!(!crate::read::Read.run(json!({"path": "b.txt"}), &c).await.is_error);
    let out = Write.run(json!({"path": "b.txt", "content": "a\u{FFFD}b"}), &c).await;
    assert!(out.is_error && out.content.contains("not UTF-8"), "{}", out.content);
    assert!(out.content.contains("invalid byte at offset 1"), "{}", out.content);
    assert_eq!(std::fs::read(&f).unwrap(), [b'a', 0xFF, b'b']);
}

#[tokio::test]
async fn a_latin1_file_is_not_overwritten_with_utf8() {
    let d = tempfile::tempdir().unwrap();
    let c = ToolContext::new(d.path().to_path_buf());
    let original = [0x63u8, 0x61, 0x66, 0xE9, b'\n'];
    std::fs::write(d.path().join("a.txt"), original).unwrap();
    assert!(!crate::read::Read.run(json!({"path": "a.txt"}), &c).await.is_error);
    let out = Write.run(json!({"path": "a.txt", "content": "cafe\n"}), &c).await;
    assert!(out.is_error && out.content.contains("not UTF-8"), "{}", out.content);
    assert!(out.content.contains("invalid byte at offset 3"), "{}", out.content);
    assert_eq!(std::fs::read(d.path().join("a.txt")).unwrap(), original);
    // control: a UTF-8 file that has been read is still replaced
    std::fs::write(d.path().join("u.txt"), "caf\u{e9}\n").unwrap();
    assert!(!crate::read::Read.run(json!({"path": "u.txt"}), &c).await.is_error);
    let out = Write.run(json!({"path": "u.txt", "content": "cafe\n"}), &c).await;
    assert!(!out.is_error, "{}", out.content);
    assert_eq!(std::fs::read_to_string(d.path().join("u.txt")).unwrap(), "cafe\n");
}

#[tokio::test]
async fn a_replaced_file_reports_its_line_count_and_the_changed_lines() {
    let d = tempfile::tempdir().unwrap();
    let c = ToolContext::new(d.path().to_path_buf());
    let out = Write.run(json!({"path": "n.txt", "content": "a\nb\nc\n"}), &c).await;
    assert!(
        out.content.starts_with("created n.txt: file now has 3 lines (6 bytes), applied and verified on disk"),
        "{}",
        out.content
    );
    let out = Write.run(json!({"path": "n.txt", "content": "a\nB\nc\nd\n"}), &c).await;
    assert!(
        out.content.starts_with(
            "replaced n.txt: file now has 4 lines (8 bytes), was 3 lines (6 bytes), +2 −1 lines, \
                 applied and verified on disk\nfile now:\n"
        ),
        "{}",
        out.content
    );
    assert!(out.content.contains("     1│ a\n     2│ B\n     3│ c\n     4│ d\n"), "{}", out.content);
}

#[tokio::test]
async fn a_huge_old_file_is_not_loaded_for_the_diff() {
    let d = tempfile::tempdir().unwrap();
    let c = ToolContext::new(d.path().to_path_buf());
    let mut text = "line\n".repeat(2000).into_bytes();
    text.resize(crate::util::MAX_FILE_BYTES as usize + 1, b'x');
    std::fs::write(d.path().join("big.log"), &text).unwrap();
    assert!(crate::read::Read.run(json!({"path": "big.log"}), &c).await.content.contains("too large"));
    let out = Write.run(json!({"path": "big.log", "content": "new\n"}), &c).await;
    assert!(out.content.starts_with("replaced big.log"), "{}", out.content);
    match out.display {
        ToolDisplay::Diff { old, .. } => assert!(old.len() < 1024, "old text loaded: {} bytes", old.len()),
        _ => panic!(),
    }
    assert_eq!(std::fs::read_to_string(d.path().join("big.log")).unwrap(), "new\n");
}

#[tokio::test]
async fn creates_parents_and_reports_a_diff_against_the_old_content() {
    let d = tempfile::tempdir().unwrap();
    let c = ToolContext::new(d.path().to_path_buf());
    let out = Write.run(json!({"path": "a/b/c.txt", "content": "hi\n"}), &c).await;
    assert!(!out.is_error, "{}", out.content);
    assert!(out.content.starts_with("created a/b/c.txt"));
    assert_eq!(std::fs::read_to_string(d.path().join("a/b/c.txt")).unwrap(), "hi\n");
    let out = Write.run(json!({"path": "a/b/c.txt", "content": "bye\n"}), &c).await;
    assert!(out.content.starts_with("replaced"));
    match out.display {
        ToolDisplay::Diff { old, new, start_line, .. } => {
            assert_eq!((old.as_str(), new.as_str()), ("hi\n", "bye\n"));
            assert_eq!(start_line, 1);
        }
        _ => panic!(),
    }
    assert!(Write.run(json!({"path": "a"}), &c).await.is_error);
    assert!(Write.run(json!({"path": "a", "content": "x"}), &c).await.content.contains("directory"));
    assert_eq!(Write.summary(&json!({"path": "x.rs"})), "write x.rs");
}

#[cfg(unix)]
#[tokio::test]
async fn a_replaced_file_keeps_its_mode_and_no_temporary_file_stays() {
    use std::os::unix::fs::PermissionsExt;
    let d = tempfile::tempdir().unwrap();
    let c = ToolContext::new(d.path().to_path_buf());
    let f = d.path().join("run.sh");
    std::fs::write(&f, "old\n").unwrap();
    std::fs::set_permissions(&f, std::fs::Permissions::from_mode(0o751)).unwrap();
    c.seen.mark(&f);
    let out = Write.run(json!({"path": "run.sh", "content": "new\n"}), &c).await;
    assert!(!out.is_error, "{}", out.content);
    assert_eq!(std::fs::read_to_string(&f).unwrap(), "new\n");
    assert_eq!(std::fs::metadata(&f).unwrap().permissions().mode() & 0o777, 0o751);
    assert_eq!(std::fs::read_dir(d.path()).unwrap().count(), 1);
}

/// A file of `n` lines, `line 1` to `line {n}`: each numbered row is under 20 characters, so a default
/// `read` of 2000 of them is far under the size cap.
fn numbered_file(d: &std::path::Path, name: &str, n: usize) {
    let text: String = (1..=n).map(|i| format!("line {i}\n")).collect();
    std::fs::write(d.join(name), text).unwrap();
}

#[tokio::test]
async fn a_file_read_in_part_is_not_replaced() {
    use crate::read::Read;
    let d = tempfile::tempdir().unwrap();
    let c = ToolContext::new(d.path().to_path_buf());
    numbered_file(d.path(), "STATUS.md", 3000);
    let r = Read.run(json!({"path": "STATUS.md"}), &c).await;
    assert!(!r.is_error && r.content.contains("2000│ line 2000"), "{}", r.content);
    let out = Write.run(json!({"path": "STATUS.md", "content": "new\n"}), &c).await;
    assert!(out.is_error, "{}", out.content);
    assert!(out.content.contains("you were shown only lines 1-2000 of its 3000 lines"), "{}", out.content);
    assert!(out.content.contains("offset 2001"), "{}", out.content);
    // the rest read: nothing is left unseen, and the result says what was there
    assert!(!Read.run(json!({"path": "STATUS.md", "offset": 2001}), &c).await.is_error);
    let out = Write.run(json!({"path": "STATUS.md", "content": "new\n"}), &c).await;
    assert!(!out.is_error, "{}", out.content);
    assert!(out.content.contains("was 3000 lines"), "{}", out.content);
}

#[tokio::test]
async fn a_part_read_then_edited_file_is_not_replaced_after_a_short_read() {
    use crate::{edit::Edit, read::Read};
    let d = tempfile::tempdir().unwrap();
    let c = ToolContext::new(d.path().to_path_buf());
    numbered_file(d.path(), "big.md", 3000);
    assert!(!Read.run(json!({"path": "big.md"}), &c).await.is_error);
    // lines 10-1009 go: the file has 2000 lines now, and the old line numbers mean something else
    let old: String = (10..=1009).map(|i| format!("line {i}\n")).collect();
    let e = Edit.run(json!({"path": "big.md", "old_string": old, "new_string": ""}), &c).await;
    assert!(!e.is_error, "{}", e.content);
    let out = Write.run(json!({"path": "big.md", "content": "new\n"}), &c).await;
    assert!(out.is_error && out.content.contains("before your last change"), "{}", out.content);
    assert!(!Read.run(json!({"path": "big.md", "offset": 1, "limit": 10}), &c).await.is_error);
    let out = Write.run(json!({"path": "big.md", "content": "new\n"}), &c).await;
    assert!(out.is_error, "{}", out.content);
    assert!(out.content.contains("lines 1-10 of its 2000 lines"), "{}", out.content);
    assert_eq!(std::fs::read_to_string(d.path().join("big.md")).unwrap().lines().count(), 2000);
}

#[tokio::test]
async fn a_file_with_a_cut_line_is_not_replaced() {
    let d = tempfile::tempdir().unwrap();
    let c = ToolContext::new(d.path().to_path_buf());
    std::fs::write(d.path().join("w.txt"), format!("a\n{}\nc\n", "x".repeat(3000))).unwrap();
    assert!(!crate::read::Read.run(json!({"path": "w.txt"}), &c).await.is_error);
    let out = Write.run(json!({"path": "w.txt", "content": "new\n"}), &c).await;
    assert!(out.is_error, "{}", out.content);
    assert!(out.content.contains("line 2") && out.content.contains("longer than 2000 chars"), "{}", out.content);
    // reading again cannot show more of the line: the refusal says so and names how to see the rest
    assert!(!out.content.contains("`read` it first"), "{}", out.content);
    assert!(out.content.contains("`read` shows no more of that line"), "{}", out.content);
    assert!(out.content.contains("`sed -n '2p' w.txt | cut -c2001-`"), "{}", out.content);
    // lines unseen as well as cut: reading is still the way
    std::fs::write(d.path().join("v.txt"), format!("{}\n{}\nc\n", "y".repeat(3000), "z".repeat(3000))).unwrap();
    let r = crate::read::Read.run(json!({"path": "v.txt", "limit": 1}), &c).await;
    assert!(!r.is_error, "{}", r.content);
    let out = Write.run(json!({"path": "v.txt", "content": "new\n"}), &c).await;
    assert!(out.content.contains("`read` it first"), "{}", out.content);
    // several cut lines: all of them are in the command, up to five
    std::fs::write(d.path().join("m.txt"), format!("{0}\n{0}\n", "q".repeat(2500))).unwrap();
    assert!(!crate::read::Read.run(json!({"path": "m.txt"}), &c).await.is_error);
    let out = Write.run(json!({"path": "m.txt", "content": "new\n"}), &c).await;
    assert!(out.content.contains("those lines") && out.content.contains("sed -n '1p;2p' m.txt"), "{}", out.content);
}

#[tokio::test]
async fn a_symbol_read_is_not_a_whole_read() {
    let d = tempfile::tempdir().unwrap();
    let c = ToolContext::new(d.path().to_path_buf());
    std::fs::write(d.path().join("a.rs"), "fn one() {\n}\nfn two() {\n}\nfn three() {\n}\n").unwrap();
    let r = crate::read::Read.run(json!({"path": "a.rs", "symbol": "one"}), &c).await;
    assert!(!r.is_error, "{}", r.content);
    let out = Write.run(json!({"path": "a.rs", "content": "fn other() {}\n"}), &c).await;
    assert!(out.is_error, "{}", out.content);
    assert!(out.content.contains("you were shown only lines 1-2 of its 6 lines"), "{}", out.content);
    assert!(out.content.contains("offset 3"), "{}", out.content);
}

#[tokio::test]
async fn a_home_variable_path_names_the_home_folder() {
    let d = tempfile::tempdir().unwrap();
    let c = ToolContext::new(d.path().to_path_buf());
    let home = dirs::home_dir().unwrap();
    assert_eq!(crate::util::resolve(d.path(), "$HOME/n.md"), home.join("n.md"));
    assert_eq!(crate::util::resolve(d.path(), "${HOME}/n.md"), home.join("n.md"));
    // the real home is never written: the folders below are in the temp dir
    let out = Write.run(json!({"path": "sub/deeper/x.md", "content": "x\n"}), &c).await;
    assert!(!out.is_error, "{}", out.content);
    assert!(out.content.contains("; new folders: "), "{}", out.content);
    assert!(out.content.contains("and 1 below it"), "{}", out.content);
    let out = Write.run(json!({"path": "sub/deeper/y.md", "content": "y\n"}), &c).await;
    assert!(!out.content.contains("new folder"), "{}", out.content);
    let out = Write.run(json!({"path": "one/z.md", "content": "z\n"}), &c).await;
    assert!(out.content.contains("; new folder: ") && !out.content.contains("below it"), "{}", out.content);
}

#[cfg(unix)]
#[tokio::test]
async fn a_file_this_user_cannot_write_is_not_replaced() {
    use std::os::unix::fs::PermissionsExt;
    if unsafe { libc::geteuid() } == 0 {
        return;
    }
    let d = tempfile::tempdir().unwrap();
    let c = ToolContext::new(d.path().to_path_buf());
    let f = d.path().join("f.txt");
    std::fs::write(&f, "old\n").unwrap();
    // the group may write, the owner may not: for this owner the file is read-only, and the mode says the rest
    std::fs::set_permissions(&f, std::fs::Permissions::from_mode(0o464)).unwrap();
    assert!(!crate::read::Read.run(json!({"path": "f.txt"}), &c).await.is_error);
    let out = Write.run(json!({"path": "f.txt", "content": "new\n"}), &c).await;
    std::fs::set_permissions(&f, std::fs::Permissions::from_mode(0o644)).unwrap();
    assert!(out.is_error && out.content.contains("the file is read-only"), "{}", out.content);
    assert!(out.content.contains("mode 464"), "{}", out.content);
    assert_eq!(std::fs::read_to_string(&f).unwrap(), "old\n");
}

#[test]
fn changed_lines_are_counted_without_a_diff() {
    assert_eq!(crate::edit::line_changes("a\nb\nc\n", "a\nB\nc\nd\n"), (2, 1));
    assert_eq!(crate::edit::line_changes("a\n", "a\n"), (0, 0));
    assert_eq!(crate::edit::line_changes("", "x\ny\n"), (2, 0));
}

#[cfg(unix)]
#[tokio::test]
async fn a_failed_write_names_the_folders_it_had_made() {
    let d = tempfile::tempdir().unwrap();
    let c = ToolContext::new(d.path().to_path_buf());
    // the temporary file's name is longer than the file's: a 250 char name is valid, its sibling is not
    let name = "n".repeat(250);
    let out = Write.run(json!({"path": format!("fresh/deeper/{name}"), "content": "x\n"}), &c).await;
    assert!(out.is_error && out.content.contains("cannot write"), "{}", out.content);
    assert!(out.content.contains("made before it failed and left empty: new folders: "), "{}", out.content);
    assert!(out.content.contains("and 1 below it"), "{}", out.content);
    assert!(d.path().join("fresh/deeper").is_dir());
    // a folder that existed is not claimed
    let out = Write.run(json!({"path": format!("fresh/deeper/{name}"), "content": "x\n"}), &c).await;
    assert!(out.is_error && !out.content.contains("left empty"), "{}", out.content);
}

#[cfg(unix)]
#[tokio::test]
async fn an_unwritable_folder_is_named_as_the_cause() {
    use std::os::unix::fs::PermissionsExt;
    if unsafe { libc::geteuid() } == 0 {
        return;
    }
    let d = tempfile::tempdir().unwrap();
    let c = ToolContext::new(d.path().to_path_buf());
    std::fs::create_dir(d.path().join("sub")).unwrap();
    std::fs::write(d.path().join("sub/f.txt"), "old\n").unwrap();
    assert!(!crate::read::Read.run(json!({"path": "sub/f.txt"}), &c).await.is_error);
    std::fs::set_permissions(d.path().join("sub"), std::fs::Permissions::from_mode(0o555)).unwrap();
    let out = Write.run(json!({"path": "sub/f.txt", "content": "new\n"}), &c).await;
    std::fs::set_permissions(d.path().join("sub"), std::fs::Permissions::from_mode(0o755)).unwrap();
    assert!(out.is_error, "{}", out.content);
    assert!(out.content.contains("the folder") && out.content.contains("is not writable"), "{}", out.content);
    assert_eq!(std::fs::read_to_string(d.path().join("sub/f.txt")).unwrap(), "old\n");
}
