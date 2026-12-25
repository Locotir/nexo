use super::*;
use serde_json::json;

fn policy(mode: PermissionMode, allow: &[&str], deny: &[&str]) -> Policy {
    Policy {
        mode,
        allow: allow.iter().map(|s| s.to_string()).collect(),
        deny: deny.iter().map(|s| s.to_string()).collect(),
    }
}

fn at(p: &Policy, args: Value) -> Decision {
    p.decide("bash", ToolKind::Exec, &args, Path::new("/work/proj"))
}

#[test]
fn writing_into_a_debugged_program_or_attaching_asks_even_with_a_rule() {
    let ruled = policy(PermissionMode::Ask, &["bash"], &[]);
    for c in
        ["nexo dbg attach 12", "nexo dbg write 0x10 90", "nexo dbg setreg rax 1", "nexo dbg do \"cont; write 1 2\""]
    {
        assert_eq!(at(&ruled, json!({"command": c})), Decision::Ask, "{c}");
    }
    assert_eq!(at(&ruled, json!({"command": "nexo dbg regs"})), Decision::Allow);
    let dbg = |c: &str, k| ruled.decide("debug", k, &json!({"command": c}), Path::new("/work/proj"));
    for c in ["attach 12", "write 0x10 90", "setreg rax 1", "do \"cont; write 1 2\""] {
        assert_eq!(dbg(c, ToolKind::Exec), Decision::Ask, "{c}");
    }
    assert_eq!(dbg("regs", ToolKind::Read), Decision::Allow);
    assert_eq!(at(&policy(PermissionMode::Auto, &[], &[]), json!({"command": "nexo dbg attach 12"})), Decision::Allow);
}

#[test]
fn a_detached_command_is_never_covered_by_a_rule_or_a_remembered_answer() {
    let detached = json!({"command": "cargo x", "background": true, "detach": true});
    let ruled = policy(PermissionMode::Ask, &["bash(cargo *)", "bash"], &[]);
    assert_eq!(at(&ruled, detached.clone()), Decision::Ask);
    assert_eq!(at(&ruled, json!({"command": "cargo x", "background": true})), Decision::Allow);
    let mut asked = policy(PermissionMode::Ask, &[], &[]);
    asked.add_allow("bash(cargo *)");
    assert_eq!(at(&asked, detached.clone()), Decision::Ask);
    let denied = policy(PermissionMode::Ask, &["bash(cargo *)"], &["bash(cargo *)"]);
    assert!(matches!(at(&denied, detached.clone()), Decision::Deny(_)));
    assert_eq!(at(&policy(PermissionMode::Auto, &[], &[]), detached), Decision::Allow);
}

#[test]
fn a_call_that_asks_every_time_is_offered_no_rule() {
    let c = Path::new("/work/proj");
    for (tool, args) in [
        ("bash", json!({"command": "nexo dbg attach 12"})),
        ("bash", json!({"command": "cargo x", "background": true, "detach": true})),
        ("debug", json!({"command": "attach 12"})),
    ] {
        assert!(suggested_rules(tool, ToolKind::Exec, &args, c).is_empty(), "{tool} {args}");
    }
    assert!(!suggested_rules("bash", ToolKind::Exec, &json!({"command": "nexo dbg regs"}), c).is_empty());
}

#[test]
fn the_request_says_what_the_flags_do() {
    let detached = json!({"command": "cargo x", "background": true, "detach": true});
    let words = flag_words(ToolKind::Exec, &detached);
    let text = with_flags("bash: cargo x".into(), "bash", &words);
    assert_eq!(text, "bash (detached: keeps running after nexo exits): cargo x");
    assert!(text.chars().count() < 80);
    assert_eq!(flag_words(ToolKind::Exec, &json!({"command": "a"})), Vec::<&str>::new());
    assert_eq!(with_flags("bash: ls".into(), "bash", &[]), "bash: ls");
}
