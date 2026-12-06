//! The machine and git facts of the system prompt's environment block.

use std::path::Path;

use nexo_core::compat;

use super::*;

/// [`environment_with`] walking the project itself.
#[cfg(test)]
pub(super) fn environment(cwd: &Path) -> String {
    environment_with(cwd, scan_project(cwd, PROJECT_WALK).as_ref())
}

/// The machine and the project: the system (with the Linux distribution, which says apt, apk or
/// dnf), whether `cwd` is in a git repository and the project map from its walk. A session builds this
/// once (see [`Volatile`]) and sends it unchanged for as long as it lives, so the cached prompt prefix stays.
pub(super) fn environment_with(cwd: &Path, scan: Option<&ProjectScan>) -> String {
    let distro = std::fs::read_to_string("/etc/os-release").ok().and_then(|t| os_name(&t));
    let system = match distro {
        Some(d) => format!("{} ({d}), {}", std::env::consts::OS, std::env::consts::ARCH),
        None => format!("{}, {}", std::env::consts::OS, std::env::consts::ARCH),
    };
    let mac = if cfg!(target_os = "macos") { macos_facts(&macos_version()) } else { String::new() };
    format!("\nSystem: {system}{mac}\nGit: {}{}", git_line(cwd), project_block(cwd, scan))
}

/// The macOS version (`15.1`), or an empty string when `sw_vers` does not answer.
pub(super) fn macos_version() -> String {
    let out = std::process::Command::new("sw_vers").arg("-productVersion").output().ok();
    out.filter(|o| o.status.success())
        .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string())
        .unwrap_or_default()
}

/// What differs on a Mac from the GNU systems commands are usually written for. Facts only: the userland is
/// BSD, `sh` is bash 3.2, and a few common programs are not there.
pub(super) fn macos_facts(version: &str) -> String {
    let name = if version.is_empty() { "macOS".to_string() } else { format!("macOS {version}") };
    format!(
        "\n{name} has a BSD userland and `sh` is bash 3.2: `sed -i` takes a suffix argument (`sed -i ''`), \
         `readlink -f`, `stat -c`, `date -d`, `xargs -r`, `grep -P`, `timeout`, `sha256sum`, `free` and `nproc` are not there \
         (`shasum -a 256`, `sysctl -n hw.ncpu` are), and `<()`, `mapfile` and associative arrays do not work in `sh`. \
         Homebrew coreutils installs the GNU ones as `gtimeout`, `gsed`, `greadlink`."
    )
}

/// `PRETTY_NAME` of an os-release file, else `NAME VERSION_ID`.
pub(super) fn os_name(text: &str) -> Option<String> {
    let field = |key: &str| {
        text.lines()
            .find_map(|l| l.strip_prefix(key)?.strip_prefix('='))
            .map(|v| v.trim().trim_matches('"').trim().to_string())
            .filter(|v| !v.is_empty())
    };
    field("PRETTY_NAME").or_else(|| {
        let name = field("NAME")?;
        Some(match field("VERSION_ID") {
            Some(v) => format!("{name} {v}"),
            None => name,
        })
    })
}

pub(super) fn git_line(cwd: &Path) -> String {
    // the project root, so a home folder with a `.git` is no repository the model works in
    let root = compat::project_root(cwd);
    match root.join(".git").exists() {
        true if root == cwd => "this folder is a git repository".into(),
        true => format!("inside the git repository at {}", root.display()),
        false => "not a git repository".into(),
    }
}
