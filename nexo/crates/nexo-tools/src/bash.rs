//! `bash`: a shell command in the working directory.

use std::collections::VecDeque;
use std::process::Stdio;
use std::time::Duration;

use async_trait::async_trait;
use nexo_core::{Compact, Tool, ToolContext, ToolDisplay, ToolKind, ToolOutput, ToolSpec};
use serde_json::{json, Value};
use tokio::io::{AsyncBufReadExt, BufReader};
use tokio::sync::mpsc;

use nexo_core::jobs::JobKind;
use tokio_util::sync::CancellationToken;

use crate::util::{bool_arg, cap_text, int_arg, one_line, str_arg};

pub const DEFAULT_TIMEOUT_S: u64 = 120;
pub const MAX_TIMEOUT_S: u64 = 600;
/// Characters of output kept (head and tail).
pub const MAX_OUTPUT_CHARS: usize = 30_000;

pub struct Bash;

#[async_trait]
impl Tool for Bash {
    fn name(&self) -> &str {
        "bash"
    }

    fn spec(&self) -> ToolSpec {
        ToolSpec {
            name: "bash".into(),
            description: format!(
                "Run ({}) in the working directory; returns stdout/stderr interleaved and exit code. \
                 Killed after `timeout` seconds (default 120, max 600). Long output keeps head, tail and selected diagnostics; \
                 long foreground logs may be saved in $NEXO_TMP (max 8 MiB per command). \
                 `background: true`: job id returned, completion notified; `jobs` reads or stops it. \
                 Jobs end with the session; `detach: true` keeps a service running. Session scratch: $NEXO_TMP.",
                match nexo_core::shell::shell().kind {
                    "powershell" => "Windows PowerShell: write PowerShell, not sh",
                    "bash" => "Git Bash on Windows: POSIX shell, C:/... paths work",
                    _ => "`sh -c`",
                }
            ),
            parameters: json!({
                "type": "object",
                "properties": {
                    "command": {"type": "string"},
                    "timeout": {"type": "integer", "minimum": 1, "maximum": 600},
                    "description": {"type": "string", "description": "Few English words: what it does, shown live."},
                    "wait_until": {"type": "string", "description": "Poll condition for `timeout` before running."},
                    "background": {"type": "boolean"},
                    "detach": {"type": "boolean", "description": "With `background`: outlives nexo, logs to a file; stop it by pid."},
                    "unsandboxed": {"type": "boolean", "description": "After OS sandbox blocks a command, ask to run outside it."}
                },
                "required": ["command"]
            }),
        }
    }

    fn compact(&self) -> Option<Compact<'_>> {
        Some(Compact {
            description: "Run a shell command in the working directory; returns output and exit code. `background: true` makes it a job (see `jobs`).",
            params: &[
                ("timeout", "Seconds, default 120, max 600"),
                ("wait_until", "Shell condition polled before running"),
                ("detach", "With `background`: outlives nexo"),
                ("unsandboxed", "Rerun outside the sandbox"),
            ],
        })
    }

    fn kind(&self) -> ToolKind {
        ToolKind::Exec
    }

    fn call_kind(&self, args: &Value) -> ToolKind {
        let plain = !bool_arg(args, "background") && !bool_arg(args, "detach") && !bool_arg(args, "unsandboxed");
        match str_arg(args, "command") {
            Some(c) if plain && only_looks(c) => ToolKind::Read,
            _ => ToolKind::Exec,
        }
    }

    fn sandbox_holds(&self, args: &Value, sandbox: &nexo_core::sandbox::SandboxSettings) -> bool {
        // a detached command outlives nexo even in the sandbox: it is asked about
        !bool_arg(args, "unsandboxed") && !bool_arg(args, "detach") && crate::sandbox::holds(sandbox)
    }

    fn sandbox_status(&self, sandbox: &nexo_core::sandbox::SandboxSettings) -> Option<(String, bool)> {
        let works = !sandbox.mode.is_on() || crate::sandbox::holds(sandbox);
        Some((crate::sandbox::describe(sandbox), works))
    }

    fn summary(&self, args: &Value) -> String {
        match str_arg(args, "command") {
            Some(c) => format!("bash: {}", one_line(c, 2000)),
            None => "bash (no command)".into(),
        }
    }

    async fn run(&self, args: Value, ctx: &ToolContext) -> ToolOutput {
        let Some(command) = str_arg(&args, "command") else {
            return ToolOutput::error("bash: `command` is required");
        };
        let sandbox = if bool_arg(&args, "unsandboxed") { Default::default() } else { ctx.sandbox.clone() };
        if bool_arg(&args, "detach") {
            if !bool_arg(&args, "background") {
                return ToolOutput::error("bash: `detach` needs `background: true`");
            }
            return detached(command, ctx, &sandbox);
        }
        if bool_arg(&args, "background") {
            return background(command, ctx, sandbox);
        }
        if let Some(refusal) = blind_sleep(command) {
            return ToolOutput::error(refusal);
        }
        let timeout =
            Duration::from_secs(int_arg(&args, "timeout").unwrap_or(DEFAULT_TIMEOUT_S).clamp(1, MAX_TIMEOUT_S));
        if let Some(cond) = str_arg(&args, "wait_until") {
            if let Some(stop) = wait_until(cond, timeout, ctx, &sandbox).await {
                return stop;
            }
        }
        let mut output = Capture::new();
        let tmp = tmp_dir(&ctx.session_id);
        let guard = crate::guarded::before(&sandbox, &ctx.cwd);
        let log_dir = tmp.join(".bash-logs");
        let log_path = log_dir.join(format!("bash-{}.log", uuid::Uuid::new_v4()));
        // Only save logs where we can explicitly guarantee private file permissions.
        // The session keeps at most `LOG_BUDGET_BYTES` of logs; each log being written is counted at its full
        // size, so concurrent commands keep their room. Existing logs stay available.
        #[cfg(unix)]
        let log_result = open_log(&log_dir, &log_path);
        #[cfg(not(unix))]
        let log_result: std::io::Result<(std::fs::File, ())> = Err(std::io::Error::new(
            std::io::ErrorKind::Unsupported,
            "private log permissions unavailable on this platform",
        ));
        // the slot lives to the end of the call: the log is counted at its real size once the command is over
        let (log, log_error, _slot) = match log_result {
            Ok((file, slot)) => (
                Some(std::sync::Arc::new(std::sync::Mutex::new(Ok(LogFile { file, written: 0, truncated: false })))),
                None,
                Some(slot),
            ),
            Err(e) => (None, Some(e.to_string()), None),
        };
        let (end, held) = run_command_logged(
            command,
            &ctx.cwd,
            &sandbox,
            Some(timeout),
            &ctx.cancel,
            Some(&tmp),
            |l| {
                ctx.report(l);
                output.push(l);
            },
            log.clone(),
        )
        .await;
        // the shell is gone but something it started holds its output: that is a job from now on
        let held = held.map(|h| hold_as_job(command, ctx, h));
        let truncated = output.truncated();
        let highlights = output.highlights();
        let not_found = output.not_found();
        let tool_note = tool_not_a_command(&not_found, &ctx.tool_names);
        let missing = if matches!(end, End::Exited(0)) { not_found } else { Vec::new() };
        let outcome = Outcome { output: output.text(), end };
        let filtered = if ctx.filter_test_output && !outcome.output.trim().is_empty() {
            filter::filter_output(command, &outcome.output)
        } else {
            None
        };
        let keep_log = truncated || filtered.is_some();
        let mut content = if outcome.output.trim().is_empty() {
            "(no output)".to_string()
        } else {
            let source = filtered.as_ref().map_or(outcome.output.as_str(), |f| f.text.as_str());
            // held to what the window leaves of a request, and said so
            let cap = ctx.cap(MAX_OUTPUT_CHARS);
            let mut text = cap_text(source, cap);
            let rest = "run it again with `head`, `tail` or `grep` for a part of the output";
            if let Some(fact) = ctx.cut_fact(MAX_OUTPUT_CHARS, cap, source.chars().count(), rest) {
                text.push_str(&format!("\n[{fact}]"));
            }
            if let Some(f) = &filtered {
                text.push_str(&format!(
                    "\n[filtered test/build output: kept {} of {} lines ({} noise lines omitted)]",
                    f.kept_lines, f.total_lines, f.omitted_lines
                ));
            }
            text
        };
        if keep_log {
            if truncated {
                content.push_str(&highlights);
            }
            let error = log_error.or_else(|| {
                log.as_ref().and_then(|l| l.lock().unwrap_or_else(|e| e.into_inner()).as_ref().err().cloned())
            });
            if let Some(error) = error {
                content.push_str(&format!("\n[full output log unavailable: {error}]"));
                let _ = std::fs::remove_file(&log_path);
            } else {
                let limited = log.as_ref().is_some_and(|l| {
                    l.lock().unwrap_or_else(|e| e.into_inner()).as_ref().is_ok_and(|state| state.truncated)
                });
                if limited {
                    content.push_str(&format!(
                        "\n[captured output log truncated at {MAX_LOG_BYTES} bytes: {}; removed when the session ends]",
                        log_path.display()
                    ));
                } else {
                    content.push_str(&format!(
                        "\n[full captured output: {}; removed when the session ends]",
                        log_path.display()
                    ));
                }
            }
        } else {
            drop(log);
            let _ = std::fs::remove_file(&log_path);
        }
        let is_error = match outcome.end {
            End::Exited(0) => false,
            // a command that ran to the end and answered with a code (`cmp`, `grep`, `diff`, `test`, a test
            // runner) did not fail: the code is shown, and the model judges by it and the output. Not found
            // (127), not runnable (126) and a signal's code are failures.
            End::Exited(code) => {
                content.push_str(&format!("\n\n[exit code {code}]"));
                nexo_core::shell::exit_is_failure(code)
            }
            End::Signalled(n) => {
                content.push_str(&format!("\n\n[{}]", signal_words(n)));
                true
            }
            End::TimedOut => {
                content.push_str(&format!("\n\n[killed: timed out after {} s]", timeout.as_secs()));
                true
            }
            End::Cancelled => {
                content.push_str("\n\n[cancelled]");
                true
            }
            End::Lost(ref e) => {
                content.push_str(&format!(
                    "\n\n[the command started, but waiting for it failed: {e}; its exit status is not known]"
                ));
                true
            }
            End::Failed(ref e) => {
                content = match no_cwd(&ctx.cwd) {
                    Some(missing) => format!("bash: {missing}; the command did not run"),
                    None => format!("{}: cannot run the command: {e}", nexo_core::shell::shell().label()),
                };
                true
            }
        };
        if let Some((id, pgid)) = held {
            content.push_str(&format!(
                "\n\n[a process the command started (process group {pgid}) still holds its output; it now runs as \
                 background job {id}: jobs {{\"action\": \"output\", \"id\": {id}}} reads its output, \
                 {{\"action\": \"kill\", \"id\": {id}}} stops it]"
            ));
        }
        if !missing.is_empty() {
            // the status is the last command's: say that an earlier one was not found
            content.push_str(&format!("\n[note: a command in this script was not found: {}]", missing.join(", ")));
        }
        if let Some(note) = tool_note {
            content.push('\n');
            content.push_str(&note);
        }
        if matches!(outcome.end, End::Exited(c) if c != 0) {
            if let Some(note) = skipped_by_probe(command, &ctx.cwd) {
                content.push('\n');
                content.push_str(&note);
            }
        }
        // a denial by the sandbox is usually a plain exit 1: the note is for any non-zero end
        if is_error || matches!(outcome.end, End::Exited(c) if c != 0) {
            if let Some(note) = crate::sandbox::note_for(&sandbox, &outcome.output) {
                content.push_str("\n\n");
                content.push_str(&note);
            }
        }
        if let Some(note) = guard.and_then(|g| crate::guarded::after(g, &sandbox, &ctx.cwd)) {
            content.push_str("\n\n");
            content.push_str(&note);
        }
        let exit_code = match outcome.end {
            End::Exited(c) => Some(c),
            _ => None,
        };
        let display = ToolDisplay::Shell {
            command: command.to_string(),
            stdout: outcome.output,
            stderr: String::new(),
            exit_code,
        };
        ToolOutput { content, is_error, display, images: Vec::new() }
    }
}

/// The working folder when it no longer exists: why a command cannot start in it.
fn no_cwd(cwd: &std::path::Path) -> Option<String> {
    // only a folder the system says is not there: one it cannot look at (no access to a parent), or a file, is not "gone"
    matches!(cwd.try_exists(), Ok(false))
        .then(|| format!("the working folder {} does not exist (it was removed or moved)", cwd.display()))
}

mod tmp_files;
pub use tmp_files::*;
mod capture;
use capture::*;
mod command_hints;
mod filter;
use command_hints::*;
mod background_jobs;
use background_jobs::*;
mod output_lines;
pub use output_lines::*;
mod process_group;
pub use process_group::*;
mod run_command;
/// Ends the process tree of a command (hooks and servers outside this crate use it too).
pub use run_command::kill_group;
pub(crate) use run_command::*;
mod read_only_words;
pub use read_only_words::*;

#[cfg(test)]
mod read_only_tests;
#[cfg(test)]
mod tests;

// every test here probes pids, so the module is Unix only
#[cfg(all(test, unix))]
mod sweep_tests;
