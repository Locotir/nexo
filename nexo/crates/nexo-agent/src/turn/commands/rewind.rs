//! `/rewind`: the history and the files back to an earlier point.

use super::*;

/// Where a rewind to `index` really cuts: never between an assistant's
/// calls and their results, so the kept history stays well-formed.
pub(in crate::turn) fn cut_point(history: &[Message], index: usize) -> usize {
    let mut i = index.min(history.len());
    while i > 0
        && history[i - 1].role == Role::Assistant
        && history[i - 1].has_tool_calls()
        && history.get(i).map(Message::is_tool_results).unwrap_or(true)
    {
        i -= 1;
    }
    i
}

pub(in crate::turn) async fn rewind(state: &Shared, index: usize) {
    let mut st = state.lock().await;
    let keep = cut_point(&st.history, index);
    if let Err(e) = st.session.rewind(keep) {
        if !e.is::<crate::session::NotReopened>() {
            notice(&st.events, Level::Error, format!("cannot rewind the session: {e}"));
            return;
        }
        // The rename committed the rewind; only reopening for subsequent writes failed.
        notice(&st.events, Level::Warn, format!("session rewound, but could not reopen it for saving: {e}"));
        saving(&mut st);
    }
    let dropped = st.history.len().saturating_sub(keep);
    st.history.truncate(keep);
    let cwd = st.cwd.clone();
    let sid = st.session.id().to_string();
    let git_restored =
        tokio::task::spawn_blocking(move || restore_git_checkpoint(&cwd, &sid, keep)).await.ok().flatten();
    let mut restored = match git_restored {
        Some(paths) => {
            // Git shadow checkpoint restored the repository tree (including bash changes).
            // Still restore any checkpoints recorded outside the repo and prune `st.checkpoints`.
            let extra = restore_files_outside_git(&mut st, keep);
            let mut merged = paths;
            for p in extra {
                if !merged.contains(&p) {
                    merged.push(p);
                }
            }
            merged
        }
        None => restore_files(&mut st, keep),
    };
    restored.sort();
    restored.dedup();
    // the task list is the one the kept messages left: one set by what was dropped no longer holds
    session_opened(&st);
    st.policy.reset();
    st.view_failed = false;
    st.fit_tokens = None;
    st.last_prompt = None;
    st.last_call = None;
    st.last_request = None;
    st.repeats = Default::default();
    st.outputs.clear();
    st.bin_told = crate::bin_hint::told(&st.history);
    st.dbg_told = crate::dbg_hint::told(&st.history);
    st.ask_told = crate::ask_hint::told(&st.history);
    st.ask_again = None;
    st.machine.forget();
    st.hidden.clear();
    st.hidden_told = 0;
    st.noticed.clear();
    st.checked_in = false;
    st.invalidate_directed();
    st.epoch += 1;
    st.turn_start = 0;
    st.page_rounds = None;
    st.person_at = 0;
    emit(&st.events, AgentEvent::HistoryCleared);
    emit(
        &st.events,
        AgentEvent::SessionChanged { session_id: st.session.id().to_string(), title: st.session.meta().title.clone() },
    );
    // the view dropped its runs with the history: it is told where each one stands
    for e in sub_resync(&st.jobs.subs()) {
        emit(&st.events, e);
    }
    mail_sync(&st);
    replay_history(&st.events, &st.session, &st.tools, st.history.tokens());
    if !st.history.is_empty() {
        view_now(&mut st, 0).await;
        // a view shown, not sent: the next request finds no cache of it
        st.last_sent.clear();
    }
    let files = match restored.len() {
        0 => String::new(),
        n => {
            let names: Vec<String> =
                restored.iter().take(4).map(|p| p.strip_prefix(&st.cwd).unwrap_or(p).display().to_string()).collect();
            let more = if n > 4 { format!(" and {} more", n - 4) } else { String::new() };
            format!("; {n} file{} put back as they were: {}{more}", if n == 1 { "" } else { "s" }, names.join(", "))
        }
    };
    notice(&st.events, Level::Info, rewound_text(dropped, keep, &files));
}

/// The notice after a rewind; "kept" is said only when something was kept.
pub(in crate::turn) fn rewound_text(dropped: usize, keep: usize, files: &str) -> String {
    let kept = if keep == 0 { String::new() } else { format!(", {keep} kept") };
    format!("rewound: {} dropped{kept}{files}", nexo_core::count(dropped, "message"))
}

/// A file as it is before a write, for a rewind: `Some(None)` when it did not exist, `Some(Some(bytes))`
/// when it was read, and `None` when it could not be read (no checkpoint then: a rewind would delete it).
pub(in crate::turn) fn pre_image(path: &Path) -> Option<Option<Vec<u8>>> {
    match std::fs::read(path) {
        Ok(b) => Some(Some(b)),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Some(None),
        Err(_) => None,
    }
}

/// Puts back every file the agent wrote after `keep` messages as it was before the first
/// such write (a file that did not exist is removed); the checkpoints after `keep` go.
/// Changes made by shell commands are not known and stay.
pub(in crate::turn) fn restore_files(st: &mut State, keep: usize) -> Vec<PathBuf> {
    let mut seen: Vec<PathBuf> = Vec::new();
    for (at, path, before) in &st.checkpoints {
        if *at <= keep || seen.contains(path) {
            continue;
        }
        let done = match before {
            Some(bytes) => std::fs::write(path, bytes),
            None => std::fs::remove_file(path).or_else(|e| {
                if e.kind() == std::io::ErrorKind::NotFound {
                    Ok(())
                } else {
                    Err(e)
                }
            }),
        };
        match done {
            Ok(()) => seen.push(path.clone()),
            Err(e) => notice(&st.events, Level::Warn, format!("could not put back {}: {e}", path.display())),
        }
    }
    st.checkpoints.retain(|(at, _, _)| *at <= keep);
    seen
}

/// Restores only non-git (or out-of-repo) recorded checkpoints after a Git shadow checkpoint handled
/// the repository working tree, and always prunes `st.checkpoints` past `keep`.
fn restore_files_outside_git(st: &mut State, keep: usize) -> Vec<PathBuf> {
    let repo_root = git_root(&st.cwd);
    let mut seen: Vec<PathBuf> = Vec::new();
    for (at, path, before) in &st.checkpoints {
        if *at <= keep || seen.contains(path) {
            continue;
        }
        if repo_root.as_ref().is_some_and(|r| path.starts_with(r)) {
            continue;
        }
        let done = match before {
            Some(bytes) => std::fs::write(path, bytes),
            None => std::fs::remove_file(path).or_else(|e| {
                if e.kind() == std::io::ErrorKind::NotFound {
                    Ok(())
                } else {
                    Err(e)
                }
            }),
        };
        match done {
            Ok(()) => seen.push(path.clone()),
            Err(e) => notice(&st.events, Level::Warn, format!("could not put back {}: {e}", path.display())),
        }
    }
    st.checkpoints.retain(|(at, _, _)| *at <= keep);
    seen
}

// ---- Shadow Git index checkpoints (never touches .git/index or HEAD) ----

const CKPT_REF_PREFIX: &str = "refs/nexo/checkpoints";

struct TempIndex(PathBuf);

impl TempIndex {
    fn new(tag: &str) -> Self {
        static SEQ: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        let n = SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let p = std::env::temp_dir().join(format!("nexo-ckpt-{}-{}-{n}.idx", std::process::id(), tag));
        let _ = std::fs::remove_file(&p);
        TempIndex(p)
    }
}

impl Drop for TempIndex {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}

fn sanitize_ref_segment(s: &str) -> String {
    let clean: String =
        s.chars().map(|c| if c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.') { c } else { '_' }).collect();
    if clean.is_empty() {
        "session".into()
    } else {
        clean
    }
}

fn git_cmd(dir: &Path) -> std::process::Command {
    let mut c = std::process::Command::new("git");
    c.arg("-C")
        .arg(dir)
        .args(["-c", "core.fsmonitor=false", "-c", "core.hooksPath=/dev/null"])
        .stdin(std::process::Stdio::null());
    c
}

fn git_root(cwd: &Path) -> Option<PathBuf> {
    let out = git_cmd(cwd).args(["rev-parse", "--show-toplevel"]).output().ok()?;
    if !out.status.success() {
        return None;
    }
    let top = String::from_utf8_lossy(&out.stdout).trim().to_string();
    if top.is_empty() {
        return None;
    }
    // Require a valid HEAD so we never create shadow trees in unborn repos without commits.
    let head = git_cmd(cwd).args(["rev-parse", "--verify", "HEAD"]).output().ok()?;
    head.status.success().then(|| PathBuf::from(top))
}

fn snapshot_tree(root: &Path, idx: &Path) -> Option<String> {
    let read = git_cmd(root).env("GIT_INDEX_FILE", idx).args(["read-tree", "HEAD"]).output().ok()?;
    if !read.status.success() {
        return None;
    }
    let add = git_cmd(root).env("GIT_INDEX_FILE", idx).args(["add", "-A"]).output().ok()?;
    if !add.status.success() {
        return None;
    }
    let tree = git_cmd(root).env("GIT_INDEX_FILE", idx).args(["write-tree"]).output().ok()?;
    if !tree.status.success() {
        return None;
    }
    let oid = String::from_utf8_lossy(&tree.stdout).trim().to_string();
    (!oid.is_empty()).then_some(oid)
}

/// Captures the full working tree (tracked + untracked, honoring `.gitignore`) into a private Git tree
/// object under `refs/nexo/checkpoints/<session>/<msg_idx>` using a temporary `GIT_INDEX_FILE`.
/// Leaves `.git/index` and `HEAD` completely untouched.
pub(in crate::turn) fn capture_git_checkpoint(cwd: &Path, session_id: &str, msg_idx: usize) -> bool {
    let Some(root) = git_root(cwd) else { return false };
    let sid = sanitize_ref_segment(session_id);
    let tmp = TempIndex::new(&sid);
    let Some(oid) = snapshot_tree(&root, &tmp.0) else { return false };
    let refname = format!("{CKPT_REF_PREFIX}/{sid}/{msg_idx}");
    git_cmd(&root).args(["update-ref", &refname, &oid]).output().is_ok_and(|o| o.status.success())
}

/// Restores the working tree to the latest shadow Git checkpoint at or before `keep` and prunes
/// checkpoints past `keep`. Returns `None` when not in a Git repo or no shadow checkpoint exists.
pub(in crate::turn) fn restore_git_checkpoint(cwd: &Path, session_id: &str, keep: usize) -> Option<Vec<PathBuf>> {
    let root = git_root(cwd)?;
    let sid = sanitize_ref_segment(session_id);
    let prefix = format!("{CKPT_REF_PREFIX}/{sid}/");
    let listed = git_cmd(&root).args(["for-each-ref", "--format=%(refname) %(objectname)", &prefix]).output().ok()?;
    if !listed.status.success() {
        return None;
    }
    let mut best: Option<(usize, String)> = None;
    let mut to_prune: Vec<String> = Vec::new();
    for line in String::from_utf8_lossy(&listed.stdout).lines() {
        let Some((refname, oid)) = line.split_once(' ') else { continue };
        let Some(idx) = refname.strip_prefix(&prefix).and_then(|s| s.parse::<usize>().ok()) else { continue };
        if idx > keep {
            to_prune.push(refname.to_string());
        } else if best.as_ref().is_none_or(|(b, _)| idx >= *b) {
            best = Some((idx, oid.trim().to_string()));
        }
    }
    for r in &to_prune {
        let _ = git_cmd(&root).args(["update-ref", "-d", r]).output();
    }
    let (_, target_oid) = best?;

    let tmp_cur = TempIndex::new(&format!("{sid}-cur"));
    let cur_oid = snapshot_tree(&root, &tmp_cur.0)?;
    if cur_oid == target_oid {
        return Some(Vec::new());
    }
    let diff = git_cmd(&root)
        .args(["diff-tree", "-r", "--no-renames", "--name-status", "-z", &target_oid, &cur_oid])
        .output()
        .ok()?;
    if !diff.status.success() {
        return None;
    }
    let mut parts = diff.stdout.split(|&b| b == 0);
    let mut to_delete: Vec<String> = Vec::new();
    let mut to_restore: Vec<String> = Vec::new();
    while let Some(status_bytes) = parts.next() {
        if status_bytes.is_empty() {
            break;
        }
        let Some(path_bytes) = parts.next() else { break };
        let status = String::from_utf8_lossy(status_bytes);
        let rel = String::from_utf8_lossy(path_bytes).into_owned();
        if rel.is_empty() {
            continue;
        }
        if status.starts_with('A') {
            to_delete.push(rel);
        } else {
            to_restore.push(rel);
        }
    }
    let mut restored_paths: Vec<PathBuf> = Vec::new();
    for rel in &to_delete {
        let full = root.join(rel);
        match std::fs::remove_file(&full) {
            Ok(()) => {
                restored_paths.push(full.clone());
                // Best-effort removal of now-empty directories created after the checkpoint.
                let mut parent = full.parent();
                while let Some(dir) = parent {
                    if dir == root || std::fs::remove_dir(dir).is_err() {
                        break;
                    }
                    parent = dir.parent();
                }
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(_) => {}
        }
    }
    if !to_restore.is_empty() {
        use std::io::Write;
        let tmp_restore = TempIndex::new(&format!("{sid}-res"));
        let read =
            git_cmd(&root).env("GIT_INDEX_FILE", &tmp_restore.0).args(["read-tree", &target_oid]).output().ok()?;
        if !read.status.success() {
            return None;
        }
        let mut child = std::process::Command::new("git")
            .arg("-C")
            .arg(&root)
            .args([
                "-c",
                "core.fsmonitor=false",
                "-c",
                "core.hooksPath=/dev/null",
                "checkout-index",
                "-f",
                "-z",
                "--stdin",
            ])
            .env("GIT_INDEX_FILE", &tmp_restore.0)
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .spawn()
            .ok()?;
        if let Some(mut stdin) = child.stdin.take() {
            for rel in &to_restore {
                let _ = stdin.write_all(rel.as_bytes());
                let _ = stdin.write_all(b"\0");
            }
        }
        if child.wait().is_ok_and(|s| s.success()) {
            for rel in &to_restore {
                restored_paths.push(root.join(rel));
            }
        }
    }
    Some(restored_paths)
}

/// Removes all shadow Git checkpoint refs belonging to `session_id` (called on `/clear`).
pub(in crate::turn) fn cleanup_git_checkpoints(cwd: &Path, session_id: &str) {
    let Some(root) = git_root(cwd) else { return };
    let sid = sanitize_ref_segment(session_id);
    let prefix = format!("{CKPT_REF_PREFIX}/{sid}/");
    let Ok(listed) = git_cmd(&root).args(["for-each-ref", "--format=%(refname)", &prefix]).output() else { return };
    if !listed.status.success() {
        return;
    }
    for refname in String::from_utf8_lossy(&listed.stdout).lines().filter(|l| !l.is_empty()) {
        let _ = git_cmd(&root).args(["update-ref", "-d", refname]).output();
    }
}

#[cfg(test)]
mod git_checkpoint_tests {
    use super::*;

    fn init_repo() -> tempfile::TempDir {
        let d = tempfile::tempdir().unwrap();
        for args in [
            &["init", "-q"][..],
            &["config", "user.email", "t@t"],
            &["config", "user.name", "t"],
            &["config", "core.autocrlf", "false"],
        ] {
            assert!(git_cmd(d.path()).args(args).status().unwrap().success());
        }
        std::fs::write(d.path().join("tracked.txt"), "v1\n").unwrap();
        assert!(git_cmd(d.path()).args(["add", "."]).status().unwrap().success());
        assert!(git_cmd(d.path()).args(["commit", "-qm", "init"]).status().unwrap().success());
        d
    }

    #[test]
    fn shadow_git_checkpoint_restores_shell_changes_without_touching_git_index() {
        let d = init_repo();
        // Stage a change in the user's real .git/index before the checkpoint
        std::fs::write(d.path().join("staged.txt"), "staged\n").unwrap();
        assert!(git_cmd(d.path()).args(["add", "staged.txt"]).status().unwrap().success());
        let index_before = std::fs::read(d.path().join(".git/index")).unwrap();
        // Also have an untracked file present before the checkpoint
        std::fs::write(d.path().join("untracked.txt"), "keep me\n").unwrap();

        assert!(capture_git_checkpoint(d.path(), "sess-1", 0));
        assert_eq!(std::fs::read(d.path().join(".git/index")).unwrap(), index_before, ".git/index must not change");

        // Simulate shell commands modifying tracked, modifying untracked, deleting staged, and creating a new file
        std::fs::write(d.path().join("tracked.txt"), "broken by bash\n").unwrap();
        std::fs::write(d.path().join("untracked.txt"), "clobbered\n").unwrap();
        std::fs::remove_file(d.path().join("staged.txt")).unwrap();
        std::fs::create_dir_all(d.path().join("sub")).unwrap();
        std::fs::write(d.path().join("sub/created_later.txt"), "temp\n").unwrap();

        let restored = restore_git_checkpoint(d.path(), "sess-1", 0).expect("shadow checkpoint exists");
        assert!(restored.len() >= 4, "restored={restored:?}");
        assert_eq!(std::fs::read_to_string(d.path().join("tracked.txt")).unwrap(), "v1\n");
        assert_eq!(std::fs::read_to_string(d.path().join("untracked.txt")).unwrap(), "keep me\n");
        assert_eq!(std::fs::read_to_string(d.path().join("staged.txt")).unwrap(), "staged\n");
        assert!(!d.path().join("sub/created_later.txt").exists(), "post-checkpoint file must be deleted");
        assert_eq!(std::fs::read(d.path().join(".git/index")).unwrap(), index_before, ".git/index must remain intact");

        cleanup_git_checkpoints(d.path(), "sess-1");
        assert!(restore_git_checkpoint(d.path(), "sess-1", 0).is_none());
    }

    #[test]
    fn non_git_directory_returns_none_cleanly() {
        let d = tempfile::tempdir().unwrap();
        assert!(!capture_git_checkpoint(d.path(), "sess-2", 0));
        assert!(restore_git_checkpoint(d.path(), "sess-2", 0).is_none());
    }
}
