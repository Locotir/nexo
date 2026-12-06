use super::*;
use crate::permission::Policy;
use nexo_tools::postcheck::Guard;

fn crate_with_error() -> (tempfile::TempDir, PathBuf) {
    let d = tempfile::tempdir().unwrap();
    std::fs::write(d.path().join("Cargo.toml"), "[package]\nname = \"c\"\nversion = \"0.1.0\"\nedition = \"2021\"\n")
        .unwrap();
    std::fs::create_dir(d.path().join("src")).unwrap();
    let f = d.path().join("src/lib.rs");
    std::fs::write(&f, "pub fn f() -> i32 { \"x\" }\n").unwrap();
    (d, f)
}

fn policy(mode: PermissionMode, deny: &[&str]) -> Policy {
    Policy { mode, allow: vec![], deny: deny.iter().map(|s| s.to_string()).collect() }
}

#[tokio::test]
async fn the_step_check_is_not_run_where_commands_are_asked_about_or_denied() {
    let (d, f) = crate_with_error();
    let check = nexo_tools::project::check_command_within(d.path(), Some(d.path())).unwrap();
    let cap = Duration::from_secs(45);
    let g = Guard::new();
    let ask = policy(PermissionMode::AcceptEdits, &[]);
    let r = without_tests(&g, &ask, &check, d.path(), cap, true, std::slice::from_ref(&f)).await.unwrap();
    assert!(r.contains("| not run: commands are asked about"), "{r}");
    let deny = policy(PermissionMode::Auto, &["bash(cargo test*)"]);
    let r = without_tests(&g, &deny, &check, d.path(), cap, true, std::slice::from_ref(&f)).await.unwrap();
    assert!(r.contains("| not run: denied"), "{r}");
    for p in [policy(PermissionMode::Auto, &[]), Policy { allow: vec!["bash(cargo test*)".into()], ..ask }] {
        assert!(without_tests(&g, &p, &check, d.path(), cap, true, std::slice::from_ref(&f)).await.is_none());
    }
}

#[tokio::test]
async fn a_skipped_check_still_carries_the_compiler_diagnostics() {
    let (d, f) = crate_with_error();
    let check = nexo_tools::project::check_command_within(d.path(), Some(d.path())).unwrap();
    // cargo's first run in a new crate (lock file, build folder) is not what this test is about, and on
    // a busy machine it can use up the compiler check's 20 s
    let _ = std::process::Command::new("cargo").args(["check", "-q", "--offline"]).current_dir(d.path()).output();
    let cap = Duration::from_secs(45);
    let g = Guard::new();
    g.record_run(&check.command, &check.dir, true);
    let auto = policy(PermissionMode::Auto, &[]);
    let r = without_tests(&g, &auto, &check, d.path(), cap, true, &[f]).await.unwrap();
    assert!(r.contains("diagnostics:") && r.contains("| skipped |"), "{r}");
}
