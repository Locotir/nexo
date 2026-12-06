use super::watch::*;
use super::*;

fn answer(status: u16, text: &str) -> Answer {
    Answer { status, content_type: "application/json".to_string(), location: None, text: text.to_string(), cut: 0 }
}

#[test]
fn the_saved_answer_holds_no_token() {
    let a = answer(200, r#"{"access_token":"tkAAAA1111bbbbCCCC","items":[{"id":1,"echo":"tkAAAA1111bbbbCCCC"}]}"#);
    let v = answer_value(&a);
    let text = v.to_string();
    assert!(!text.contains("tkAAAA1111bbbbCCCC"), "{text}");
    assert_eq!(v["body"]["access_token"], "<secret>");
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("state.json");
    write_private(&path, &serde_json::to_string_pretty(&v).unwrap()).unwrap();
    let on_disk = std::fs::read_to_string(&path).unwrap();
    assert!(!on_disk.contains("tkAAAA1111bbbbCCCC") && on_disk.contains("<secret>"), "{on_disk}");
    assert_eq!(read_state(&path), Some(v));
    assert!(!std::path::Path::new(&format!("{}.tmp", path.display())).exists());
}

#[test]
fn a_text_answer_is_saved_as_a_fingerprint_not_as_text() {
    let v = answer_value(&answer(200, "hello secret-ish text"));
    assert!(!v.to_string().contains("secret-ish"), "{v}");
    assert_eq!(v["body"]["text_bytes"], 21);
}

#[test]
fn a_changed_token_is_not_a_change_but_a_changed_field_is() {
    let old = answer_value(&answer(200, r#"{"access_token":"aaaaaaaa1111","count":1}"#));
    let same = answer_value(&answer(200, r#"{"access_token":"bbbbbbbb2222","count":1}"#));
    assert_eq!(report(Some(&old), &same), "");
    let new = answer_value(&answer(200, r#"{"access_token":"cccccccc3333","count":2}"#));
    let r = report(Some(&old), &new);
    assert!(r.contains("~ $.body.count: 1 -> 2") && !r.contains("cccccccc3333"), "{r}");
    assert!(report(None, &new).starts_with("first answer: status 200"));
    let gone = answer_value(&answer(500, "{}"));
    assert!(report(Some(&new), &gone).contains("~ $.status: 200 -> 500"));
}

#[test]
fn the_printed_answer_is_scrubbed_unless_revealed() {
    let a = Answer {
        status: 302,
        content_type: "application/json".to_string(),
        location: Some("https://x.test/cb?code=abcdef123456&page=2#access_token=zzzz".to_string()),
        text: r#"{"access_token":"tkAAAA1111bbbbCCCC","n":1}"#.to_string(),
        cut: 0,
    };
    for as_json in [false, true] {
        let safe = render_answer(&a, as_json, false);
        assert!(
            !safe.contains("tkAAAA1111bbbbCCCC") && !safe.contains("abcdef123456") && !safe.contains("zzzz"),
            "{safe}"
        );
        assert!(safe.contains("<secret>") && safe.contains("page=2"), "{safe}");
        let shown = render_answer(&a, as_json, true);
        assert!(shown.contains("tkAAAA1111bbbbCCCC") && shown.contains("abcdef123456"), "{shown}");
    }
    let t = scrub_text("hello AAAAbbbbCCCCddddEEEEffffGGGG1234 world");
    assert_eq!(t, "hello <secret> world");
}

#[test]
fn a_json_argument_is_text_or_a_file() {
    assert_eq!(json_arg(r#"{"a":1}"#).unwrap(), json!({"a": 1}));
    assert!(json_arg("{nope").is_err());
    let dir = tempfile::tempdir().unwrap();
    let f = dir.path().join("b.json");
    std::fs::write(&f, r#"[1,2]"#).unwrap();
    assert_eq!(json_arg(&format!("@{}", f.display())).unwrap(), json!([1, 2]));
    assert!(json_arg("@/no/such/file.json").is_err());
}
