use super::*;

#[test]
fn a_bare_address_is_https() {
    assert_eq!(normalize("example.com"), "https://example.com");
    assert_eq!(normalize(" example.com/a?b=c "), "https://example.com/a?b=c");
    assert_eq!(normalize("localhost:3000/x"), "https://localhost:3000/x");
    assert_eq!(normalize("https://a.b"), "https://a.b");
    assert_eq!(normalize("http://a.b"), "http://a.b");
    assert_eq!(normalize("about:blank"), "about:blank");
    assert_eq!(normalize("file:///tmp/a.html"), "file:///tmp/a.html");
    assert_eq!(normalize("data:text/html,hi"), "data:text/html,hi");
}

#[test]
fn exceptions_read_the_description_first() {
    let d = json!({"text": "Uncaught", "exception": {"description": "Error: boom\n    at x"}});
    assert_eq!(exception_text(&d), "Error: boom\n    at x");
    assert_eq!(exception_text(&json!({"text": "Uncaught"})), "Uncaught");
}

#[test]
fn cancelling_a_close_revokes_only_its_own_leave_permission() {
    use futures::FutureExt;
    let state = Mutex::new(State::default());
    let _other = begin_close(&state, 8).unwrap();
    let close = async {
        let _closing = begin_close(&state, 7).unwrap();
        assert!(begin_close(&state, 7).is_err());
        assert!(lock(&state).closing.contains(&7));
        std::future::pending::<()>().await;
    };
    assert!(close.now_or_never().is_none()); // polls once, then drops the pending request
    assert_eq!(lock(&state).closing, HashSet::from([8]));
}

#[test]
fn only_a_tab_being_closed_leaves_past_its_beforeunload_prompt() {
    assert!(accepts("beforeunload", true));
    assert!(!accepts("beforeunload", false));
    assert!(accepts("alert", false));
    for kind in ["confirm", "prompt"] {
        assert!(!accepts(kind, true) && !accepts(kind, false));
    }
}

#[test]
fn a_tab_is_named_by_index_or_by_id() {
    let tabs = [845_983_272, 12];
    assert_eq!(tabs::pick(&tabs, 0), Some(845_983_272));
    assert_eq!(tabs::pick(&tabs, 1), Some(12));
    assert_eq!(tabs::pick(&tabs, 12), Some(12));
    assert_eq!(tabs::pick(&tabs, 845_983_272), Some(845_983_272));
    assert_eq!(tabs::pick(&tabs, 2), None);
    assert_eq!(tabs::pick(&tabs, 777), None);
}
