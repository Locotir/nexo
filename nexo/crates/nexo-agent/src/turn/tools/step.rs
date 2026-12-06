//! The step-level check: what a round of edits changed, and the build, data and test checks after it.

use super::*;

/// The answer to a check command the step-level check ran already, when no source file has changed since.
pub(super) async fn repeated_check(state: &Shared, name: &str, args: &Value, cwd: &Path) -> Option<ToolOutput> {
    let command = args.get("command").and_then(Value::as_str).filter(|_| name == "bash")?;
    if !nexo_tools::project::is_check_command(command) {
        return None;
    }
    let (guard, on) = {
        let st = state.lock().await;
        (st.post.clone(), st.config.tools.post_write_check)
    };
    if !on {
        return None;
    }
    let root = cwd.to_path_buf();
    let now = tokio::task::spawn_blocking(move || nexo_tools::postcheck::snapshot(&root)).await.ok()?;
    let text = guard.recorded(command, nexo_tools::postcheck::fingerprint(&now))?;
    Some(ToolOutput::ok(format!(
        "(unchanged since the check that ran after your last change; no source file differs, so this is its result)\n{}",
        text.trim_start()
    )))
}

/// The paths an `edit` or `write` call names.
pub(super) fn changed_paths(args: &Value) -> Vec<String> {
    let one = args.get("path").and_then(Value::as_str).map(str::to_string);
    let many = args.get("files").and_then(Value::as_array).into_iter().flatten();
    one.into_iter().chain(many.filter_map(|f| f.get("path").and_then(Value::as_str).map(str::to_string))).collect()
}

/// The files before a step that may change code, when a check after it is wanted.
pub(super) struct StepBefore {
    files: nexo_tools::postcheck::Snapshot,
    secs: u64,
}

/// Takes the snapshot when the post-write check is on, the folder is a project and a call can change files.
pub(super) async fn step_before(
    state: &Shared,
    tools: &ToolSet,
    cwd: &Path,
    calls: &[(String, String, Value)],
) -> Option<StepBefore> {
    let secs = {
        let st = state.lock().await;
        if !st.config.tools.post_write_check {
            return None;
        }
        st.config.tools.post_write_check_secs
    };
    let writes = calls.iter().any(|(_, n, a)| {
        tools.get(n).is_some_and(|t| matches!(t.call_kind(a), ToolKind::Write | ToolKind::Exec)) && n != "recall"
    });
    // without a project check, only a command can change a data file unseen by the tools that report it
    let runs_command = calls.iter().any(|(_, n, a)| tools.get(n).is_some_and(|t| t.call_kind(a) == ToolKind::Exec));
    let has_check = nexo_tools::project::check_command_within(cwd, Some(cwd)).is_some();
    if !writes || !(has_check || runs_command) {
        return None;
    }
    let root = cwd.to_path_buf();
    let files = tokio::task::spawn_blocking(move || nexo_tools::postcheck::snapshot(&root)).await.ok()?;
    Some(StepBefore { files, secs })
}

/// After a step: when it changed source files and did not prove itself, the project's check runs once and its
/// result joins the last call that changed files.
#[allow(clippy::too_many_arguments)]
pub(super) async fn step_check(
    state: &Shared,
    tools: &ToolSet,
    cwd: &Path,
    calls: &[(String, String, Value)],
    verdicts: &[(Verdict, Why)],
    results: &mut [Option<Part>],
    before: StepBefore,
    cancel: &CancellationToken,
) {
    use nexo_tools::{postcheck, project};
    // the model ran a check itself in this step (or asked for one with `check`): that is the proof
    let proved = calls.iter().zip(verdicts).any(|((_, n, a), (v, _))| {
        matches!(v, Verdict::Run)
            && (a.get("check").and_then(Value::as_str).is_some_and(|c| !c.trim().is_empty())
                || (n == "bash" && a.get("command").and_then(Value::as_str).is_some_and(project::is_check_command)))
    });
    if proved {
        return;
    }
    let root = cwd.to_path_buf();
    let Ok(after) = tokio::task::spawn_blocking(move || postcheck::snapshot(&root)).await else { return };
    let changed = postcheck::changed(&before.files, &after);
    let Some(first) = changed.first() else { return };
    // the call that changed them: the last that ran as an edit, a write or a command
    let Some(at) = calls.iter().zip(verdicts).enumerate().rev().find_map(|(i, ((_, n, a), (v, _)))| {
        let kind = tools.get(n).map(|t| t.call_kind(a));
        (matches!(v, Verdict::Run) && matches!(kind, Some(ToolKind::Write | ToolKind::Exec))).then_some(i)
    }) else {
        return;
    };
    let dir = first.parent().unwrap_or(cwd);
    let Some(check) = project::check_command_within(dir, Some(cwd)) else {
        data_check(cwd, calls, &changed, results, at);
        return;
    };
    let (guard, perm) = {
        let st = state.lock().await;
        (st.post.clone(), st.perm.clone())
    };
    let cap = std::time::Duration::from_secs(before.secs.max(1));
    let text = if let Some(report) =
        without_tests(&guard, &perm, &check, cwd, cap, tools.get("bash").is_some(), &changed).await
    {
        report
    } else if let Some(bash) = tools.get("bash") {
        let mut ctx = ToolContext::new(check.dir.clone());
        ctx.cancel = cancel.child_token();
        let t0 = Instant::now();
        let out = bash.run(serde_json::json!({"command": check.command, "timeout": before.secs.max(1)}), &ctx).await;
        let timed_out = out.content.contains("[killed: timed out after");
        guard.record_run(&check.command, &check.dir, timed_out);
        if !timed_out {
            guard.ran(&check.command, &check.dir, t0.elapsed().as_secs_f64());
        }
        let exit = match &out.display {
            ToolDisplay::Shell { exit_code, .. } => *exit_code,
            _ => None,
        };
        let text = guard.report(&check.command, exit, timed_out, t0.elapsed().as_secs_f64(), cap, &out.content);
        guard.remember(&check.command, postcheck::fingerprint(&after), &text);
        text
    } else {
        return;
    };
    if let Some(Part::ToolResult { content, .. }) = results[at].as_mut() {
        match content.first_mut() {
            Some(Part::Text { text: t }) => t.push_str(&text),
            _ => content.push(Part::text(text.trim_start().to_string())),
        }
    }
}

/// A project without a check command: the data files a command changed, checked by their format and
/// reported with the result of the call that changed them (those `edit` and `write` changed report themselves).
pub(super) fn data_check(
    cwd: &Path,
    calls: &[(String, String, Value)],
    changed: &[PathBuf],
    results: &mut [Option<Part>],
    at: usize,
) {
    let own: Vec<PathBuf> = calls
        .iter()
        .filter(|(_, n, _)| n == "edit" || n == "write")
        .flat_map(|(_, _, a)| changed_paths(a))
        .map(|p| if Path::new(&p).is_absolute() { PathBuf::from(p) } else { cwd.join(p) })
        .collect();
    let text: String = changed
        .iter()
        .filter(|f| nexo_tools::data_check::is_data(f) && f.is_file() && !own.contains(f))
        .take(5)
        .map(|f| nexo_tools::data_check::report(f))
        .collect();
    if text.is_empty() {
        return;
    }
    if let Some(Part::ToolResult { content, .. }) = results[at].as_mut() {
        match content.first_mut() {
            Some(Part::Text { text: t }) => t.push_str(&text),
            _ => content.push(Part::text(text.trim_start().to_string())),
        }
    }
}

/// When the project's command is not run after a step: why, with the compiler's word on each changed file
/// in its place (what the edit alone would have given). None where the command runs.
pub(super) async fn without_tests(
    guard: &nexo_tools::postcheck::Guard,
    perm: &Policy,
    check: &nexo_tools::project::Check,
    cwd: &Path,
    cap: std::time::Duration,
    has_bash: bool,
    changed: &[PathBuf],
) -> Option<String> {
    // the project's command is a command like any other: it runs only where the policy lets the model run it
    let note = if let Some(note) = guard.skip_note(&check.command, &check.dir, cap) {
        note
    } else {
        match perm.decide("bash", ToolKind::Exec, &serde_json::json!({"command": check.command}), cwd) {
            Decision::Allow if has_bash => return None,
            Decision::Allow => format!("\ncheck: {} | not run: no command tool", check.command),
            Decision::Ask => {
                format!("\ncheck: {} | not run: commands are asked about in this mode; run it yourself", check.command)
            }
            Decision::Deny(why) => format!("\ncheck: {} | not run: denied by a rule ({why})", check.command),
        }
    };
    let mut diag = String::new();
    for f in changed.iter().take(5) {
        let r = nexo_tools::edit_check::report(f).await;
        if !diag.contains(r.trim()) {
            diag.push_str(&r);
        }
    }
    Some(format!("{diag}{note}"))
}
