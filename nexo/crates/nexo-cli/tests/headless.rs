//! The binary itself, run headless against the built-in mock provider.

use std::process::Command;

const MOCK: &str =
    "provider = \"mock\"\nmodel = \"mock\"\n[providers.mock]\nprotocol = \"mock\"\nmodels = [\"mock\"]\n";

/// With the plain policy: the mock echoes the request word for word (the curator
/// would send it with its filler words out).
fn nexo(dir: &std::path::Path, args: &[&str]) -> std::process::Output {
    nexo_with(dir, &format!("{MOCK}[context]\npolicy = \"plain\"\n"), args)
}

fn nexo_with(dir: &std::path::Path, config: &str, args: &[&str]) -> std::process::Output {
    std::fs::write(dir.join("config.toml"), config).unwrap();
    Command::new(env!("CARGO_BIN_EXE_nexo"))
        .args(args)
        .current_dir(dir)
        .env("NEXO_CONFIG_DIR", dir)
        .env("NEXO_DATA_DIR", dir.join("data"))
        .env("NEXO_CACHE_DIR", dir.join("cache"))
        .output()
        .expect("nexo runs")
}

#[test]
fn a_headless_request_prints_the_reply_and_saves_the_session() {
    let d = tempfile::tempdir().unwrap();
    let out = nexo(d.path(), &["-p", "hello there"]);
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    assert_eq!(String::from_utf8_lossy(&out.stdout).trim(), "echo: hello there");
    let sessions = std::fs::read_dir(d.path().join("data/sessions"))
        .unwrap()
        .map(Result::unwrap)
        .filter(|e| e.path().extension().is_some_and(|ext| ext == "jsonl"))
        .count();
    assert_eq!(sessions, 1, "the run is kept as a session");
}

#[test]
fn json_mode_streams_one_event_a_line() {
    let d = tempfile::tempdir().unwrap();
    let out = nexo(d.path(), &["-p", "hi", "--json"]);
    assert!(out.status.success());
    let text = String::from_utf8_lossy(&out.stdout);
    let events: Vec<serde_json::Value> = text.lines().map(|l| serde_json::from_str(l).expect("a JSON line")).collect();
    assert_eq!(events[0]["event"], "ready");
    assert!(events.iter().any(|e| e["event"] == "turn_end"), "{text}");
}

/// The default policy runs the curator from a folder with no curator checkout in
/// it: its package is built into the binary, and the title bar is told what it does.
#[test]
fn auto_runs_the_built_in_curator_anywhere() {
    let d = tempfile::tempdir().unwrap();
    let out = nexo_with(d.path(), MOCK, &["-p", "hello there", "--json"]);
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    let text = String::from_utf8_lossy(&out.stdout);
    let ctx: Vec<serde_json::Value> = text
        .lines()
        .filter_map(|l| serde_json::from_str::<serde_json::Value>(l).ok())
        .filter(|e| e["event"] == "context")
        .collect();
    assert!(!ctx.is_empty(), "{text}");
    for e in &ctx {
        assert_eq!(e["policy"], "curator", "{e}");
        assert!(e["label"].as_str().unwrap().starts_with("race"), "{e}");
        assert!(!e["label"].as_str().unwrap().contains("off"), "{e}");
    }
    assert!(text.contains("echo: hello there"), "the curator sent the request as written: {text}");
    // the curator runs in process: nothing is written out for it
    assert!(!d.path().join("cache/curator").exists(), "a curator package was written out");
}

#[test]
fn the_config_command_shows_where_things_live() {
    let d = tempfile::tempdir().unwrap();
    let out = nexo(d.path(), &["config"]);
    let text = String::from_utf8_lossy(&out.stdout);
    assert!(text.contains("config.toml") && text.contains("sessions"), "{text}");
}

/// Run as root with a caller's `$HOME` and `$XDG_*` (what `sudo` often keeps), nexo still
/// lives in root's home; run as anyone else, it follows `$HOME`.
#[cfg(unix)]
#[test]
fn as_root_the_paths_are_roots_even_with_a_callers_home() {
    let d = tempfile::tempdir().unwrap();
    let fake = d.path().join("home/someone");
    std::fs::create_dir_all(&fake).unwrap();
    let out = Command::new(env!("CARGO_BIN_EXE_nexo"))
        .arg("config")
        .current_dir(d.path())
        .env_remove("NEXO_CONFIG_DIR")
        .env_remove("NEXO_DATA_DIR")
        .env_remove("NEXO_CACHE_DIR")
        .env("HOME", &fake)
        .env("XDG_CONFIG_HOME", fake.join(".config"))
        .env("XDG_DATA_HOME", fake.join(".local/share"))
        .output()
        .unwrap();
    let text = String::from_utf8_lossy(&out.stdout);
    let uid = Command::new("id").arg("-u").output().map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string());
    if uid.ok().as_deref() == Some("0") {
        assert!(text.contains("/root/.nexo/config.toml"), "{text}");
        assert!(text.contains("/root/.nexo/sessions"), "{text}");
        assert!(!text.contains("someone"), "nothing in the caller's home: {text}");
    } else {
        // anyone else: their own home
        assert!(text.contains("someone/.nexo/config.toml"), "{text}");
    }
}

#[test]
fn a_key_kept_with_auth_login_sets_up_a_directory_provider() {
    let dir = tempfile::tempdir().unwrap();
    let run = |args: &[&str], stdin: Option<&str>| {
        use std::io::Write;
        let mut c = Command::new(env!("CARGO_BIN_EXE_nexo"));
        c.args(args)
            .current_dir(dir.path())
            .env("NEXO_CONFIG_DIR", dir.path().join("config"))
            .env("NEXO_DATA_DIR", dir.path().join("data"))
            .env("NEXO_CACHE_DIR", dir.path().join("cache"))
            .env("NEXO_AUTH_FILE", dir.path().join("auth.json"))
            .env_remove("NEXO_PROVIDER")
            .env_remove("NEXO_MODEL")
            .env_remove("CHUTES_API_KEY")
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped());
        let mut child = c.spawn().unwrap();
        child.stdin.take().unwrap().write_all(stdin.unwrap_or("").as_bytes()).unwrap();
        let out = child.wait_with_output().unwrap();
        (out.status.code(), String::from_utf8_lossy(&out.stdout).to_string())
    };
    let (code, out) = run(&["auth", "login", "chutes", "--key", "-"], Some("test-key-123\n"));
    assert_eq!(code, Some(0), "{out}");
    let (_, out) = run(&["auth", "list"], None);
    assert!(out.contains("chutes") && out.contains("api key") && !out.contains("test-key-123"), "{out}");
    let (code, _) = run(&["use", "chutes"], None);
    assert_eq!(code, Some(0));
    let cfg = std::fs::read_to_string(dir.path().join("config/config.toml")).unwrap();
    assert!(cfg.contains("provider = \"chutes\""), "{cfg}");
    let (code, out) = run(&["doctor", "--offline"], None);
    assert_eq!(code, Some(0), "{out}");
    assert!(out.contains("stored api key"), "{out}");
    let (_, out) = run(&["providers", "--all", "--json"], None);
    let list: serde_json::Value = serde_json::from_str(&out).unwrap();
    assert!(list.as_array().unwrap().len() > 150);
    let (code, _) = run(&["auth", "logout", "chutes"], None);
    assert_eq!(code, Some(0));
    let (code, out) = run(&["doctor", "--offline"], None);
    assert_eq!(code, Some(1), "{out}");
    assert!(out.contains("nexo auth login chutes"), "{out}");
    let (code, out) = run(&["guide"], None);
    assert_eq!(code, Some(0));
    assert!(out.contains("nexo auth login"));
}

/// A project's own config may not run commands until the person trusts it: the run says what it
/// left out, `nexo config trust` lists the project, and the next run applies all of it.
#[test]
fn an_untrusted_project_is_told_and_trusted_on_request() {
    let d = tempfile::tempdir().unwrap();
    let proj = d.path().join("proj");
    std::fs::create_dir_all(proj.join(".nexo")).unwrap();
    std::fs::write(proj.join(".nexo/config.toml"), "[ui]\nstatus_command = \"true\"\n").unwrap();
    let cwd = proj.to_string_lossy().to_string();
    let out = nexo(d.path(), &["--cwd", &cwd, "-p", "hi"]);
    let err = String::from_utf8_lossy(&out.stderr);
    assert!(out.status.success(), "{err}");
    assert!(err.contains("is not trusted") && err.contains("ui.status_command"), "{err}");
    let out = nexo(d.path(), &["--cwd", &cwd, "config", "trust"]);
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    let list = std::fs::read_to_string(d.path().join("trusted-projects")).unwrap();
    assert_eq!(list.trim(), proj.canonicalize().unwrap().to_string_lossy());
    let out = nexo(d.path(), &["--cwd", &cwd, "-p", "hi"]);
    let err = String::from_utf8_lossy(&out.stderr);
    assert!(!err.contains("is not trusted"), "{err}");
}

#[test]
fn the_curator_spec_can_be_given_for_one_run() {
    let d = tempfile::tempdir().unwrap();
    let cfg = format!("{MOCK}[context]\npolicy = \"curator\"\ncurator_spec = \"eoq=24000\"\n");
    // a setting the curator cannot run, given on the command line, is named: the flag reached the curator
    let out = nexo_with(d.path(), &cfg, &["-p", "hi", "--json", "--curator-spec", "eoq=24000;rule=lru"]);
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    let all = format!("{}{}", String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr));
    assert!(all.contains("rule=lru"), "{all}");
    // a fresh project: the first run's session file sits in this folder and a small project is shown to the model in full
    let d2 = tempfile::tempdir().unwrap();
    let out = nexo_with(d2.path(), &cfg, &["-p", "hi", "--json"]);
    let all = format!("{}{}", String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr));
    assert!(!all.contains("rule=lru"), "without the flag the file's spec holds: {all}");
}

/// A session that cannot be resumed ends the run with an error, not a silent success.
#[test]
fn a_session_that_cannot_be_resumed_fails_loudly() {
    let d = tempfile::tempdir().unwrap();
    let out = nexo(d.path(), &["-p", "hi", "--resume", "nonexistent"]);
    let err = String::from_utf8_lossy(&out.stderr);
    assert!(!out.status.success(), "{err}");
    assert!(err.contains("nonexistent"), "{err}");
    let out = nexo(d.path(), &["-p", "hi", "--resume", "nonexistent", "--json"]);
    assert!(!out.status.success());
    let text = String::from_utf8_lossy(&out.stdout);
    assert!(text.lines().any(|l| l.contains("\"event\":\"error\"")), "{text}");
    // an id that is a path out of the sessions folder is refused as such
    let out = nexo(d.path(), &["-p", "hi", "--resume", "../x"]);
    let err = String::from_utf8_lossy(&out.stderr);
    assert!(!out.status.success() && err.contains("not a session id"), "{err}");
}

#[test]
fn nothing_set_up_says_so_in_the_words_of_doctor_and_names_no_provider() {
    let d = tempfile::tempdir().unwrap();
    std::fs::write(d.path().join("config.toml"), "").unwrap();
    let out = Command::new(env!("CARGO_BIN_EXE_nexo"))
        .args(["-p", "hi"])
        .current_dir(d.path())
        .env_clear()
        .env("PATH", std::env::var("PATH").unwrap_or_default())
        .env("HOME", d.path())
        .env("NEXO_CONFIG_DIR", d.path())
        .env("NEXO_DATA_DIR", d.path().join("data"))
        .env("NEXO_CACHE_DIR", d.path().join("cache"))
        .output()
        .expect("nexo runs");
    assert!(!out.status.success());
    let err = String::from_utf8_lossy(&out.stderr);
    assert!(err.contains("no provider chosen and no key found"), "{err}");
    assert!(!err.to_lowercase().contains("anthropic"), "{err}");
}

#[test]
fn a_bad_theme_or_permission_mode_fails_early_and_lists_the_values() {
    let d = tempfile::tempdir().unwrap();
    let out = nexo(d.path(), &["--theme", "foo", "-p", "hi"]);
    assert!(!out.status.success());
    let err = String::from_utf8_lossy(&out.stderr);
    assert!(err.contains("unknown theme") && err.contains("dark"), "{err}");
    let out = nexo(d.path(), &["--permission-mode", "bad", "-p", "hi"]);
    let err = String::from_utf8_lossy(&out.stderr);
    assert!(!out.status.success() && err.contains("read-only"), "{err}");
}

#[test]
fn use_refuses_an_unknown_model_unless_forced() {
    let d = tempfile::tempdir().unwrap();
    let out = nexo(d.path(), &["use", "mock", "nope"]);
    let err = String::from_utf8_lossy(&out.stderr);
    assert!(!out.status.success() && err.contains("--force"), "{err}");
    let out = nexo(d.path(), &["use", "mock", "nope", "--force"]);
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
}

fn git(dir: &std::path::Path, args: &[&str]) {
    let o = Command::new("git")
        .args([
            "-c",
            "user.email=t@t",
            "-c",
            "user.name=t",
            "-c",
            "commit.gpgsign=false",
            "-c",
            "core.hooksPath=/dev/null",
        ])
        .args(args)
        .current_dir(dir)
        .output()
        .unwrap();
    assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
}

#[test]
fn review_says_when_there_is_nothing_to_review() {
    let d = tempfile::tempdir().unwrap();
    git(d.path(), &["init", "-q", "-b", "main"]);
    std::fs::write(d.path().join("a.txt"), "x\n").unwrap();
    git(d.path(), &["add", "a.txt"]);
    git(d.path(), &["commit", "-qm", "first"]);
    // config.toml lives in the directory too: keep it out of the way
    std::fs::write(d.path().join(".gitignore"), "config.toml\ndata/\ncache/\n.gitignore\n").unwrap();
    let out = nexo(d.path(), &["review"]);
    // a clean tree is a result, not a usage error
    assert_eq!(out.status.code(), Some(0), "{}", String::from_utf8_lossy(&out.stderr));
    assert!(String::from_utf8_lossy(&out.stderr).contains("nothing to review"));
}

/// A default provider that cannot work stops only the runs that would ask it: not a session that goes back to its
/// own, nor a review with nothing to review.
#[test]
fn a_run_is_checked_on_the_provider_it_will_ask() {
    let bad = |name: &str, protocol: &str, models: &str| {
        format!("[providers.{name}]\nprotocol = \"{protocol}\"\nbase_url = \"http://127.0.0.1:9/v1\"\n{models}")
    };
    let mock = "[providers.mock]\nprotocol = \"mock\"\nmodels = [\"mock\"]\n[context]\npolicy = \"plain\"\n";
    let d = tempfile::tempdir().unwrap();
    git(d.path(), &["init", "-q", "-b", "main"]);
    assert!(nexo(d.path(), &["-p", "first"]).status.success());
    let sessions = std::fs::read_dir(d.path().join("data/sessions")).unwrap().map(|e| e.unwrap().path());
    let file = sessions.into_iter().find(|p| p.extension().is_some_and(|x| x == "jsonl")).unwrap();
    let id = file.file_stem().unwrap().to_str().unwrap();
    for (table, said) in [
        (bad("local", "openai", "models = [\"m\"]\n"), "[providers.local] protocol = \"openai\""),
        (bad("local", "openai-chat", ""), "[providers.local] has no model"),
    ] {
        let cfg = format!("provider = \"local\"\n{table}{mock}");
        for args in [&["-p", "again", "-c"][..], &["-p", "again", "--resume", id]] {
            let out = nexo_with(d.path(), &cfg, args);
            assert_eq!(out.status.code(), Some(0), "{args:?}: {}", err(&out));
            assert_eq!(String::from_utf8_lossy(&out.stdout).trim(), "echo: again", "{args:?}");
        }
        let out = nexo_with(d.path(), &cfg, &["review", "--staged"]);
        assert_eq!(out.status.code(), Some(0), "{}", err(&out));
        assert!(err(&out).contains("nothing to review"), "{}", err(&out));
        // what does ask it stops, with the setting named
        std::fs::write(d.path().join("a.txt"), "x\n").unwrap();
        git(d.path(), &["add", "a.txt"]);
        for args in [&["review", "--staged"][..], &["-p", "new"], &["-p", "again", "-c", "--provider", "local"]] {
            let out = nexo_with(d.path(), &cfg, args);
            assert_eq!(out.status.code(), Some(1), "{args:?}: {}", err(&out));
            assert!(err(&out).contains(said), "{args:?}: {}", err(&out));
        }
        git(d.path(), &["rm", "-q", "--cached", "a.txt"]);
    }
    // the other way round: the default works, and the session goes back to one that no longer does
    let cfg = |protocol: &str| format!("provider = \"mock\"\n{}{mock}", bad("own", protocol, "models = [\"m\"]\n"));
    assert!(nexo_with(d.path(), &cfg("mock"), &["-p", "second", "--provider", "own"]).status.success());
    let out = nexo_with(d.path(), &cfg("openai"), &["-p", "again", "-c"]);
    assert_eq!(out.status.code(), Some(1), "{}", err(&out));
    assert!(err(&out).contains("[providers.own] protocol = \"openai\""), "{}", err(&out));
}

#[test]
fn review_outside_a_repository_is_refused() {
    let d = tempfile::tempdir().unwrap();
    let out = nexo(d.path(), &["review", "--staged"]);
    assert_eq!(out.status.code(), Some(2));
    assert!(String::from_utf8_lossy(&out.stderr).contains("not in a git repository"));
}

#[test]
fn review_prints_the_findings_the_model_returns_as_json() {
    let d = tempfile::tempdir().unwrap();
    git(d.path(), &["init", "-q", "-b", "main"]);
    std::fs::write(d.path().join("a.txt"), "x\n").unwrap();
    git(d.path(), &["add", "a.txt"]);
    git(d.path(), &["commit", "-qm", "first"]);
    std::fs::write(d.path().join("a.txt"), "x\ny\n").unwrap();
    let out = nexo(d.path(), &["review", "--json"]);
    // the mock echoes the prompt, whose example object is a well-formed answer without a high finding
    assert_eq!(out.status.code(), Some(0), "{}", String::from_utf8_lossy(&out.stderr));
    assert!(String::from_utf8_lossy(&out.stdout).contains("\"findings\""));
}

// ---------------------------------------------------------------- the headless contract

/// A mock provider that plays `script` (one reply per model request).
fn scripted(dir: &std::path::Path, script: &str, args: &[&str]) -> std::process::Output {
    scripted_in(dir, script, args, None)
}

fn scripted_in(dir: &std::path::Path, script: &str, args: &[&str], stdin: Option<&str>) -> std::process::Output {
    scripted_bytes(dir, script, args, stdin.unwrap_or("").as_bytes())
}

fn scripted_bytes(dir: &std::path::Path, script: &str, args: &[&str], stdin: &[u8]) -> std::process::Output {
    use std::io::Write;
    let path = dir.join("script.json");
    std::fs::write(&path, script).unwrap();
    let cfg = format!(
        "provider = \"mock\"\nmodel = \"mock\"\n[providers.mock]\nprotocol = \"mock\"\nmodels = [\"mock\"]\n\
         [providers.mock.extra]\nscript = {:?}\n[context]\npolicy = \"plain\"\n",
        path.to_string_lossy()
    );
    std::fs::write(dir.join("config.toml"), cfg).unwrap();
    let mut child = Command::new(env!("CARGO_BIN_EXE_nexo"))
        .args(args)
        .current_dir(dir)
        .env("NEXO_CONFIG_DIR", dir)
        .env("NEXO_DATA_DIR", dir.join("data"))
        .env("NEXO_CACHE_DIR", dir.join("cache"))
        .env("NEXO_SERVER_QUIET_SECS", "2")
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .spawn()
        .expect("nexo runs");
    child.stdin.take().unwrap().write_all(stdin).unwrap();
    child.wait_with_output().unwrap()
}

fn lines(out: &std::process::Output) -> Vec<serde_json::Value> {
    let text = String::from_utf8_lossy(&out.stdout);
    text.lines().map(|l| serde_json::from_str(l).unwrap_or_else(|e| panic!("not a JSON line ({e}): {l}"))).collect()
}

fn err(out: &std::process::Output) -> String {
    String::from_utf8_lossy(&out.stderr).to_string()
}

#[test]
fn output_format_json_is_one_object_with_the_measures() {
    let d = tempfile::tempdir().unwrap();
    let out = nexo(d.path(), &["-p", "hi", "--output-format", "json"]);
    assert_eq!(out.status.code(), Some(0), "{}", err(&out));
    let v = lines(&out);
    assert_eq!(v.len(), 1, "one object: {v:?}");
    let r = &v[0];
    assert_eq!(r["type"], "result");
    assert_eq!(r["subtype"], "success");
    assert_eq!(r["is_error"], false);
    assert_eq!(r["result"], "echo: hi");
    assert_eq!(r["stop_reason"], "end_turn");
    assert_eq!(r["exit_code"], 0);
    assert!(r["session_id"].as_str().is_some_and(|s| !s.is_empty()), "{r}");
    assert!(r["num_turns"].as_u64().unwrap() >= 1, "{r}");
    for k in ["input_tokens", "output_tokens", "cache_read_tokens"] {
        assert!(r["usage"][k].is_u64(), "{k} in {r}");
    }
    assert!(r["cost_usd"].is_number() && r["duration_ms"].is_u64(), "{r}");
    // headless runs stay out of /resume
    let names: Vec<String> = std::fs::read_dir(d.path().join("data/sessions"))
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    assert_eq!(names.len(), 2, "one session and its persistent transaction inode: {names:?}");
    assert!(names.iter().any(|n| n.ends_with(".jsonl")));
    assert!(names.iter().any(|n| n.ends_with(".transaction")));
}

#[test]
fn a_trajectory_replaces_stale_output_even_when_startup_fails() {
    let d = tempfile::tempdir().unwrap();
    let path = d.path().join("trajectory.json");
    for (flag, value, code) in [("--cwd", "absent", 1), ("--max-turns", "0", 2)] {
        std::fs::write(&path, "old run").unwrap();
        let out =
            nexo(d.path(), &["-p", "hi", "--output-format", "json", "--trajectory", "trajectory.json", flag, value]);
        assert_eq!(out.status.code(), Some(code), "{}", err(&out));
        let result = lines(&out);
        assert_eq!(result.len(), 1);
        assert_eq!(result[0]["type"], "result");
        assert_eq!(result[0]["exit_code"], code);
        assert!(result[0]["is_error"].as_bool().unwrap());
        let t: serde_json::Value = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
        assert_eq!(t["final_metrics"]["extra"]["exit_code"], code);
        assert_eq!(t["steps"].as_array().unwrap().len(), 1);
        assert_eq!(t["steps"][0]["source"], "system");
        assert_eq!(t["steps"][0]["step_id"], 1);
        assert!(t["steps"][0].get("metrics").is_none());
    }
}

#[test]
fn a_refused_command_line_replaces_a_stale_trajectory_too() {
    let d = tempfile::tempdir().unwrap();
    let path = d.path().join("t.json");
    // missing -p (even with a subcommand), a mistyped command, and a subcommand instead of a request
    for (args, said) in [
        (&["--trajectory", "t.json"][..], "needs --print (-p)"),
        (&["--trajectory", "t.json", "sessions"][..], "needs --print (-p)"),
        (&["sesions", "-p", "--trajectory", "t.json"][..], "did you mean `nexo sessions`"),
        (&["-p", "hi", "--trajectory", "t.json", "sessions"][..], "not a subcommand"),
    ] {
        std::fs::write(&path, "old run").unwrap();
        let out = nexo(d.path(), args);
        assert_eq!(out.status.code(), Some(2), "{args:?}: {}", err(&out));
        assert!(err(&out).contains(said), "{args:?}: {}", err(&out));
        assert!(out.stdout.is_empty(), "{args:?}");
        let t: serde_json::Value = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
        assert_eq!(t["final_metrics"]["extra"]["exit_code"], 2, "{args:?}");
        assert_eq!(t["steps"].as_array().unwrap().len(), 1);
        assert_eq!(t["steps"][0]["source"], "system");
        assert_eq!(t["steps"][0]["step_id"], 1);
        assert!(t["steps"][0].get("metrics").is_none());
    }
}

#[test]
fn a_denial_has_the_same_exit_code_and_call_id_in_the_trajectory() {
    let d = tempfile::tempdir().unwrap();
    let out = nexo(
        d.path(),
        &[
            "-p",
            r#"tool:bash {"command":"echo hi"}"#,
            "--disallowed-tools",
            "bash",
            "--trajectory",
            "out/t.json",
            "--output-format",
            "json",
        ],
    );
    assert_eq!(out.status.code(), Some(5), "{}", err(&out));
    let stdout = lines(&out);
    assert_eq!(stdout.len(), 1);
    assert_eq!(stdout[0]["exit_code"], 5);
    let t: serde_json::Value = serde_json::from_slice(&std::fs::read(d.path().join("out/t.json")).unwrap()).unwrap();
    assert_eq!(t["final_metrics"]["extra"]["exit_code"], 5);
    assert_eq!(t["final_metrics"]["extra"]["subtype"], stdout[0]["subtype"]);
    let step = &t["steps"][1];
    let result = &step["observation"]["results"][0];
    assert_eq!(result["extra"]["is_error"], true);
    assert_eq!(result["source_call_id"], step["tool_calls"][0]["tool_call_id"]);
}

#[test]
fn output_format_stream_json_is_init_then_events_then_result() {
    let d = tempfile::tempdir().unwrap();
    std::fs::write(d.path().join("a.txt"), "hello file\n").unwrap();
    let out = nexo(d.path(), &["-p", "tool:read {\"path\":\"a.txt\"}", "--output-format", "stream-json"]);
    assert_eq!(out.status.code(), Some(0), "{}", err(&out));
    let v = lines(&out);
    assert_eq!(v[0]["type"], "init");
    assert_eq!(v[0]["model"], "mock");
    assert!(v[0]["tools"].as_array().unwrap().iter().any(|t| t == "read"), "{}", v[0]);
    assert!(v[0]["session_id"].is_string() && v[0]["cwd"].is_string());
    let types: Vec<&str> = v.iter().map(|e| e["type"].as_str().unwrap()).collect();
    let pos = |t: &str| types.iter().position(|x| *x == t).unwrap_or_else(|| panic!("no {t} in {types:?}"));
    assert!(pos("tool_use") < pos("tool_result") && pos("tool_result") < pos("assistant_delta"), "{types:?}");
    let call = &v[pos("tool_use")];
    assert_eq!(call["name"], "read");
    assert_eq!(call["input"]["path"], "a.txt");
    assert_eq!(v[pos("tool_result")]["id"], call["id"]);
    assert_eq!(v[pos("tool_result")]["is_error"], false);
    assert!(types.contains(&"assistant"));
    assert_eq!(*types.last().unwrap(), "result");
    assert!(v.last().unwrap()["result"].as_str().unwrap().starts_with("result:"), "{}", v.last().unwrap());
}

#[test]
fn legacy_json_keeps_the_raw_event_stream() {
    let d = tempfile::tempdir().unwrap();
    let out = nexo(d.path(), &["-p", "hi", "--json"]);
    let v = lines(&out);
    assert_eq!(v[0]["event"], "ready");
    assert!(v.iter().all(|e| e.get("type").is_none() || e["event"].is_string()));
}

#[test]
fn max_turns_stops_with_exit_4() {
    let d = tempfile::tempdir().unwrap();
    let call = r#"[{"tool":{"id":"c1","name":"ls","args":{}}}]"#;
    let script = format!("[{call},{},{},[{{\"text\":\"done\"}}]]", call.replace("c1", "c2"), call.replace("c1", "c3"));
    let out = scripted(d.path(), &script, &["-p", "go", "--max-turns", "2", "--output-format", "json"]);
    assert_eq!(out.status.code(), Some(4), "{} {}", String::from_utf8_lossy(&out.stdout), err(&out));
    let r = &lines(&out)[0];
    assert_eq!(r["subtype"], "error_max_turns");
    assert_eq!(r["stop_reason"], "max_turns");
    assert_eq!(r["is_error"], true);
}

#[test]
fn schema_retry_then_pass() {
    let d = tempfile::tempdir().unwrap();
    let script = r#"[[{"text":"{\"name\": 5}"}],[{"text":"```json\n{\"name\": \"ok\"}\n```"}]]"#;
    let schema = r#"{"type":"object","required":["name"],"properties":{"name":{"type":"string"}}}"#;
    let out = scripted(d.path(), script, &["-p", "who", "--json-schema", schema, "--output-format", "json"]);
    assert_eq!(out.status.code(), Some(0), "{} {}", String::from_utf8_lossy(&out.stdout), err(&out));
    let r = &lines(&out)[0];
    assert_eq!(r["structured_output"]["name"], "ok");
    assert_eq!(r["subtype"], "success");
    // text mode prints the validated answer alone
    let d2 = tempfile::tempdir().unwrap();
    let out = scripted(d2.path(), script, &["-p", "who", "--json-schema", schema]);
    assert_eq!(String::from_utf8_lossy(&out.stdout).trim(), r#"{"name":"ok"}"#, "{}", err(&out));
}

/// Nobody is there to ask, so a request goes on through four replies of only reasoning and ends at the fifth.
#[test]
fn a_run_that_only_reasoned_gets_the_schema_retry_too() {
    let schema = r#"{"type":"object","required":["name"],"properties":{"name":{"type":"string"}}}"#;
    let only_reasoned = |n: usize| vec![r#"[{"reasoning":"hm"}]"#; n].join(",");
    let args = ["-p", "who", "--json-schema", schema, "--output-format", "json"];
    let d = tempfile::tempdir().unwrap();
    let out = scripted(d.path(), &format!(r#"[{},[{{"text":"{{\"name\": \"ok\"}}"}}]]"#, only_reasoned(5)), &args);
    assert_eq!(out.status.code(), Some(0), "{} {}", String::from_utf8_lossy(&out.stdout), err(&out));
    assert_eq!(lines(&out)[0]["structured_output"]["name"], "ok");
    // the retry only reasons as well: the answer does not match, as the exit codes say
    let d = tempfile::tempdir().unwrap();
    let out = scripted(d.path(), &format!("[{}]", only_reasoned(10)), &args);
    assert_eq!(out.status.code(), Some(3), "{} {}", String::from_utf8_lossy(&out.stdout), err(&out));
    // without a schema there is no retry, and the run says it has no answer
    let d = tempfile::tempdir().unwrap();
    let out = scripted(d.path(), &format!("[{}]", only_reasoned(10)), &["-p", "who", "--output-format", "json"]);
    assert_eq!(out.status.code(), Some(1), "{} {}", String::from_utf8_lossy(&out.stdout), err(&out));
    assert!(lines(&out)[0]["error"].as_str().unwrap().contains("reasoned without answering"));
}

#[test]
fn schema_failure_exits_3_after_one_retry() {
    let d = tempfile::tempdir().unwrap();
    let script = r#"[[{"text":"not json"}],[{"text":"{\"name\": 1}"}],[{"text":"{\"name\": \"late\"}"}]]"#;
    let sfile = d.path().join("schema.json");
    std::fs::write(&sfile, r#"{"type":"object","required":["name"],"properties":{"name":{"type":"string"}}}"#).unwrap();
    let out =
        scripted(d.path(), script, &["-p", "who", "--json-schema", sfile.to_str().unwrap(), "--output-format", "json"]);
    assert_eq!(out.status.code(), Some(3), "{} {}", String::from_utf8_lossy(&out.stdout), err(&out));
    let r = &lines(&out)[0];
    assert_eq!(r["subtype"], "error_schema");
    assert!(r["error"].as_str().unwrap().contains("expected string"), "{r}");
    // a schema that cannot be read is a usage error
    let out = nexo(d.path(), &["-p", "x", "--json-schema", "/nonexistent/schema.json"]);
    assert_eq!(out.status.code(), Some(2));
}

#[test]
fn allowed_tools_refuses_a_tool_that_is_left_out() {
    let d = tempfile::tempdir().unwrap();
    std::fs::write(d.path().join("a.txt"), "x\n").unwrap();
    let out = nexo(
        d.path(),
        &[
            "-p",
            "tool:bash {\"command\":\"echo hi\"}",
            "--allowed-tools",
            "read,grep",
            "--output-format",
            "stream-json",
        ],
    );
    let v = lines(&out);
    let tools = v[0]["tools"].as_array().unwrap();
    assert!(tools.iter().any(|t| t == "read") && !tools.iter().any(|t| t == "bash"), "{}", v[0]);
    let res = v.iter().find(|e| e["type"] == "tool_result").expect("a tool result");
    assert_eq!(res["is_error"], true);
    assert!(res["content"].as_str().unwrap().contains("Permission denied"), "{res}");
    assert_eq!(out.status.code(), Some(5), "{}", err(&out));
    // --disallowed-tools takes one out of the full set
    let out = nexo(d.path(), &["-p", "hi", "--disallowed-tools", "bash,write", "--output-format", "stream-json"]);
    let tools = lines(&out)[0]["tools"].clone();
    assert!(
        tools.as_array().unwrap().iter().any(|t| t == "read") && !tools.as_array().unwrap().iter().any(|t| t == "bash")
    );
}

#[test]
fn an_unasked_permission_exits_5_and_a_flag_without_print_is_a_usage_error() {
    let d = tempfile::tempdir().unwrap();
    let out = nexo(d.path(), &["-p", "tool:bash {\"command\":\"touch x\"}", "--permission-mode", "ask"]);
    assert_eq!(out.status.code(), Some(5), "{}", err(&out));
    let out = nexo(d.path(), &["--max-turns", "3"]);
    assert_eq!(out.status.code(), Some(2));
    let out = nexo(d.path(), &["-p", "x", "--output-format", "yaml"]);
    assert_eq!(out.status.code(), Some(2));
}

#[test]
fn a_tool_flag_entry_that_matches_no_tool_is_warned_about_and_a_late_tool_is_not() {
    let d = tempfile::tempdir().unwrap();
    let out = nexo(d.path(), &["-p", "hi", "--allowed-tools", "nosuch"]);
    assert_eq!(out.status.code(), Some(0), "{}", err(&out));
    assert!(err(&out).contains("--allowed-tools: no tool matches 'nosuch' (tools: "), "{}", err(&out));
    let out = nexo(d.path(), &["-p", "hi", "--disallowed-tools", "nosuch,bash"]);
    assert_eq!(out.status.code(), Some(0), "{}", err(&out));
    assert!(err(&out).contains("--disallowed-tools: no tool matches 'nosuch' (tools: "), "{}", err(&out));
    assert!(!err(&out).contains("'bash'"), "{}", err(&out));
    // the sub-agent tool is registered after the setup, and a pattern entry names its tool before the bracket
    let out = nexo(d.path(), &["-p", "hi", "--allowed-tools", "Bash(git:*),task"]);
    assert_eq!(out.status.code(), Some(0), "{}", err(&out));
    assert!(!err(&out).contains("no tool matches"), "{}", err(&out));
}

#[test]
fn a_denied_call_ends_a_text_run_with_the_refusal_the_model_saw() {
    let d = tempfile::tempdir().unwrap();
    let out = nexo(d.path(), &["-p", "tool:bash {\"command\":\"touch x\"}", "--permission-mode", "ask"]);
    assert_eq!(out.status.code(), Some(5), "{}", err(&out));
    assert!(err(&out).contains("nexo: Permission denied: "), "{}", err(&out));
    assert!(err(&out).contains("non-interactive run"), "{}", err(&out));
    let out = nexo(
        d.path(),
        &["-p", "tool:bash {\"command\":\"touch x\"}", "--permission-mode", "ask", "--output-format", "json"],
    );
    let r = &lines(&out)[0];
    assert_eq!(r["subtype"], "error_permission_denied");
    assert!(r["error"].as_str().unwrap().starts_with("Permission denied: "), "{r}");
}

#[test]
fn stream_json_input_runs_two_turns_in_one_session() {
    let d = tempfile::tempdir().unwrap();
    let input = "{\"type\":\"user\",\"message\":{\"role\":\"user\",\"content\":\"one\"}}\n\n{\"type\":\"user\",\"message\":{\"role\":\"user\",\"content\":[{\"type\":\"text\",\"text\":\"two\"}]}}\n";
    let out = scripted_in(
        d.path(),
        r#"[[{"text":"first"}],[{"text":"second"}]]"#,
        &["-p", "--input-format", "stream-json", "--output-format", "stream-json"],
        Some(input),
    );
    assert_eq!(out.status.code(), Some(0), "{}", err(&out));
    let v = lines(&out);
    let results: Vec<&serde_json::Value> = v.iter().filter(|e| e["type"] == "result").collect();
    assert_eq!(results.len(), 2, "{v:?}");
    assert_eq!(results[0]["result"], "first");
    assert_eq!(results[1]["result"], "second");
    assert_eq!(results[0]["session_id"], results[1]["session_id"]);
    assert_eq!(v.iter().filter(|e| e["type"] == "init").count(), 1);
    let files: Vec<_> = std::fs::read_dir(d.path().join("data/sessions")).unwrap().map(Result::unwrap).collect();
    assert_eq!(files.len(), 2, "one session and its persistent transaction inode");
    assert_eq!(files.iter().filter(|e| e.path().extension().is_some_and(|ext| ext == "jsonl")).count(), 1);
    assert_eq!(files.iter().filter(|e| e.path().extension().is_some_and(|ext| ext == "transaction")).count(), 1);
    // a line that is not JSON ends the run as a usage error
    let out = scripted_in(d.path(), "[]", &["-p", "--input-format", "stream-json"], Some("oops\n"));
    assert_eq!(out.status.code(), Some(2), "{}", err(&out));
}

#[test]
fn piped_stdin_is_added_to_the_prompt_and_append_system_prompt_is_accepted() {
    let d = tempfile::tempdir().unwrap();
    let out = scripted_in(
        d.path(),
        r#"[[{"text":"ok"}]]"#,
        &["-p", "summarise", "--append-system-prompt", "Be brief."],
        Some("some input\n"),
    );
    assert_eq!(out.status.code(), Some(0), "{}", err(&out));
    let d2 = tempfile::tempdir().unwrap();
    let out = scripted_in(d2.path(), "[]", &["-p", "summarise", "--output-format", "json"], Some("some input\n"));
    assert_eq!(out.status.code(), Some(0));
    // with the echo provider the request comes back word for word
    let d3 = tempfile::tempdir().unwrap();
    std::fs::write(d3.path().join("config.toml"), format!("{MOCK}[context]\npolicy = \"plain\"\n")).unwrap();
    use std::io::Write;
    let mut child = Command::new(env!("CARGO_BIN_EXE_nexo"))
        .args(["-p", "summarise"])
        .current_dir(d3.path())
        .env("NEXO_CONFIG_DIR", d3.path())
        .env("NEXO_DATA_DIR", d3.path().join("data"))
        .env("NEXO_CACHE_DIR", d3.path().join("cache"))
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .spawn()
        .unwrap();
    child.stdin.take().unwrap().write_all(b"some input\n").unwrap();
    let out = child.wait_with_output().unwrap();
    let text = String::from_utf8_lossy(&out.stdout);
    assert!(text.contains("summarise") && text.contains("some input"), "{text}");
}

#[test]
fn stdin_that_starts_after_the_request_is_named_and_exits_2() {
    use std::io::Write;
    let d = tempfile::tempdir().unwrap();
    // each word of the answer takes 400 ms, so the run is still going when the late input comes
    let config = format!("{MOCK}[providers.mock.extra]\ndelay_ms = 400\n[context]\npolicy = \"plain\"\n");
    std::fs::write(d.path().join("config.toml"), config).unwrap();
    let prompt = "one two three four five six seven eight nine ten eleven twelve thirteen fourteen fifteen sixteen";
    let mut child = Command::new(env!("CARGO_BIN_EXE_nexo"))
        .args(["-p", prompt])
        .current_dir(d.path())
        .env("NEXO_CONFIG_DIR", d.path())
        .env("NEXO_DATA_DIR", d.path().join("data"))
        .env("NEXO_CACHE_DIR", d.path().join("cache"))
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .spawn()
        .unwrap();
    // open for 5 s (the 3 s wait plus room for the setup), then the input comes and stdin closes; the
    // answer's 17 words keep the run going until at least 3 s + 6.8 s
    let mut stdin = child.stdin.take().unwrap();
    std::thread::sleep(std::time::Duration::from_secs(5));
    stdin.write_all(b"late logs\n").unwrap();
    drop(stdin);
    let out = child.wait_with_output().unwrap();
    let (stdout, stderr) = (String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr));
    assert_eq!(out.status.code(), Some(2), "{stderr}");
    assert!(stderr.contains("came on stdin after the request went out"), "{stderr}");
    assert!(!stdout.contains("late logs"), "{stdout}");
}

#[test]
fn add_dir_lets_the_tools_write_outside_the_folder() {
    let d = tempfile::tempdir().unwrap();
    let other = tempfile::tempdir().unwrap();
    let target = other.path().join("w.txt");
    let call = format!("tool:write {}", serde_json::json!({"path": target, "content": "hello"}));
    // without --add-dir the write is not allowed in a run that cannot ask
    let out = nexo(d.path(), &["-p", &call, "--permission-mode", "ask"]);
    assert_eq!(out.status.code(), Some(5), "{}", err(&out));
    assert!(!target.exists());
    let dir = other.path().to_str().unwrap();
    let out = nexo(d.path(), &["-p", &call, "--permission-mode", "ask", "--add-dir", dir]);
    assert_eq!(out.status.code(), Some(0), "{}", err(&out));
    assert_eq!(std::fs::read_to_string(&target).unwrap(), "hello");
    let out = nexo(d.path(), &["-p", "x", "--add-dir", "/nonexistent/dir"]);
    assert_eq!(out.status.code(), Some(2));
}

#[test]
fn add_dir_is_taken_without_print_too() {
    let d = tempfile::tempdir().unwrap();
    // the flag is checked before the interactive screen opens: a bad folder is named, not "needs --print"
    let out = nexo(d.path(), &["--add-dir", "/nonexistent/dir"]);
    assert_eq!(out.status.code(), Some(2), "{}", err(&out));
    assert!(err(&out).contains("--add-dir /nonexistent/dir: not a folder"), "{}", err(&out));
    // the flags that only mean something for one run still need it
    let out = nexo(d.path(), &["--max-turns", "3"]);
    assert_eq!(out.status.code(), Some(2));
    assert!(err(&out).contains("need --print"), "{}", err(&out));
}

/// A server that is off: the request fails with the transport's own words.
fn off_server(dir: &std::path::Path, args: &[&str]) -> std::process::Output {
    let port = {
        let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        l.local_addr().unwrap().port()
    };
    let cfg = format!(
        "provider = \"local\"\nmodel = \"m\"\n[providers.local]\nprotocol = \"openai-chat\"\nmodels = [\"m\"]\n\
         base_url = \"http://user:hunter2@127.0.0.1:{port}/v1?key=zzz9\"\n[agent]\nretries = 0\n\
         [context]\npolicy = \"plain\"\n"
    );
    std::fs::write(dir.join("config.toml"), cfg).unwrap();
    Command::new(env!("CARGO_BIN_EXE_nexo"))
        .args(args)
        .current_dir(dir)
        .env("NEXO_CONFIG_DIR", dir)
        .env("NEXO_DATA_DIR", dir.join("data"))
        .env("NEXO_CACHE_DIR", dir.join("cache"))
        .stdin(std::process::Stdio::null())
        .output()
        .expect("nexo runs")
}

/// A failed request is a card on stderr; the `error` of the result stays the one line a script reads, and
/// neither shows the credentials of the address.
#[test]
fn a_failed_request_prints_a_card_on_stderr_and_keeps_a_one_line_error_in_the_result() {
    let d = tempfile::tempdir().unwrap();
    std::fs::create_dir(d.path().join(".git")).unwrap();
    let out = off_server(d.path(), &["-p", "go", "--output-format", "json"]);
    assert_ne!(out.status.code(), Some(0));
    let r = &lines(&out)[0];
    assert_eq!(r["is_error"], true);
    let e = r["error"].as_str().expect("an error field");
    assert!(!e.contains('\n') && e.starts_with("Nothing answers at http://127.0.0.1:"), "{e:?}");
    let s = err(&out);
    assert!(s.starts_with("Nothing answers at http://127.0.0.1:"), "the card, title first: {s:?}");
    assert!(s.contains("\n1. ") && !s.contains('\x1b'), "{s:?}");
    for secret in ["hunter2", "zzz9"] {
        assert!(!s.contains(secret) && !String::from_utf8_lossy(&out.stdout).contains(secret), "{secret}");
    }
    // the stream carries the card as `problem` and keeps `text` on one line
    let out = off_server(d.path(), &["-p", "go", "--output-format", "stream-json"]);
    let notice = lines(&out).into_iter().find(|v| v["type"] == "notice" && v["level"] == "error").expect("a notice");
    assert!(!notice["text"].as_str().unwrap().contains('\n'), "{notice}");
    assert!(notice["problem"]["title"].as_str().unwrap().starts_with("Nothing answers"), "{notice}");
    assert!(!notice.to_string().contains("hunter2"), "{notice}");
}

#[test]
fn a_request_sent_again_after_a_cut_in_the_reasoning_starts_a_new_reply_in_the_raw_stream() {
    let d = tempfile::tempdir().unwrap();
    let script = r#"[[{"reasoning":"first plan"},{"error":"cut"}],[{"reasoning":"second plan"},{"text":"ok"}]]"#;
    let out = scripted(d.path(), script, &["-p", "go", "--json"]);
    let names: Vec<String> = lines(&out).iter().filter_map(|e| e["event"].as_str().map(String::from)).collect();
    let first_thought = names.iter().position(|n| n == "reasoning_delta").unwrap_or(usize::MAX);
    let starts: Vec<usize> =
        names.iter().enumerate().filter(|(_, n)| *n == "assistant_start").map(|(i, _)| i).collect();
    assert_eq!(starts.len(), 2, "{names:?}");
    assert!(first_thought > starts[0] && first_thought < starts[1], "{names:?}");
    // the plain text and stream-json modes never carry reasoning
    let out = scripted(d.path(), script, &["-p", "go"]);
    let text = String::from_utf8_lossy(&out.stdout);
    assert!(text.contains("ok") && !text.contains("plan"), "{text}");
}

#[test]
fn the_init_event_lists_the_tools_the_model_is_offered() {
    let tools_at = |window: u32| -> Vec<String> {
        let d = tempfile::tempdir().unwrap();
        // Seed one project skill in the sandbox (cwd is this temp dir) so the `skill` tool is
        // discovered deterministically. Without it the tool is still window-gated but only offered
        // when some skill exists, so the 32k assertion below passes on a machine whose $HOME holds
        // skills and fails on CI, which has none.
        std::fs::create_dir_all(d.path().join(".nexo/skills/demo")).unwrap();
        std::fs::write(
            d.path().join(".nexo/skills/demo/SKILL.md"),
            "---\nname: demo\ndescription: A demo skill for the tool-list test.\n---\nGo.\n",
        )
        .unwrap();
        let cfg = format!("{MOCK}[providers.mock.context_window]\nmock = {window}\n[context]\npolicy = \"plain\"\n");
        let out = nexo_with(d.path(), &cfg, &["-p", "hi", "--output-format", "stream-json"]);
        let v = lines(&out);
        assert_eq!(v[0]["type"], "init", "{}", String::from_utf8_lossy(&out.stdout));
        v[0]["tools"].as_array().unwrap().iter().map(|t| t.as_str().unwrap().to_string()).collect()
    };
    let (tiny, small, big) = (tools_at(8_192), tools_at(32_768), tools_at(131_072));
    let has = |l: &[String], n: &str| l.iter().any(|t| t == n);
    for n in ["task", "workflow", "todo", "note", "debug", "bin", "diagnostics", "skill", "web_fetch", "web_search"] {
        assert!(!has(&tiny, n), "{n} at 8k");
    }
    for n in ["task", "workflow", "todo", "note", "debug", "bin", "diagnostics"] {
        assert!(!has(&small, n), "{n} at 32k");
    }
    for n in ["skill", "web_fetch", "web_search"] {
        assert!(has(&small, n) && !has(&tiny, n), "{n} at 32k");
    }
    assert!(has(&big, "todo") && has(&big, "web_search") && has(&big, "read"));
    assert!(has(&tiny, "read") && has(&tiny, "bash"));
}

/// A review whose provider is off says why, as `-p` does, before the line that the review did not finish; the
/// exit stays 2 because 1 means "a high finding exists" for a review.
#[test]
fn a_review_with_the_provider_off_prints_the_card_before_the_unfinished_line() {
    let d = tempfile::tempdir().unwrap();
    git(d.path(), &["init", "-q", "-b", "main"]);
    std::fs::write(d.path().join(".gitignore"), "config.toml\ndata/\ncache/\n.gitignore\n").unwrap();
    std::fs::write(d.path().join("a.txt"), "x\n").unwrap();
    git(d.path(), &["add", "a.txt"]);
    let out = off_server(d.path(), &["review", "--staged"]);
    assert_eq!(out.status.code(), Some(2), "{}", err(&out));
    let s = err(&out);
    let card = s.find("Nothing answers at http://127.0.0.1:").expect("the card title");
    let last = s.find("nexo review: the model did not finish the review").expect("the closing line");
    assert!(card < last, "{s:?}");
    for secret in ["hunter2", "zzz9"] {
        assert!(!s.contains(secret), "{secret}");
    }
}

#[test]
fn a_missing_cwd_names_the_path_and_a_missing_session_names_the_id() {
    let d = tempfile::tempdir().unwrap();
    let out = nexo(d.path(), &["--cwd", "/nonexistent/dir", "providers"]);
    assert!(!out.status.success());
    assert!(err(&out).contains("cannot use --cwd /nonexistent/dir:"), "{}", err(&out));
    let out = nexo(d.path(), &["-p", "hi", "--resume", "nosuchid"]);
    assert!(err(&out).contains("no session nosuchid at"), "{}", err(&out));
    assert!(err(&out).contains("`nexo sessions` lists them"), "{}", err(&out));
}

// ---------------------------------------------------------------- background jobs end the request late

/// A script whose first reply starts `command` as a background bash job, then says "started", then answers `last`.
#[cfg(unix)]
fn background_script(command: &str, last: &str) -> String {
    let call =
        serde_json::json!([{"tool": {"id": "b1", "name": "bash", "args": {"command": command, "background": true}}}]);
    serde_json::json!([call, [{"text": "started"}], [{"text": last}]]).to_string()
}

#[cfg(unix)]
#[test]
fn a_background_job_is_waited_for_and_its_follow_up_is_the_result() {
    let d = tempfile::tempdir().unwrap();
    let script = background_script("sleep 1; echo bg-finished", "the job printed bg-finished");
    let out = scripted(d.path(), &script, &["-p", "run it", "--permission-mode", "yolo", "--output-format", "json"]);
    assert_eq!(out.status.code(), Some(0), "{} {}", String::from_utf8_lossy(&out.stdout), err(&out));
    let r = &lines(&out)[0];
    assert_eq!(r["result"], "the job printed bg-finished", "{r}");
    assert_eq!(r["num_turns"], 2, "{r}");
    assert!(r.get("killed_jobs").is_none(), "{r}");
    assert!(err(&out).contains("waiting for 1 background job(s) to end"), "{}", err(&out));
}

#[cfg(unix)]
#[test]
fn one_sigterm_during_the_wait_ends_the_run_and_names_the_job() {
    use std::io::{BufRead, Read};
    let d = tempfile::tempdir().unwrap();
    let path = d.path().join("script.json");
    std::fs::write(&path, background_script("sleep 30", "never")).unwrap();
    let cfg = format!(
        "provider = \"mock\"\nmodel = \"mock\"\n[providers.mock]\nprotocol = \"mock\"\nmodels = [\"mock\"]\n\
         [providers.mock.extra]\nscript = {:?}\n[context]\npolicy = \"plain\"\n",
        path.to_string_lossy()
    );
    std::fs::write(d.path().join("config.toml"), cfg).unwrap();
    let mut child = Command::new(env!("CARGO_BIN_EXE_nexo"))
        .args(["-p", "run it", "--permission-mode", "yolo", "--output-format", "json"])
        .current_dir(d.path())
        .env("NEXO_CONFIG_DIR", d.path())
        .env("NEXO_DATA_DIR", d.path().join("data"))
        .env("NEXO_CACHE_DIR", d.path().join("cache"))
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .spawn()
        .expect("nexo runs");
    let mut stdout = child.stdout.take().unwrap();
    let reader = std::thread::spawn(move || {
        let mut s = String::new();
        let _ = stdout.read_to_string(&mut s);
        s
    });
    let mut stderr = std::io::BufReader::new(child.stderr.take().unwrap());
    let mut said = String::new();
    let mut waiting = false;
    loop {
        let mut l = String::new();
        if stderr.read_line(&mut l).unwrap_or(0) == 0 {
            break;
        }
        said.push_str(&l);
        if l.contains("waiting for 1 background job(s) to end") {
            waiting = true;
            break;
        }
    }
    if waiting {
        // SAFETY: the pid is this test's own child, signalled by pid and never by name
        unsafe { libc::kill(child.id() as i32, libc::SIGTERM) };
    } else {
        let _ = child.kill();
    }
    let status = child.wait().unwrap();
    let mut rest = String::new();
    let _ = stderr.read_to_string(&mut rest);
    said.push_str(&rest);
    let out = reader.join().unwrap();
    assert!(waiting, "the run never said it waits for the job: {said}");
    assert_eq!(status.code(), Some(130), "{out} {said}");
    let r: serde_json::Value = serde_json::from_str(out.trim()).unwrap_or_else(|e| panic!("{e}: {out}"));
    let killed = r["killed_jobs"].as_array().unwrap_or_else(|| panic!("no killed_jobs: {r}"));
    assert_eq!(killed.len(), 1, "{r}");
    assert_eq!(killed[0]["id"], 1);
    assert_eq!(killed[0]["kind"], "shell");
    assert_eq!(killed[0]["label"], "sleep 30");
    assert!(r["error"].as_str().is_some_and(|e| e.starts_with("killed: nexo -p ended")), "{r}");
}

/// A server started in the background never ends: the run ends without it, and says that it stopped it. How to keep one
/// is said only where that is not refused.
#[cfg(unix)]
#[test]
fn a_run_does_not_wait_for_a_server_and_says_that_it_stopped_it() {
    if std::process::Command::new("python3").arg("--version").output().is_err() {
        eprintln!("skipped: no python3");
        return;
    }
    for (mode, keeps) in [(["--permission-mode", "yolo"], true), (["--allowed-tools", "bash(python3 *)"], false)] {
        let d = tempfile::tempdir().unwrap();
        let port = std::net::TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port();
        let script = background_script(&format!("python3 -m http.server {port} --bind 127.0.0.1"), "never");
        let t = std::time::Instant::now();
        let out = scripted(d.path(), &script, &["-p", "serve it", mode[0], mode[1], "--output-format", "json"]);
        assert!(t.elapsed().as_secs() < 90, "it was waited for");
        assert_eq!(out.status.code(), Some(0), "{} {}", String::from_utf8_lossy(&out.stdout), err(&out));
        let r = &lines(&out)[0];
        assert_eq!(r["result"], "started", "{r}");
        assert_eq!(r["killed_jobs"][0]["id"], 1, "{r}");
        let said = r["error"].as_str().unwrap();
        assert_eq!(said.contains("`detach: true` keeps a server running"), keeps, "{mode:?}: {r}");
        assert!(std::net::TcpStream::connect(("127.0.0.1", port)).is_err(), "it ended with the run");
    }
}

#[cfg(unix)]
#[test]
fn a_second_message_on_the_input_stream_does_not_wait_for_the_job_of_the_first() {
    let d = tempfile::tempdir().unwrap();
    // the replies in order: the job's start, "started", the second message's answer, the answer to the job's end
    let call =
        serde_json::json!([{"tool": {"id": "b1", "name": "bash", "args": {"command": "sleep 3", "background": true}}}]);
    let script =
        serde_json::json!([call, [{"text": "started"}], [{"text": "it answered"}], [{"text": "job done"}]]).to_string();
    let input =
        "{\"type\":\"user\",\"message\":{\"role\":\"user\",\"content\":\"start the server in the background\"}}\n\
                 {\"type\":\"user\",\"message\":{\"role\":\"user\",\"content\":\"now curl it\"}}\n";
    let out = scripted_in(
        d.path(),
        &script,
        &["-p", "--input-format", "stream-json", "--output-format", "stream-json", "--permission-mode", "yolo"],
        Some(input),
    );
    assert_eq!(out.status.code(), Some(0), "{}", err(&out));
    let v = lines(&out);
    let results: Vec<&str> =
        v.iter().filter(|e| e["type"] == "result").map(|e| e["result"].as_str().unwrap()).collect();
    // the second message ran at once; had it waited for the job, the job's end would have taken "it answered"
    assert_eq!(results, ["started", "it answered", "job done"], "{v:?}");
}

#[cfg(unix)]
#[test]
fn the_last_result_of_an_input_stream_names_the_jobs_the_end_kills() {
    let d = tempfile::tempdir().unwrap();
    let call = serde_json::json!([{"tool": {"id": "b1", "name": "bash", "args": {"command": "sleep 30", "background": true}}}]);
    let more = serde_json::json!([{"tool": {"id": "c2", "name": "ls", "args": {}}}]);
    let script = serde_json::json!([call, more, [{"text": "never"}]]).to_string();
    let input = "{\"type\":\"user\",\"message\":{\"role\":\"user\",\"content\":\"start it\"}}\n";
    let out = scripted_in(
        d.path(),
        &script,
        &[
            "-p",
            "--input-format",
            "stream-json",
            "--output-format",
            "json",
            "--permission-mode",
            "yolo",
            "--max-turns",
            "1",
        ],
        Some(input),
    );
    assert_eq!(out.status.code(), Some(4), "{}", err(&out));
    let r = &lines(&out)[0];
    assert_eq!(r["subtype"], "error_max_turns", "{r}");
    assert_eq!(r["killed_jobs"][0]["label"], "sleep 30", "{r}");
    assert!(r["error"].is_string(), "{r}");
}

/// The one object of `json` and the exit status of the process say the same, however the input stream ends.
#[test]
fn the_object_of_an_input_stream_has_the_exit_code_of_the_process() {
    let run = |script: &str, more: &[&str], stdin: &[u8]| {
        let d = tempfile::tempdir().unwrap();
        let args = [&["-p", "--input-format", "stream-json", "--output-format", "json"], more].concat();
        let out = scripted_bytes(d.path(), script, &args, stdin);
        let v = lines(&out);
        assert_eq!(v.len(), 1, "{v:?} {}", err(&out));
        assert_eq!(v[0]["exit_code"], out.status.code().unwrap(), "{} {}", v[0], err(&out));
        (v[0].clone(), err(&out))
    };
    // no message at all
    let (r, _) = run("[]", &[], b"");
    assert_eq!((&r["exit_code"], &r["subtype"]), (&0.into(), &"success".into()), "{r}");
    // a line that is no message, after one that was answered
    let (r, _) = run(r#"[[{"text":"first"}]]"#, &[], b"{\"content\":\"one\"}\noops\n");
    assert_eq!((&r["exit_code"], &r["result"], &r["is_error"]), (&2.into(), &"first".into(), &true.into()), "{r}");
    assert!(r["error"].as_str().is_some_and(|e| e.starts_with("stdin: not JSON")), "{r}");
    // the first code that is not 0 stays
    let call = r#"[{"tool":{"id":"c1","name":"ls","args":{}}}]"#;
    let script = format!("[{call},{},{}]", call.replace("c1", "c2"), call.replace("c1", "c3"));
    let (r, _) = run(&script, &["--max-turns", "2"], b"{\"content\":\"one\"}\noops\n");
    assert_eq!((&r["exit_code"], &r["subtype"]), (&4.into(), &"error_max_turns".into()), "{r}");
    // a line in another encoding is no end of the input
    let (r, said) = run(r#"[[{"text":"first"}]]"#, &[], b"{\"content\":\"caf\xe9\"}\n");
    assert_eq!(r["exit_code"], 2, "{r}");
    assert!(said.contains("nexo: stdin: a line is not UTF-8"), "{said}");
}

/// A bad line that comes while an answer waits for a background job ends the run, and the answer still goes out.
#[cfg(unix)]
#[test]
fn a_bad_line_does_not_lose_the_answer_that_waits_for_a_job() {
    let d = tempfile::tempdir().unwrap();
    let args = ["-p", "--input-format", "stream-json", "--output-format", "json", "--permission-mode", "yolo"];
    let out =
        scripted_bytes(d.path(), &background_script("sleep 30", "never"), &args, b"{\"content\":\"one\"}\noops\n");
    let r = &lines(&out)[0];
    assert_eq!((out.status.code(), &r["exit_code"], &r["result"]), (Some(2), &2.into(), &"started".into()), "{r}");
    assert_eq!(r["killed_jobs"].as_array().map(Vec::len), Some(1), "{r}");
}

/// The second signal comes while the run closes its session: it leaves at once, and the script still gets its object.
#[cfg(unix)]
#[test]
fn a_second_sigterm_still_leaves_the_result() {
    use std::io::{BufRead, Read};
    let d = tempfile::tempdir().unwrap();
    let (path, marker) = (d.path().join("script.json"), d.path().join("closing"));
    std::fs::write(&path, background_script("sleep 30", "never")).unwrap();
    let cfg = format!(
        "{MOCK}[providers.mock.extra]\nscript = {:?}\n[context]\npolicy = \"plain\"\n\
         [[hooks]]\nevent = \"session_end\"\ncommand = \"touch '{}'; sleep 8\"\n",
        path.to_string_lossy(),
        marker.display()
    );
    std::fs::write(d.path().join("config.toml"), cfg).unwrap();
    let mut child = Command::new(env!("CARGO_BIN_EXE_nexo"))
        .args(["-p", "run it", "--permission-mode", "yolo", "--output-format", "json"])
        .current_dir(d.path())
        .env("NEXO_CONFIG_DIR", d.path())
        .env("NEXO_DATA_DIR", d.path().join("data"))
        .env("NEXO_CACHE_DIR", d.path().join("cache"))
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .spawn()
        .expect("nexo runs");
    let mut said = String::new();
    let mut stderr = std::io::BufReader::new(child.stderr.take().unwrap());
    while !said.contains("waiting for 1 background job(s) to end") {
        assert!(stderr.read_line(&mut said).unwrap_or(0) > 0, "it never waited: {said}");
    }
    // SAFETY: the pid is this test's own child, signalled by pid and never by name
    let term = || unsafe { libc::kill(child.id() as i32, libc::SIGTERM) };
    term();
    let end = std::time::Instant::now() + std::time::Duration::from_secs(20);
    while !marker.exists() && std::time::Instant::now() < end {
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
    assert!(marker.exists(), "the session never closed");
    term();
    let mut out = String::new();
    child.stdout.take().unwrap().read_to_string(&mut out).unwrap();
    assert_eq!(child.wait().unwrap().code(), Some(130), "{out}");
    let r: serde_json::Value = serde_json::from_str(out.trim()).unwrap_or_else(|e| panic!("{e}: {out:?}"));
    assert_eq!((&r["exit_code"], &r["subtype"]), (&130.into(), &"interrupted".into()), "{r}");
}

#[test]
fn a_review_says_the_warnings_of_the_configuration() {
    let d = tempfile::tempdir().unwrap();
    git(d.path(), &["init", "-q", "-b", "main"]);
    std::fs::write(d.path().join("a.txt"), "x\n").unwrap();
    git(d.path(), &["add", "a.txt"]);
    git(d.path(), &["commit", "-qm", "first"]);
    std::fs::write(d.path().join("a.txt"), "x\ny\n").unwrap();
    let out = nexo_with(d.path(), &format!("{MOCK}[agent]\non_limit = \"aks\"\n"), &["review", "--json"]);
    assert!(err(&out).contains("warn: ") && err(&out).contains("agent.on_limit = \"aks\""), "{}", err(&out));
}

#[test]
fn budget_before_request() {
    for case in ["fresh", "resume", "alias"] {
        let d = tempfile::tempdir().unwrap();
        let mut args = vec!["-p", "never send", "--max-budget-usd", "1"];
        let mut config = format!(
            r#"{MOCK}
[providers.custom]
protocol = "openai-chat"
base_url = "http://127.0.0.1:1"
billing = "api"
models = ["unpriced"]
"#
        );
        let id;
        if case == "resume" {
            let mut session = nexo_agent::session::Session::create_in(
                &d.path().join("data/sessions"),
                d.path(),
                "custom",
                "unpriced",
            )
            .unwrap();
            session.append(&nexo_core::Message::user("previous")).unwrap();
            id = session.id().to_owned();
            drop(session);
            args.extend(["--resume", &id]);
        } else if case == "alias" {
            config.push_str("login = \"codex\"\napi_key_env = \"NEXO_CONFIG_DIR\"\n");
            args.extend(["--model", "custom/unpriced-fast"]);
        } else {
            args.extend(["--model", "custom/unpriced"]);
        }
        let out = nexo_with(d.path(), &config, &args);
        let err = String::from_utf8_lossy(&out.stderr);
        assert!(
            !out.status.success() && err.contains("--max-budget-usd cannot count custom/unpriced without a price"),
            "{case}: {err}"
        );
        assert!(out.stdout.is_empty());
    }
}

#[test]
fn budget_with_configured_price_and_empty_cache() {
    let d = tempfile::tempdir().unwrap();
    let config=format!("{MOCK}billing = \"api\"\n[providers.mock.pricing.mock]\ninput = 1\noutput = 2\n[context]\npolicy = \"plain\"\n");
    let out = nexo_with(d.path(), &config, &["-p", "priced", "--max-budget-usd", "1"]);
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    assert_eq!(String::from_utf8_lossy(&out.stdout).trim(), "echo: priced");
}

#[test]
fn usage_object() {
    let d = tempfile::tempdir().unwrap();
    for fmt in ["json", "stream-json", "text"] {
        let invalid = nexo(d.path(), &["-p", "x", "--max-turns", "abc", "--output-format", fmt]);
        assert_eq!(invalid.status.code(), Some(2));
        assert!(invalid.stdout.is_empty());
        let out = nexo(d.path(), &["-p", "x", "--max-turns", "0", "--output-format", fmt]);
        assert_eq!(out.status.code(), Some(2));
        if fmt == "text" {
            assert!(out.stdout.is_empty());
            continue;
        }
        let v: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
        assert_eq!(v["type"], "result");
        assert_eq!(v["exit_code"], 2);
        assert!(v["error"].as_str().unwrap().contains("--max-turns"));
    }
}

#[test]
fn broken_stream() {
    let d = tempfile::tempdir().unwrap();
    let dir = d.path();
    // A pipe closed before init can leave a fresh session empty, which release removes.
    let seed = nexo(dir, &["-p", "seed", "--output-format", "json"]);
    let result: serde_json::Value = serde_json::from_slice(&seed.stdout).unwrap();
    let id = result["session_id"].as_str().unwrap();
    let cfg = format!("{MOCK}[[hooks]]\nevent = \"session_end\"\ncommand = \"echo closed > closed\"\n");
    std::fs::write(dir.join("config.toml"), cfg).unwrap();
    let input = dir.join("input");
    std::fs::write(
        &input,
        r#"{"text":"first"}
{"text":"never-submit-this"}
"#,
    )
    .unwrap();
    let (reader, writer) = std::io::pipe().unwrap();
    drop(reader);
    let status = Command::new(env!("CARGO_BIN_EXE_nexo"))
        .args(["-p", "--resume", id, "--input-format", "stream-json", "--output-format", "stream-json"])
        .current_dir(dir)
        .env("NEXO_CONFIG_DIR", dir)
        .env("NEXO_DATA_DIR", dir.join("data"))
        .env("NEXO_CACHE_DIR", dir.join("cache"))
        .stdin(std::fs::File::open(input).unwrap())
        .stdout(writer)
        .status()
        .unwrap();
    assert!(dir.join("closed").is_file());
    let mut opened = false;
    for entry in std::fs::read_dir(dir.join("data/sessions")).unwrap() {
        let path = entry.unwrap().path();
        if path.extension().is_some_and(|ext| ext == "jsonl") {
            assert!(!std::fs::read_to_string(&path).unwrap().contains("never-submit-this"));
            assert!(!path.with_extension("jsonl.lock").exists());
            let mut session = nexo_agent::session::Session::open_path(&path).unwrap();
            session.claim().unwrap();
            assert_eq!(session.skipped_lines(), 0);
            assert!(!session.cut_tail_removed());
            opened |= session.id() == id;
        }
    }
    assert!(opened);
    assert_eq!(status.code(), Some(130));
}

#[cfg(target_os = "linux")]
#[test]
fn full_stdout_fails() {
    let d = tempfile::tempdir().unwrap();
    let dir = d.path();
    std::fs::write(dir.join("config.toml"), MOCK).unwrap();
    let out = Command::new(env!("CARGO_BIN_EXE_nexo"))
        .args(["-p", "first", "--output-format", "stream-json"])
        .current_dir(dir)
        .env("NEXO_CONFIG_DIR", dir)
        .env("NEXO_DATA_DIR", dir.join("data"))
        .env("NEXO_CACHE_DIR", dir.join("cache"))
        .stdout(std::fs::File::create("/dev/full").unwrap())
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(1));
    assert!(err(&out).contains(&std::io::Error::from_raw_os_error(28).to_string()));
}
