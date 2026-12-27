#[cfg(unix)]
#[tokio::test]
async fn nexo_tmp_is_kept_between_commands_until_it_is_wiped() {
    let d = tempfile::tempdir().unwrap();
    let mut c = ToolContext::new(d.path().to_path_buf());
    c.session_id = "tmp-test-session".into();
    let out = Bash.run(json!({"command": "echo probe > \"$NEXO_TMP/probe.txt\" && echo \"$NEXO_TMP\""}), &c).await;
    assert!(!out.is_error, "{}", out.content);
    let dir = std::path::PathBuf::from(out.content.trim());
    assert!(dir.join("probe.txt").is_file(), "{dir:?}");
    assert!(!dir.starts_with(d.path()), "the folder is not in the project");
    // a later command (the next turn) still finds the file
    let out = Bash.run(json!({"command": "cat \"$NEXO_TMP/probe.txt\"; echo again > \"$NEXO_TMP/p2\""}), &c).await;
    assert_eq!(out.content.trim(), "probe");
    wipe_tmp("tmp-test-session");
    assert!(!dir.exists(), "{dir:?} is gone once the session ends");
    // a later command gets a fresh one
    let out = Bash.run(json!({"command": "ls \"$NEXO_TMP\"; echo x > \"$NEXO_TMP/p3\"; ls \"$NEXO_TMP\""}), &c).await;
    assert_eq!(out.content.trim(), "p3");
    wipe_tmp("tmp-test-session");
}

use super::*;

#[cfg(unix)]
#[tokio::test]
async fn own_checks_see_nexo_tmp() {
    let d = tempfile::tempdir().unwrap();
    let mut c = ToolContext::new(d.path().to_path_buf());
    c.session_id = "tmp-own-session".into();
    let own = crate::postcheck::run_own("echo \"[$NEXO_TMP]\"", &c).await;
    assert!(own.contains("nexo-tmp-"), "{own}");
    wipe_tmp("tmp-own-session");
}

#[cfg(unix)]
#[tokio::test]
async fn background_jobs_see_nexo_tmp() {
    let d = tempfile::tempdir().unwrap();
    let mut c = ToolContext::new(d.path().to_path_buf());
    c.session_id = "tmp-bg2-session".into();
    let marker = d.path().join("seen.txt");
    let cmd = format!("printf %s \"$NEXO_TMP\" > '{}'", marker.display());
    let out = Bash.run(json!({"command": cmd, "background": true}), &c).await;
    assert!(!out.is_error, "{}", out.content);
    for _ in 0..100 {
        if marker.is_file() && std::fs::metadata(&marker).map(|m| m.len() > 0).unwrap_or(false) {
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    let seen = std::fs::read_to_string(&marker).unwrap_or_default();
    assert!(seen.contains("nexo-tmp-"), "NEXO_TMP in a background job: {seen:?}");
    wipe_tmp("tmp-bg2-session");
}

#[test]
fn read_only_commands_are_read_kind() {
    let kind = |c: &str| Bash.call_kind(&json!({"command": c}));
    for (c, want) in [
        ("cat x", ToolKind::Read),
        ("sed -n '1,20p' src/a.rs", ToolKind::Read),
        ("sed -i 's/a/b/' x", ToolKind::Exec),
        ("sed -n '1w out' x", ToolKind::Exec),
        // BSD sed edits in place with an upper-case -I too: any flag sed is not known to take refuses the read
        ("sed -n -I '' 5p f", ToolKind::Exec),
        ("sed -n -i.bak 5p f", ToolKind::Exec),
        ("sed -n 5p f", ToolKind::Read),
        ("cargo test", ToolKind::Exec),
        ("cat a | grep b", ToolKind::Read),
        ("grep -rn 'a|b' src 2>&1 | head -5", ToolKind::Read),
        ("cat a > b", ToolKind::Exec),
        ("cat a >> b", ToolKind::Exec),
        ("ls -la && git log --oneline -5", ToolKind::Read),
        ("git status", ToolKind::Read),
        ("git checkout main", ToolKind::Exec),
        ("find . -name '*.rs' -delete", ToolKind::Exec),
        ("find . -name '*.rs'", ToolKind::Read),
        ("cat a | tee b", ToolKind::Exec),
        ("rm x", ToolKind::Exec),
        ("cat $(echo x)", ToolKind::Exec),
        ("tail -f log &", ToolKind::Exec),
        ("", ToolKind::Exec),
    ] {
        assert_eq!(kind(c), want, "{c}");
    }
    assert_eq!(Bash.call_kind(&json!({"command": "cat x", "background": true})), ToolKind::Exec);
}

#[test]
fn nexo_dbg_steering_is_a_read_and_starting_or_writing_is_not() {
    let kind = |c: &str| Bash.call_kind(&json!({"command": c}));
    for c in [
        "nexo dbg regs",
        "nexo dbg -s ab12 bt 5 --lines 20",
        "nexo dbg mem rsp 64 --as u64",
        "nexo dbg break main if rdi == 3",
        "nexo dbg cont --wait 5",
        "nexo dbg step 3",
        "nexo dbg kill",
        "nexo dbg sessions",
        "nexo re",
        "nexo re overview ./a.out",
        "nexo re regs",
        "nexo dbg do \"break f; cont; args; bt\"",
    ] {
        assert_eq!(kind(c), ToolKind::Read, "{c}");
    }
    for c in [
        "nexo dbg run ./a.out",
        "nexo dbg attach 1234",
        "nexo dbg write 0x1000 90 90",
        "nexo re write 0x1000 90 90",
        "nexo re run ./a.out",
        "nexo dbg setreg rax 0",
        "nexo dbg do \"break f; cont; setreg rax 1\"",
        "nexo dbg do \"run x\"",
        "nexo dbg nosuch",
        "nexo dbg regs > out.txt",
    ] {
        assert_eq!(kind(c), ToolKind::Exec, "{c}");
    }
    for (c, changes) in [
        ("nexo dbg attach 1234", true),
        ("nexo dbg -s ab write 0x10 90", true),
        ("nexo dbg do \"cont; setreg rax 1\"", true),
        ("nexo re attach 1234", true),
        ("nexo re write 0x10 90", true),
        ("nexo re regs", false),
        ("nexo dbg run ./a.out", false),
        ("nexo dbg regs", false),
        ("echo nexo dbg attach", false),
    ] {
        assert_eq!(dbg_changes(c), changes, "{c}");
    }
}

#[test]
fn nexo_bin_reads_are_read_kind_and_what_saves_or_follows_is_judged_as_before() {
    let kind = |c: &str| Bash.call_kind(&json!({"command": c}));
    for c in [
        "nexo bin asm 'mov eax, 7; ret' --at 0x401000",
        "nexo re asm 'nop'",
        "nexo bin info a.out",
        "nexo bin funcs a.out --sort size --lines 20",
        "nexo bin fn a.out main --bytes",
        "nexo bin xref a.out 0x401a30 --json",
        "nexo bin calls a.out main",
        "nexo bin strings a.out --grep 'http' --sort refs",
        "nexo bin find a.out 48 8d 05",
        "nexo bin names a.out",
        "nexo bin bytes a.out 0x402000 64 --as u32",
        "nexo bin diff old.out new.out get_item --all",
        "nexo bin fn a.out main 2>&1 | head -40",
        "cd src && nexo bin info a.out",
    ] {
        let want = if c.starts_with("cd ") { ToolKind::Exec } else { ToolKind::Read };
        assert_eq!(kind(c), want, "{c}");
    }
    for c in [
        // saves into nexo's data folder: asks, as a command that writes does
        "nexo bin patch a.out --out patched --at 0x401000 --nop 4",
        "nexo re patch a.out --out patched --fn main+1 --asm 'nop'",
        "nexo bin name a.out main entry",
        "nexo bin note a.out main starts here",
        "nexo bin name a.out main --clear",
        // not a read, or not a form that is known
        "nexo bin",
        "nexo bin --help",
        "nexo bin nope a.out",
        "nexo info a.out",
        "nexo bin fn a.out main | tee out.txt",
        "nexo bin fn a.out main > out.txt",
        "nexo bin fn a.out main; rm x",
        "nexo bin fn a.out main && touch x",
        "nexo bin fn $(touch x) main",
        "nexo bin fn `touch x` main",
        "nexo bin fn a.out main &",
    ] {
        assert_eq!(kind(c), ToolKind::Exec, "{c}");
    }
    // a name with a quote or a dash is only text: the judgment reads it and runs nothing
    assert_eq!(kind("nexo bin info '$(touch x)'"), ToolKind::Read);
    assert_eq!(kind("nexo bin info -- -weird"), ToolKind::Read);
    assert_eq!(kind("nexo bin info \"$(touch x)\""), ToolKind::Exec);
    assert_eq!(kind("nexo bin info a.out\ntouch x"), ToolKind::Exec);
    assert_eq!(Bash.call_kind(&json!({"command": "nexo bin info a", "background": true})), ToolKind::Exec);
}

#[test]
fn command_words_splits_without_running_or_expanding() {
    let w = |c: &str| command_words(c);
    assert_eq!(
        w("objdump -d 'my file' | head -5; strings x"),
        Some(vec![
            vec!["objdump".into(), "-d".into(), "my file".into()],
            vec!["head".into(), "-5".into()],
            vec!["strings".into(), "x".into()],
        ])
    );
    assert_eq!(
        w("objdump -d a 2>&1 | head"),
        Some(vec![vec!["objdump".into(), "-d".into(), "a".into()], vec!["head".into()]])
    );
    assert_eq!(w("'$(x)' a"), Some(vec![vec!["$(x)".into(), "a".into()]]));
    for c in ["objdump -d $(x)", "objdump -d `x`", "objdump -d a > b", "objdump -d 'a", "objdump (a)", "x &"] {
        assert_eq!(w(c), None, "{c}");
    }
    assert_eq!(w(""), Some(vec![]));
}

#[cfg(unix)]
#[test]
fn a_folder_others_can_write_in_is_never_added_to_the_path() {
    use std::os::unix::fs::PermissionsExt;
    let home = tempfile::tempdir().unwrap();
    let (bin, other) = (home.path().join("shared"), home.path().join("other"));
    for d in [&bin, &other] {
        std::fs::create_dir_all(d).unwrap();
    }
    std::fs::write(bin.join("nexo"), "x").unwrap();
    let path = std::env::join_paths([&other]).unwrap();
    for mode in [0o777, 0o1777, 0o775, 0o757] {
        std::fs::set_permissions(&bin, std::fs::Permissions::from_mode(mode)).unwrap();
        assert_eq!(nexo_on_path(Some(&path), Some(&bin.join("nexo"))), None, "{mode:o}");
    }
    std::fs::set_permissions(&bin, std::fs::Permissions::from_mode(0o755)).unwrap();
    assert!(nexo_on_path(Some(&path), Some(&bin.join("nexo"))).is_some());
    // a folder that is gone cannot be asked, so it is not added either
    assert_eq!(nexo_on_path(Some(&path), Some(&home.path().join("gone").join("nexo"))), None);
}

#[test]
fn nexo_is_added_at_the_end_of_the_path_only_when_none_is_found() {
    use std::ffi::OsString;
    let name = if cfg!(windows) { "nexo.exe" } else { "nexo" };
    let home = tempfile::tempdir().unwrap();
    let (bin, other, with) = (home.path().join("app"), home.path().join("other"), home.path().join("with"));
    for d in [&bin, &other, &with] {
        std::fs::create_dir_all(d).unwrap();
    }
    std::fs::write(bin.join(name), "x").unwrap();
    std::fs::write(with.join(name), "x").unwrap();
    // whatever the umask of the machine: this folder is the person's alone
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&bin, std::fs::Permissions::from_mode(0o755)).unwrap();
    }
    let exe = bin.join(name);
    let join = |ds: &[&std::path::Path]| std::env::join_paths(ds).unwrap();
    // absent: the folder of the running nexo comes last, what was there stays in order
    let path = join(&[home.path(), &other]);
    let got = nexo_on_path(Some(&path), Some(&exe)).expect("added");
    let parts: Vec<_> = std::env::split_paths(&got).collect();
    assert_eq!(parts, [home.path().to_path_buf(), other.clone(), bin.clone()]);
    // present anywhere on it: untouched
    for ds in [vec![&with as &std::path::Path, &other], vec![&other, &with]] {
        assert_eq!(nexo_on_path(Some(&join(&ds)), Some(&exe)), None);
    }
    // the folder of the running one is already there: untouched
    assert_eq!(nexo_on_path(Some(&join(&[&bin, &other])), Some(&exe)), None);
    // a program not called nexo, no path to add to, no known program: untouched
    assert_eq!(nexo_on_path(Some(&path), Some(&bin.join("nexo-test-binary"))), None);
    assert_eq!(nexo_on_path(None, Some(&exe)), None);
    assert_eq!(nexo_on_path(Some(&OsString::new()), Some(&exe)), None);
    assert_eq!(nexo_on_path(Some(&path), None), None);
    // and the command that is built carries it, or carries nothing of its own
    let env_of = |p: Option<&std::ffi::OsStr>| {
        let mut c = tokio::process::Command::new("x");
        add_nexo_path(&mut c, p, Some(&exe));
        c.as_std().get_envs().find(|(k, _)| *k == "PATH").map(|(_, v)| v.map(OsString::from))
    };
    assert_eq!(env_of(Some(&path)), Some(Some(got)));
    assert_eq!(env_of(Some(&join(&[&with]))), None);
}

#[tokio::test]
async fn runs_and_reports_output_and_exit_code() {
    if nexo_core::shell::shell().kind == "powershell" {
        eprintln!("the test writes POSIX shell; this system runs PowerShell: skipped");
        return;
    }
    let d = tempfile::tempdir().unwrap();
    let c = ToolContext::new(d.path().to_path_buf());
    let out = Bash.run(json!({"command": "echo hi; echo err >&2; exit 3"}), &c).await;
    assert!(!out.is_error, "a command that ran to the end is no failure");
    assert!(out.content.contains("hi\n") && out.content.contains("err\n"), "{}", out.content);
    assert!(out.content.ends_with("[exit code 3]"));
    match out.display {
        ToolDisplay::Shell { exit_code, .. } => assert_eq!(exit_code, Some(3)),
        _ => panic!(),
    }
    let out = Bash.run(json!({"command": "pwd"}), &c).await;
    assert!(!out.is_error);
    // Git Bash prints its own form of the path (/tmp/x, not C:\...\Temp\x): compare the folder
    let name = d.path().file_name().unwrap().to_string_lossy().into_owned();
    assert!(out.content.trim().ends_with(&format!("/{name}")), "{}", out.content);
    let out = Bash.run(json!({"command": "true"}), &c).await;
    assert_eq!(out.content, "(no output)");
    assert!(Bash.run(json!({}), &c).await.is_error);
}

#[tokio::test]
async fn streams_lines_and_kills_on_timeout_and_cancel() {
    if nexo_core::shell::shell().kind == "powershell" {
        eprintln!("the test writes POSIX shell; this system runs PowerShell: skipped");
        return;
    }
    let d = tempfile::tempdir().unwrap();
    let (tx, mut rx) = mpsc::unbounded_channel();
    let mut c = ToolContext::new(d.path().to_path_buf());
    c.progress = Some(tx);
    let t = std::time::Instant::now();
    let out = Bash.run(json!({"command": "echo start; sleep 30; echo never", "timeout": 1}), &c).await;
    assert!(t.elapsed() < Duration::from_secs(5));
    assert!(out.is_error && out.content.contains("timed out"), "{}", out.content);
    assert!(out.content.contains("start"));
    assert_eq!(rx.recv().await.unwrap().line, "start");

    let c2 = ToolContext::new(d.path().to_path_buf());
    let cancel = c2.cancel.clone();
    let t = std::time::Instant::now();
    let run = Bash.run(json!({"command": "echo go; sleep 30", "timeout": 60}), &c2);
    let out = tokio::join!(run, async {
        tokio::time::sleep(Duration::from_millis(200)).await;
        cancel.cancel();
    })
    .0;
    assert!(t.elapsed() < Duration::from_secs(5));
    assert!(out.content.contains("[cancelled]"), "{}", out.content);
}

#[cfg(unix)]
#[tokio::test]
async fn a_foreground_command_runs_in_its_own_session_without_a_controlling_terminal() {
    if !posix() {
        return;
    }
    let d = tempfile::tempdir().unwrap();
    let c = ToolContext::new(d.path().to_path_buf());
    // Opening the terminal of the user (as a TIOCSTI injection must) fails: ENXIO. The failed redirection's status is
    // the shell's own (bash says 1, dash, Ubuntu's /bin/sh, says 2), so any status but 0 is the refusal.
    let out = Bash.run(json!({"command": "(echo x > /dev/tty) 2>&1; echo status $?"}), &c).await;
    let status = out.content.lines().find_map(|l| l.strip_prefix("status ")).unwrap_or("");
    assert!(!status.is_empty() && status != "0", "{}", out.content);
    assert!(out.content.contains("/dev/tty"), "the shell names the file it could not open: {}", out.content);
    // That refusal only shows the detach where this test process itself has a terminal to lose; without one (a CI
    // runner) it holds either way, and the session check below (Linux) is what proves the command was detached.
    if std::fs::OpenOptions::new().write(true).open("/dev/tty").is_err() {
        eprintln!(
            "this test process has no controlling terminal: the /dev/tty refusal above proves nothing alone here"
        );
    }
    // The shell leads its session (its session id is its pid), so no terminal is attached to it.
    #[cfg(target_os = "linux")]
    {
        let out = Bash.run(json!({"command": "ps -o sid= -p $$ | tr -d ' '; echo $$"}), &c).await;
        let mut ids = out.content.lines().map(str::trim);
        let (sid, pid) = (ids.next().unwrap_or(""), ids.next().unwrap_or(""));
        assert!(!sid.is_empty() && sid == pid, "{}", out.content);
    }
}

fn posix() -> bool {
    if nexo_core::shell::shell().kind == "powershell" {
        eprintln!("the test writes POSIX shell; this system runs PowerShell: skipped");
        return false;
    }
    true
}

#[tokio::test]
async fn a_leading_fixed_sleep_is_refused_with_a_poll_rewrite() {
    if !posix() {
        return;
    }
    let d = tempfile::tempdir().unwrap();
    let c = ToolContext::new(d.path().to_path_buf());
    for (cmd, has) in [
        ("sleep 45; R=/tmp/x/out; ls -la $R; find $R -type f | head", "[ -e /tmp/x/out ]"),
        ("sleep 25 && python3 - <<'PY'\nprint(1)\nPY", "wait_until"),
        ("sleep 3 && curl -s http://127.0.0.1:8080/health", "curl -sf http://127.0.0.1:8080/health >/dev/null"),
        ("sleep 0.5m", "timeout 60 "),
        ("  sleep 5s\necho hi", "timeout 10 "),
        ("sleep 45", "timeout 90 "),
    ] {
        // a Mac has no timeout(1): its one-command form counts turns instead
        let has = if cfg!(target_os = "macos") { has.replace("timeout ", "-ge ") } else { has.to_string() };
        let has = has.as_str();
        let t = std::time::Instant::now();
        let out = Bash.run(json!({"command": cmd}), &c).await;
        assert!(t.elapsed() < Duration::from_secs(1), "{cmd} ran");
        assert!(
            out.is_error && out.content.contains("until") && out.content.contains("wait_until"),
            "{cmd}: {}",
            out.content
        );
        assert!(out.content.contains(has), "{cmd}: {}", out.content);
    }
}

#[tokio::test]
async fn short_sleeps_and_sleeps_that_are_not_first_still_run() {
    if !posix() {
        return;
    }
    let d = tempfile::tempdir().unwrap();
    let c = ToolContext::new(d.path().to_path_buf());
    for cmd in [
        "sleep 1; echo ok",
        "sleep 0.5 && echo ok",
        "sleep 1.9; echo ok",
        "echo a; sleep 2; echo ok",
        "timeout 5 sh -c 'until [ -e nothing ] || true; do sleep 2; done'; echo ok",
        "i=0; while [ $i -lt 1 ]; do sleep 2; i=1; done; echo ok",
        "sh -c 'sleep 2; echo ok'",
        "cat <<'EOF' >/dev/null\nsleep 5\nEOF\necho ok",
        "sleep 20 & echo ok",
    ] {
        let out = Bash.run(json!({"command": cmd, "timeout": 10}), &c).await;
        assert!(!out.is_error && out.content.contains("ok"), "{cmd}: {}", out.content);
    }
    let out = Bash.run(json!({"command": "sleep 2; echo bg", "background": true}), &c).await;
    assert!(out.content.contains("Started background job"), "{}", out.content);
}

#[tokio::test]
async fn wait_until_returns_when_a_file_appears() {
    if !posix() {
        return;
    }
    let d = tempfile::tempdir().unwrap();
    let c = ToolContext::new(d.path().to_path_buf());
    Bash.run(json!({"command": "sleep 1; echo done > flag.txt", "background": true}), &c).await;
    let t = std::time::Instant::now();
    let out = Bash
        .run(json!({"command": "cat flag.txt", "wait_until": "[ -e flag.txt ] && [ -s flag.txt ]", "timeout": 30}), &c)
        .await;
    assert!(!out.is_error && out.content.contains("done"), "{}", out.content);
    assert!(t.elapsed() >= Duration::from_millis(900) && t.elapsed() < Duration::from_secs(5), "{:?}", t.elapsed());
}

#[tokio::test]
async fn a_condition_that_never_holds_is_reported_and_the_command_does_not_run() {
    if !posix() {
        return;
    }
    let d = tempfile::tempdir().unwrap();
    let c = ToolContext::new(d.path().to_path_buf());
    let t = std::time::Instant::now();
    let out =
        Bash.run(json!({"command": "touch ran.txt", "wait_until": "echo not yet; false", "timeout": 1}), &c).await;
    assert!(t.elapsed() < Duration::from_secs(5), "{:?}", t.elapsed());
    assert!(out.is_error && out.content.contains("condition never held"), "{}", out.content);
    assert!(out.content.starts_with("[waited 1 s") && out.content.contains("not yet"), "{}", out.content);
    assert!(!d.path().join("ran.txt").exists());
}

#[tokio::test]
async fn a_wait_shows_and_says_what_the_condition_answered() {
    if !posix() {
        return;
    }
    let d = tempfile::tempdir().unwrap();
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
    let mut c = ToolContext::new(d.path().to_path_buf());
    c.progress = Some(tx);
    let out = Bash.run(json!({"command": "touch ran.txt", "wait_until": "exit 7", "timeout": 1}), &c).await;
    assert!(out.is_error && out.content.contains("last try: exit 7"), "{}", out.content);
    assert!(out.content.contains("the command did not run") && !d.path().join("ran.txt").exists());
    let mut lines = Vec::new();
    while let Ok(p) = rx.try_recv() {
        lines.push(p.line);
    }
    assert_eq!(lines.len(), 2, "one line at the start and one for a new answer: {lines:?}");
    assert_eq!(lines[0], "waiting until `exit 7`");
    assert!(lines[1].starts_with("waiting until `exit 7`: exit 7 after"), "{lines:?}");
    // a condition that does not come back is not one that said no
    let out = Bash.run(json!({"command": "true", "wait_until": "sleep 30", "timeout": 1}), &c).await;
    assert!(out.content.contains("still running when the time was over"), "{}", out.content);
}

#[tokio::test]
async fn a_background_command_with_a_condition_is_refused_not_started_at_once() {
    let d = tempfile::tempdir().unwrap();
    let c = ToolContext::new(d.path().to_path_buf());
    for detach in [false, true] {
        let args = json!({"command": "echo x > ran.txt", "wait_until": "false", "background": true, "detach": detach});
        let out = Bash.run(args, &c).await;
        assert!(out.is_error && out.content.contains("`wait_until` does not work with"), "{}", out.content);
    }
    assert!(c.jobs.list().is_empty(), "no job was started");
    // an empty condition, as some models write for every optional argument, is none
    let out = Bash.run(json!({"command": "echo x", "wait_until": "", "background": true}), &c).await;
    assert!(!out.is_error, "{}", out.content);
}

/// Nothing ends a background command that waits, so the wait the refusal tells of ends by itself.
#[cfg(unix)]
#[tokio::test]
async fn the_wait_advised_for_a_background_command_has_a_limit() {
    let d = tempfile::tempdir().unwrap();
    let c = ToolContext::new(d.path().to_path_buf());
    let args = json!({"command": "echo x", "wait_until": "false", "background": true, "timeout": 1});
    let out = Bash.run(args, &c).await;
    let advised = out.content.split('`').find(|s| s.contains("CONDITION")).expect("a command is advised").to_string();
    for (condition, ran) in [("false", false), ("true", true)] {
        let line = advised.replace("CONDITION", condition).replace("COMMAND", "touch ran.txt");
        let out = Bash.run(json!({"command": line, "timeout": 20}), &c).await;
        assert!(!out.content.contains("timed out after"), "{line}: {}", out.content);
        assert_eq!(d.path().join("ran.txt").exists(), ran, "{line}: {}", out.content);
    }
}

#[tokio::test]
async fn a_message_of_the_person_releases_the_wait() {
    if !posix() {
        return;
    }
    let d = tempfile::tempdir().unwrap();
    let mut c = ToolContext::new(d.path().to_path_buf());
    let detach = nexo_core::jobs::Detach::default();
    c.detach = Some(detach.clone());
    // between two tries, and while a try hangs
    for cond in ["false", "sleep 30"] {
        detach.clear();
        let t = std::time::Instant::now();
        let run = Bash.run(json!({"command": "touch ran.txt", "wait_until": cond, "timeout": 60}), &c);
        let out = tokio::join!(run, async {
            tokio::time::sleep(Duration::from_millis(300)).await;
            detach.fire(nexo_core::jobs::DetachWhy::Message);
        })
        .0;
        assert!(t.elapsed() < Duration::from_secs(10), "{cond}: {:?}", t.elapsed());
        assert!(out.is_error && out.content.contains("released for the person"), "{cond}: {}", out.content);
        assert!(!c.cancel.is_cancelled() && !d.path().join("ran.txt").exists(), "{cond}");
    }
    // the signal is still set: a condition that holds runs its command all the same
    let out = Bash.run(json!({"command": "echo ran", "wait_until": "true"}), &c).await;
    assert!(!out.is_error && out.content.contains("ran"), "{}", out.content);
}

#[tokio::test]
async fn cancel_stops_the_wait() {
    if !posix() {
        return;
    }
    let d = tempfile::tempdir().unwrap();
    let c = ToolContext::new(d.path().to_path_buf());
    let cancel = c.cancel.clone();
    let t = std::time::Instant::now();
    let run = Bash.run(json!({"command": "touch ran.txt", "wait_until": "false", "timeout": 60}), &c);
    let out = tokio::join!(run, async {
        tokio::time::sleep(Duration::from_millis(300)).await;
        cancel.cancel();
    })
    .0;
    assert!(t.elapsed() < Duration::from_secs(3), "{:?}", t.elapsed());
    assert!(out.is_error && out.content.contains("cancelled"), "{}", out.content);
    assert!(!d.path().join("ran.txt").exists());
}

#[test]
fn reads_the_shells_not_found_forms() {
    for (line, want) in [
        ("sh: 1: python3: not found", Some("python3")),
        ("/bin/sh: 1: foo: not found", Some("foo")),
        ("bash: foo: command not found", Some("foo")),
        ("bash: line 3: foo: command not found", Some("foo")),
        ("zsh: command not found: foo", Some("foo")),
        ("foo: command not found", Some("foo")),
        ("'foo' is not recognized as an internal or external command,", Some("foo")),
        ("foo : The term 'foo' is not recognized as the name of a cmdlet, function, script file,", Some("foo")),
        ("The term 'foo' is not recognized as a name of a cmdlet, function,", Some("foo")),
        ("Error: file: not found", None),
        ("all fine", None),
    ] {
        assert_eq!(not_found_name(line).as_deref(), want, "{line}");
    }
}

#[tokio::test]
async fn a_nexo_tool_typed_into_bash_is_said_to_be_a_tool() {
    let d = tempfile::tempdir().unwrap();
    if nexo_core::shell::shell().kind == "powershell" {
        return;
    }
    let mut c = ToolContext::new(d.path().to_path_buf());
    c.tool_names = std::sync::Arc::new(vec!["bin".into(), "debug".into(), "bash".into()]);
    let out = Bash.run(json!({"command": "bin_xx_not_a_tool; bin overview ./calc"}), &c).await;
    assert!(out.is_error && out.content.contains("[exit code 127]"), "{}", out.content);
    assert!(
        out.content.ends_with(
            "[note: `bin` is a nexo tool, not a shell command: call it directly as a tool, not through bash]"
        ),
        "{}",
        out.content
    );
    // a name that is not a tool of the session gets nothing more
    let out = Bash.run(json!({"command": "zzz_nope"}), &c).await;
    assert!(!out.content.contains("nexo tool"), "{}", out.content);
    assert_eq!(
        tool_not_a_command(&["bin".into(), "debug".into(), "x".into()], &c.tool_names).unwrap(),
        "[note: `bin`, `debug` are nexo tools, not a shell command: call each directly as a tool, not through bash]"
    );
}

#[tokio::test]
async fn a_command_not_found_in_a_script_that_exits_0_is_noted() {
    let d = tempfile::tempdir().unwrap();
    let c = ToolContext::new(d.path().to_path_buf());
    if nexo_core::shell::shell().kind == "powershell" {
        eprintln!("PowerShell words a missing command its own way: skipped");
        return;
    }
    let (missing, ok) = ("false_cmd_xyz; true", "echo fine; true");
    let out = Bash.run(json!({"command": missing}), &c).await;
    assert!(!out.is_error, "{}", out.content);
    assert!(
        out.content.ends_with("\n[note: a command in this script was not found: false_cmd_xyz]"),
        "{}",
        out.content
    );
    let out = Bash.run(json!({"command": ok}), &c).await;
    assert!(!out.is_error && !out.content.contains("[note:"), "{}", out.content);
    // a non-zero exit shows the error itself: no note
    let out = Bash.run(json!({"command": "false_cmd_xyz"}), &c).await;
    assert!(out.is_error && !out.content.contains("[note:"), "{}", out.content);
    let out = Bash.run(json!({"command": "a1x; b2x; a1x; c3x; d4x; true"}), &c).await;
    assert!(out.content.ends_with("a1x, b2x, c3x]"), "{}", out.content);
}

#[test]
fn a_missing_path_probe_in_an_and_chain_is_named() {
    let d = tempfile::tempdir().unwrap();
    std::fs::create_dir(d.path().join("src")).unwrap();
    std::fs::write(d.path().join("Cargo.toml"), "").unwrap();
    let p = d.path();
    let note = |c: &str| skipped_by_probe(c, p);
    let n = note("ls tests 2>/dev/null && cat src/lib.rs").expect("probe of a missing path");
    assert!(n.contains("tests") && n.contains(';'), "{n}");
    assert!(note("cat Cargo.toml && ls -R src tests 2>/dev/null && echo done").unwrap().contains("tests"));
    // the probe sits after a cd: the path is looked for there
    assert!(note("cd src && ls nope && echo x").unwrap().contains("nope"));
    assert!(note("cd src && ls ../src && echo x").is_none());
    // the path exists, is the last link, is a glob or a variable, or the chain uses ; or ||
    assert!(note("ls src && cat missing.rs").is_none());
    assert!(note("ls tests*/ && echo x").is_none());
    assert!(note("ls $HOME/zz && echo x").is_none());
    assert!(note("ls tests || echo none && echo x").is_none());
    assert!(note("ls tests; cat src/lib.rs").is_none());
    assert!(note("grep -n x tests && echo x").is_none());
}

#[cfg(unix)]
#[tokio::test]
async fn a_failed_probe_in_a_chain_adds_a_note_to_the_result() {
    let d = tempfile::tempdir().unwrap();
    let c = ToolContext::new(d.path().to_path_buf());
    let out = Bash.run(json!({"command": "ls tests 2>/dev/null && echo after"}), &c).await;
    assert!(!out.is_error && out.content.contains("[exit code"), "{}", out.content);
    assert!(
        out.content.contains("skipped the commands after it") && out.content.contains("`tests`"),
        "{}",
        out.content
    );
    let out = Bash.run(json!({"command": "ls tests 2>/dev/null; echo after"}), &c).await;
    assert!(!out.is_error && !out.content.contains("skipped the commands"), "{}", out.content);
}

/// The length of a tool result as it reads where the temp folder is `/tmp`: the path of the full log is in it,
/// and macOS puts its temp folders some 45 characters deeper (`/var/folders/../T`).
fn chars_as_in_tmp(content: &str) -> usize {
    let tmp = std::env::temp_dir();
    match tmp.to_string_lossy().trim_end_matches('/') {
        "" => content.chars().count(),
        t => content.replace(t, "/tmp").chars().count(),
    }
}

#[tokio::test]
async fn caps_long_output() {
    if nexo_core::shell::shell().kind == "powershell" {
        eprintln!("the test writes POSIX shell; this system runs PowerShell: skipped");
        return;
    }
    let d = tempfile::tempdir().unwrap();
    let c = ToolContext::new(d.path().to_path_buf());
    let out = Bash.run(json!({"command": "seq 1 20000"}), &c).await;
    assert!(!out.is_error);
    assert!(chars_as_in_tmp(&out.content) < MAX_OUTPUT_CHARS + 200, "{}", &out.content[out.content.len() - 600..]);
    assert!(out.content.starts_with("1\n2\n"));
    assert!(out.content.contains("20000"));
    assert!(out.content.contains("characters omitted"));
    // a million lines: bounded while it runs, head and tail kept, quick
    let t = std::time::Instant::now();
    // awk, not seq: macOS's seq writes 1000000 as 1e+06
    let out = Bash.run(json!({"command": "awk 'BEGIN { for (i = 1; i <= 1000000; i++) print i }'"}), &c).await;
    assert!(t.elapsed() < Duration::from_secs(20));
    assert!(
        out.content.starts_with("1\n2\n") && out.content.contains("1000000"),
        "{}",
        &out.content[out.content.len() - 40..]
    );
    assert!(chars_as_in_tmp(&out.content) < MAX_OUTPUT_CHARS + 200);
    match &out.display {
        ToolDisplay::Shell { stdout, .. } => {
            assert!(stdout.chars().count() < MAX_OUTPUT_CHARS + 200, "the display is bounded too")
        }
        _ => panic!(),
    }
    assert_eq!(Bash.summary(&json!({"command": "cargo test\n# second"})), "bash: cargo test …");
}

#[tokio::test]
async fn lines_are_decoded_lossily_and_cut_to_a_bound() {
    let mut input = b"caf\xe9\nok\r\n".to_vec();
    input.extend(std::iter::repeat_n(b'y', LINE_BYTES * 4));
    input.extend_from_slice(b"\nlast");
    let (tx, mut rx) = mpsc::unbounded_channel();
    read_lines(&input[..], tx).await;
    assert_eq!(rx.recv().await.unwrap(), "caf\u{fffd}");
    assert_eq!(rx.recv().await.unwrap(), "ok");
    let long = rx.recv().await.unwrap();
    assert!(long.starts_with(&"y".repeat(LINE_BYTES)), "the head is kept");
    assert!(long.ends_with(&format!(" … [{} bytes of this line cut]", LINE_BYTES * 3)), "{}", &long[LINE_BYTES..]);
    assert_eq!(rx.recv().await.unwrap(), "last");
    assert!(rx.recv().await.is_none());
    // a character split by the cut is not half kept
    let mut s = "a".repeat(LINE_BYTES - 1).into_bytes();
    s.extend_from_slice("é tail\n".as_bytes());
    let (tx, mut rx) = mpsc::unbounded_channel();
    read_lines(&s[..], tx).await;
    let l = rx.recv().await.unwrap();
    assert!(!l.contains('\u{fffd}') && l.contains("bytes of this line cut"), "{}", &l[LINE_BYTES - 4..]);
    // nor is a word while keys are hidden: it could be half of one
    nexo_core::secrets::on_for_tests();
    let mut s = vec![b' '; LINE_BYTES - 9];
    s.extend_from_slice(b"halfword-and-more\n");
    let (tx, mut rx) = mpsc::unbounded_channel();
    read_lines(&s[..], tx).await;
    assert_eq!(rx.recv().await.unwrap().trim_start(), "… [17 bytes of this line cut]");
}

#[cfg(unix)]
#[tokio::test]
async fn output_that_is_not_utf8_or_one_huge_line_is_kept_bounded() {
    let d = tempfile::tempdir().unwrap();
    let c = ToolContext::new(d.path().to_path_buf());
    let out = Bash.run(json!({"command": "printf 'caf\\351\\n'; echo after"}), &c).await;
    assert!(!out.is_error, "{}", out.content);
    assert!(out.content.contains("caf\u{fffd}\nafter"), "{}", out.content);
    // 8 MB with no line end
    let out = Bash.run(json!({"command": "head -c 8000000 /dev/zero | tr '\\0' y; echo; echo end"}), &c).await;
    assert!(!out.is_error, "{}", &out.content[out.content.len().saturating_sub(200)..]);
    assert!(out.content.contains("bytes of this line cut") && out.content.contains("end"));
    assert!(out.content.chars().count() < MAX_OUTPUT_CHARS + 200);
}

#[cfg(unix)]
#[tokio::test]
async fn the_call_ends_when_the_shell_exits_even_if_a_child_holds_the_pipes() {
    let d = tempfile::tempdir().unwrap();
    let c = ToolContext::new(d.path().to_path_buf());
    let t = std::time::Instant::now();
    let out = Bash.run(json!({"command": "sleep 20 & echo $!", "timeout": 30}), &c).await;
    assert!(t.elapsed() < Duration::from_secs(5), "{:?}", t.elapsed());
    assert!(!out.is_error, "{}", out.content);
    // the first line is the pid; the rest says the process holds the output
    let pid: i32 = out.content.lines().next().unwrap().trim().parse().unwrap();
    // SAFETY: a signal to the child this test started
    unsafe {
        libc::kill(pid, libc::SIGKILL);
    }
}

/// Whether process `pid` still runs (a zombie counts as gone). Linux reads /proc; elsewhere `ps` prints the state.
#[cfg(unix)]
fn alive(pid: i32) -> bool {
    if cfg!(target_os = "linux") {
        return match std::fs::read_to_string(format!("/proc/{pid}/stat")) {
            Ok(s) => !s.rsplit(')').next().unwrap_or("").trim_start().starts_with('Z'),
            Err(_) => false,
        };
    }
    let out = std::process::Command::new("ps").args(["-o", "stat=", "-p", &pid.to_string()]).output();
    out.is_ok_and(|o| {
        let state = String::from_utf8_lossy(&o.stdout).trim().to_string();
        !state.is_empty() && !state.starts_with('Z')
    })
}

#[cfg(unix)]
#[tokio::test]
async fn dropping_the_call_kills_what_the_command_started() {
    let d = tempfile::tempdir().unwrap();
    let (tx, mut rx) = mpsc::unbounded_channel();
    let mut c = ToolContext::new(d.path().to_path_buf());
    c.progress = Some(tx);
    let run = Bash.run(json!({"command": "sleep 300 & echo $!; wait", "timeout": 600}), &c);
    // the turn's select drops the call when the person interrupts it
    let pid: i32 = tokio::select! {
        _ = run => panic!("the command ended by itself"),
        p = rx.recv() => p.unwrap().line.trim().parse().unwrap(),
    };
    let t = std::time::Instant::now();
    while alive(pid) && t.elapsed() < Duration::from_secs(2) {
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert!(!alive(pid), "the background child of the dropped command still runs");
}

#[cfg(unix)]
#[tokio::test]
async fn a_detached_command_names_its_log_and_pid_and_outlives_the_registry() {
    let d = tempfile::tempdir().unwrap();
    let c = ToolContext::new(d.path().to_path_buf());
    let out = Bash.run(json!({"command": "echo up; exec sleep 30", "background": true, "detach": true}), &c).await;
    assert!(!out.is_error, "{}", out.content);
    let pid: i32 = out.content.split("detached process ").nth(1).unwrap().split(':').next().unwrap().parse().unwrap();
    let log = out.content.split("output is in ").nth(1).unwrap().split(". Stop").next().unwrap().to_string();
    assert!(out.content.contains("outlives nexo"), "{}", out.content);
    assert!(c.jobs.list().is_empty(), "a detached command must not be a job of the session");
    let t = std::time::Instant::now();
    while std::fs::read_to_string(&log).unwrap_or_default().trim() != "up" && t.elapsed() < Duration::from_secs(2) {
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert_eq!(std::fs::read_to_string(&log).unwrap().trim(), "up");
    // its own session: it leads its group, and the session's end does not reach it
    assert_eq!(unsafe { libc::getsid(pid) }, pid);
    c.jobs.kill_all();
    drop(c);
    assert!(unsafe { libc::kill(pid, 0) } == 0 && alive(pid), "the detached command died with the registry");
    // SAFETY: a signal to the process this test started
    unsafe {
        libc::kill(-pid, libc::SIGKILL);
    }
    let _ = std::fs::remove_file(&log);
}

#[cfg(unix)]
fn group_alive(pgid: u32) -> bool {
    // SAFETY: signal 0 only checks that the process group exists
    unsafe { libc::kill(-(pgid as i32), 0) == 0 }
}

/// Whether the group is gone within five seconds; it is ended in any case.
#[cfg(unix)]
async fn group_ends(pgid: u32) -> bool {
    let t = std::time::Instant::now();
    while group_alive(pgid) && t.elapsed() < Duration::from_secs(5) {
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    let gone = !group_alive(pgid);
    kill_group(Some(pgid));
    gone
}

/// The runner of a background command does not keep the registry: when the session's last one goes, the command ends.
#[cfg(unix)]
#[tokio::test]
async fn a_background_command_ends_with_the_registry() {
    let d = tempfile::tempdir().unwrap();
    let c = ToolContext::new(d.path().to_path_buf());
    Bash.run(json!({"command": "echo up; exec sleep 30", "background": true}), &c).await;
    let t = std::time::Instant::now();
    while c.jobs.groups().is_empty() && t.elapsed() < Duration::from_secs(5) {
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    let (_, pgid, _) = c.jobs.groups()[0];
    assert!(group_alive(pgid));
    drop(c);
    assert!(group_ends(pgid).await, "it runs on with nobody to stop it");
}

/// The process a background command left behind (`server & echo ok`) is a job too: it keeps a reader and can be stopped.
#[cfg(unix)]
#[tokio::test]
async fn what_a_background_command_leaves_running_is_a_job_of_its_own() {
    let d = tempfile::tempdir().unwrap();
    let c = ToolContext::new(d.path().to_path_buf());
    Bash.run(json!({"command": "echo group $$; sleep 30 & echo up", "background": true}), &c).await;
    let t = std::time::Instant::now();
    while c.jobs.list().len() < 2 && t.elapsed() < Duration::from_secs(5) {
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    let held: Vec<u32> = c.jobs.list().iter().filter(|j| j.held && j.status.running()).map(|j| j.id).collect();
    assert_eq!(held.len(), 1, "{:?}", c.jobs.list());
    let said = c.jobs.read(1, Duration::from_secs(5), &CancellationToken::new()).await.unwrap().new;
    let pgid = said.lines().find_map(|l| l.strip_prefix("group ")?.trim().parse().ok()).unwrap();
    assert!(group_alive(pgid) && said.contains("background job 2"), "{said}");
    // the end of the first job does not read as the end of all of it
    let note = c.jobs.note_ended(&[c.jobs.get(1).unwrap()]);
    assert!(note.contains("done (exit 0; what it started runs on as job 2)"), "{note}");
    assert!(c.jobs.kill(held[0]));
    assert!(group_ends(pgid).await);
}

/// A command that reads its input must meet an end of file at once, never wait for a person who is not there. Comparing
/// stdin with /dev/null is what tells the closed stdin apart: `cat` and `read` alone also return when the test harness
/// itself runs with an empty stdin.
#[cfg(unix)]
const STDIN_PROBE: &str = "test /dev/null -ef /dev/stdin && echo stdin-null; cat; echo cat-$?; read x; echo read-$?";

/// Runs `body` in a copy of this test binary whose stdin is an open pipe that never carries a byte and never closes.
/// A harness started with `</dev/null` (CI, a background run) would let a command that inherits stdin read an end of
/// file anyway, so the tests would pass without the setting; an open silent pipe makes that command block instead.
/// The copy runs the same test with `NEXO_TEST_SILENT_STDIN` set, which is where `body` really runs.
#[cfg(unix)]
async fn with_a_silent_open_stdin(name: &str, body: impl std::future::Future<Output = ()>) {
    const MARK: &str = "NEXO_TEST_SILENT_STDIN";
    if std::env::var_os(MARK).is_some() {
        return body.await;
    }
    let mut child = std::process::Command::new(std::env::current_exe().unwrap())
        .args(["--exact", &format!("bash::tests::{name}"), "--nocapture", "--test-threads=1"])
        .env(MARK, "1")
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .spawn()
        .unwrap();
    // held until the copy ends: `wait_with_output` would close a stdin it still owned
    let held = child.stdin.take();
    let out = tokio::task::spawn_blocking(move || child.wait_with_output()).await.unwrap().unwrap();
    drop(held);
    let (so, se) = (String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr));
    assert!(out.status.success() && so.contains("1 passed"), "{}\n{so}\n{se}", out.status);
}

#[cfg(unix)]
#[tokio::test]
async fn a_foreground_command_reads_end_of_file_from_stdin_and_does_not_wait() {
    with_a_silent_open_stdin("a_foreground_command_reads_end_of_file_from_stdin_and_does_not_wait", async {
        if !posix() {
            return;
        }
        let d = tempfile::tempdir().unwrap();
        let c = ToolContext::new(d.path().to_path_buf());
        let t = std::time::Instant::now();
        let out = Bash.run(json!({"command": STDIN_PROBE, "timeout": 5}), &c).await;
        assert!(!out.is_error && !out.content.contains("timed out"), "{}", out.content);
        for want in ["stdin-null", "cat-0", "read-1"] {
            assert!(out.content.contains(want), "{want} missing: {}", out.content);
        }
        assert!(t.elapsed() < Duration::from_secs(3), "{:?}", t.elapsed());
    })
    .await;
}

#[cfg(unix)]
#[tokio::test]
async fn a_background_job_reads_end_of_file_from_stdin() {
    with_a_silent_open_stdin("a_background_job_reads_end_of_file_from_stdin", background_job_reads_eof()).await;
}

#[cfg(unix)]
async fn background_job_reads_eof() {
    if !posix() {
        return;
    }
    let d = tempfile::tempdir().unwrap();
    let c = ToolContext::new(d.path().to_path_buf());
    let cmd = format!("{{ {STDIN_PROBE}; }} > seen.txt 2>&1; echo finished >> seen.txt");
    let out = Bash.run(json!({"command": cmd, "background": true}), &c).await;
    assert!(out.content.contains("Started background job"), "{}", out.content);
    let seen = d.path().join("seen.txt");
    let t = std::time::Instant::now();
    while !std::fs::read_to_string(&seen).unwrap_or_default().contains("finished")
        && t.elapsed() < Duration::from_secs(5)
    {
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    let seen = std::fs::read_to_string(&seen).unwrap_or_default();
    for want in ["stdin-null", "cat-0", "read-1", "finished"] {
        assert!(seen.contains(want), "{want} missing: {seen:?}");
    }
    c.jobs.kill_all();
}

#[cfg(unix)]
#[tokio::test]
async fn a_detached_command_reads_end_of_file_from_stdin() {
    with_a_silent_open_stdin("a_detached_command_reads_end_of_file_from_stdin", detached_command_reads_eof()).await;
}

#[cfg(unix)]
async fn detached_command_reads_eof() {
    if !posix() {
        return;
    }
    let d = tempfile::tempdir().unwrap();
    let c = ToolContext::new(d.path().to_path_buf());
    let cmd = format!("{STDIN_PROBE}; echo finished");
    let out = Bash.run(json!({"command": cmd, "background": true, "detach": true}), &c).await;
    assert!(!out.is_error, "{}", out.content);
    let log = out.content.split("output is in ").nth(1).unwrap().split(". Stop").next().unwrap().to_string();
    let t = std::time::Instant::now();
    while !std::fs::read_to_string(&log).unwrap_or_default().contains("finished")
        && t.elapsed() < Duration::from_secs(5)
    {
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    let seen = std::fs::read_to_string(&log).unwrap_or_default();
    let _ = std::fs::remove_file(&log);
    for want in ["stdin-null", "cat-0", "read-1", "finished"] {
        assert!(seen.contains(want), "{want} missing: {seen:?}");
    }
}

#[tokio::test]
async fn detach_needs_background() {
    let d = tempfile::tempdir().unwrap();
    let c = ToolContext::new(d.path().to_path_buf());
    let out = Bash.run(json!({"command": "true", "detach": true}), &c).await;
    assert!(out.is_error && out.content.contains("background"), "{}", out.content);
}

#[tokio::test]
async fn only_a_command_that_did_not_run_to_the_end_is_a_failure() {
    if nexo_core::shell::shell().kind == "powershell" {
        eprintln!("the test writes POSIX shell; this system runs PowerShell: skipped");
        return;
    }
    let d = tempfile::tempdir().unwrap();
    std::fs::write(d.path().join("a"), "1").unwrap();
    std::fs::write(d.path().join("b"), "2").unwrap();
    std::fs::write(d.path().join("empty"), "").unwrap();
    let c = ToolContext::new(d.path().to_path_buf());
    // ran to the end with a code of its own: shown as information, never as a failure
    for (cmd, code) in [
        ("cmp a b && echo iguales || echo distintos", None),
        ("cmp a b", Some(1)),
        ("grep x empty", Some(1)),
        ("false", Some(1)),
        ("test -e /no/such/file", Some(1)),
        ("diff a b > /dev/null", Some(1)),
        ("exit 42", Some(42)),
    ] {
        let out = Bash.run(json!({"command": cmd}), &c).await;
        assert!(!out.is_error, "{cmd}: {}", out.content);
        match (&out.display, code) {
            (ToolDisplay::Shell { exit_code, .. }, Some(c)) => {
                assert_eq!(*exit_code, Some(c), "{cmd}");
                assert!(out.content.ends_with(&format!("[exit code {c}]")), "{cmd}: {}", out.content);
            }
            (ToolDisplay::Shell { exit_code, .. }, None) => assert_eq!(*exit_code, Some(0), "{cmd}"),
            _ => panic!("{cmd}"),
        }
    }
    // not found (127), not runnable (126) and a signal are failures: unix exec semantics,
    // so the Windows shell (which maps these differently) does not run them
    #[cfg(unix)]
    {
        let out = Bash.run(json!({"command": "no_such_program_xyz"}), &c).await;
        assert!(out.is_error && out.content.ends_with("[exit code 127]"), "{}", out.content);
        std::fs::write(d.path().join("noexec"), "echo hi").unwrap();
        let out = Bash.run(json!({"command": "./noexec"}), &c).await;
        assert!(out.is_error && out.content.ends_with("[exit code 126]"), "{}", out.content);
        let out = Bash.run(json!({"command": "sh -c 'kill -SEGV $$'"}), &c).await;
        assert!(out.is_error, "{}", out.content);
    }
    // a timeout is a failure on every platform
    let out = Bash.run(json!({"command": "echo start; sleep 30; echo never", "timeout": 1}), &c).await;
    assert!(out.is_error && out.content.contains("timed out"), "{}", out.content);
}

#[tokio::test]
async fn long_build_output_keeps_diagnostics_and_full_raw_log() {
    if !posix() {
        return;
    }
    let d = tempfile::tempdir().unwrap();
    let mut ctx = ToolContext::new(d.path().to_path_buf());
    ctx.session_id = "long-build-output-test".into();
    let command = "i=0; while [ $i -lt 4000 ]; do echo filler-$i-xxxxxxxxxxxxxxxxxxxxxxxx; i=$((i+1)); done; echo 'error[E1234]: middle failure'; echo '  --> src/example.rs:7:1'; i=0; while [ $i -lt 4000 ]; do echo later-$i-xxxxxxxxxxxxxxxxxxxxxxxx; i=$((i+1)); done; echo 'test result: FAILED. 1 failed'; exit 1";
    let out = Bash.run(json!({"command": command}), &ctx).await;
    assert!(out.content.contains("error[E1234]: middle failure"), "{}", out.content);
    assert!(out.content.contains("src/example.rs:7:1"));
    assert!(out.content.contains("test result: FAILED"));
    let path = out.content.split("[full captured output: ").nth(1).unwrap().split("; removed").next().unwrap();
    let full = std::fs::read_to_string(path).unwrap();
    assert!(full.contains("filler-2000-"));
    assert!(full.contains("error[E1234]: middle failure"));
    assert!(full.contains("later-2000-"));
    wipe_tmp(&ctx.session_id);
}

#[cfg(unix)]
#[tokio::test]
async fn huge_single_line_keeps_raw_bytes_in_log() {
    let d = tempfile::tempdir().unwrap();
    let mut ctx = ToolContext::new(d.path().to_path_buf());
    ctx.session_id = "long-line-output-test".into();
    let out = Bash.run(json!({"command": "head -c 50000 /dev/zero | tr '\\000' x"}), &ctx).await;
    let path = out.content.split("[full captured output: ").nth(1).unwrap().split("; removed").next().unwrap();
    assert_eq!(std::fs::metadata(path).unwrap().len(), 50000);
    wipe_tmp(&ctx.session_id);
}

#[cfg(unix)]
#[tokio::test]
async fn raw_log_is_exact_private_and_bounded() {
    use std::os::unix::fs::PermissionsExt;
    let d = tempfile::tempdir().unwrap();
    let mut ctx = ToolContext::new(d.path().to_path_buf());
    ctx.session_id = format!("raw-log-{}", uuid::Uuid::new_v4());
    let out = Bash
        .run(json!({"command": "i=0; while [ $i -lt 4000 ]; do printf 'line-%04d\\n' \"$i\"; i=$((i+1)); done"}), &ctx)
        .await;
    let path = out.content.split("[full captured output: ").nth(1).unwrap().split("; removed").next().unwrap();
    let expected: String = (0..4000).map(|i| format!("line-{i:04}\n")).collect();
    assert_eq!(std::fs::read(path).unwrap(), expected.as_bytes());
    assert_eq!(std::fs::metadata(path).unwrap().permissions().mode() & 0o777, 0o600);
    let out = Bash.run(json!({"command": "head -c 9000000 /dev/zero | tr '\\000' x"}), &ctx).await;
    let path = out.content.split("bytes: ").nth(1).unwrap().split("; removed").next().unwrap();
    assert!(out.content.contains("captured output log truncated at 8388608 bytes"));
    assert_eq!(std::fs::metadata(path).unwrap().len(), MAX_LOG_BYTES as u64);
    wipe_tmp(&ctx.session_id);
}

#[cfg(unix)]
#[tokio::test]
async fn output_is_held_to_the_room_of_a_small_window_and_says_what_was_kept() {
    let d = tempfile::tempdir().unwrap();
    let mut c = ToolContext::new(d.path().to_path_buf());
    c.room = Some(nexo_core::ResultRoom { chars: 4_000, window: 8_000 });
    let out = Bash.run(json!({"command": "seq 1 5000"}), &c).await;
    assert!(!out.is_error);
    assert!(out.content.chars().count() <= 4_000, "{} characters", out.content.chars().count());
    assert!(out.content.starts_with("1\n2\n") && out.content.contains("5000"), "head and tail stay");
    assert!(
        out.content.contains("characters for a 8000-token window; run it again with `head`, `tail` or `grep`"),
        "{}",
        out.content
    );
    // a short output is as it always was
    let out = Bash.run(json!({"command": "seq 1 5"}), &c).await;
    assert_eq!(out.content.trim(), "1\n2\n3\n4\n5");
}

#[test]
fn the_wait_loop_for_a_mac_does_not_use_timeout() {
    let mac = wait_command(true, 20, "[ -e f ]", "; echo hi");
    assert!(!mac.contains("timeout"), "{mac}");
    assert_eq!(mac, "sh -c 'i=0; until [ -e f ]; do i=$((i+1)); [ $i -ge 20 ] && exit 1; sleep 1; done'; echo hi");
    assert_eq!(wait_command(false, 20, "[ -e f ]", ""), "timeout 20 sh -c 'until [ -e f ]; do sleep 1; done'");
}

#[cfg(unix)]
#[test]
fn the_mac_wait_loop_ends_at_once_when_ready_and_fails_after_the_cap() {
    let d = tempfile::tempdir().unwrap();
    let f = d.path().join("ready");
    std::fs::write(&f, "").unwrap();
    let run = |cond: &str, cap: u64| {
        let line = wait_command(true, cap, cond, "");
        std::process::Command::new("sh").arg("-c").arg(line).status().unwrap().code()
    };
    assert_eq!(run(&format!("[ -e {} ]", f.display()), 3), Some(0));
    assert_eq!(run("[ -e /no/such/file/anywhere ]", 1), Some(1));
}

#[test]
fn capture_keeps_fifteen_thousand_characters_of_the_head_of_non_ascii_output() {
    let mut capture = Capture::new();
    let line = "é".repeat(100);
    for _ in 0..400 {
        capture.push(&line);
    }
    let text = capture.text();
    let head = text.split("\n… [").next().unwrap();
    // 2 bytes a character: counting bytes ended the head at 7,500 characters
    assert!(head.chars().count() >= 14_900, "head holds {} characters", head.chars().count());
}

#[cfg(unix)]
#[tokio::test]
async fn nine_small_truncated_outputs_in_a_session_each_keep_their_log() {
    let d = tempfile::tempdir().unwrap();
    let mut ctx = ToolContext::new(d.path().to_path_buf());
    ctx.session_id = format!("log-count-{}", uuid::Uuid::new_v4());
    for i in 0..9 {
        // a little over 30,000 characters: truncated, so its log is kept, but far under 8 MiB
        let out = Bash.run(json!({"command": "seq 1 8000"}), &ctx).await;
        assert!(out.content.contains("[full captured output: "), "call {i}: {}", out.content);
    }
    wipe_tmp(&ctx.session_id);
}

#[cfg(unix)]
#[tokio::test]
async fn full_log_folder_refuses_a_log_and_says_the_bytes_it_holds() {
    let d = tempfile::tempdir().unwrap();
    let mut ctx = ToolContext::new(d.path().to_path_buf());
    ctx.session_id = format!("log-budget-{}", uuid::Uuid::new_v4());
    let dir = tmp_dir(&ctx.session_id).join(".bash-logs");
    std::fs::create_dir_all(&dir).unwrap();
    for i in 0..8 {
        // sparse files: 60 MiB in all, so less than one full log (8 MiB) is left of 64 MiB
        let f = std::fs::File::create(dir.join(format!("old-{i}.log"))).unwrap();
        f.set_len(7 * 1024 * 1024 + 512 * 1024).unwrap();
    }
    let out = Bash.run(json!({"command": "seq 1 8000"}), &ctx).await;
    assert!(
        out.content.contains(
            "[full output log unavailable: session log budget exhausted (60.0 MiB kept or reserved of 64 MiB)]"
        ),
        "{}",
        out.content
    );
    wipe_tmp(&ctx.session_id);
}

#[test]
fn logs_being_written_hold_their_full_size_until_the_command_ends() {
    let d = tempfile::tempdir().unwrap();
    let dir = d.path().join(".bash-logs");
    let mut open = Vec::new();
    // empty on disk, but each may grow to 8 MiB: eight of them fill the 64 MiB
    for i in 0..8 {
        open.push(open_log(&dir, &dir.join(format!("{i}.log"))).unwrap_or_else(|e| panic!("log {i}: {e}")));
    }
    let refused = open_log(&dir, &dir.join("9.log")).unwrap_err();
    assert!(refused.to_string().contains("64.0 MiB kept or reserved of 64 MiB"), "{refused}");
    open.pop();
    assert!(open_log(&dir, &dir.join("9.log")).is_ok(), "a finished command gives its room back");
}

#[test]
fn the_stop_hint_for_a_detached_process_is_spelled_for_the_shell_that_runs_it() {
    // Git Bash would read `/T` as a path, so its switches are doubled
    assert_eq!(stop_hint(true, "bash", 42), "taskkill //T //F //PID 42");
    assert_eq!(stop_hint(true, "powershell", 42), "taskkill /T /F /PID 42");
    assert_eq!(stop_hint(false, "bash", 42), "kill -- -42");
    assert_eq!(stop_hint(false, "sh", 42), "kill -- -42");
}

/// The number of the background job a result says a command left behind.
#[cfg(unix)]
fn held_job_id(content: &str) -> u32 {
    let after = content.split("it now runs as background job ").nth(1).unwrap_or_else(|| panic!("{content}"));
    after.split(':').next().unwrap().parse().unwrap()
}

#[cfg(unix)]
#[tokio::test]
async fn a_process_left_running_is_said_to_hold_the_output() {
    let d = tempfile::tempdir().unwrap();
    let c = ToolContext::new(d.path().to_path_buf());
    let out = Bash.run(json!({"command": "(sleep 2; echo late) & echo $!", "timeout": 30}), &c).await;
    assert!(!out.is_error, "{}", out.content);
    assert!(
        out.content.contains("still holds its output") && out.content.contains("background job"),
        "{}",
        out.content
    );
    let id = held_job_id(&out.content);
    assert!(out.content.contains(&format!("{{\"action\": \"output\", \"id\": {id}}}")), "{}", out.content);
    // the process kept a reader: its write did not fail, and it is in the job's output
    let r = c.jobs.read(id, Duration::from_secs(5), &CancellationToken::new()).await.unwrap();
    assert!(r.new.contains("late"), "{}", r.new);
    assert!(!r.info.status.running(), "{:?}", r.info.status);
    // nobody saw how it ended: neither done nor failed
    let note = c.jobs.note_ended(&[r.info]);
    assert!(
        note.contains(" ended (its output closed;") && !note.contains("done") && !note.contains("failed"),
        "{note}"
    );

    // stopping the job stops the process the command left
    let out = Bash.run(json!({"command": "sleep 20 & echo $!", "timeout": 30}), &c).await;
    let pid: i32 = out.content.lines().next().unwrap().trim().parse().unwrap();
    assert!(out.content.contains("still holds its output"), "{}", out.content);
    assert!(alive(pid));
    assert!(c.jobs.kill(held_job_id(&out.content)));
    let t = std::time::Instant::now();
    while alive(pid) && t.elapsed() < Duration::from_secs(10) {
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    let gone = !alive(pid);
    if !gone {
        // SAFETY: a signal to the child this test started
        unsafe {
            libc::kill(pid, libc::SIGKILL);
        }
    }
    assert!(gone, "killing the job left the process running");
}

#[cfg(unix)]
#[tokio::test]
async fn a_command_that_leaves_nothing_behind_starts_no_job() {
    let d = tempfile::tempdir().unwrap();
    let c = ToolContext::new(d.path().to_path_buf());
    let out = Bash.run(json!({"command": "echo hi"}), &c).await;
    assert_eq!(out.content.trim(), "hi");
    assert!(c.jobs.list().is_empty());
}

#[cfg(unix)]
#[tokio::test]
async fn a_signal_kill_names_the_signal() {
    let d = tempfile::tempdir().unwrap();
    let c = ToolContext::new(d.path().to_path_buf());
    let out = Bash.run(json!({"command": "kill -9 $$"}), &c).await;
    assert!(out.is_error);
    assert!(out.content.contains("[killed by a signal: 9 SIGKILL]"), "{}", out.content);
    assert_eq!(signal_words(64), "killed by a signal: 64");
    assert_eq!(signal_words(15), "killed by a signal: 15 SIGTERM");
    assert_eq!(signal_words(0), "killed by a signal");
}

#[tokio::test]
async fn a_missing_working_folder_is_named() {
    let d = tempfile::tempdir().unwrap();
    let gone = d.path().to_path_buf();
    let c = ToolContext::new(gone.clone());
    drop(d);
    assert!(!gone.exists());
    let out = Bash.run(json!({"command": "echo hi"}), &c).await;
    assert!(out.is_error, "{}", out.content);
    assert!(out.content.contains("the working folder") && out.content.contains("does not exist"), "{}", out.content);
    assert!(out.content.contains(&gone.display().to_string()), "{}", out.content);
    assert!(!out.content.contains("cannot run the command"), "{}", out.content);

    // a detached command meets the same folder at `detached()`
    let d = tempfile::tempdir().unwrap();
    let gone = d.path().to_path_buf();
    let c = ToolContext::new(gone.clone());
    drop(d);
    let out = Bash.run(json!({"command": "sleep 1", "background": true, "detach": true}), &c).await;
    assert!(out.is_error, "{}", out.content);
    assert!(out.content.contains("the working folder") && out.content.contains("does not exist"), "{}", out.content);
    assert!(!out.content.contains("cannot run the command"), "{}", out.content);
}

#[tokio::test]
async fn a_working_folder_that_is_not_a_folder_is_not_called_missing() {
    let d = tempfile::tempdir().unwrap();
    let file = d.path().join("not-a-folder");
    std::fs::write(&file, "x").unwrap();
    let c = ToolContext::new(file.clone());
    let out = Bash.run(json!({"command": "echo hi"}), &c).await;
    assert!(out.is_error, "{}", out.content);
    assert!(out.content.contains("cannot run the command"), "{}", out.content);
    assert!(!out.content.contains("does not exist") && !out.content.contains("did not run"), "{}", out.content);

    // a folder the system cannot look into (no access to its parent) is not "gone" either
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let inner = d.path().join("shut").join("inner");
        std::fs::create_dir_all(&inner).unwrap();
        std::fs::set_permissions(d.path().join("shut"), std::fs::Permissions::from_mode(0o000)).unwrap();
        let c = ToolContext::new(inner);
        let out = Bash.run(json!({"command": "echo hi"}), &c).await;
        std::fs::set_permissions(d.path().join("shut"), std::fs::Permissions::from_mode(0o755)).unwrap();
        // as root nothing is shut: the command runs
        if unsafe { libc::geteuid() } != 0 {
            assert!(out.is_error, "{}", out.content);
            assert!(!out.content.contains("does not exist") && !out.content.contains("did not run"), "{}", out.content);
        }
    }
}

#[test]
fn a_selected_error_line_is_not_cut_inside_a_key() {
    nexo_core::secrets::on_for_tests();
    let key = format!("gh{}{}", "p_", "a7Kd9Qx2Lm4Zr8Tb6Wn3".repeat(2));
    let mut c = Capture::new();
    c.push("one … [9 bytes of this line cut]");
    c.push(&format!("error: {} {key}", "a".repeat(475)));
    let said = c.highlights();
    assert!(said.contains("error: aaa") && !said.contains(&key[..12]), "{said}");
}
