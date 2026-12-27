use super::*;

/// Starts `command` as a job of the session and returns its number at once.
pub(super) fn background(command: &str, ctx: &ToolContext) -> ToolOutput {
    let job = ctx.jobs.start(JobKind::Shell, command);
    let id = job.id();
    let (line, cwd) = (command.to_string(), ctx.cwd.clone());
    let (tmp, jobs) = (tmp_dir(&ctx.session_id), ctx.jobs.downgrade());
    // what the shell leaves running becomes a job too, and its name holds the command
    let carried = nexo_core::secrets::Carried::now();
    tokio::spawn(nexo_core::secrets::within(carried, async move {
        let cancel = job.cancel();
        let started = |pgid| job.set_group(pgid);
        let (end, held) =
            run_command_logged(&line, &cwd, None, &cancel, Some(&tmp), |l| job.line(l), None, started).await;
        job.set_group(0);
        // the shell is over, but not what it started (`server & echo ok`): a job too, so it can be seen and stopped
        let mut left = String::new();
        match held.map(|h| (h, jobs.upgrade())) {
            Some((held, Some(jobs))) => {
                let (id, _) = hold_as_job(&line, &jobs, held);
                job.line(&format!("[a process it started still holds its output; it now runs as background job {id}]"));
                left = format!("; what it started runs on as job {id}");
            }
            // the session ended meanwhile: nothing would stop it any more
            Some((held, None)) => kill_group(Some(held.pgid)),
            None => {}
        }
        match end {
            End::Exited(c) => job.finish(c == 0, format!("exit {c}{left}")),
            End::Signalled(n) => job.finish(false, signal_words(n)),
            End::Lost(e) => {
                let said = format!("waiting for it failed: {e}; its exit status is not known");
                job.line(&said);
                job.finish(false, said)
            }
            End::Failed(e) => match no_cwd(&cwd) {
                Some(missing) => {
                    let said = format!("{missing}; the command did not run");
                    job.line(&said);
                    job.finish(false, said)
                }
                None => {
                    job.line(&format!("cannot run the command: {e}"));
                    job.finish(false, "failed to start")
                }
            },
            // killed: the registry already says so
            End::TimedOut | End::Cancelled => drop(job),
        }
    }));
    let content = format!(
        "Started background job {id}: `{}`. It runs on while you work; you will be told \
         when it ends. Read its output with jobs {{\"action\": \"output\", \"id\": {id}}} (add \"wait\" \
         to wait for it), stop it with {{\"action\": \"kill\", \"id\": {id}}}.",
        one_line(command, 100)
    );
    ToolOutput::ok(content)
}

/// A command whose shell exited while a process it started still holds its output pipes: a job of the
/// session from now on, fed from those pipes, so `jobs` reads what that process prints and stops it.
/// Returns the job's number and the group id of the command.
pub(super) fn hold_as_job(command: &str, jobs: &nexo_core::jobs::Jobs, held: Held) -> (u32, u32) {
    // held: no review stops it for being silent, which a server is
    let job = jobs.start_held(JobKind::Shell, command);
    let id = job.id();
    let Held { pgid, mut rx, readers } = held;
    tokio::spawn(async move {
        let cancel = job.cancel();
        loop {
            tokio::select! {
                // a `jobs` kill or the end of the session: the pipes are still open, so a member of the
                // group may still exist
                _ = cancel.cancelled() => {
                    kill_group(Some(pgid));
                    for r in &readers {
                        r.abort();
                    }
                    // the registry already says it was killed
                    drop(job);
                    return;
                }
                line = rx.recv() => match line {
                    Some(l) => job.line(&l),
                    None => break,
                },
            }
        }
        job.finish(true, nexo_core::jobs::END_UNKNOWN);
    });
    (id, pgid)
}

/// The folder of the logs of what outlives nexo, for the user alone: the temp folder may be everybody's, and one name
/// for all would be closed to the second user.
fn detached_dir() -> std::path::PathBuf {
    #[cfg(unix)]
    // SAFETY: geteuid has no preconditions.
    let name = format!("nexo-detached-{}", unsafe { libc::geteuid() });
    #[cfg(not(unix))]
    let name = "nexo-detached";
    std::env::temp_dir().join(name)
}

/// Starts `command` on its own, in a session of its own, with its output in a log file, and leaves it
/// running when this process exits. It is not a job of the session (the registry kills those at the
/// end), so nothing here waits for it or stops it.
pub(super) fn detached(command: &str, ctx: &ToolContext) -> ToolOutput {
    static N: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
    let dir = detached_dir();
    let made = {
        let mut b = std::fs::DirBuilder::new();
        b.recursive(true);
        #[cfg(unix)]
        std::os::unix::fs::DirBuilderExt::mode(&mut b, 0o700);
        b.create(&dir)
    };
    if let Err(e) = made {
        return ToolOutput::error(format!("bash: cannot make {}: {e}", dir.display()));
    }
    let ms = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_millis());
    let log =
        dir.join(format!("{ms}-{}-{}.log", std::process::id(), N.fetch_add(1, std::sync::atomic::Ordering::Relaxed)));
    let file = {
        let mut o = std::fs::OpenOptions::new();
        o.write(true).create_new(true);
        #[cfg(unix)]
        std::os::unix::fs::OpenOptionsExt::mode(&mut o, 0o600);
        o.open(&log)
    };
    let (out, err) = match file.and_then(|f| f.try_clone().map(|c| (f, c))) {
        Ok(p) => p,
        Err(e) => return ToolOutput::error(format!("bash: cannot open {}: {e}", log.display())),
    };
    let mut cmd = build_command(command);
    // no kill_on_drop: the child is left to itself
    cmd.current_dir(&ctx.cwd).stdin(Stdio::null()).stdout(out).stderr(err);
    #[cfg(unix)]
    // SAFETY: runs in the forked child before exec and only calls `setsid`, which is async-signal-safe.
    unsafe {
        cmd.pre_exec(|| match libc::setsid() {
            -1 => Err(std::io::Error::last_os_error()),
            _ => Ok(()),
        });
    }
    #[cfg(windows)]
    {
        const CREATE_NEW_PROCESS_GROUP: u32 = 0x0000_0200;
        const DETACHED_PROCESS: u32 = 0x0000_0008;
        cmd.creation_flags(CREATE_NEW_PROCESS_GROUP | DETACHED_PROCESS);
    }
    let child = match cmd.spawn() {
        Ok(c) => c,
        Err(e) => return ToolOutput::error(cannot_start(&ctx.cwd, &e.to_string())),
    };
    let Some(pid) = child.id() else {
        return ToolOutput::error("bash: the detached command ended before it could be followed");
    };
    drop(child);
    let stop = stop_hint(cfg!(windows), nexo_core::shell::shell().kind, pid);
    ToolOutput::ok(format!(
        "Started detached process {pid}: `{}`. It outlives nexo and is not a job (the `jobs` tool does not \
         list it). Its output is in {}. Stop it by pid when it is no longer needed: `{stop}`.",
        one_line(command, 100),
        log.display()
    ))
}

/// Why a detached command did not start: its working folder is gone, or the shell said `why`.
fn cannot_start(cwd: &std::path::Path, why: &str) -> String {
    match no_cwd(cwd) {
        Some(missing) => format!("bash: {missing}; the command did not run"),
        None => format!("{}: cannot run the command: {why}", nexo_core::shell::shell().label()),
    }
}

/// The command that ends a detached process and what it started, spelled for the shell the model
/// types it in. Git Bash (MSYS) turns an argument that starts with `/` into a path, so the
/// switches of `taskkill` are doubled there; PowerShell takes them as they are.
pub(super) fn stop_hint(windows: bool, shell_kind: &str, pid: u32) -> String {
    match (windows, shell_kind) {
        (true, "bash") => format!("taskkill //T //F //PID {pid}"),
        (true, _) => format!("taskkill /T /F /PID {pid}"),
        (false, _) => format!("kill -- -{pid}"),
    }
}
