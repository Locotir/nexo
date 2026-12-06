//! The project walk, its Project block and the tree note sent when the tree changes.

use std::path::Path;

use nexo_core::compat;

/// The most characters the Project block takes.
pub(super) const PROJECT_CAP: usize = 2500;
/// The most tree entries the Project block lists.
pub(super) const PROJECT_ENTRIES: usize = 60;
/// The most entries the project walk reads, those in `.gitignore` and the hidden ones included (see
/// [`nexo_core::walk::BoundedWalk`]). A session can start in a folder of any size, and the walk runs before its
/// first request (and before each later one, for the tree note), so it reads a fixed number of entries however
/// big the tree is; the block then says that it covers those only.
pub(super) const PROJECT_WALK: usize = 20_000;

/// One walk of a project: its top two levels with their file counts and the manifests, and the walk's cap on
/// entries when it stopped there before the end of the tree. The Project block and the tree note are both
/// drawn from it, so a new session reads the tree once.
#[derive(Debug, Default)]
pub(super) struct ProjectScan {
    pub(super) top: std::collections::BTreeMap<String, (bool, usize)>,
    pub(super) second: std::collections::BTreeMap<String, (bool, usize)>,
    pub(super) manifests: Vec<String>,
    /// The directory entries the walk read, those it left out included, so a test can bound its work.
    #[cfg(test)]
    pub(super) read: usize,
    pub(super) stopped_after: Option<usize>,
}

#[cfg(test)]
thread_local! {
    /// How many project walks this thread made, so a test can count them.
    pub(super) static WALKS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// Walks the project at `cwd`, reading at most `cap` entries (files in `.gitignore` left out). None for the
/// person's home.
pub(super) fn scan_project(cwd: &Path, cap: usize) -> Option<ProjectScan> {
    // the person's home is no project: its map would change with every file anything writes under it,
    // and each change would come back as a note in the middle of the session
    if compat::no_project(cwd) {
        return None;
    }
    #[cfg(test)]
    WALKS.with(|w| w.set(w.get() + 1));
    let mut s = ProjectScan::default();
    let mut builder = ignore::WalkBuilder::new(cwd);
    builder.require_git(false);
    let mut walk = nexo_core::walk::BoundedWalk::new(cwd, builder, None, cap);
    for e in walk.by_ref() {
        let Ok(rel) = e.path().strip_prefix(cwd) else { continue };
        let parts: Vec<String> = rel.components().map(|c| c.as_os_str().to_string_lossy().to_string()).collect();
        if parts.is_empty() {
            continue;
        }
        let is_dir = e.file_type().is_some_and(|t| t.is_dir());
        if !is_dir && parts.len() <= 2 && MANIFESTS.contains(&parts[parts.len() - 1].as_str()) {
            s.manifests.push(manifest_line(&parts.join("/"), e.path()));
        }
        let files = usize::from(!is_dir);
        let t = s.top.entry(parts[0].clone()).or_insert((parts.len() > 1 || is_dir, 0));
        t.1 += files;
        if parts.len() >= 2 {
            let sub = s.second.entry(format!("{}/{}", parts[0], parts[1])).or_insert((parts.len() > 2 || is_dir, 0));
            sub.1 += files;
        }
    }
    #[cfg(test)]
    {
        s.read = walk.read();
    }
    s.stopped_after = walk.stopped().then_some(cap);
    s.manifests.sort();
    Some(s)
}

/// A bounded map of the project at `cwd` from its walk: its tree two levels down (directories with their
/// file counts, files in `.gitignore` left out), the manifests with their names, and the command that
/// checks it. Empty when the folder holds nothing worth listing.
pub(super) fn project_block(cwd: &Path, scan: Option<&ProjectScan>) -> String {
    // the probe for missing commands starts a shell, so it runs only when there is a block to end with its line
    project_block_head(cwd, scan, || crate::missing::session_line(cwd), PROJECT_HEAD)
}

/// [`project_block`] with `missing` (the "Not installed here" line, or empty) given.
#[cfg(test)]
pub(super) fn project_block_with(cwd: &Path, missing: &str) -> String {
    project_block_head(cwd, scan_project(cwd, PROJECT_WALK).as_ref(), || missing.to_string(), PROJECT_HEAD)
}

/// The head of the Project block in the system text.
pub(super) const PROJECT_HEAD: &str =
    "Project (as when the session began; changes come in a note; use it, not ls or find)";

/// The project map alone, as the note at the start of a request shows it when it changed.
pub fn project_tree(cwd: &Path) -> String {
    tree_from(cwd, scan_project(cwd, PROJECT_WALK).as_ref())
}

/// [`project_tree`] from a walk already made.
pub(super) fn tree_from(cwd: &Path, scan: Option<&ProjectScan>) -> String {
    // the check command is a line of the request note already, so the tree note leaves it out
    let block = project_block_head(cwd, scan, String::new, "Project (changed since you last saw it)");
    block.trim_start().lines().filter(|l| !l.starts_with("check: ")).collect::<Vec<_>>().join("\n")
}

/// What changed in the project map from `before` (the map the model last saw) to `now`, both as
/// [`project_tree`] gives them: the lines of `now` that are new or read otherwise (a folder's count, a new
/// file, the manifests) in their order in the map, then the entries that left it because they no longer
/// exist (`exists` says whether a path the map named is still there: an entry that only left the map for
/// its size is not gone). The whole of `now` when there was no map before, when the change cannot be said
/// that way, or when saying it is not shorter than the map.
pub fn project_tree_change(before: &str, now: &str, exists: impl Fn(&str) -> bool) -> String {
    use std::collections::{HashMap, HashSet};
    if before.is_empty() || now.is_empty() {
        return now.to_string();
    }
    let old: HashMap<String, &str> = before.lines().skip(1).map(|l| (map_key(l), l)).collect();
    let kept: HashSet<String> = now.lines().skip(1).map(map_key).collect();
    let mut lines: Vec<String> =
        now.lines().skip(1).filter(|l| old.get(&map_key(l)) != Some(l)).map(str::to_string).collect();
    // a line that is no entry (the manifests) and is no more: said as none, or it would read as before
    lines.extend(
        before
            .lines()
            .skip(1)
            .filter(|l| map_path(l).is_none() && !l.trim_start().starts_with("- ... "))
            .filter_map(|l| l.split_once(": ").map(|(k, _)| k))
            .filter(|k| !kept.contains(*k))
            .map(|k| format!("{k}: none")),
    );
    let gone: Vec<&str> =
        before.lines().skip(1).filter_map(map_path).filter(|p| !kept.contains(*p) && !exists(p)).collect();
    if !gone.is_empty() {
        lines.push(format!("Gone: {}", gone.join(", ")));
    }
    let out = format!("Project (changes since you last saw it; the rest as before):\n{}", lines.join("\n"));
    if lines.is_empty() || out.len() >= now.len() {
        now.to_string()
    } else {
        out
    }
}

/// The path a line of the project map names: `src/` for `- src/ (3 files)`, `src/m1.rs` for
/// `  - src/m1.rs`. None for its other lines (the count of the rest, the manifests).
pub(super) fn map_path(line: &str) -> Option<&str> {
    let entry = line.trim_start().strip_prefix("- ")?;
    if entry.starts_with("... ") {
        return None;
    }
    Some(match entry.rsplit_once(" (") {
        Some((path, n)) if n.ends_with(" files)") => path,
        _ => entry,
    })
}

/// What a line of the project map is about: the path it names, else the words before its colon
/// (`Manifests`), else the line itself.
pub(super) fn map_key(line: &str) -> String {
    match map_path(line) {
        Some(p) => p.to_string(),
        None if line.trim_start().starts_with("- ... ") => "- ...".to_string(),
        None => line.split_once(": ").map_or(line, |(k, _)| k).to_string(),
    }
}

pub(super) fn project_block_head(
    cwd: &Path,
    scan: Option<&ProjectScan>,
    missing: impl FnOnce() -> String,
    head: &str,
) -> String {
    let Some(ProjectScan { top, second, manifests, stopped_after, .. }) = scan else {
        return String::new();
    };
    let mut lines = Vec::new();
    let mut entries = 0;
    'tree: for (name, (dir, n)) in top {
        if entries >= PROJECT_ENTRIES {
            break;
        }
        lines.push(if *dir { format!("- {name}/ ({n} files)") } else { format!("- {name}") });
        entries += 1;
        if !*dir {
            continue;
        }
        let prefix = format!("{name}/");
        for (sub, (sdir, sn)) in second.range(prefix.clone()..).take_while(|(k, _)| k.starts_with(&prefix)) {
            if entries >= PROJECT_ENTRIES {
                break 'tree;
            }
            lines.push(if *sdir { format!("  - {sub}/ ({sn} files)") } else { format!("  - {sub}") });
            entries += 1;
        }
    }
    let total = top.len() + second.len();
    if lines.is_empty() {
        // a folder that holds more entries than the walk reads gives it nothing to list, and is no empty folder
        return stopped_after
            .map(|n| format!("\n{head}:\n(the folder holds more than {n} entries, too many to map)"))
            .unwrap_or_default();
    }
    // first, so the cap on characters never cuts it: without it, a folder past the walk's cap would read as absent.
    // The number is the cap, not the place where the walk stopped, which would move with every file added before it
    let partial = stopped_after
        .map(|n| format!("\n(from the first {n} entries of the tree; the counts leave out the rest)"))
        .unwrap_or_default();
    let mut tail = String::new();
    if !manifests.is_empty() {
        tail.push_str(&format!("\nManifests: {}", manifests.join(", ")));
    }
    if let Some(check) = nexo_tools::project::check_command(cwd) {
        tail.push_str(&format!("\ncheck: {}", check.command));
    }
    let missing = missing();
    let room = PROJECT_CAP - if missing.is_empty() { 0 } else { missing.len() + 1 };
    // over the cap, whole entries leave the tree and its last line counts them: a line cut short would name
    // a file that is not there, and the count of the rest would go with it
    let more = |shown: usize| {
        if total > shown {
            format!("\n- ... {} more entries", total - shown)
        } else {
            String::new()
        }
    };
    let mut size = head.len() + 3 + partial.len() + lines.join("\n").len() + tail.len();
    while lines.len() > 1 && size + more(entries).len() > room {
        size -= lines.pop().map_or(0, |l| l.len() + 1);
        entries -= 1;
    }
    let mut out = format!("\n{head}:{partial}\n{}{}{tail}", lines.join("\n"), more(entries));
    if out.len() > room {
        let mut end = room;
        while !out.is_char_boundary(end) {
            end -= 1;
        }
        out.truncate(end);
    }
    if !missing.is_empty() {
        out.push('\n');
        out.push_str(&missing);
    }
    out
}

pub(super) const MANIFESTS: [&str; 5] = ["Cargo.toml", "package.json", "pyproject.toml", "go.mod", "setup.cfg"];

/// `Cargo.toml (name)`: the manifest's path with the project name it declares, when it has one.
pub(super) fn manifest_line(shown: &str, path: &Path) -> String {
    let text = std::fs::read_to_string(path).unwrap_or_default();
    let name = if shown.ends_with("package.json") {
        serde_json::from_str::<serde_json::Value>(&text).ok().and_then(|v| v["name"].as_str().map(String::from))
    } else if shown.ends_with("go.mod") {
        text.lines().find_map(|l| l.strip_prefix("module ")).map(|m| m.trim().to_string())
    } else {
        text.lines().find_map(|l| {
            let v = l.trim().strip_prefix("name")?.trim_start().strip_prefix('=')?;
            Some(v.trim().trim_matches('"').trim_matches('\'').to_string())
        })
    };
    match name {
        Some(n) if !n.is_empty() => format!("{shown} ({n})"),
        _ => shown.to_string(),
    }
}
