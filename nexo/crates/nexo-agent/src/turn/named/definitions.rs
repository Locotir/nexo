use super::*;

/// The first lines of the text file at `path` (`size` bytes): None for a file that is no text or cannot be read.
pub(super) fn head_of(path: &Path, size: u64) -> Option<Head> {
    use std::io::Read;
    let mut buf = Vec::new();
    std::fs::File::open(path).ok()?.take(COUNT_BYTES).read_to_end(&mut buf).ok()?;
    if buf.contains(&0) {
        return None;
    }
    let text = match std::str::from_utf8(&buf) {
        Ok(t) => t,
        // the read stopped inside a character: not an error
        Err(e) if size > COUNT_BYTES && e.error_len().is_none() => std::str::from_utf8(&buf[..e.valid_up_to()]).ok()?,
        Err(_) => return None,
    };
    let text = &*nexo_core::secrets::hide(text);
    let lines = if size > COUNT_BYTES { None } else { Some(text.lines().count()) };
    let mut head = String::new();
    let mut cut_here = lines.is_none_or(|n| n > HEAD_LINES);
    for line in text.lines().take(HEAD_LINES) {
        let room = HEAD_BYTES.saturating_sub(head.len());
        if line.len() + 1 > room {
            head.push_str(cut(line, room.saturating_sub(1)));
            head.push('\n');
            cut_here = true;
            break;
        }
        head.push_str(line);
        head.push('\n');
    }
    Some(Head { lines, text: head, cut: cut_here })
}

// ---- definitions ----

/// Whether `rest` starts with `name` and the name ends there.
pub(super) fn names(rest: &str, name: &str) -> bool {
    rest.strip_prefix(name)
        .is_some_and(|after| !after.starts_with(|c: char| c.is_alphanumeric() || c == '_' || c == '$'))
}

/// Whether `line` defines `name`: after any modifiers, a keyword that introduces a definition, then the name.
pub(super) fn is_def(line: &str, name: &str) -> bool {
    const KEYS: &[&str] = &[
        "fn",
        "struct",
        "enum",
        "trait",
        "type",
        "union",
        "const",
        "static",
        "mod",
        "module",
        "def",
        "class",
        "function",
        "fun",
        "func",
        "interface",
    ];
    const MODS: &[&str] = &[
        "pub",
        "export",
        "default",
        "async",
        "static",
        "unsafe",
        "extern",
        "const",
        "abstract",
        "final",
        "public",
        "private",
        "protected",
        "internal",
        "open",
        "override",
        "inline",
        "data",
        "sealed",
    ];
    let mut rest = line.trim_start();
    for _ in 0..8 {
        let end = rest.find(|c: char| !(c.is_ascii_alphabetic() || c == '_')).unwrap_or(rest.len());
        let (word, after) = rest.split_at(end);
        if word.is_empty() {
            return false;
        }
        if KEYS.contains(&word) && after.starts_with(char::is_whitespace) {
            let mut tail = after.trim_start();
            // a Go method: `func (s *Srv) Handle`
            if word == "func" && tail.starts_with('(') {
                match tail.find(')') {
                    Some(i) => tail = tail[i + 1..].trim_start(),
                    None => return false,
                }
            }
            if names(tail, name) {
                return true;
            }
        }
        if !MODS.contains(&word) {
            return false;
        }
        let mut next = after;
        if word == "pub" && next.starts_with('(') {
            match next.find(')') {
                Some(i) => next = &next[i + 1..],
                None => return false,
            }
        } else if word == "extern" {
            let t = next.trim_start();
            if let Some(q) = t.strip_prefix('"') {
                match q.find('"') {
                    Some(i) => next = &q[i + 1..],
                    None => return false,
                }
            }
        }
        if !next.is_empty() && !next.starts_with(char::is_whitespace) {
            return false;
        }
        rest = next.trim_start();
    }
    false
}

/// The files the definition search reads: source code, not the data formats the source extensions also hold.
pub(super) fn scans_for_defs(p: &Path) -> bool {
    is_source(p)
        && !p
            .extension()
            .and_then(|e| e.to_str())
            .is_some_and(|e| matches!(e, "toml" | "json" | "yaml" | "yml" | "csv" | "tsv"))
}

/// Where each of `words` is defined in the project's source files: one pass over the files for all of them, each
/// file read only when it holds one of the words, at most [`DEFS_PER_WORD`] definitions per word.
pub(super) fn find_defs(ctx: &Ctx, tree: &Tree, words: &[String]) -> Vec<FoundDef> {
    let mut found: Vec<Vec<(PathBuf, u64, usize)>> = vec![Vec::new(); words.len()];
    let mut read = 0u64;
    for e in tree.files() {
        if found.iter().all(|f| f.len() >= DEFS_PER_WORD) || Instant::now() >= ctx.deadline {
            break;
        }
        if e.size == 0 || e.size > DEF_FILE_BYTES || !scans_for_defs(&e.path) {
            continue;
        }
        read += e.size;
        if read > DEF_READ_BYTES {
            break;
        }
        let Ok(text) = std::fs::read_to_string(&e.path) else { continue };
        if !words.iter().any(|w| text.contains(w.as_str())) {
            continue;
        }
        for (i, line) in text.lines().enumerate() {
            for (k, w) in words.iter().enumerate() {
                if found[k].len() < DEFS_PER_WORD && line.contains(w.as_str()) && is_def(line, w) {
                    found[k].push((e.path.clone(), e.size, i + 1));
                }
            }
        }
    }
    let mut out = Vec::new();
    for (word, hits) in words.iter().zip(found) {
        let Some((real, _, line)) = hits.first().cloned() else { continue };
        let excerpt = excerpt_at(&real, line);
        let defs = hits.into_iter().map(|(p, size, line)| Def { shown: ctx.shown(&p), size, line }).collect();
        out.push(FoundDef { word: word.clone(), real, defs, excerpt });
    }
    out
}

/// Lines `line..` of the file at `path`: at most 40 lines and 2 KB, with the numbers of the first and last.
pub(super) fn excerpt_at(path: &Path, line: usize) -> Option<(usize, usize, String)> {
    let text = std::fs::read_to_string(path).ok()?;
    let text = nexo_core::secrets::hide(&text);
    let mut out = String::new();
    let mut last = line;
    for (i, l) in text.lines().enumerate().skip(line.saturating_sub(1)).take(EXCERPT_LINES) {
        let room = EXCERPT_BYTES.saturating_sub(out.len());
        if l.len() + 1 > room {
            if out.is_empty() {
                out.push_str(cut(l, room.saturating_sub(1)));
                out.push('\n');
                last = i + 1;
            }
            break;
        }
        out.push_str(l);
        out.push('\n');
        last = i + 1;
    }
    (!out.is_empty()).then_some((line, last, out))
}

// ---- find ----

pub(super) fn extension_of(p: &Path) -> Option<String> {
    p.extension().map(|e| e.to_string_lossy().to_ascii_lowercase())
}

pub(super) fn file_of(ctx: &Ctx, real: PathBuf, size: u64, how: How, matches: usize, search: bool) -> FoundFile {
    let project = ctx.in_project(&real);
    let head = if search { head_of(&real, size) } else { None };
    FoundFile { shown: ctx.shown(&real), real, size, how, matches, project, head }
}
