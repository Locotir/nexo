use super::*;

/// The tool is on by default on Linux x86-64, so what every request carries for it stays small: the compact
/// text only (the tool is `rare`).
#[test]
fn what_every_request_carries_for_the_tool_is_the_compact_text_and_stays_small() {
    let mut set = nexo_core::tool::ToolSet::new();
    set.add(std::sync::Arc::new(Debug::new()));
    let spec = set.specs_for(false).pop().unwrap();
    let sent = serde_json::to_string(
        &json!({"name": spec.name, "description": spec.description, "parameters": spec.parameters}),
    )
    .unwrap();
    eprintln!("debug tool as offered: {} chars: {sent}", sent.len());
    // 320 chars before the text said gdb forms work and named `bin` (+27); the questions it names fit the same
    assert!(sent.len() <= 347, "{} chars: {sent}", sent.len());
    // it names the questions a model brings to a running program, and the tool that reads the file
    for w in
        ["input", "crash", "regs", "memory", "ltrace", "strace", "hooks", "attaches to a pid", "gdb forms", "`bin`"]
    {
        assert!(spec.description.contains(w), "{w}: {}", spec.description);
    }
    // the full text keeps every argument, and the flags the short one leaves out parse at the head of a command
    let full = set.specs_for(true).len() + Debug::new().spec().parameters["properties"].as_object().unwrap().len();
    assert!(full >= 5);
    for flags in [["-s", "ab", "bt"], ["--lines", "5", "bt"], ["--from", "0x10", "bt"]] {
        let w: Vec<String> = flags.iter().map(|s| s.to_string()).collect();
        assert!(nexo_dbg::parse(&w).is_ok(), "{flags:?}");
    }
}

/// The short text says what is true: gdb forms work (the three most used do), `bin` is named, and the old
/// claim that they do not is gone.
#[tokio::test]
async fn the_gdb_forms_the_short_text_names_work_in_a_live_session() {
    let text = Debug::new().compact().unwrap().description.to_string();
    assert!(text.contains("gdb forms work") && text.contains("`bin`"), "{text}");
    assert!(!text.contains("not gdb"), "{text}");
    let dir = tempfile::tempdir().unwrap();
    let t = Debug::in_dir(dir.path());
    let first = call(&t, &format!("run {} 30", sleep_bin())).await;
    assert!(!first.is_error, "{}", first.content);
    // the three most used, and the spellings the dialect maps next to them
    for c in ["x/8x $rsp", "p/x $rsp", "set $v = 5", "print $v", "backtrace", "info registers"] {
        let o = call(&t, c).await;
        assert!(!o.is_error, "{c}: {}", o.content);
    }
    let v = call(&t, "print $v").await;
    assert!(v.content.contains("0x5") || v.content.contains('5'), "{}", v.content);
    call(&t, "end").await;
}

/// The full text names the host the binary was built for, and offers the system call lines Linux has.
#[test]
fn the_full_text_names_this_host_and_keeps_the_linux_trace_lines() {
    let d = Debug::new().spec().description;
    assert!(d.starts_with("Debugger for programs you run (Linux x86-64)."), "{d}");
    assert!(d.contains("\nstrace [names|file|net|process|memory]") && d.contains("catch syscall"), "{d}");
    assert!(available());
}

/// A Windows program cannot run on this host: the answer says so as a fact and names `bin`, and starts nothing.
#[tokio::test]
async fn running_a_pe_file_on_linux_says_this_host_cannot_run_it() {
    let dir = tempfile::tempdir().unwrap();
    let exe = dir.path().join("prog.exe");
    let mut pe = vec![0u8; 0x100];
    pe[..2].copy_from_slice(b"MZ");
    pe[0x3c] = 0x80;
    pe[0x80..0x84].copy_from_slice(b"PE\0\0");
    std::fs::write(&exe, &pe).unwrap();
    let t = Debug::in_dir(&dir.path().join("state"));
    let o = call(&t, &format!("run {}", exe.display())).await;
    assert!(o.is_error, "{}", o.content);
    assert!(o.content.contains("is a Windows (PE) program; this host runs Linux programs only"), "{}", o.content);
    assert!(o.content.contains("`bin` reads it without running it"), "{}", o.content);
    assert!(call(&t, "sessions").await.content.contains("no debug sessions"));
}

#[tokio::test]
async fn help_works_before_any_session_and_other_commands_say_which_one_was_not_run() {
    let dir = tempfile::tempdir().unwrap();
    let t = Debug::in_dir(&dir.path().join("state"));
    let h = call(&t, "help").await;
    assert!(!h.is_error && h.content.contains("break:"), "{}", h.content);
    let b = call(&t, "break main").await;
    assert!(b.is_error && b.content.contains("no debug session for `break main`"), "{}", b.content);
}

#[tokio::test]
async fn shell_in_a_debug_call_is_named_before_anything_runs() {
    let dir = tempfile::tempdir().unwrap();
    let t = Debug::in_dir(&dir.path().join("state"));
    let cwd = std::path::PathBuf::from("/tmp/t1d");
    let d = "/tmp/claude-1000/-home-dev/0813d0c7-a644-4a6f-8cd3-c8c257f6635e/scratchpad/re-t5/t1d";
    // the two calls of the t1d trial
    for c in [
        format!("cd {d} && printf '0 0 A\\n1048576 0 B\\n' > /tmp/crash.in && run ./paint < /tmp/crash.in; cont"),
        format!("printf '0 0 A\\n1048576 0 B\\n' > /tmp/crash.in; cd {d}; run ./paint < /tmp/crash.in; cont; bt; regs"),
    ] {
        let o = t.run(json!({"command": c}), &ToolContext::new(cwd.clone())).await;
        assert!(o.is_error, "{}", o.content);
        assert!(
            o.content.contains("`cd`")
                && o.content.contains("`printf`")
                && o.content.contains("`>`")
                && o.content.contains(" are shell;"),
            "{}",
            o.content
        );
        assert!(o.content.contains("working directory is /tmp/t1d;"), "{}", o.content);
        assert!(o.content.contains("then `run ./prog < file`"), "{}", o.content);
        assert!(!o.content.contains("no debug session"), "{}", o.content);
    }
    // no session was touched
    assert!(nexo_dbg::sessions(&dir.path().join("state")).is_empty());
}

fn sleep_bin() -> String {
    ["/usr/bin/sleep", "/bin/sleep"].iter().find(|p| Path::new(p).is_file()).expect("sleep").to_string()
}

async fn call(t: &Debug, cmd: &str) -> ToolOutput {
    t.run(json!({"command": cmd}), &ToolContext::new(std::env::temp_dir())).await
}

#[tokio::test]
async fn a_dump_to_a_place_a_rule_denies_runs_nothing_in_every_form_of_the_call() {
    let dir = tempfile::tempdir().unwrap();
    let state = dir.path().join("state");
    let t = Debug::in_dir(&state);
    let locked = dir.path().join("locked");
    let deny = locked.display().to_string();
    let mut ctx = ToolContext::new(dir.path().to_path_buf());
    ctx.check = Some(std::sync::Arc::new(move |tool: &str, kind, args: &Value| {
        assert_eq!((tool, kind), ("edit", ToolKind::Write));
        if args["path"].as_str().unwrap().starts_with(&deny) {
            Check::Deny
        } else {
            Check::Ask
        }
    }));
    let sleep = sleep_bin();
    for c in [
        "dump $rsp 8 locked/a.bin".to_string(),
        "dump $rsp 8 locked/a.bin --all".to_string(),
        format!("run {sleep} 30; dump $rsp 8 locked/a.bin"),
        "do \"break main; commands; dump module libc locked/l.dump; end\"".to_string(),
        format!("dump binary memory {} 0x1000 0x2000", locked.join("m.bin").display()),
    ] {
        let o = t.run(json!({"command": c}), &ctx).await;
        let said = format!("a permission rule denies writing {}", locked.display());
        assert!(o.is_error && o.content.contains(&said), "{c}: {}", o.content);
    }
    assert!(nexo_dbg::sessions(&state).is_empty(), "no program was started");

    // a place no rule denies: the file is written, relative to the project in a script too
    let o = t.run(json!({"command": format!("run {sleep} 30; dump $rsp 8 open.bin")}), &ctx).await;
    assert!(!o.is_error && o.content.contains("wrote 8 bytes"), "{}", o.content);
    assert_eq!(std::fs::metadata(dir.path().join("open.bin")).unwrap().len(), 8);
    let id = o.content.split_whitespace().nth(1).unwrap().to_string();
    let end = t.run(json!({"command": "end", "session": id}), &ctx).await;
    assert!(end.content.contains("ended"), "{}", end.content);
}

#[tokio::test]
async fn a_session_lives_between_calls_and_the_kinds_follow_the_command() {
    let dir = tempfile::tempdir().unwrap();
    let t = Debug::in_dir(dir.path());
    let kind = |c: &str| t.call_kind(&json!({"command": c}));
    assert_eq!(kind("regs"), ToolKind::Read);
    assert_eq!(kind("cont --wait 5"), ToolKind::Read);
    assert_eq!(kind("run ./a.out"), ToolKind::Exec);
    assert_eq!(kind("attach 12"), ToolKind::Exec);
    assert_eq!(kind("write 0x10 90"), ToolKind::Exec);
    assert_eq!(kind("dump module libc out.bin"), ToolKind::Exec);
    // a hook that only reads is control; one that sets an argument or the result asks
    assert_eq!(kind("hook check bt 3"), ToolKind::Read);
    assert_eq!(kind("hook check set arg0 5"), ToolKind::Exec);
    assert_eq!(kind("hook check ret 0"), ToolKind::Exec);

    let first = call(&t, &format!("run {} 30", sleep_bin())).await;
    assert!(!first.is_error, "{}", first.content);
    assert!(first.content.contains("started pid"), "{}", first.content);
    let regs = call(&t, "regs").await;
    assert!(regs.content.contains("rip"), "{}", regs.content);
    let none = call(&t, "frobnicate").await;
    assert!(none.is_error && none.content.contains("help"), "{}", none.content);
    let end = call(&t, "end").await;
    assert!(end.content.contains("ended"), "{}", end.content);
    let gone = call(&t, "regs").await;
    assert!(gone.is_error && gone.content.contains("run <path>"), "{}", gone.content);
}

#[tokio::test]
async fn a_steer_only_tool_refuses_to_start_attach_or_write() {
    let dir = tempfile::tempdir().unwrap();
    let mut t = Debug::in_dir(dir.path());
    t.steer_only = true;
    for c in ["run /bin/true", "attach 1", "write 0x10 90", "setreg rax 1"] {
        let o = call(&t, c).await;
        assert!(o.is_error && o.content.contains("only look"), "{c}: {}", o.content);
    }
    assert!(call(&t, "sessions").await.content.contains("no debug sessions"));
}

#[tokio::test]
async fn strace_runs_through_the_tool_with_the_stable_header() {
    let dir = tempfile::tempdir().unwrap();
    let t = Debug::in_dir(dir.path());
    assert_eq!(t.call_kind(&json!({"command": "strace show"})), ToolKind::Read);
    let tru = ["/usr/bin/true", "/bin/true"].iter().find(|p| Path::new(p).is_file()).expect("true").to_string();
    let first = call(&t, &format!("run {tru}")).await;
    assert!(!first.is_error, "{}", first.content);
    assert!(!call(&t, "strace process").await.is_error);
    let end = call(&t, "cont").await;
    assert!(end.content.contains("exited with code 0"), "{}", end.content);
    let shown = call(&t, "strace show").await;
    assert!(shown.content.starts_with("debug "), "{}", shown.content);
    assert!(shown.content.contains("exit_group(0) = ?"), "{}", shown.content);
    call(&t, "end").await;
}

#[tokio::test]
async fn a_run_with_input_and_more_commands_after_a_semicolon_is_one_call() {
    let dir = tempfile::tempdir().unwrap();
    let t = Debug::in_dir(dir.path());
    let cat = ["/usr/bin/cat", "/bin/cat"].iter().find(|p| Path::new(p).is_file()).expect("cat");
    let o = call(&t, &format!("run {cat} <<< \"hello there\"; cont")).await;
    assert!(!o.is_error, "{}", o.content);
    assert!(o.content.contains("started pid") && o.content.contains("closed the input"), "{}", o.content);
    assert!(o.content.contains("hello there") && o.content.contains("exited with code 0"), "{}", o.content);
    // a script without `run` in front runs in the live session
    let o = call(&t, &format!("run {} 30", sleep_bin())).await;
    let id = o.content.split_whitespace().nth(1).unwrap().to_string();
    let o = t.run(json!({"command": "regs; bt 1", "session": id}), &ToolContext::new(std::env::temp_dir())).await;
    assert!(o.content.contains("> regs") && o.content.contains("rip") && o.content.contains("> bt 1"), "{}", o.content);
    assert_eq!(
        nexo_dbg::script_units("break f if x == 1; stdin \"a;b\"\n# a comment\ncont"),
        [r#"break f if x == 1"#, r#"stdin "a;b""#, "cont"]
    );
}

#[tokio::test]
async fn ltrace_runs_through_the_tool_with_the_stable_header() {
    let dir = tempfile::tempdir().unwrap();
    let t = Debug::in_dir(dir.path());
    let tru = ["/usr/bin/true", "/bin/true"].iter().find(|p| Path::new(p).is_file()).expect("true").to_string();
    assert!(!call(&t, &format!("run {tru}")).await.is_error);
    let on = call(&t, "ltrace").await;
    assert!(on.content.contains("tracing library calls"), "{}", on.content);
    let end = call(&t, "cont").await;
    assert!(end.content.contains("exited with code 0"), "{}", end.content);
    let shown = call(&t, "ltrace show").await;
    assert!(shown.content.starts_with("debug "), "{}", shown.content);
    assert!(shown.content.contains("__libc_start_main("), "{}", shown.content);
    let hooks = call(&t, "hooks").await;
    assert!(hooks.content.starts_with("debug ") && hooks.content.contains("no hooks"), "{}", hooks.content);
    let cover = call(&t, "cover show").await;
    assert!(cover.is_error && cover.content.contains("`cover` turns it on"), "{}", cover.content);
    call(&t, "end").await;
}

#[test]
fn a_script_is_as_strong_as_its_strongest_command() {
    let dir = tempfile::tempdir().unwrap();
    let t = Debug::in_dir(dir.path());
    let kind = |c: &str| t.call_kind(&json!({"command": c}));
    // looking, in gdb's words and in a block that logs and goes on, asks nothing
    assert_eq!(kind("x/20bx $rsp"), ToolKind::Read);
    assert_eq!(kind("p/x $rax; printf \"%d\\n\", 1; info registers rip"), ToolKind::Read);
    assert_eq!(kind("break *0x10\ncommands\nsilent\nprintf \"x\\n\"\nx/4x $rsp\ncontinue\nend\ncont"), ToolKind::Read);
    assert_eq!(kind("set $v = $rsp + 8"), ToolKind::Read);
    // a write hides in no spelling: a register, memory, a command after a look, or inside a block
    assert_eq!(kind("set $rax = 5"), ToolKind::Exec);
    assert_eq!(kind("set var x = 5"), ToolKind::Exec);
    assert_eq!(kind("set {int}0x1000 = 5"), ToolKind::Exec);
    assert_eq!(kind("bt; write 0x10 90"), ToolKind::Exec);
    assert_eq!(kind("regs; setreg rax 1"), ToolKind::Exec);
    assert_eq!(kind("break main\ncommands\nwrite 0x10 90\ncontinue\nend"), ToolKind::Exec);
    assert_eq!(kind("file ./p\nbreak main\nrun"), ToolKind::Exec);
    assert_eq!(kind("run ./p; cont"), ToolKind::Exec);
    assert_eq!(kind("do \"bt; write 0x10 90\""), ToolKind::Exec);
}

#[test]
fn a_wait_inside_a_script_part_is_cut_to_the_cap() {
    assert_eq!(cap_waits("cont --wait 9999"), "cont --wait 60");
    assert_eq!(cap_waits("cont --wait 5"), "cont --wait 5");
    assert_eq!(cap_waits("finish --wait 99999999999999999999999 --lines 3"), "finish --wait 60 --lines 3");
    assert_eq!(cap_waits("printf \"--wait\""), "printf \"--wait\"");
}

#[test]
fn a_long_wait_is_cut_to_the_cap() {
    let w = Debug::words(&json!({"command": "cont --wait 9999"})).unwrap();
    assert_eq!(w, ["cont", "--wait", "60"]);
}
