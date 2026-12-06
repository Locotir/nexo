use super::*;

/// What `text` names, looked up on disk. `attachments` are the files the request carries already; `check_words` the
/// words of the project's check command (`cargo test`); `home` the person's home folder. The walks and the
/// definition search stop at `deadline`.
///
/// A message with no path word, file-name word, identifier or check-command words costs nothing: no walk.
///
/// `code` is the evidence that the message is about code, computed from the files and never from verbs: a named
/// project file of a source language (or one not created yet, in a folder that exists), a project folder that holds
/// source files, an attached source file, an identifier the project defines, or the check command's own words.
/// Paths outside the project never give it. `sources` counts the project's source files (up to 201) when `code`.
pub(in crate::turn) fn find(
    text: &str,
    cwd: &Path,
    home: Option<&Path>,
    attachments: &[Attachment],
    check_words: &[String],
    reach: Reach,
    deadline: Instant,
) -> Found {
    let parsed = parse(text);
    let ctx = Ctx::new(cwd, home, deadline);
    let mut f = Found::default();
    let mut seen: HashSet<PathBuf> = HashSet::new();
    for a in attachments {
        let p = if a.path.is_absolute() { a.path.clone() } else { cwd.join(&a.path) };
        let real = p.canonicalize().unwrap_or(p);
        if ctx.in_project(&real) && is_source(&real) {
            f.code = true;
        }
        seen.insert(real);
    }
    if reach == Reach::Direct {
        direct(&ctx, &parsed, &mut seen, &mut f);
        return f;
    }
    if check_hit(&parsed.tokens, check_words) {
        f.code = true;
    }
    let mut project: Option<Tree> = None;
    let mut trees: Vec<Tree> = Vec::new();
    let mut folders_seen: HashSet<PathBuf> = HashSet::new();
    let mut names: Vec<String> = Vec::new();
    let mut absent: Vec<String> = Vec::new();

    // the paths the message writes
    for word in &parsed.words {
        match word {
            Word::Name(n) => names.push(n.clone()),
            Word::Path(p) => match ctx.resolve(p) {
                Res::Refused => {}
                Res::Nothing => absent.push(p.clone()),
                Res::Hit(h) if h.dir => {
                    if !folders_seen.insert(h.real.clone()) {
                        continue;
                    }
                    let base = ctx.base(h.project);
                    let tree = bfs(&h.real, base, NAMED_DEPTH, NAMED_WALK, deadline);
                    if h.project && tree.has_source() {
                        f.code = true;
                    }
                    f.folders.push(FoundFolder { shown: ctx.shown(&h.real), entries: listing(&h.real, base) });
                    trees.push(tree);
                }
                Res::Hit(h) => {
                    if image_type(&h.real).is_some() || !seen.insert(h.real.clone()) {
                        continue;
                    }
                    if h.project && is_source(&h.real) {
                        f.code = true;
                    }
                    f.files.push(file_of(&ctx, h.real, h.size, How::Path, 1, true));
                }
            },
        }
    }

    // the names the message writes: the project, the folders it names, the top level of the home folder
    let mut absent_names: Vec<String> = Vec::new();
    let mut exts: HashSet<String> = HashSet::new();
    let mut home_tree = Tree::default();
    if !names.is_empty() {
        if let Some(h) = &ctx.home_real {
            home_tree = bfs(h, None, 1, NAMED_WALK, deadline);
        }
        let tree = project_tree(&mut project, &ctx);
        let pool: Vec<&Tree> = std::iter::once(tree).chain(trees.iter()).chain(std::iter::once(&home_tree)).collect();
        for t in &pool {
            exts.extend(t.files().filter_map(|e| extension_of(&e.path)));
        }
        for n in &names {
            let mut picked: Vec<(PathBuf, u64)> = Vec::new();
            let mut how = How::Exact;
            for pass in [How::Exact, How::NoCase] {
                for t in &pool {
                    for e in t.files() {
                        let hit = match pass {
                            How::NoCase => e.name.eq_ignore_ascii_case(n),
                            _ => e.name == *n,
                        };
                        let fresh = !seen.contains(&e.path) && !picked.iter().any(|(p, _)| *p == e.path);
                        if hit && fresh && image_type(&e.path).is_none() && picked.len() < MATCHES {
                            picked.push((e.path.clone(), e.size));
                        }
                    }
                }
                if !picked.is_empty() {
                    how = pass;
                    break;
                }
            }
            if picked.is_empty() {
                absent_names.push(n.clone());
                continue;
            }
            let count = picked.len();
            for (p, size) in picked {
                seen.insert(p.clone());
                if ctx.in_project(&p) && is_source(&p) {
                    f.code = true;
                }
                f.files.push(file_of(&ctx, p, size, how, count, true));
            }
        }
    }

    // the identifiers: a project folder of that name, else where the project defines it
    if ctx.root.is_some() && !parsed.idents.is_empty() {
        let tree = project_tree(&mut project, &ctx);
        let mut to_define: Vec<String> = Vec::new();
        let mut folders: Vec<(PathBuf, Tree)> = Vec::new();
        for id in &parsed.idents {
            let dir = tree.entries.iter().find(|e| e.dir && e.depth <= IDENT_DEPTH && e.name == id.name);
            match dir {
                Some(d) => {
                    if folders_seen.insert(d.path.clone()) {
                        let sub = bfs(&d.path, ctx.base(true), NAMED_DEPTH, NAMED_WALK, deadline);
                        folders.push((d.path.clone(), sub));
                    }
                }
                None if !id.dash => to_define.push(id.name.clone()),
                None => {}
            }
        }
        for (path, sub) in folders {
            if sub.has_source() {
                f.code = true;
            }
            f.folders.push(FoundFolder { shown: ctx.shown(&path), entries: listing(&path, ctx.base(true)) });
        }
        if !to_define.is_empty() {
            let defs = find_defs(&ctx, tree, &to_define);
            if !defs.is_empty() {
                f.code = true;
            }
            f.defs = defs;
        }
    }

    // what matched nothing: a line only when the word can be told from noise, and only when the walks reached the end
    let complete = !project.as_ref().is_some_and(Tree::incomplete)
        && !trees.iter().any(Tree::incomplete)
        && !home_tree.incomplete()
        && Instant::now() < deadline;
    for p in &absent {
        let segments = p.trim_end_matches('/').split('/').filter(|s| !s.is_empty()).count();
        if segments < 2 {
            continue;
        }
        let parent = match p.trim_end_matches('/').rsplit_once('/') {
            Some(("", _)) => "/".to_string(),
            Some((head, _)) => head.to_string(),
            None => continue,
        };
        if let Res::Hit(h) = ctx.resolve(&parent) {
            if !h.dir {
                continue;
            }
            // a source file that does not exist yet, in a project folder that does
            if h.project && is_source(Path::new(p)) {
                f.code = true;
            }
            if complete {
                f.missing.push(format!("{p}: no such file or folder"));
            }
        }
    }
    if complete {
        for n in &absent_names {
            let known =
                Path::new(n).extension().is_some_and(|e| exts.contains(&e.to_string_lossy().to_ascii_lowercase()));
            if known {
                f.missing.push(format!(
                    "{n}: no file of that name in the project, the folders this message names or the top level of the \
                     home folder"
                ));
            }
        }
    }

    if f.code && ctx.root.is_some() {
        f.sources = count_sources(project_tree(&mut project, &ctx));
    }
    f
}

/// [`Reach::Direct`]: the project files the message writes a path or a name for, and nothing else.
pub(super) fn direct(ctx: &Ctx, parsed: &Parsed, seen: &mut HashSet<PathBuf>, f: &mut Found) {
    for word in &parsed.words {
        let (w, how) = match word {
            Word::Path(p) => (p, How::Path),
            Word::Name(n) => (n, How::Exact),
        };
        if let Res::Hit(h) = ctx.resolve(w) {
            if h.dir || !h.project || image_type(&h.real).is_some() || !seen.insert(h.real.clone()) {
                continue;
            }
            f.files.push(file_of(ctx, h.real, h.size, how, 1, false));
        }
    }
}

// ---- admit ----
