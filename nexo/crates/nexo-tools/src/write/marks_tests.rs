use super::*;
#[tokio::test]
async fn strips_new_invisible_characters_on_write() {
    let d = tempfile::tempdir().unwrap();
    let c = ToolContext::new(d.path().to_path_buf());
    let out = Write.run(json!({"path":"a.txt", "content":"a\u{200b}b"}), &c).await;
    assert!(out.content.contains("removed newly added invisible characters"), "{}", out.content);
    assert_eq!(std::fs::read_to_string(d.path().join("a.txt")).unwrap(), "ab");
}
#[tokio::test]
async fn write_reports_new_marks() {
    let d = tempfile::tempdir().unwrap();
    let c = ToolContext::new(d.path().to_path_buf());
    let out = Write.run(json!({"path":"a.txt", "content":"a—b"}), &c).await;
    assert!(out.content.contains("new marks of machine-written text:"), "{}", out.content);
}
