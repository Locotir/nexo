//! Source-level filtering for verbose test and build runner output in `bash`.
//!
//! Recognises common build/test runners (`cargo test/build/check/clippy`, `go test/build`,
//! `npm/pnpm/yarn/bun test`, `vitest`, `jest`, `pytest`, `tsc`), collapses noisy passing/compiling
//! progress lines into a count, and preserves every failure, panic, diagnostic, traceback, and
//! summary line verbatim. The raw output stays on disk in the session log file.

/// Result of filtering a noisy test or build output.
#[derive(Debug, PartialEq, Eq)]
pub(super) struct Filtered {
    pub(super) text: String,
    pub(super) total_lines: usize,
    pub(super) kept_lines: usize,
    pub(super) omitted_lines: usize,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Runner {
    CargoTest,
    CargoBuild,
    GoTest,
    Pytest,
    JsTest,
    Tsc,
}

/// Minimum output length and minimum dropped noise before filtering kicks in.
const MIN_TOTAL_LINES: usize = 25;
const MIN_OMITTED_LINES: usize = 10;

/// Filter `output` if `command` invokes a recognised noisy test or build runner and filtering
/// eliminates meaningful noise. Returns `None` when the command is unrecognised or output is short.
pub(super) fn filter_output(command: &str, output: &str) -> Option<Filtered> {
    let runner = detect_runner(command)?;
    let lines: Vec<&str> = output.lines().collect();
    if lines.len() < MIN_TOTAL_LINES {
        return None;
    }
    let out_lines = match runner {
        Runner::CargoTest => filter_cargo_test(&lines),
        Runner::CargoBuild => filter_cargo_build(&lines),
        Runner::GoTest => filter_go_test(&lines),
        Runner::Pytest => filter_pytest(&lines),
        Runner::JsTest => filter_js_test(&lines),
        Runner::Tsc => filter_tsc(&lines),
    };
    let kept = out_lines.len();
    let total = lines.len();
    let omitted = total.saturating_sub(kept);
    if omitted < MIN_OMITTED_LINES || kept == 0 {
        return None;
    }
    let mut text = out_lines.join("\n");
    if output.ends_with('\n') {
        text.push('\n');
    }
    Some(Filtered { text, total_lines: total, kept_lines: kept, omitted_lines: omitted })
}

fn detect_runner(command: &str) -> Option<Runner> {
    // Inspect the last segment in a `&&` / `;` chain (typical `cd repo && cargo test ...`),
    // falling back to scanning earlier segments if the final one is a trailing check.
    for seg in command.rsplit([';', '\n']).flat_map(|s| s.rsplit("&&")) {
        // Never filter when the caller explicitly pipes/redirects into grep/tail/head/awk/jq.
        if seg.contains('|') {
            continue;
        }
        if let Some(r) = detect_segment(seg) {
            return Some(r);
        }
    }
    None
}

fn detect_segment(seg: &str) -> Option<Runner> {
    let mut words = seg.split_whitespace().peekable();
    while let Some(&w) = words.peek() {
        if w.contains('=') && !w.starts_with('-') {
            words.next();
            continue;
        }
        match w {
            "env" | "time" | "command" | "npx" | "bunx" => {
                words.next();
            }
            "nice" | "ionice" => {
                words.next();
                while let Some(&f) = words.peek() {
                    if f.starts_with('-') {
                        words.next();
                        if matches!(f, "-n" | "-c") {
                            words.next();
                        }
                    } else {
                        break;
                    }
                }
            }
            "uv" | "poetry" => {
                words.next();
                if words.peek().copied() == Some("run") {
                    words.next();
                }
            }
            _ => break,
        }
    }
    let first = words.next()?;
    let bin = first.rsplit(['/', '\\']).next().unwrap_or(first).strip_suffix(".exe").unwrap_or(first);
    let second = words.next().unwrap_or("");
    let third = words.next().unwrap_or("");
    match bin {
        "cargo" => match second {
            "test" | "nextest" => Some(Runner::CargoTest),
            "build" | "check" | "clippy" | "doc" => Some(Runner::CargoBuild),
            _ => None,
        },
        "go" => match second {
            "test" => Some(Runner::GoTest),
            _ => None,
        },
        "pytest" | "py.test" => Some(Runner::Pytest),
        "python" | "python3" if second == "-m" && matches!(third, "pytest" | "unittest") => Some(Runner::Pytest),
        "npm" | "pnpm" | "yarn" | "bun" => match (second, third) {
            ("test", _) | ("run", "test") | ("t", _) => Some(Runner::JsTest),
            ("run", "typecheck" | "tsc") => Some(Runner::Tsc),
            _ => None,
        },
        "vitest" | "jest" | "mocha" => Some(Runner::JsTest),
        "tsc" => Some(Runner::Tsc),
        _ => None,
    }
}

fn is_cargo_progress(trimmed: &str) -> bool {
    trimmed.starts_with("Compiling ")
        || trimmed.starts_with("Downloading ")
        || trimmed.starts_with("Downloaded ")
        || trimmed.starts_with("Updating ")
        || trimmed.starts_with("Fresh ")
        || trimmed.starts_with("Checking ")
        || trimmed.starts_with("Locking ")
        || trimmed.starts_with("Blocking waiting for file lock")
        || trimmed.starts_with("Documenting ")
}

fn filter_cargo_test(lines: &[&str]) -> Vec<String> {
    let mut out = Vec::new();
    let mut in_failures = false;
    let mut progress_count = 0usize;
    let mut passed_count = 0usize;
    let mut ignored_count = 0usize;

    let flush_counts = |out: &mut Vec<String>, prog: &mut usize, pass: &mut usize, ign: &mut usize| {
        if *prog > 0 {
            out.push(format!("[{prog} compiling/progress lines omitted]", prog = *prog));
            *prog = 0;
        }
        if *pass > 0 || *ign > 0 {
            let mut parts = Vec::new();
            if *pass > 0 {
                parts.push(format!("{} passed", *pass));
            }
            if *ign > 0 {
                parts.push(format!("{} ignored", *ign));
            }
            out.push(format!("[omitted {} passing/ignored test lines]", parts.join(", ")));
            *pass = 0;
            *ign = 0;
        }
    };

    for &line in lines {
        let t = line.trim();
        if t == "failures:" {
            flush_counts(&mut out, &mut progress_count, &mut passed_count, &mut ignored_count);
            in_failures = true;
            out.push(line.to_string());
            continue;
        }
        if t.starts_with("test result:") {
            flush_counts(&mut out, &mut progress_count, &mut passed_count, &mut ignored_count);
            in_failures = false;
            out.push(line.to_string());
            continue;
        }
        if in_failures {
            out.push(line.to_string());
            continue;
        }
        if is_cargo_progress(t) {
            progress_count += 1;
            continue;
        }
        if t.starts_with("test ") && t.ends_with(" ... ok") {
            passed_count += 1;
            continue;
        }
        if t.starts_with("test ") && (t.ends_with(" ... ignored") || t.contains(" ... ignored,")) {
            ignored_count += 1;
            continue;
        }
        // nextest passing lines: `PASS [   0.012s] crate::test_name`
        if t.starts_with("PASS [") {
            passed_count += 1;
            continue;
        }
        // Drop bare empty lines sandwiched between omitted runs.
        if t.is_empty() && (progress_count > 0 || passed_count > 0 || ignored_count > 0) {
            continue;
        }
        flush_counts(&mut out, &mut progress_count, &mut passed_count, &mut ignored_count);
        out.push(line.to_string());
    }
    flush_counts(&mut out, &mut progress_count, &mut passed_count, &mut ignored_count);
    out
}

fn filter_cargo_build(lines: &[&str]) -> Vec<String> {
    let mut out = Vec::new();
    let mut progress_count = 0usize;
    for &line in lines {
        let t = line.trim();
        if is_cargo_progress(t) {
            progress_count += 1;
            continue;
        }
        if progress_count > 0 {
            out.push(format!("[{progress_count} compiling/progress lines omitted]"));
            progress_count = 0;
        }
        out.push(line.to_string());
    }
    if progress_count > 0 {
        out.push(format!("[{progress_count} compiling/progress lines omitted]"));
    }
    out
}

fn filter_go_test(lines: &[&str]) -> Vec<String> {
    let mut out = Vec::new();
    let mut pass_noise = 0usize;
    let flush = |out: &mut Vec<String>, n: &mut usize| {
        if *n > 0 {
            out.push(format!("[{} verbose RUN/PASS lines omitted]", *n));
            *n = 0;
        }
    };
    for &line in lines {
        let t = line.trim();
        if t.starts_with("=== RUN ")
            || t.starts_with("=== PAUSE ")
            || t.starts_with("=== CONT ")
            || t.starts_with("--- PASS:")
        {
            pass_noise += 1;
            continue;
        }
        flush(&mut out, &mut pass_noise);
        out.push(line.to_string());
    }
    flush(&mut out, &mut pass_noise);
    out
}

fn filter_pytest(lines: &[&str]) -> Vec<String> {
    let mut out = Vec::new();
    let mut in_failure_section = false;
    let mut pass_count = 0usize;
    let flush = |out: &mut Vec<String>, n: &mut usize| {
        if *n > 0 {
            out.push(format!("[{} passed/collecting lines omitted]", *n));
            *n = 0;
        }
    };
    for &line in lines {
        let t = line.trim();
        if (t.starts_with("===")
            && (t.contains("FAILURES") || t.contains("ERRORS") || t.contains("short test summary")))
            || t.starts_with("___")
        {
            flush(&mut out, &mut pass_count);
            in_failure_section = true;
            out.push(line.to_string());
            continue;
        }
        if in_failure_section {
            out.push(line.to_string());
            continue;
        }
        if t.contains(" PASSED") || t.contains(" SKIPPED") || t.contains(" XFAIL") || t.starts_with("collecting ") {
            pass_count += 1;
            continue;
        }
        flush(&mut out, &mut pass_count);
        out.push(line.to_string());
    }
    flush(&mut out, &mut pass_count);
    out
}

fn filter_js_test(lines: &[&str]) -> Vec<String> {
    let mut out = Vec::new();
    let mut pass_count = 0usize;
    let flush = |out: &mut Vec<String>, n: &mut usize| {
        if *n > 0 {
            out.push(format!("[{} passing test lines omitted]", *n));
            *n = 0;
        }
    };
    for &line in lines {
        let t = line.trim();
        if t.starts_with("✓ ") || t.starts_with("✔ ") || t.starts_with("PASS ") || t.starts_with("ok ") {
            pass_count += 1;
            continue;
        }
        flush(&mut out, &mut pass_count);
        out.push(line.to_string());
    }
    flush(&mut out, &mut pass_count);
    out
}

fn filter_tsc(lines: &[&str]) -> Vec<String> {
    // Keep all errors/diagnostics/summary lines; collapse identical repeated error codes past 3 occurrences.
    let mut out = Vec::new();
    let mut code_counts: std::collections::HashMap<String, usize> = std::collections::HashMap::new();
    let mut skipped_dups = 0usize;
    for &line in lines {
        if let Some(idx) = line.find("error TS") {
            let code: String = line[idx..].chars().take_while(|c| !c.is_whitespace() && *c != ':').collect();
            let entry = code_counts.entry(code).or_insert(0);
            *entry += 1;
            if *entry > 5 {
                skipped_dups += 1;
                continue;
            }
        }
        out.push(line.to_string());
    }
    if skipped_dups > 0 {
        out.push(format!("[{skipped_dups} repeated TS error lines omitted (first 5 of each code kept)]"));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cargo_test_drops_passing_lines_and_keeps_failures_and_summary() {
        let mut s = String::new();
        for i in 0..12 {
            s.push_str(&format!("   Compiling crate_{i} v0.1.0\n"));
        }
        s.push_str("    Finished `test` profile\nrunning 32 tests\n");
        for i in 0..30 {
            s.push_str(&format!("test mod::case_{i} ... ok\n"));
        }
        s.push_str("test mod::broken ... FAILED\n\nfailures:\n\n---- mod::broken stdout ----\nassertion failed: 1 == 2\n\nfailures:\n    mod::broken\n\ntest result: FAILED. 30 passed; 1 failed; 0 ignored\n");
        let f = filter_output("cd repo && cargo test --offline", &s).expect("should filter");
        assert!(f.omitted_lines >= 40, "{f:?}");
        assert!(f.text.contains("test mod::broken ... FAILED"));
        assert!(f.text.contains("assertion failed: 1 == 2"));
        assert!(f.text.contains("test result: FAILED. 30 passed; 1 failed; 0 ignored"));
        assert!(!f.text.contains("case_15 ... ok"));
        assert!(f.text.contains("[12 compiling/progress lines omitted]"));
    }

    #[test]
    fn go_test_and_pytest_and_jest_filter_passing_noise() {
        let mut go = String::new();
        for i in 0..20 {
            go.push_str(&format!("=== RUN   TestCase{i}\n--- PASS: TestCase{i} (0.00s)\n"));
        }
        go.push_str("=== RUN   TestFail\n--- FAIL: TestFail (0.01s)\n    main_test.go:12: boom\nFAIL\tpkg\t0.1s\n");
        let fg = filter_output("go test -v ./...", &go).expect("go filter");
        assert!(fg.text.contains("main_test.go:12: boom") && !fg.text.contains("TestCase10"));

        let mut py = String::new();
        for i in 0..30 {
            py.push_str(&format!("tests/test_a.py::test_{i} PASSED [ 50%]\n"));
        }
        py.push_str("tests/test_a.py::test_bad FAILED\n=== 1 failed, 30 passed in 0.4s ===\n");
        let fp = filter_output("pytest -v", &py).expect("pytest filter");
        assert!(fp.text.contains("test_bad FAILED") && fp.text.contains("1 failed, 30 passed"));

        let mut js = String::new();
        for i in 0..30 {
            js.push_str(&format!("  ✓ handles case {i} (2 ms)\n"));
        }
        js.push_str("  ✕ fails case bad\nTests: 1 failed, 30 passed, 31 total\n");
        let fj = filter_output("npm test", &js).expect("js filter");
        assert!(fj.text.contains("fails case bad") && !fj.text.contains("handles case 15"));
    }

    #[test]
    fn short_or_piped_or_unrecognised_commands_stay_untouched() {
        let short = "running 2 tests\ntest a ... ok\ntest b ... ok\ntest result: ok. 2 passed\n";
        assert!(filter_output("cargo test", short).is_none());
        let piped: String = (0..40).map(|i| format!("test t_{i} ... ok\n")).collect();
        assert!(filter_output("cargo test | grep t_5", &piped).is_none());
        assert!(filter_output("ls -la", &piped).is_none());
    }
}
