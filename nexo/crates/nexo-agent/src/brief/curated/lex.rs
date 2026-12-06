use super::*;

/// A set of interned words, sorted.
pub(super) type Set = Vec<u32>;

pub(super) fn has(s: &Set, w: u32) -> bool {
    s.binary_search(&w).is_ok()
}

pub(super) fn union(sets: impl IntoIterator<Item = Set>) -> Set {
    let mut out: Set = sets.into_iter().flatten().collect();
    out.sort_unstable();
    out.dedup();
    out
}

/// Words, interned.
#[derive(Default)]
pub(super) struct Lex {
    pub(super) ids: HashMap<String, u32>,
    pub(super) strs: Vec<String>,
}

impl Lex {
    pub(super) fn id(&mut self, w: &str) -> u32 {
        if let Some(&k) = self.ids.get(w) {
            return k;
        }
        let k = self.strs.len() as u32;
        self.ids.insert(w.to_string(), k);
        self.strs.push(w.to_string());
        k
    }

    pub(super) fn set<'a>(&mut self, ws: impl IntoIterator<Item = &'a str>) -> Set {
        let mut out: Set = ws.into_iter().map(|w| self.id(w)).collect();
        out.sort_unstable();
        out.dedup();
        out
    }

    /// `hindsight.words`.
    pub(super) fn words(&mut self, text: &str) -> Set {
        let mut ws = vec![];
        words(text, &mut ws);
        self.set(ws)
    }

    /// (`learn.terms`, `hindsight.words`) of a text: the topic words (which hold the names) and the names.
    pub(super) fn analyze(&mut self, text: &str) -> (Set, Set) {
        let mut ws = vec![];
        words(text, &mut ws);
        let names = self.set(ws.iter().copied());
        let mut out = names.clone();
        for tok in text.split(|c: char| !py::is_alnum(c)).filter(|t| !t.is_empty()) {
            for part in humps(tok) {
                if py::len(part) < 3 || part.chars().all(py::is_digit) {
                    continue;
                }
                let low = py::lower(part);
                if !stop().contains(low.as_str()) {
                    out.push(self.id(py::prefix(&low, 5)));
                }
            }
        }
        out.sort_unstable();
        out.dedup();
        (out, names)
    }

    pub(super) fn terms(&mut self, text: &str) -> Set {
        self.analyze(text).0
    }
}

/// A token cut where an ASCII lower-case letter meets an upper-case one (camelCase).
pub(super) fn humps(tok: &str) -> Vec<&str> {
    let b = tok.as_bytes();
    let mut out = vec![];
    let mut start = 0;
    for k in 1..b.len() {
        if b[k - 1].is_ascii_lowercase() && b[k].is_ascii_uppercase() {
            out.push(&tok[start..k]);
            start = k;
        }
    }
    out.push(&tok[start..]);
    out
}

pub(super) fn distinctive(w: &str) -> bool {
    let n = py::len(w);
    if n < 4 {
        return false;
    }
    if w.chars().all(py::is_digit) {
        // years are everywhere
        return !(n == 4 && py::int_value(w).is_some_and(|v| (1900..=2099).contains(&v)));
    }
    let tail = w.chars().skip(1);
    w.contains(['_', '$'])
        || w.chars().any(py::is_digit)
        || (tail.clone().any(py::changes_lower) && tail.clone().any(py::changes_upper))
}

/// What `[A-Za-z_$][\w$]*(?:[./-][\w$]+)*|\d+(?:\.\d+)+|\d{4,}` finds.
pub(super) fn word_matches(text: &str) -> Vec<&str> {
    let cs: Vec<(usize, char)> = text.char_indices().collect();
    let n = cs.len();
    let at = |k: usize| if k < n { cs[k].0 } else { text.len() };
    let mut out = vec![];
    let mut i = 0;
    while i < n {
        let c = cs[i].1;
        let mut end = None;
        if c.is_ascii_alphabetic() || c == '_' || c == '$' {
            let mut k = i + 1;
            while k < n && py::is_word(cs[k].1) {
                k += 1;
            }
            while k + 1 < n && matches!(cs[k].1, '.' | '/' | '-') && py::is_word(cs[k + 1].1) {
                k += 2;
                while k < n && py::is_word(cs[k].1) {
                    k += 1;
                }
            }
            end = Some(k);
        } else if py::is_decimal(c) {
            let mut k = i + 1;
            while k < n && py::is_decimal(cs[k].1) {
                k += 1;
            }
            let run = k;
            while k + 1 < n && cs[k].1 == '.' && py::is_decimal(cs[k + 1].1) {
                k += 2;
                while k < n && py::is_decimal(cs[k].1) {
                    k += 1;
                }
            }
            if k > run {
                end = Some(k);
            } else if run - i >= 4 {
                end = Some(run);
            }
        }
        match end {
            Some(k) => {
                out.push(&text[cs[i].0..at(k)]);
                i = k;
            }
            None => i += 1,
        }
    }
    out
}

/// Distinctive tokens: paths, file names, versions, long numbers and code-like
/// identifiers (`_`, `$`, digits, camelCase), at least 4 characters; dotted
/// names split, names any model knows left out.
pub(super) fn words<'a>(text: &'a str, out: &mut Vec<&'a str>) {
    let common = general();
    for w in word_matches(text) {
        if w.contains('/') || w.chars().next().is_some_and(py::is_digit) {
            let ok = py::len(w) >= 4 && (!w.chars().all(py::is_digit) || distinctive(w));
            if ok && !common.contains(w) {
                out.push(w);
            }
            continue;
        }
        let parts: Vec<&str> = w.split('.').collect();
        if parts.len() > 1 {
            let last = py::lower(parts[parts.len() - 1]);
            if FILE_EXT.contains(&last.as_str()) || (parts.len() > 2 && TLD.contains(&last.as_str())) {
                if py::len(w) >= 4 && !common.contains(w) {
                    out.push(w); // a file name or a host name
                }
                continue;
            }
        }
        for part in parts {
            if distinctive(part) && !common.contains(part) {
                out.push(part);
            }
        }
    }
}

pub(super) fn is_request(text: &str) -> bool {
    const NOT: &[&str] = &[
        "<system-reminder>",
        "<local-command",
        "<command-",
        "Caveat:",
        "[Request interrupted",
        "[background jobs ended]",
    ];
    !py::strip(text).is_empty() && {
        let t = text.trim_start_matches(py::is_space);
        // the line that says a goal is not running comes first in a request nexo started by itself
        let t =
            nexo_core::agent::goal_state_line_of(t).map_or(t, |line| t[line.len()..].trim_start_matches(py::is_space));
        !t.is_empty() && !NOT.iter().any(|p| t.starts_with(p))
    }
}

/// `"  12\t"`, `"12→"`, `"12: "`, `"12 | "`: the prefix file viewers put on a line.
pub(super) fn strip_mechanical_lineno(line: &str) -> &str {
    let cs: Vec<(usize, char)> = line.char_indices().collect();
    let mut k = 0;
    while k < cs.len() && py::is_space(cs[k].1) {
        k += 1;
    }
    let d = k;
    while k < cs.len() && py::is_decimal(cs[k].1) {
        k += 1;
    }
    if k == d || k >= cs.len() {
        return line;
    }
    let c = |j: usize| cs.get(j).map(|x| x.1);
    let end = match cs[k].1 {
        '\t' | '→' => k + 1,
        ':' if c(k + 1).is_some_and(py::is_space) => k + 2,
        s if py::is_space(s) && c(k + 1) == Some('|') && c(k + 2).is_some_and(py::is_space) => k + 3,
        _ => return line,
    };
    match cs.get(end) {
        Some(&(b, _)) => &line[b..],
        None => "",
    }
}

/// `"     8│ "`, `"  8\t"`, `"8 | "`: a line-number prefix, as the briefing strips it to weigh a line.
pub(super) fn strip_brief_lineno(line: &str) -> &str {
    let cs: Vec<(usize, char)> = line.char_indices().collect();
    let n = cs.len();
    let mut k = 0;
    while k < n && py::is_space(cs[k].1) {
        k += 1;
    }
    let d0 = k;
    while k < n && py::is_decimal(cs[k].1) {
        k += 1;
    }
    if k == d0 {
        return line;
    }
    let d = k;
    while k < n && py::is_space(cs[k].1) {
        k += 1;
    }
    let mut end = if k < n && matches!(cs[k].1, '│' | '|') {
        k + 1
    } else {
        match (d..k).rev().find(|&j| cs[j].1 == '\t') {
            Some(t) => t + 1,
            None => return line,
        }
    };
    if end < n && py::is_space(cs[end].1) {
        end += 1;
    }
    if end < n {
        &line[cs[end].0..]
    } else {
        ""
    }
}

/// Line ranges `[start, end)` cut at blank lines (line-number prefixes ignored).
pub(super) fn split_paragraphs(text: &str) -> Vec<(usize, usize)> {
    let mut out: Vec<(usize, usize)> = vec![];
    let mut start = 0;
    let mut count = 0;
    for (i, line) in text.split('\n').enumerate() {
        count = i + 1;
        let blank = py::strip(strip_mechanical_lineno(line)).is_empty();
        let n = i + 1 - start;
        if (blank && n >= 4) || n >= MAX_CHUNK_LINES {
            out.push((start, i + 1));
            start = i + 1;
        }
    }
    if start < count {
        match out.last_mut() {
            Some(last) if count - start < 3 => last.1 = count,
            _ => out.push((start, count)),
        }
    }
    out
}

pub(super) fn is_error(text: &str) -> bool {
    py::contains_any_folded(
        text,
        &["error", "exception", "traceback", "failed", "failure", "fatal", "panic", "denied", "not found"],
    )
}

// ------------------------------------------------------------ tools
