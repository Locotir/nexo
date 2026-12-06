use super::*;

async fn replace(old: &[u8], content: &str) -> String {
    let d = tempfile::tempdir().unwrap();
    let c = ToolContext::new(d.path().to_path_buf());
    std::fs::write(d.path().join("f.txt"), old).unwrap();
    assert!(!crate::read::Read.run(json!({"path": "f.txt"}), &c).await.is_error);
    let out = Write.run(json!({"path": "f.txt", "content": content}), &c).await;
    assert!(!out.is_error, "{}", out.content);
    out.content
}

#[tokio::test]
async fn a_crlf_file_rewritten_with_lf_says_so() {
    let out = replace(b"a\r\nb\r\n", "a\nc\n").await;
    assert!(out.contains("; the file it replaced used CRLF line ends; the new content has LF line ends"), "{out}");
}

#[tokio::test]
async fn a_bom_file_rewritten_without_one_says_so() {
    let out = replace(b"\xEF\xBB\xBFa\r\n", "b\r\n").await;
    assert!(out.contains("; the file it replaced used a UTF-8 BOM; the new content has no BOM"), "{out}");
    let out = replace(b"\xEF\xBB\xBFa\r\n", "b\n").await;
    assert!(out.contains("used CRLF line ends and a UTF-8 BOM; the new content has LF line ends and no BOM"), "{out}");
}

#[tokio::test]
async fn no_note_is_added_when_line_ends_and_bom_stay_the_same() {
    assert!(!replace(b"a\r\n", "b\r\n").await.contains("the file it replaced"));
    assert!(!replace(b"a\n", "b\n").await.contains("the file it replaced"));
    assert!(!replace(b"\xEF\xBB\xBFa\n", "\u{FEFF}b\n").await.contains("the file it replaced"));
}
