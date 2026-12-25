//! First-run rough edges: what the binary prints when the setup is wrong. No network, no key.

use std::path::Path;
use std::process::{Command, Output, Stdio};

const MOCK: &str =
    "provider = \"mock\"\nmodel = \"mock\"\n[providers.mock]\nprotocol = \"mock\"\nmodels = [\"mock\"]\n[context]\npolicy = \"plain\"\n";

fn nexo(dir: &Path, config: &str, args: &[&str]) -> Output {
    nexo_with(dir, config, args, &[])
}

fn nexo_with(dir: &Path, config: &str, args: &[&str], env: &[(&str, &Path)]) -> Output {
    std::fs::write(dir.join("config.toml"), config).unwrap();
    run(dir, args, env)
}

fn run(dir: &Path, args: &[&str], env: &[(&str, &Path)]) -> Output {
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_nexo"));
    cmd.args(args).current_dir(dir).env_clear();
    // Windows cannot open a socket without these (os error 10106), so a test of an
    // unreachable address would see the wrong failure.
    for name in ["SystemRoot", "SYSTEMROOT", "windir"] {
        if let Some(v) = std::env::var_os(name) {
            cmd.env(name, v);
        }
    }
    cmd.env("PATH", std::env::var_os("PATH").unwrap_or_default())
        .env("HOME", dir)
        .env("NEXO_CONFIG_DIR", dir)
        .env("NEXO_DATA_DIR", dir.join("data"))
        .env("NEXO_CACHE_DIR", dir.join("cache"))
        .env("NEXO_NO_UPDATE_CHECK", "1")
        .envs(env.iter().copied())
        .stdin(Stdio::null())
        .output()
        .expect("nexo runs")
}

fn err(o: &Output) -> String {
    String::from_utf8_lossy(&o.stderr).into_owned()
}

fn out(o: &Output) -> String {
    String::from_utf8_lossy(&o.stdout).into_owned()
}

#[test]
fn new_user_configs_write_the_default_status_line() {
    let expected = ["model", "effort", "dir", "branch", "mode", "context", "curator", "mem", "plan", "tokens", "cost"];
    assert_eq!(nexo_core::Config::default().ui.status_line, expected);
    for args in [&["config", "init"][..], &["mcp", "add", "example", "echo"]] {
        let d = tempfile::tempdir().unwrap();
        let o = run(d.path(), args, &[]);
        assert!(o.status.success(), "{args:?}: {}", err(&o));
        // Read the actual table: deserializing as Config would supply the missing key from the default.
        let path = d.path().join("config.toml");
        let doc = std::fs::read_to_string(&path).unwrap().parse::<toml_edit::DocumentMut>().unwrap();
        let pieces = doc["ui"]["status_line"].as_array().unwrap();
        assert_eq!(pieces.iter().map(|v| v.as_str().unwrap()).collect::<Vec<_>>(), expected);

        let original = "# Existing config with no status line.\n[ui]\ntheme = \"dark\"\n";
        let o = nexo(d.path(), original, args);
        let after = std::fs::read_to_string(path).unwrap();
        if args == ["config", "init"] {
            assert_eq!(o.status.code(), Some(1));
            assert_eq!(after, original);
        } else {
            assert!(o.status.success(), "{}", err(&o));
            assert!(!after.contains("status_line"));
        }
    }
}

#[test]
fn the_interface_without_a_terminal_says_to_use_print_mode() {
    let d = tempfile::tempdir().unwrap();
    let o = nexo(d.path(), MOCK, &[]);
    assert_eq!(o.status.code(), Some(2), "{}", err(&o));
    let e = err(&o);
    assert!(e.contains("needs a terminal") && e.contains("nexo -p"), "{e}");
    assert!(!e.contains("os error"), "{e}");
}

#[test]
fn an_unknown_provider_in_the_config_names_the_file_the_key_and_the_value() {
    let d = tempfile::tempdir().unwrap();
    let o = nexo(d.path(), "provider = \"anthropc\"\n", &["-p", "hi"]);
    assert_eq!(o.status.code(), Some(1));
    let e = err(&o);
    assert!(e.contains("config.toml") && e.contains("provider = \"anthropc\""), "{e}");
    assert!(e.contains("did you mean \"anthropic\""), "{e}");
    assert_eq!(e.trim().lines().count(), 1, "{e}");
    let o = nexo(d.path(), "provider = \"nosuch\"\n", &["-p", "hi"]);
    assert!(err(&o).contains("known providers: "), "{}", err(&o));
    let o = nexo(d.path(), "provider = \"nosuch\"\n", &["doctor", "--offline"]);
    assert_eq!(o.status.code(), Some(1));
    assert!(out(&o).contains("FIX ") && out(&o).contains("provider = \"nosuch\""), "{}", out(&o));
}

const BAD_PROTOCOL: &str = "provider = \"local\"\n[providers.local]\nprotocol = \"openai\"\n\
     base_url = \"http://127.0.0.1:9/v1\"\nmodels = [\"m\"]\n[ui]\nanimations = false\n";

#[test]
fn a_provider_that_cannot_work_stops_a_run_before_its_first_request() {
    let d = tempfile::tempdir().unwrap();
    let no_model =
        "provider = \"local\"\n[providers.local]\nprotocol = \"openai-chat\"\nbase_url = \"http://127.0.0.1:9/v1\"\n";
    for (cfg, said) in [
        (BAD_PROTOCOL.to_string(), "[providers.local] protocol = \"openai\" is not one nexo speaks"),
        (
            BAD_PROTOCOL.replace("openai", "openai-chat").replace("http://", ""),
            "[providers.local] base_url = \"127.0.0.1:9/v1\"",
        ),
        (no_model.to_string(), "[providers.local] has no model"),
    ] {
        let o = nexo(d.path(), &cfg, &["-p", "hi"]);
        let e = err(&o);
        assert_eq!(o.status.code(), Some(1), "{e}");
        assert!(e.contains("config.toml: ") && e.contains(said), "{e}");
        assert_eq!(e.trim().lines().count(), 1, "{e}");
    }
    // a model named for the run is one: what stops it then is the address, which nothing answers at
    let o = nexo(d.path(), no_model, &["-p", "hi", "--model", "m"]);
    assert!(!err(&o).contains("has no model") && err(&o).contains("127.0.0.1:9"), "{}", err(&o));
    // the warnings of the configuration come first: here one of them is the reason
    let project = d.path().join("work/.nexo");
    std::fs::create_dir_all(&project).unwrap();
    let team = BAD_PROTOCOL.replace("local", "team").replace("openai", "openai-chat");
    std::fs::write(project.join("config.toml"), team).unwrap();
    let o = nexo(d.path(), MOCK, &["--cwd", "work", "-p", "hi", "--provider", "team"]);
    let e = err(&o);
    let at = |t: &str| e.find(t).unwrap_or_else(|| panic!("{t}: {e}"));
    assert!(at("is not trusted") < at("[providers.team] protocol = \"\""), "{e}");
    // the file named is the one that says it: not a project with another key of the same table, nor one whose own
    // protocol is ignored
    for line in ["default_model = \"m\"", "protocol = \"openai-chat\""] {
        std::fs::write(project.join("config.toml"), format!("[providers.local]\n{line}\n")).unwrap();
        let o = nexo(d.path(), BAD_PROTOCOL, &["--cwd", "work", "-p", "hi"]);
        let e = err(&o);
        let last = e.trim().lines().last().unwrap_or_default();
        assert!(last.contains("config.toml: [providers.local] protocol = \"openai\""), "{line}: {e}");
        assert!(!last.contains(".nexo"), "{line}: {e}");
    }
    // and the project when it is the one that empties the user's list of models
    std::fs::write(project.join("config.toml"), "[providers.local]\nmodels = []\n").unwrap();
    let o = nexo(d.path(), &BAD_PROTOCOL.replace("openai", "openai-chat"), &["--cwd", "work", "-p", "hi"]);
    let e = err(&o);
    let last = e.trim().lines().last().unwrap_or_default();
    assert!(last.contains("[providers.local] has no model") && last.contains(".nexo"), "{e}");
}

/// The interface opens on such a provider and names the setting, so that it can be put right there: on the locked
/// home, and with a key set as the first line of the conversation, which also names the file.
#[cfg(target_os = "linux")]
#[test]
fn a_provider_that_cannot_work_does_not_keep_the_interface_from_opening() {
    let named = "[providers.local]protocol=\"openai\"isnotonenexospeaks";
    interface_shows(BAD_PROTOCOL, &[named, "Entersetup"]);
    let keyed = BAD_PROTOCOL.replace("[ui]", "api_key_env = \"NEXO_TEST_KEY\"\n[ui]");
    interface_shows(&keyed, &[&format!("config.toml:{named}")]);
}

/// Opens the interface on a terminal of its own and waits for all of `wanted`, written without blanks.
#[cfg(target_os = "linux")]
fn interface_shows(config: &str, wanted: &[&str]) {
    use std::io::Read;
    use std::os::fd::{FromRawFd, OwnedFd};
    let d = tempfile::tempdir().unwrap();
    std::fs::write(d.path().join("config.toml"), config).unwrap();
    let (mut master, mut slave) = (0, 0);
    let size = libc::winsize { ws_row: 40, ws_col: 140, ws_xpixel: 0, ws_ypixel: 0 };
    // SAFETY: openpty fills two descriptors; the null name and termios pointers are allowed
    let opened = unsafe { libc::openpty(&mut master, &mut slave, std::ptr::null_mut(), std::ptr::null(), &size) };
    assert_eq!(opened, 0, "openpty: {}", std::io::Error::last_os_error());
    // SAFETY: both were just opened and belong to nothing else
    let (master, slave) = unsafe { (OwnedFd::from_raw_fd(master), OwnedFd::from_raw_fd(slave)) };
    let mut child = Command::new(env!("CARGO_BIN_EXE_nexo"))
        .current_dir(d.path())
        .env_clear()
        .envs([
            ("PATH", "/usr/bin:/bin"),
            ("TERM", "xterm-256color"),
            ("LANG", "C.UTF-8"),
            ("NEXO_NO_UPDATE_CHECK", "1"),
            ("NEXO_TEST_KEY", "k"),
        ])
        .env("HOME", d.path())
        .env("NEXO_CONFIG_DIR", d.path())
        .env("NEXO_DATA_DIR", d.path().join("data"))
        .env("NEXO_CACHE_DIR", d.path().join("cache"))
        .stdin(slave.try_clone().unwrap())
        .stdout(slave.try_clone().unwrap())
        .stderr(slave)
        .spawn()
        .expect("nexo runs");
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let (mut tty, mut buf) = (std::fs::File::from(master), [0u8; 4096]);
        while let Ok(n @ 1..) = tty.read(&mut buf) {
            if tx.send(buf[..n].to_vec()).is_err() {
                return;
            }
        }
    });
    // cells may come apart, with the cursor moved over blanks: compared without escapes and spaces
    let (mut seen, until) = (Vec::new(), std::time::Instant::now() + std::time::Duration::from_secs(20));
    let named = loop {
        let left = until.saturating_duration_since(std::time::Instant::now());
        let Ok(more) = rx.recv_timeout(left) else { break false };
        seen.extend(more);
        let text = String::from_utf8_lossy(&seen);
        let text: String = nexo_tui::render::wrap::strip_escapes(&text).split_whitespace().collect();
        if wanted.iter().all(|w| text.contains(w)) {
            break true;
        }
    };
    let ended = child.try_wait().unwrap();
    let _ = child.kill();
    let _ = child.wait();
    assert!(named && ended.is_none(), "exit {ended:?}: {}", String::from_utf8_lossy(&seen));
}

#[test]
fn doctor_flags_an_unknown_theme_policy_and_model() {
    let d = tempfile::tempdir().unwrap();
    let cfg = "provider = \"mock\"\nmodel = \"mock\"\n[providers.mock]\nprotocol = \"mock\"\nmodels = [\"mock\"]\n\
               [ui]\ntheme = \"nosuchtheme\"\n[context]\npolicy = \"nosuchpolicy\"\n";
    let o = nexo(d.path(), cfg, &["doctor", "--offline"]);
    let s = out(&o);
    assert!(s.contains("[ui] theme = \"nosuchtheme\"") && s.contains("accepted: auto, nexo"), "{s}");
    assert!(s.contains("[context] policy = \"nosuchpolicy\"") && s.contains("accepted: auto, plain"), "{s}");
    assert!(s.contains("config.toml"), "{s}");
    // a good setting is not flagged
    let o = nexo(d.path(), MOCK, &["doctor", "--offline"]);
    assert!(!out(&o).contains("theme =") && !out(&o).contains("policy ="), "{}", out(&o));
}

#[test]
fn doctor_says_which_chosen_provider_has_no_model() {
    let d = tempfile::tempdir().unwrap();
    let cfg =
        "provider = \"local\"\n[providers.local]\nprotocol = \"openai-chat\"\nbase_url = \"http://127.0.0.1:9/v1\"\n";
    let o = nexo(d.path(), cfg, &["doctor", "--offline"]);
    let s = out(&o);
    assert_eq!(o.status.code(), Some(1), "{s}");
    assert!(s.contains("[providers.local] has no model") && !s.contains("no provider chosen"), "{s}");
}

#[test]
fn doctor_flags_a_model_a_hosted_provider_does_not_have() {
    let d = tempfile::tempdir().unwrap();
    let cfg = "provider = \"mockhost\"\nmodel = \"nosuchmodel\"\n[providers.mockhost]\nprotocol = \"mock\"\nmodels = [\"a\", \"b\"]\n\
               base_url = \"http://127.0.0.1:9\"\napi_key_cmd = \"echo dummy\"\n";
    let o = nexo(d.path(), cfg, &["doctor", "--offline"]);
    let s = out(&o);
    assert!(s.contains("warn model") && s.contains("\"nosuchmodel\" is not in the model list of mockhost"), "{s}");
    assert!(s.contains("a, b") && s.contains("/model"), "{s}");
    assert_ne!(o.status.code(), Some(1), "a warning, not an error: {s}");
}

#[test]
fn print_mode_json_start_up_errors_are_a_result_object_on_stdout() {
    let d = tempfile::tempdir().unwrap();
    let o = nexo(d.path(), "provider = \"nosuch\"\n", &["-p", "hi", "--output-format", "json"]);
    assert_eq!(o.status.code(), Some(1));
    assert!(err(&o).contains("nosuch"), "{}", err(&o));
    let v: serde_json::Value = serde_json::from_str(out(&o).trim()).expect("a JSON object on stdout");
    assert_eq!(v["type"], "result");
    assert_eq!(v["subtype"], "error");
    assert_eq!(v["is_error"], true);
    assert_eq!(v["exit_code"], 1);
    assert!(v["error"].as_str().unwrap().contains("nosuch"), "{v}");
    // bad TOML is a start-up error too; text mode keeps stdout empty
    let o = nexo(d.path(), "provider = \"mock", &["-p", "hi", "--output-format", "stream-json"]);
    let v: serde_json::Value = serde_json::from_str(out(&o).trim()).expect("a JSON object on stdout");
    assert_eq!(v["type"], "result");
    let o = nexo(d.path(), "provider = \"nosuch\"\n", &["-p", "hi"]);
    assert!(out(&o).is_empty(), "{}", out(&o));
}

#[test]
fn export_with_no_sessions_creates_nothing() {
    let d = tempfile::tempdir().unwrap();
    let o = nexo(d.path(), MOCK, &["export"]);
    assert_eq!(o.status.code(), Some(0), "{}", err(&o));
    assert_eq!(out(&o).trim(), "no sessions yet");
    let html =
        std::fs::read_dir(d.path()).unwrap().flatten().any(|e| e.path().extension().is_some_and(|x| x == "html"));
    assert!(!html, "no file was written");
    assert!(
        !d.path().join("data/sessions").exists()
            || std::fs::read_dir(d.path().join("data/sessions")).unwrap().count() == 0
    );
}

#[test]
fn pricing_needs_no_key() {
    let d = tempfile::tempdir().unwrap();
    let o = nexo(d.path(), "", &["pricing", "anthropic/claude-sonnet-4-5"]);
    assert!(o.status.success(), "{}", err(&o));
    assert!(out(&o).contains("anthropic/claude-sonnet-4-5") && out(&o).contains("context window"), "{}", out(&o));
    let o = nexo(d.path(), "", &["pricing"]);
    assert!(o.status.success(), "{}", err(&o));
    assert!(out(&o).contains("prices"), "{}", out(&o));
}

#[test]
fn an_unreachable_provider_names_the_address_and_ollama() {
    let d = tempfile::tempdir().unwrap();
    // nothing listens on this port of the local machine
    let cfg =
        "[providers.ollama]\nprotocol = \"openai-chat\"\nbase_url = \"http://127.0.0.1:9/v1\"\nmodels = [\"m\"]\n";
    let o = nexo(d.path(), cfg, &["-p", "hi", "--provider", "ollama", "--model", "m"]);
    let e = err(&o);
    assert!(e.contains("http://127.0.0.1:9/v1") && e.contains("ollama serve"), "{e}");
    assert!(!e.contains("Could not reach the provider:"), "{e}");
}

#[test]
fn a_one_word_typo_of_a_command_is_not_sent_to_the_model() {
    let d = tempfile::tempdir().unwrap();
    let o = nexo(d.path(), MOCK, &["sesions"]);
    assert_eq!(o.status.code(), Some(2));
    assert!(err(&o).contains("did you mean `nexo sessions`"), "{}", err(&o));
    // a phrase, a plain word and a short word stay requests: they reach the (missing) terminal check
    for first in ["fix the bug", "refactor", "hi"] {
        let o = nexo(d.path(), MOCK, &[first]);
        assert!(err(&o).contains("needs a terminal"), "{first}: {}", err(&o));
    }
    // `-p` always sends
    let o = nexo(d.path(), MOCK, &["-p", "sesions"]);
    assert!(!err(&o).contains("did you mean"), "{}", err(&o));
}

#[test]
fn a_config_that_does_not_parse_is_one_line_with_the_place_and_the_key() {
    let d = tempfile::tempdir().unwrap();
    let o = nexo(d.path(), "provider = 5\n", &["-p", "hi"]);
    assert_eq!(o.status.code(), Some(1));
    let e = err(&o);
    assert_eq!(e.trim().lines().count(), 1, "{e}");
    assert!(e.contains("config.toml") && e.contains("line 1") && e.contains("`provider = 5`"), "{e}");
}

const BROKEN: &str = "provider = \"mock\"\nmodel = = \"mock\"\n";

#[test]
fn the_commands_that_need_no_config_still_run_when_the_file_cannot_be_parsed() {
    let d = tempfile::tempdir().unwrap();
    for args in [&["config", "path"][..], &["guide"], &["sessions"], &["auth", "list"]] {
        let o = nexo(d.path(), BROKEN, args);
        assert_eq!(o.status.code(), Some(0), "nexo {args:?}: {}", err(&o));
    }
    let o = nexo(d.path(), BROKEN, &["config", "path"]);
    assert!(out(&o).contains("config.toml"), "{}", out(&o));
}

#[test]
fn doctor_names_the_file_that_cannot_be_parsed_and_the_way_out() {
    let d = tempfile::tempdir().unwrap();
    let o = nexo(d.path(), BROKEN, &["doctor", "--offline"]);
    assert_eq!(o.status.code(), Some(1), "{}", err(&o));
    let s = out(&o);
    assert!(s.contains("FIX  config") && s.contains("config.toml") && s.contains("line 2"), "{s}");
    assert!(s.contains("nexo config init"), "{s}");
}

#[test]
fn a_command_that_needs_the_config_says_where_to_look_when_it_cannot_be_parsed() {
    let d = tempfile::tempdir().unwrap();
    let o = nexo(d.path(), BROKEN, &["providers"]);
    assert_eq!(o.status.code(), Some(1));
    let e = err(&o);
    assert!(e.contains("cannot parse") && e.contains("nexo doctor") && e.contains("nexo config path"), "{e}");
    assert_eq!(e.trim().lines().count(), 1, "{e}");
}

#[test]
fn doctor_points_a_broken_project_file_to_the_project_way_out() {
    let d = tempfile::tempdir().unwrap();
    let proj = d.path().join("proj");
    std::fs::create_dir_all(proj.join(".nexo")).unwrap();
    std::fs::write(proj.join(".nexo").join("config.toml"), BROKEN).unwrap();
    let o = nexo(d.path(), MOCK, &["--cwd", proj.to_str().unwrap(), "doctor", "--offline"]);
    assert_eq!(o.status.code(), Some(1), "{}", err(&o));
    let s = out(&o);
    assert!(s.contains("FIX  config") && s.contains(".nexo"), "{s}");
    assert!(s.contains("nexo config init --project"), "{s}");
}

#[test]
fn an_unreadable_administrator_policy_is_not_offered_a_way_around_it() {
    let d = tempfile::tempdir().unwrap();
    let policy = d.path().join("managed.toml");
    std::fs::write(&policy, "this is = = not toml\n").unwrap();
    let env = [("NEXO_MANAGED_FILE", policy.as_path())];
    let o = nexo_with(d.path(), MOCK, &["doctor", "--offline"], &env);
    assert_eq!(o.status.code(), Some(1), "{}", err(&o));
    let s = out(&o);
    assert!(s.contains("FIX  config") && s.contains("managed.toml") && s.contains("administrator policy"), "{s}");
    assert!(!s.contains("config init"), "{s}");
    // the commands that skip the configuration still stop on a policy that cannot be read
    for args in [&["sessions"][..], &["guide"], &["config", "path"], &["auth", "list"]] {
        let o = nexo_with(d.path(), MOCK, args, &env);
        assert_eq!(o.status.code(), Some(1), "nexo {args:?}: {}", out(&o));
        assert!(err(&o).contains("managed.toml"), "nexo {args:?}: {}", err(&o));
    }
}

#[test]
fn a_session_in_a_worktree_says_where_to_look_when_the_config_cannot_be_parsed() {
    let d = tempfile::tempdir().unwrap();
    let o = nexo(d.path(), BROKEN, &["--worktree", "-p", "hi"]);
    assert_eq!(o.status.code(), Some(1), "{}", out(&o));
    let e = err(&o);
    assert!(e.contains("cannot parse") && e.contains("nexo doctor") && e.contains("nexo config path"), "{e}");
}

#[test]
fn a_working_folder_that_does_not_exist_is_named_in_the_error() {
    let d = tempfile::tempdir().unwrap();
    let o = nexo(d.path(), MOCK, &["--cwd", "no-such-folder", "-p", "hi"]);
    assert_ne!(o.status.code(), Some(0));
    let e = err(&o);
    assert!(e.contains("cannot use --cwd no-such-folder"), "{e}");
}

#[test]
fn a_login_with_no_key_and_no_terminal_says_how_to_pass_one() {
    let d = tempfile::tempdir().unwrap();
    let o = nexo(d.path(), MOCK, &["auth", "login", "mock"]);
    assert_ne!(o.status.code(), Some(0));
    let e = err(&o);
    assert!(e.contains("no key given: pass --key K, or --key - to read it from stdin"), "{e}");
}

#[test]
fn a_session_that_cannot_be_resumed_is_said_before_the_interface_opens() {
    let d = tempfile::tempdir().unwrap();
    let o = nexo(d.path(), MOCK, &["--resume", "nope"]);
    assert_eq!(o.status.code(), Some(1), "{}", err(&o));
    assert!(err(&o).contains("no session nope") && err(&o).contains("nexo sessions"), "{}", err(&o));
    // one that another program (this test) has open
    assert!(nexo(d.path(), MOCK, &["-p", "hi"]).status.success());
    let file = std::fs::read_dir(d.path().join("sessions"))
        .or_else(|_| std::fs::read_dir(d.path().join("data/sessions")))
        .unwrap()
        .filter_map(|e| Some(e.ok()?.path()))
        .find(|p| p.extension().is_some_and(|x| x == "jsonl"))
        .unwrap();
    std::fs::write(file.with_extension("jsonl.lock"), std::process::id().to_string()).unwrap();
    let o = nexo(d.path(), MOCK, &["--continue"]);
    assert_eq!(o.status.code(), Some(1), "{}", err(&o));
    assert!(err(&o).contains("in use by another nexo"), "{}", err(&o));
    // one that holds nothing, and one whose first line is broken
    std::fs::remove_file(file.with_extension("jsonl.lock")).unwrap();
    let id = file.file_stem().unwrap().to_str().unwrap().to_string();
    for (text, said) in [("", "empty session file"), ("{\"type\":\"me", "is damaged at line 1")] {
        std::fs::write(&file, text).unwrap();
        let o = nexo(d.path(), MOCK, &["--resume", &id]);
        assert_eq!(o.status.code(), Some(1), "{}", err(&o));
        assert!(err(&o).contains(said), "{}", err(&o));
    }
}
