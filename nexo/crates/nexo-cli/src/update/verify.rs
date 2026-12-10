use super::*;

/// The SHA-256 a `sha256sum` list gives for `name` (`<hex>  <name>`, or `<hex> *<name>`).
pub(super) fn expected_sum<'a>(sums: &'a str, name: &str) -> Option<&'a str> {
    sums.lines().find_map(|l| {
        let (hex, file) = l.split_once(char::is_whitespace)?;
        (file.trim_start().trim_start_matches('*') == name).then_some(hex)
    })
}

/// Windows-style components, also usable when testing on other systems.
fn path_parts(path: &Path) -> Vec<String> {
    let mut parts = Vec::new();
    for part in path.to_string_lossy().split(['/', '\\']) {
        match part {
            "" | "." => {}
            ".." => {
                parts.pop();
            }
            _ => parts.push(part.to_ascii_lowercase()),
        }
    }
    if parts.first().is_some_and(|part| part == "?") {
        parts.remove(0);
        if parts.first().is_some_and(|part| part == "unc") {
            parts.remove(0);
        }
    }
    parts
}

pub(super) fn store_install(exe: &Path) -> bool {
    path_parts(exe).iter().any(|part| part == "windowsapps")
}

#[cfg(any(windows, test))]
pub(super) fn store_start_folder(exe: &Path, cwd: &Path, system_root: Option<&Path>) -> bool {
    if !store_install(exe) {
        return false;
    }
    let mut package = path_parts(exe);
    package.pop();
    let current = path_parts(cwd);
    let in_package = !package.is_empty() && current.starts_with(&package);
    let in_system = system_root.is_some_and(|root| {
        let mut system = path_parts(root);
        system.push("system32".into());
        current == system
    });
    in_package || in_system
}

pub(super) fn running_from_store() -> bool {
    std::env::current_exe().ok().is_some_and(|exe| store_install(&exe))
}

/// Detects binaries managed by Homebrew, Scoop, or WinGet so `nexo update` directs the user to
/// the package manager instead of overwriting managed files in place.
pub(super) fn managed_install(exe: &Path) -> Option<(&'static str, &'static str)> {
    let parts = path_parts(exe);
    if parts.iter().any(|p| p == "cellar" || p == ".linuxbrew")
        || parts.windows(2).any(|w| w[0] == "homebrew" && matches!(w[1].as_str(), "bin" | "opt"))
    {
        return Some(("Homebrew", "brew upgrade nexo"));
    }
    if parts.windows(2).any(|w| w[0] == "scoop" && matches!(w[1].as_str(), "apps" | "shims")) {
        return Some(("Scoop", "scoop update nexo"));
    }
    if parts.iter().any(|p| p == "winget") {
        return Some(("WinGet", "winget upgrade Locotir.nexo"));
    }
    None
}

/// An install from before nexo had its own folder (cargo's `bin`), or a build in a checkout's
/// `target`: the installer puts nexo in its own place instead of writing over these.
pub(super) fn needs_installer(exe: &Path) -> bool {
    let Some(dir) = exe.parent() else { return true };
    let name = |p: &Path| p.file_name().and_then(|n| n.to_str()).map(str::to_owned).unwrap_or_default();
    let cargo_home = std::env::var_os("CARGO_HOME").map(PathBuf::from);
    let in_cargo =
        name(dir) == "bin" && dir.parent().is_some_and(|p| name(p) == ".cargo" || Some(p) == cargo_home.as_deref());
    let in_target =
        matches!(name(dir).as_str(), "debug" | "release") && dir.parent().is_some_and(|p| name(p) == "target");
    in_cargo || in_target
}

/// Puts the new build at `exe`: a file renamed into place, so a running nexo keeps working; Windows,
/// which cannot replace a running program, renames the old one to `.old` first.
pub(super) fn place(new: &Path, exe: &Path) -> std::io::Result<()> {
    place_with(new, exe, cfg!(windows), |from, to| std::fs::rename(from, to))
}

/// [`place`] with the operating system and the renaming made explicit. When the new file cannot take
/// the place (a virus scanner holding it, on Windows), the old program is put back: nexo is never left missing.
pub(super) fn place_with(
    new: &Path,
    exe: &Path,
    windows: bool,
    rename: impl Fn(&Path, &Path) -> std::io::Result<()>,
) -> std::io::Result<()> {
    let next = exe.with_extension("new");
    std::fs::copy(new, &next)?;
    let old = exe.with_extension("old");
    let moved = windows && exe.exists();
    if moved {
        let _ = std::fs::remove_file(&old);
        if let Err(e) = rename(exe, &old) {
            let _ = std::fs::remove_file(&next);
            return Err(e);
        }
    }
    if let Err(e) = rename(&next, exe) {
        if moved {
            let _ = rename(&old, exe);
        }
        let _ = std::fs::remove_file(&next);
        return Err(e);
    }
    Ok(())
}

/// On macOS, a warning when the file just placed has no valid code signature: an Apple silicon Mac kills such a
/// program at launch. It never blocks the update (the release files are signed by the build, and copying keeps that).
pub(super) fn signature_warning(exe: &Path) -> Option<String> {
    if !cfg!(target_os = "macos") {
        return None;
    }
    let out = std::process::Command::new("codesign").arg("-v").arg(exe).output().ok()?;
    if out.status.success() {
        return None;
    }
    let why = String::from_utf8_lossy(&out.stderr).trim().to_string();
    let p = exe.display();
    Some(format!("installed, but macOS does not accept the signature of {p} ({why}); run: codesign --force -s - {p}"))
}

/// Runs the installer script (into `dir` when given); it installs what is missing and builds.
pub(super) fn installer(dir: Option<&Path>) -> anyhow::Result<i32> {
    let (shell, flag, run) = if cfg!(windows) {
        ("powershell", "-Command", format!("irm {INSTALLER_PS} | iex"))
    } else {
        ("sh", "-c", format!("curl -fsSL {INSTALLER_SH} | sh"))
    };
    println!("nexo: running the installer: {run}");
    let mut cmd = std::process::Command::new(shell);
    if cfg!(windows) {
        cmd.args(["-NoProfile", "-ExecutionPolicy", "Bypass"]);
    }
    if let Some(d) = dir {
        cmd.env("NEXO_INSTALL_DIR", d);
    }
    let status =
        cmd.args([flag, &run]).status().map_err(|e| anyhow::anyhow!("cannot run {shell} ({e}); run: {run}"))?;
    Ok(status.code().unwrap_or(1))
}
