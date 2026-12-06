use super::*;

pub(super) struct Ctx {
    pub(super) cwd: PathBuf,
    /// The project's real root; None when the working folder is the home folder or a filesystem root.
    pub(super) root: Option<PathBuf>,
    pub(super) home: Option<PathBuf>,
    pub(super) home_real: Option<PathBuf>,
    pub(super) deadline: Instant,
}

pub(super) struct Hit {
    pub(super) real: PathBuf,
    pub(super) project: bool,
    pub(super) dir: bool,
    pub(super) size: u64,
}

pub(super) enum Res {
    Hit(Hit),
    /// A path that is never read or listed: no line at all.
    Refused,
    Nothing,
}

impl Ctx {
    pub(super) fn new(cwd: &Path, home: Option<&Path>, deadline: Instant) -> Ctx {
        let root = if orient::outside_project(cwd, home) {
            None
        } else {
            Some(cwd.canonicalize().unwrap_or_else(|_| cwd.to_path_buf()))
        };
        Ctx {
            cwd: cwd.to_path_buf(),
            root,
            home: home.map(Path::to_path_buf),
            home_real: home.map(|h| h.canonicalize().unwrap_or_else(|_| h.to_path_buf())),
            deadline,
        }
    }

    pub(super) fn in_project(&self, real: &Path) -> bool {
        self.root.as_ref().is_some_and(|r| real.starts_with(r))
    }

    /// The path as the request shows it: relative to the project, or the real path.
    pub(super) fn shown(&self, real: &Path) -> String {
        match self.root.as_ref().and_then(|r| real.strip_prefix(r).ok()) {
            Some(rel) => {
                let s = rel.to_string_lossy().replace('\\', "/");
                if s.is_empty() {
                    ".".to_string()
                } else {
                    s
                }
            }
            None => real.display().to_string(),
        }
    }

    /// The folder a refusal of a path inside a walk is read against: the project's root, so that where the project
    /// lives says nothing about its files.
    pub(super) fn base(&self, project: bool) -> Option<&Path> {
        if project {
            self.root.as_deref()
        } else {
            None
        }
    }

    /// Where a path word points: the project first, then the home folder (`~`, or a relative word), then an
    /// absolute path as it is.
    pub(super) fn resolve(&self, word: &str) -> Res {
        enum Via {
            Cwd,
            Home,
            Abs,
        }
        let tilde = word == "~" || word.starts_with("~/");
        let cands: Vec<(PathBuf, Via)> = if tilde {
            match &self.home {
                Some(h) => vec![(h.join(word[1..].trim_start_matches('/')), Via::Abs)],
                None => Vec::new(),
            }
        } else if Path::new(word).is_absolute() {
            vec![(PathBuf::from(word), Via::Abs)]
        } else {
            let mut v = vec![(self.cwd.join(word), Via::Cwd)];
            if let Some(h) = &self.home {
                v.push((h.join(word), Via::Home));
            }
            v
        };
        for (cand, via) in cands {
            // the path as written: a link with a plain name is judged by where it leads below
            let written: &Path = if matches!(via, Via::Cwd) { Path::new(word) } else { cand.as_path() };
            if refused(written) {
                return Res::Refused;
            }
            let Ok(real) = cand.canonicalize() else { continue };
            let project = self.in_project(&real);
            match via {
                Via::Cwd if !project => continue,
                Via::Home if !self.home_real.as_ref().is_some_and(|h| real.starts_with(h)) => continue,
                _ => {}
            }
            let judged: &Path = match self.root.as_ref().filter(|_| project).and_then(|r| real.strip_prefix(r).ok()) {
                Some(rel) => rel,
                None => real.as_path(),
            };
            if refused(judged) {
                return Res::Refused;
            }
            let Ok(meta) = std::fs::metadata(&real) else { continue };
            return Res::Hit(Hit { real, project, dir: meta.is_dir(), size: meta.len() });
        }
        Res::Nothing
    }
}

// ---- walks ----

pub(super) struct Entry {
    pub(super) path: PathBuf,
    pub(super) name: String,
    /// 1 for an entry of the walk's root.
    pub(super) depth: usize,
    pub(super) size: u64,
    pub(super) dir: bool,
}

#[derive(Default)]
pub(super) struct Tree {
    pub(super) entries: Vec<Entry>,
    /// The walk stopped at its entry cap.
    pub(super) capped: bool,
    /// The walk stopped at the deadline.
    pub(super) stopped: bool,
}

impl Tree {
    pub(super) fn files(&self) -> impl Iterator<Item = &Entry> {
        self.entries.iter().filter(|e| !e.dir)
    }

    pub(super) fn incomplete(&self) -> bool {
        self.capped || self.stopped
    }

    pub(super) fn has_source(&self) -> bool {
        self.files().any(|e| is_source(&e.path))
    }
}

/// The entries under `root`, breadth first with each folder's entries sorted by name, to `max_depth` and at most
/// `cap` entries. Hidden entries, links (never followed, so a loop cannot recurse) and refused paths are left out;
/// the folders of build output and dependencies are listed and never entered. `base` is what refusals are read
/// against (the project's root), else the whole path.
pub(super) fn bfs(root: &Path, base: Option<&Path>, max_depth: usize, cap: usize, deadline: Instant) -> Tree {
    let mut tree = Tree::default();
    let mut level = vec![root.to_path_buf()];
    let mut depth = 1;
    let mut seen = 0usize;
    while !level.is_empty() && depth <= max_depth {
        let mut next = Vec::new();
        for dir in level {
            if Instant::now() >= deadline {
                tree.stopped = true;
                return tree;
            }
            let Ok(read) = std::fs::read_dir(&dir) else { continue };
            let mut items: Vec<(String, PathBuf, std::fs::FileType, u64)> = read
                .flatten()
                .filter_map(|e| {
                    let ft = e.file_type().ok()?;
                    let size = if ft.is_file() { e.metadata().map_or(0, |m| m.len()) } else { 0 };
                    Some((e.file_name().to_string_lossy().into_owned(), e.path(), ft, size))
                })
                .collect();
            items.sort_by(|a, b| a.0.cmp(&b.0));
            for (name, path, ft, size) in items {
                if name.starts_with('.') || ft.is_symlink() {
                    continue;
                }
                let judged: &Path = base.and_then(|b| path.strip_prefix(b).ok()).unwrap_or(path.as_path());
                if refused(judged) {
                    continue;
                }
                if !ft.is_dir() && !ft.is_file() {
                    continue;
                }
                seen += 1;
                if seen > cap {
                    tree.capped = true;
                    return tree;
                }
                if ft.is_dir() {
                    if depth < max_depth && !orient::SKIP_DIRS.contains(&name.to_ascii_lowercase().as_str()) {
                        next.push(path.clone());
                    }
                    tree.entries.push(Entry { path, name, depth, size: 0, dir: true });
                } else {
                    tree.entries.push(Entry { path, name, depth, size, dir: false });
                }
            }
        }
        level = next;
        depth += 1;
    }
    tree
}

/// The project's own walk: like [`bfs`] (same entries, same order, hidden entries and links left out, build output
/// and dependency folders listed and never entered) but what the project's `.gitignore` files ignore is not there,
/// so generated output and vendored trees neither use up the entry cap nor match a word of the message.
pub(super) fn ignore_walk(root: &Path, cap: usize, deadline: Instant) -> Tree {
    let mut tree = Tree::default();
    let kept: std::sync::Arc<std::sync::Mutex<Vec<PathBuf>>> = Default::default();
    let note = kept.clone();
    let walk = ignore::WalkBuilder::new(root)
        .require_git(false)
        .sort_by_file_name(|a, b| a.cmp(b))
        .filter_entry(move |e| {
            let is_dir = e.file_type().is_some_and(|t| t.is_dir());
            let name = e.file_name().to_string_lossy().to_ascii_lowercase();
            if e.depth() > 0 && is_dir && orient::SKIP_DIRS.contains(&name.as_str()) {
                // listed by name, never entered
                note.lock().unwrap_or_else(|p| p.into_inner()).push(e.path().to_path_buf());
                return false;
            }
            true
        })
        .build();
    let mut seen = 0usize;
    for e in walk.flatten() {
        if e.depth() == 0 {
            continue;
        }
        if Instant::now() >= deadline {
            tree.stopped = true;
            break;
        }
        let Some(ft) = e.file_type() else { continue };
        let Ok(rel) = e.path().strip_prefix(root) else { continue };
        if ft.is_symlink() || refused(rel) || !(ft.is_dir() || ft.is_file()) {
            continue;
        }
        seen += 1;
        if seen > cap {
            tree.capped = true;
            break;
        }
        let size = if ft.is_file() { e.metadata().map_or(0, |m| m.len()) } else { 0 };
        tree.entries.push(Entry {
            path: e.path().to_path_buf(),
            name: e.file_name().to_string_lossy().into_owned(),
            depth: e.depth(),
            size,
            dir: ft.is_dir(),
        });
    }
    let skipped = std::mem::take(&mut *kept.lock().unwrap_or_else(|p| p.into_inner()));
    for path in skipped {
        let Ok(rel) = path.strip_prefix(root) else { continue };
        let name = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
        if name.starts_with('.') || refused(rel) {
            continue;
        }
        tree.entries.push(Entry { depth: rel.components().count(), path, name, size: 0, dir: true });
    }
    // level by level, each folder's entries by name, as the breadth first walk gives them
    tree.entries.sort_by(|a, b| a.depth.cmp(&b.depth).then_with(|| a.path.cmp(&b.path)));
    tree
}

/// The project's walk, once: every file and folder to the walk cap.
pub(super) fn project_tree<'a>(cell: &'a mut Option<Tree>, ctx: &Ctx) -> &'a Tree {
    cell.get_or_insert_with(|| match &ctx.root {
        Some(root) => ignore_walk(root, orient::WALK_CAP, ctx.deadline),
        None => Tree::default(),
    })
}

/// The source files of a walk, counted up to 201: 201 too when the walk did not reach the end.
pub(super) fn count_sources(tree: &Tree) -> usize {
    let n = tree.files().filter(|e| is_source(&e.path)).count();
    if n >= SOURCES_PAST || tree.incomplete() {
        SOURCES_PAST
    } else {
        n
    }
}

/// The entries of a folder as a listing shows them: folders (with a trailing `/`) first, then files with their size.
/// Hidden entries, links and refused paths are left out; the folders of build output are shown by name.
pub(super) fn listing(dir: &Path, base: Option<&Path>) -> Vec<String> {
    let Ok(read) = std::fs::read_dir(dir) else { return Vec::new() };
    let mut dirs = Vec::new();
    let mut files = Vec::new();
    for e in read.flatten().take(LISTING_READ) {
        let name = e.file_name().to_string_lossy().into_owned();
        if name.starts_with('.') {
            continue;
        }
        let Ok(ft) = e.file_type() else { continue };
        if ft.is_symlink() {
            continue;
        }
        let path = e.path();
        let judged: &Path = base.and_then(|b| path.strip_prefix(b).ok()).unwrap_or(path.as_path());
        if refused(judged) {
            continue;
        }
        if ft.is_dir() {
            dirs.push(format!("{name}/"));
        } else if ft.is_file() {
            files.push((name, e.metadata().map_or(0, |m| m.len())));
        }
    }
    dirs.sort();
    files.sort();
    dirs.into_iter().chain(files.into_iter().map(|(n, s)| format!("{n} {}", size_text(s)))).collect()
}

// ---- reading ----

pub(super) fn size_text(n: u64) -> String {
    if n < 1_000 {
        format!("{n} B")
    } else if n < 10_000 {
        format!("{:.1} KB", n as f64 / 1_000.0)
    } else if n < 1_000_000 {
        format!("{} KB", (n + 500) / 1_000)
    } else {
        format!("{:.1} MB", n as f64 / 1_000_000.0)
    }
}

/// The longest prefix of `s` of at most `max` bytes that ends at a character.
pub(super) fn cut(s: &str, max: usize) -> &str {
    let mut end = s.len().min(max);
    while !s.is_char_boundary(end) {
        end -= 1;
    }
    &s[..end]
}
