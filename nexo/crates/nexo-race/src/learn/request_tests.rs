use super::*;

#[test]
fn notes_are_not_requests_unless_the_person_spoke_after_them() {
    assert!(!is_request("[background jobs ended]\n- job 3 `cargo build` done"));
    assert!(!is_request("<session-message id=\"m\" from=\"a\">x</session-message>"));
    assert!(is_request("[background jobs ended]\n- job 3\n\n[the person's message]\nfix it"));
    assert!(is_request("[the person's message]\nfix it"));
    assert!(is_request("fix it"));
}

#[test]
fn a_goal_state_line_before_a_mail_or_a_note_is_no_request() {
    let met = "[goal: met, not running; /goal resume reopens it]";
    let paused = "[goal: paused (the turn failed), not running; /goal resume tries again]";
    for line in [met, paused] {
        assert!(!is_request(&format!("{line}\n\n<session-message id=\"m\" from=\"a\">x</session-message>")));
        assert!(!is_request(&format!("{line}\n\n[background jobs ended]\n- job 3 `cargo build` done")));
        assert!(!is_request(line));
        // the person's words under the mark stay a request, and so does what no note names
        assert!(is_request(&format!("{line}\n\n[the person's message]\nfix it")));
        assert!(is_request(&format!("{line}\n\nfix it")));
    }
}
