//! Compiler errors in a file the model just changed, reported inside the `edit` and `write` result so
//! the model does not spend a step running the build to find them. Cheap and bounded: one checker picked
//! by the project's manifest, a hard time limit, only the lines about the changed file, never an error.
//! A check that cannot start or finish says so in one line; silence means a finished check with nothing to say.
//! That includes a project whose checker is not installed and a run that failed without any diagnostic.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use crate::checkers::{program_ok, run};

/// Hard limit of the check; a slower one is stopped and the result says it did not finish.
pub const LIMIT: Duration = Duration::from_secs(20);
/// Most lines reported.
const MAX_LINES: usize = 10;
/// Most characters of those lines.
const MAX_CHARS: usize = 600;

static ENABLED: AtomicBool = AtomicBool::new(true);

/// Held by a test that runs the `edit` tool through a real check, or that turns the check off: the switch is
/// one per process, so those tests would otherwise race.
#[cfg(test)]
pub(crate) static SWITCH: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

/// Turns the check on or off for this process (`[tools] edit_diagnostics`).
pub fn set_enabled(on: bool) {
    ENABLED.store(on, Ordering::Relaxed);
}

/// Whether the project's step-level check, run after the whole step in the project folder, covers `file`:
/// it does not cover a data file (JSON, TOML, YAML, CSV) or a file outside the folder, which keep their own
/// per-edit check.
pub fn step_covers(ctx: &nexo_core::ToolContext, file: &Path) -> bool {
    ctx.post_check && file.starts_with(&ctx.cwd) && !crate::data_check::is_data(file)
}

/// The text to append to an edit or write result: empty when the file is clean, the check is off or
/// no checker applies; a check that ran out of time or could not start adds one `check:` line saying so.
pub async fn report(file: &Path) -> String {
    if !ENABLED.load(Ordering::Relaxed) {
        return String::new();
    }
    crate::lsp::warm(file);
    report_within(file, LIMIT).await
}

/// What the checkers say of `file`; they may quote its text, so its keys are masked.
pub(crate) async fn report_within(file: &Path, limit: Duration) -> String {
    nexo_core::secrets::hide(&said_within(file, limit).await).into_owned()
}

async fn said_within(file: &Path, limit: Duration) -> String {
    if crate::data_check::is_data(file) {
        return crate::data_check::report(file);
    }
    // the compiler check and a language server already running answer together; the server adds what
    // the compiler does not say (types in Python, C/C++, warnings) and waits no longer than QUICK
    let (server, compiler) = tokio::join!(crate::lsp::quick(file, crate::lsp::QUICK), found(file, limit));
    let (mut lines, failed) = match compiler {
        Some(Ok(lines)) => (lines, None),
        Some(Err(fact)) => (Vec::new(), Some(fact)),
        None => (Vec::new(), None),
    };
    for (n, text) in server.unwrap_or_default() {
        if !lines.iter().any(|l| l.contains(&format!(":{n}:")) || l.contains(&format!("({n},"))) {
            lines.push(text);
        }
    }
    // A check that did not run to the end is not a clean file: say so after whatever the server found.
    let note = failed.map(|f| format!("\ncheck: {f}")).unwrap_or_default();
    if lines.is_empty() {
        return note;
    }
    let mut out = String::from("\ndiagnostics:");
    let mut shown = 0;
    for l in lines.iter().take(MAX_LINES) {
        if shown > 0 && out.len() + l.len() > MAX_CHARS {
            break;
        }
        out.push('\n');
        out.push_str(l);
        shown += 1;
    }
    if lines.len() > shown {
        out.push_str(&format!("\n(+{} more)", lines.len() - shown));
    }
    out.push_str(&note);
    out
}

fn ancestor_with(file: &Path, name: &str) -> Option<PathBuf> {
    file.ancestors().skip(1).find(|d| d.join(name).is_file()).map(Path::to_path_buf)
}

/// The error lines about `file`; `None` when no checker applies, `Err` with the fact line (what the check
/// was and why it gave no result) when the checker could not start or did not finish within `limit`.
async fn found(file: &Path, limit: Duration) -> Option<Result<Vec<String>, String>> {
    let ext = file.extension()?.to_str()?;
    let (mut cmd, dir, errors_only, name) = match ext {
        "rs" => {
            let dir = ancestor_with(file, "Cargo.toml")?;
            if !program_ok("cargo") {
                return Some(Err(unavailable("cargo check", "cargo is not on the PATH")));
            }
            let mut c = tokio::process::Command::new("cargo");
            c.args(["check", "--message-format=short", "--quiet", "--color=never", "--all-targets"]);
            (c, dir, true, "cargo check")
        }
        "ts" | "tsx" | "mts" | "cts" => {
            let dir = ancestor_with(file, "tsconfig.json")?;
            let tsc = dir.join("node_modules").join(".bin").join(if cfg!(windows) { "tsc.cmd" } else { "tsc" });
            if !tsc.is_file() {
                return Some(Err(unavailable("tsc", "node_modules/.bin/tsc is missing")));
            }
            let mut c = tokio::process::Command::new(tsc);
            c.args(["--noEmit", "--pretty", "false", "-p"]).arg(&dir);
            (c, dir, false, "tsc")
        }
        "py" => {
            let py = ["python3", "python"].into_iter().find(|p| program_ok(p))?;
            let mut c = tokio::process::Command::new(py);
            c.args(["-m", "py_compile"]).arg(file);
            c.env("PYTHONPYCACHEPREFIX", std::env::temp_dir().join("nexo-pycache"));
            (c, file.parent()?.to_path_buf(), false, "python py_compile")
        }
        "go" => {
            let dir = ancestor_with(file, "go.mod")?;
            if !program_ok("go") {
                return Some(Err(unavailable("go vet", "go is not on the PATH")));
            }
            let rel = file.parent()?.strip_prefix(&dir).ok()?.to_string_lossy().replace('\\', "/");
            let mut c = tokio::process::Command::new("go");
            c.arg("vet").arg(if rel.is_empty() { "./".to_string() } else { format!("./{rel}") });
            (c, dir, false, "go vet")
        }
        _ => return None,
    };
    cmd.current_dir(&dir);
    let (out, err, exited_ok) = match run(cmd, limit).await {
        Ok(done) => done,
        Err(e) => return Some(Err(failure(name, &e, limit))),
    };
    let file_s = file.to_string_lossy().replace('\\', "/");
    let text = format!("{err}{out}");
    if ext == "py" {
        let lines = py_error(&text, &file_s);
        return Some(if !exited_ok && lines.is_empty() { Err(no_diagnostic(name)) } else { Ok(lines) });
    }
    let mut lines: Vec<String> = Vec::new();
    for l in text.lines().map(str::trim) {
        if (errors_only && !l.contains(": error")) || !about(l, &file_s) {
            continue;
        }
        let l = slashed(l);
        if !lines.contains(&l) {
            lines.push(l);
        }
    }
    // A run that failed without printing any positioned diagnostic (broken manifest, unfetchable dependency, bad
    // tsconfig) checked nothing; a failed run whose errors are all in other files did check this one.
    if !exited_ok && lines.is_empty() && !text.lines().any(positioned) {
        return Some(Err(no_diagnostic(name)));
    }
    // Errors only in another crate (an upstream one that failed to build) stopped cargo before this file was
    // compiled: nothing was checked, which is not a clean file.
    if ext == "rs" && !exited_ok && lines.is_empty() {
        if let Some((path, line)) = only_other_crates(&text, &dir) {
            return Some(Err(format!(
                "cargo check stopped at errors in another crate (first: {path}:{line}); this file was not checked"
            )));
        }
    }
    Some(Ok(lines))
}

/// The first positioned `error` of cargo's short output when every one of them is in a file of another crate
/// than the one in `dir`: its path (forward slashes) and line. `None` when there is none, when one is in `dir`'s
/// crate, or when the crate of one cannot be told (its path is not found), so the claim is never a guess.
fn only_other_crates(text: &str, dir: &Path) -> Option<(String, String)> {
    let mut first = None;
    for l in text.lines().map(str::trim).filter(|l| l.contains(": error") && positioned(l)) {
        let (path, n) = l.match_indices(':').find_map(|(i, _)| {
            let n = l[i + 1..].split(':').next().filter(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()))?;
            Some((l[..i].replace('\\', "/"), n))
        })?;
        let found = dir.ancestors().map(|a| a.join(&path)).find(|f| f.is_file())?;
        if ancestor_with(&found, "Cargo.toml").as_deref() == Some(dir) {
            return None;
        }
        first.get_or_insert((path, n.to_string()));
    }
    first
}

/// The fact line for a checker that gave no result: `name | did not finish in 20 s (no result)` or
/// `name | not run: cannot start it`. A limit under a second is shown in milliseconds.
fn failure(name: &str, error: &str, limit: Duration) -> String {
    if error.starts_with("cannot start") {
        return format!("{name} | not run: cannot start it");
    }
    let shown =
        if limit.as_secs() >= 1 { format!("{} s", limit.as_secs()) } else { format!("{} ms", limit.as_millis()) };
    format!("{name} | did not finish in {shown} (no result)")
}

/// The fact line for a project whose manifest asks for a checker that is not installed.
fn unavailable(name: &str, why: &str) -> String {
    format!("{name} | not run: {why}")
}

/// The fact line for a checker that exited with an error and printed no diagnostic at all.
fn no_diagnostic(name: &str) -> String {
    format!("{name} | failed without a diagnostic (no result)")
}

/// Whether `line` carries a source position: `path:LINE:` (cargo, go) or `path(LINE,` (tsc).
fn positioned(line: &str) -> bool {
    // cargo points at a manifest it cannot parse with `--> Cargo.toml:3:1`: a place in a file that was never checked
    if line.trim_start().starts_with("-->") {
        return false;
    }
    let digits = |s: &str| !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit());
    let colon = line.split(':').skip(1).any(digits);
    let paren = line.split_once('(').and_then(|(_, r)| r.split_once(',')).is_some_and(|(n, _)| digits(n));
    colon || paren
}

/// `line` with the path before the position written with forward slashes (Windows prints `src\lib.rs:2:5`).
fn slashed(line: &str) -> String {
    let colon = line.find(':').unwrap_or(0);
    let end = line.find('(').filter(|p| *p < colon).unwrap_or(colon);
    format!("{}{}", line[..end].replace('\\', "/"), &line[end..])
}

/// Whether `line` is a diagnostic about the file `file` (absolute, forward slashes):
/// `path:LINE:COL: ...` (cargo, go) or `path(LINE,COL): ...` (tsc), the path relative to the project.
fn about(line: &str, file: &str) -> bool {
    let Some(colon) = line.find(':') else { return false };
    let end = line.find('(').filter(|p| *p < colon).unwrap_or(colon);
    let path = line[..end].replace('\\', "/");
    let path = path.trim_start_matches("./");
    !path.is_empty() && (file == path || file.ends_with(&format!("/{path}")))
}

/// py_compile prints `File "path", line N`, the source, a caret and `SyntaxError: message`.
fn py_error(text: &str, file: &str) -> Vec<String> {
    let mut at = None;
    for l in text.lines().map(str::trim) {
        if let Some((path, n)) = l.strip_prefix("File \"").and_then(|r| r.split_once("\", line ")) {
            if path.replace('\\', "/") == file {
                at = Some(n.trim().to_string());
            }
        } else if let (Some(n), true) = (&at, l.contains("Error")) {
            return vec![format!("{file}:{n}: {l}")];
        }
    }
    Vec::new()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn crate_with(body: &str) -> (tempfile::TempDir, PathBuf) {
        // A name of its own: with CARGO_TARGET_DIR set (a shared build dir), crates of one name and version hash
        // alike whatever their path, so one test's check found another's build fresh and reported nothing.
        static N: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
        let n = N.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let d = tempfile::tempdir().unwrap();
        std::fs::write(
            d.path().join("Cargo.toml"),
            format!("[package]\nname = \"t{n}_{}\"\nversion = \"0.1.0\"\nedition = \"2021\"\n", std::process::id()),
        )
        .unwrap();
        std::fs::create_dir(d.path().join("src")).unwrap();
        let f = d.path().join("src/lib.rs");
        std::fs::write(&f, body).unwrap();
        (d, f)
    }

    #[tokio::test]
    async fn csv_check_reports_rows_columns_and_ragged_lines() {
        let d = tempfile::tempdir().unwrap();
        let f = d.path().join("data.csv");
        std::fs::write(&f, "id,name,qty\n1,a,2\n2,\"b, c\",3\n3,d\n4,e,5\n").unwrap();
        let r = report_within(&f, LIMIT).await;
        assert_eq!(r, "\ncheck: data.csv | 5 rows × 3 columns | ragged rows: 1 (line 4 has 2)", "{r}");
        std::fs::write(&f, "a;b\n1;2\n3;4\n").unwrap();
        assert_eq!(report_within(&f, LIMIT).await, "\ncheck: data.csv | 3 rows × 2 columns | ragged rows: 0");
        let t = d.path().join("d.tsv");
        std::fs::write(&t, "a\tb\n1\t2\n").unwrap();
        assert_eq!(report_within(&t, LIMIT).await, "\ncheck: d.tsv | 2 rows × 2 columns | ragged rows: 0");
    }

    #[tokio::test]
    async fn json_check_reports_the_first_error_with_its_line() {
        let d = tempfile::tempdir().unwrap();
        let f = d.path().join("c.json");
        std::fs::write(&f, "{\n  \"a\": 1,\n  \"b\": ,\n}\n").unwrap();
        let r = report_within(&f, LIMIT).await;
        assert!(r.starts_with("\ncheck: c.json | invalid JSON at line 3"), "{r}");
        std::fs::write(&f, "{\"a\": [1, 2]}").unwrap();
        assert_eq!(report_within(&f, LIMIT).await, "\ncheck: c.json | valid JSON");
        let t = d.path().join("c.toml");
        std::fs::write(&t, "a = 1\nb = \n").unwrap();
        assert!(report_within(&t, LIMIT).await.starts_with("\ncheck: c.toml | invalid TOML at line 2"));
        let y = d.path().join("c.yaml");
        std::fs::write(&y, "a:\n\t- b\n").unwrap();
        assert!(report_within(&y, LIMIT).await.starts_with("\ncheck: c.yaml | invalid YAML at line 2"));
    }

    #[test]
    fn a_windows_path_is_reported_with_forward_slashes() {
        assert_eq!(slashed("src\\a\\lib.rs:2:5: error[E0308]: x\\y"), "src/a/lib.rs:2:5: error[E0308]: x\\y");
        assert_eq!(slashed("src\\a.ts(3,4): error TS1: m"), "src/a.ts(3,4): error TS1: m");
        assert_eq!(slashed("no position"), "no position");
    }

    #[tokio::test]
    async fn a_key_the_compiler_quotes_is_hidden() {
        if !program_ok("cargo") {
            return;
        }
        nexo_core::secrets::on_for_tests();
        let key = format!("gh{}{}", "p_", "a7Kd9Qx2Lm4Zr8Tb6Wn3".repeat(2));
        let (_d, f) = crate_with(&format!("compile_error!(\"{key} is not valid\");\n"));
        let r = report_within(&f, Duration::from_secs(120)).await;
        assert!(r.contains("is not valid") && r.contains("[hidden:github-") && !r.contains(&key), "{r}");
    }

    #[tokio::test]
    async fn a_type_error_is_reported_and_a_clean_file_is_not() {
        if !program_ok("cargo") {
            return;
        }
        let (_d, f) = crate_with("pub fn a() -> u32 {\n    \"no\"\n}\n");
        let r = report_within(&f, Duration::from_secs(120)).await;
        assert!(r.starts_with("\ndiagnostics:\n") && r.contains("src/lib.rs:2:") && r.contains("error"), "{r}");
        std::fs::write(&f, "pub fn a() -> u32 {\n    1\n}\n").unwrap();
        assert_eq!(report_within(&f, Duration::from_secs(120)).await, "");
    }

    #[tokio::test]
    async fn the_edit_tool_carries_it_and_the_switch_turns_it_off() {
        if !program_ok("cargo") {
            return;
        }
        use nexo_core::{Tool, ToolContext};
        let _on = SWITCH.lock().await;
        let (d, f) = crate_with("pub fn a() -> u32 {\n    1\n}\n");
        // The first check of a new crate builds it from nothing, which a loaded machine (a full gate) can stretch past
        // LIMIT; build it once with room to spare, so the edit's own check is the quick one a real session gets.
        assert_eq!(report_within(&f, Duration::from_secs(120)).await, "");
        let c = ToolContext::new(d.path().to_path_buf());
        let args = serde_json::json!({"path": "src/lib.rs", "old_string": "    1", "new_string": "    \"no\""});
        let out = crate::edit::Edit.run(args.clone(), &c).await;
        assert!(!out.is_error && out.content.contains("\ndiagnostics:\n"), "{}", out.content);
        set_enabled(false);
        let back = serde_json::json!({"path": "src/lib.rs", "old_string": "    \"no\"", "new_string": "    2"});
        let _ = crate::edit::Edit.run(back, &c).await;
        let again = serde_json::json!({"path": "src/lib.rs", "old_string": "    2", "new_string": "    \"no\""});
        let out = crate::edit::Edit.run(again, &c).await;
        set_enabled(true);
        assert!(!out.is_error && !out.content.contains("diagnostics:"), "{}", out.content);
    }

    #[tokio::test]
    async fn a_symbol_edit_gets_the_same_check() {
        if !program_ok("cargo") {
            return;
        }
        use nexo_core::{Tool, ToolContext};
        let _on = SWITCH.lock().await;
        let (d, f) = crate_with("pub fn a() -> u32 {\n    1\n}\n");
        assert_eq!(report_within(&f, Duration::from_secs(120)).await, "");
        let c = ToolContext::new(d.path().to_path_buf());
        let args = serde_json::json!({"path": "src/lib.rs", "symbol": "a", "new_string": "pub fn a() -> u32 {\n    \"no\"\n}"});
        let out = crate::edit::Edit.run(args, &c).await;
        assert!(!out.is_error && out.content.contains("\ndiagnostics:\n"), "{}", out.content);
    }

    #[tokio::test]
    async fn a_check_that_runs_out_of_time_names_the_check_and_the_limit() {
        if !program_ok("cargo") {
            return;
        }
        let (_d, f) = crate_with("pub fn a() -> u32 {\n    \"no\"\n}\n");
        let r = report_within(&f, Duration::from_millis(1)).await;
        assert_eq!(r, "\ncheck: cargo check | did not finish in 1 ms (no result)", "{r}");
    }

    #[test]
    fn a_checker_that_cannot_start_is_named_as_not_run() {
        let e = "cannot start the checker: No such file or directory";
        assert_eq!(failure("tsc", e, LIMIT), "tsc | not run: cannot start it");
        let e = "the checker did not finish in 20 s";
        assert_eq!(failure("go vet", e, LIMIT), "go vet | did not finish in 20 s (no result)");
    }

    #[tokio::test]
    async fn a_run_that_fails_without_a_diagnostic_is_not_a_clean_file() {
        if !program_ok("cargo") {
            return;
        }
        let (d, f) = crate_with("pub fn a() -> u32 {\n    1\n}\n");
        std::fs::write(d.path().join("Cargo.toml"), "[package]\nname = \"t\"\nversion = \n").unwrap();
        let r = report_within(&f, Duration::from_secs(120)).await;
        assert_eq!(r, "\ncheck: cargo check | failed without a diagnostic (no result)", "{r}");
    }

    #[tokio::test]
    async fn a_project_without_its_checker_says_it_was_not_run() {
        let d = tempfile::tempdir().unwrap();
        std::fs::write(d.path().join("tsconfig.json"), "{}").unwrap();
        let f = d.path().join("a.ts");
        std::fs::write(&f, "export const a: number = \"x\";\n").unwrap();
        let r = report_within(&f, LIMIT).await;
        assert_eq!(r, "\ncheck: tsc | not run: node_modules/.bin/tsc is missing", "{r}");
    }

    #[test]
    fn only_a_line_with_a_source_position_counts_as_a_diagnostic() {
        assert!(positioned("src/lib.rs:2:5: error[E0308]: mismatched types"));
        assert!(positioned("a.ts(3,4): error TS1: m"));
        assert!(!positioned("error: failed to parse manifest at `/p/Cargo.toml`"));
        assert!(!positioned("  --> Cargo.toml:3:11"));
        assert!(!positioned("error TS5058: The specified path does not exist"));
    }

    #[tokio::test]
    async fn no_manifest_no_check() {
        let d = tempfile::tempdir().unwrap();
        let f = d.path().join("a.rs");
        std::fs::write(&f, "fn a() -> u32 { \"x\" }").unwrap();
        assert_eq!(report_within(&f, LIMIT).await, "");
    }

    #[test]
    fn python_syntax_error_names_line_and_message() {
        let t = "  File \"/p/a.py\", line 2\n    x = = 1\n        ^\nSyntaxError: invalid syntax\n";
        assert_eq!(py_error(t, "/p/a.py"), vec!["/p/a.py:2: SyntaxError: invalid syntax".to_string()]);
        assert!(py_error(t, "/p/b.py").is_empty());
    }

    #[test]
    fn only_lines_about_the_file_match() {
        let f = "/p/crate/src/lib.rs";
        assert!(about("src/lib.rs:2:5: error[E0308]: mismatched types", f));
        assert!(!about("src/other.rs:2:5: error: x", f));
        assert!(!about("xsrc/lib.rs:2:5: error: x", f));
        assert!(about("src/lib.ts(3,5): error TS1: x", "/p/src/lib.ts"));
        assert!(about("./main.go:3:5: undefined: x", "/p/main.go"));
        assert!(!about("error: could not compile `t`", f));
    }

    #[tokio::test]
    async fn a_broken_upstream_crate_is_named_and_this_file_is_said_unchecked() {
        if !program_ok("cargo") {
            return;
        }
        static N: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
        let n = N.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let (a, b) = (format!("ua{n}_{}", std::process::id()), format!("ub{n}_{}", std::process::id()));
        let d = tempfile::tempdir().unwrap();
        let root = d.path();
        std::fs::write(root.join("Cargo.toml"), "[workspace]\nmembers = [\"a\", \"b\"]\nresolver = \"2\"\n").unwrap();
        let member = |dir: &str, name: &str, deps: &str, body: &str| {
            std::fs::create_dir_all(root.join(dir).join("src")).unwrap();
            let manifest = format!(
                "[package]\nname = \"{name}\"\nversion = \"0.1.0\"\nedition = \"2021\"\n\n[dependencies]\n{deps}"
            );
            std::fs::write(root.join(dir).join("Cargo.toml"), manifest).unwrap();
            std::fs::write(root.join(dir).join("src/lib.rs"), body).unwrap();
        };
        member("a", &a, "", "pub fn f() -> u32 {\n    \"no\"\n}\n");
        member("b", &b, &format!("{a} = {{ path = \"../a\" }}\n"), "pub fn g() {}\n");
        let r = report_within(&root.join("b/src/lib.rs"), Duration::from_secs(120)).await;
        assert!(r.starts_with("\ncheck: cargo check stopped at errors in another crate (first: a/src/lib.rs:2"), "{r}");
        assert!(r.ends_with("); this file was not checked"), "{r}");
        // an error in the checked file's own crate is reported as a diagnostic, not as a stop
        std::fs::write(root.join("a/src/lib.rs"), "pub fn f() -> u32 {\n    1\n}\n").unwrap();
        std::fs::write(root.join("b/src/lib.rs"), "pub fn g() -> u32 {\n    \"no\"\n}\n").unwrap();
        let r = report_within(&root.join("b/src/lib.rs"), Duration::from_secs(120)).await;
        assert!(r.starts_with("\ndiagnostics:\n") && !r.contains("another crate"), "{r}");
    }

    #[tokio::test]
    async fn a_multi_file_edit_checks_each_file_after_all_were_written() {
        if !program_ok("cargo") {
            return;
        }
        use nexo_core::{Tool, ToolContext};
        let _on = SWITCH.lock().await;
        let (d, f) = crate_with("mod a;\nmod b;\n");
        std::fs::write(d.path().join("src/a.rs"), "pub fn x() {}\n").unwrap();
        std::fs::write(d.path().join("src/b.rs"), "pub fn y() {}\n").unwrap();
        // build it once with room to spare, so the edit's own checks are the quick ones a real session gets
        assert_eq!(report_within(&f, Duration::from_secs(120)).await, "");
        let c = ToolContext::new(d.path().to_path_buf());
        let args = serde_json::json!({"files": [
            {"path": "src/a.rs", "edits": [{"old_string": "pub fn x() {}", "new_string": "pub fn x() {\n    crate::b::new_fn();\n}"}]},
            {"path": "src/b.rs", "edits": [{"old_string": "pub fn y() {}", "new_string": "pub fn y() {}\npub fn new_fn() {}"}]}
        ]});
        let out = crate::edit::Edit.run(args, &c).await;
        assert!(!out.is_error && out.content.starts_with("edited 2 files: src/a.rs, src/b.rs\n"), "{}", out.content);
        assert!(!out.content.contains("E0425"), "{}", out.content);
    }
}
