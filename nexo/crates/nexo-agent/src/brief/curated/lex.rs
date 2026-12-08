use std::hash::{BuildHasherDefault, Hasher};

use super::*;

/// Fast non-cryptographic hasher for internal word-id and string interning tables.
#[derive(Default)]
pub(super) struct FxHasher(u64);

impl Hasher for FxHasher {
    #[inline]
    fn finish(&self) -> u64 {
        self.0
    }

    #[inline]
    fn write(&mut self, mut bytes: &[u8]) {
        const K: u64 = 0x517cc1b727220a95;
        let mut h = self.0;
        while bytes.len() >= 8 {
            let w = u64::from_ne_bytes(bytes[..8].try_into().unwrap());
            h = (h.rotate_left(5) ^ w).wrapping_mul(K);
            bytes = &bytes[8..];
        }
        if bytes.len() >= 4 {
            let w = u64::from(u32::from_ne_bytes(bytes[..4].try_into().unwrap()));
            h = (h.rotate_left(5) ^ w).wrapping_mul(K);
            bytes = &bytes[4..];
        }
        if bytes.len() >= 2 {
            let w = u64::from(u16::from_ne_bytes(bytes[..2].try_into().unwrap()));
            h = (h.rotate_left(5) ^ w).wrapping_mul(K);
            bytes = &bytes[2..];
        }
        if let Some(&b) = bytes.first() {
            h = (h.rotate_left(5) ^ u64::from(b)).wrapping_mul(K);
        }
        self.0 = h;
    }

    #[inline]
    fn write_u32(&mut self, i: u32) {
        self.0 = (self.0.rotate_left(5) ^ u64::from(i)).wrapping_mul(0x517cc1b727220a95);
    }

    #[inline]
    fn write_usize(&mut self, i: usize) {
        self.0 = (self.0.rotate_left(5) ^ (i as u64)).wrapping_mul(0x517cc1b727220a95);
    }
}

pub(super) type FxBuildHasher = BuildHasherDefault<FxHasher>;
pub(super) type FxHashMap<K, V> = HashMap<K, V, FxBuildHasher>;
pub(super) type FxHashSet<K> = HashSet<K, FxBuildHasher>;

/// A set of interned words, sorted.
pub(super) type Set = Vec<u32>;

pub(super) fn has(s: &Set, w: u32) -> bool {
    s.binary_search(&w).is_ok()
}

pub(super) fn union_refs<'a>(sets: impl IntoIterator<Item = &'a [u32]>) -> Set {
    let mut out: Set = Vec::new();
    for s in sets {
        out.extend_from_slice(s);
    }
    out.sort_unstable();
    out.dedup();
    out
}

pub(super) trait Interner {
    fn id(&mut self, w: &str) -> u32;
}

/// Words, interned.
#[derive(Default)]
pub(super) struct Lex {
    pub(super) ids: FxHashMap<String, u32>,
    pub(super) strs: Vec<String>,
}

impl Interner for Lex {
    #[inline]
    fn id(&mut self, w: &str) -> u32 {
        if let Some(&k) = self.ids.get(w) {
            return k;
        }
        let k = self.strs.len() as u32;
        self.ids.insert(w.to_string(), k);
        self.strs.push(w.to_string());
        k
    }
}

impl Lex {
    pub(super) fn id(&mut self, w: &str) -> u32 {
        <Self as Interner>::id(self, w)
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
        analyze_with(self, text)
    }

    pub(super) fn terms(&mut self, text: &str) -> Set {
        self.analyze(text).0
    }
}

/// Read-only overlay over a cached [`Lex`] that interns task-only words locally without mutating or cloning [`Lex`].
pub(super) struct QueryLex<'a> {
    base: &'a Lex,
    extra_ids: FxHashMap<String, u32>,
    extra_strs: Vec<String>,
}

impl<'a> QueryLex<'a> {
    pub(super) fn new(base: &'a Lex) -> QueryLex<'a> {
        QueryLex { base, extra_ids: FxHashMap::default(), extra_strs: Vec::new() }
    }

    #[inline]
    pub(super) fn get(&self, w: &str) -> Option<u32> {
        self.base.ids.get(w).or_else(|| self.extra_ids.get(w)).copied()
    }

    #[inline]
    pub(super) fn str(&self, id: u32) -> &str {
        let i = id as usize;
        if i < self.base.strs.len() {
            &self.base.strs[i]
        } else {
            &self.extra_strs[i - self.base.strs.len()]
        }
    }

    pub(super) fn analyze(&mut self, text: &str) -> (Set, Set) {
        analyze_with(self, text)
    }

    pub(super) fn terms(&mut self, text: &str) -> Set {
        self.analyze(text).0
    }
}

impl Interner for QueryLex<'_> {
    #[inline]
    fn id(&mut self, w: &str) -> u32 {
        if let Some(&k) = self.base.ids.get(w) {
            return k;
        }
        if let Some(&k) = self.extra_ids.get(w) {
            return k;
        }
        let k = (self.base.strs.len() + self.extra_strs.len()) as u32;
        self.extra_ids.insert(w.to_string(), k);
        self.extra_strs.push(w.to_string());
        k
    }
}

/// Calls `f` for every non-stop 5-char stem token in `text` (the topic-word half of [`analyze_with`]),
/// without allocating for ASCII tokens.
pub(super) fn for_each_stem(text: &str, mut f: impl FnMut(&str)) {
    let st = stop();
    let mut ascii_buf = [0u8; 64];
    for tok in text.split(|c: char| !py::is_alnum(c)).filter(|t| !t.is_empty()) {
        for_each_hump(tok, |part| {
            if part.is_ascii() {
                let b = part.as_bytes();
                if b.len() < 3 || b.iter().all(u8::is_ascii_digit) {
                    return;
                }
                if b.len() <= ascii_buf.len() {
                    for (dst, &src) in ascii_buf.iter_mut().zip(b) {
                        *dst = src.to_ascii_lowercase();
                    }
                    let low = std::str::from_utf8(&ascii_buf[..b.len()]).unwrap();
                    if !st.contains(low) {
                        f(&low[..b.len().min(5)]);
                    }
                } else {
                    let low = part.to_ascii_lowercase();
                    if !st.contains(low.as_str()) {
                        f(&low[..5]);
                    }
                }
            } else {
                if py::len(part) < 3 || part.chars().all(py::is_digit) {
                    return;
                }
                let low = py::lower(part);
                if !st.contains(low.as_str()) {
                    f(py::prefix(&low, 5));
                }
            }
        });
    }
}

/// Calls `f` for every term (distinctive words + stems) in `text` without allocating.
pub(super) fn for_each_term_str(text: &str, mut f: impl FnMut(&str)) {
    for_each_word(text, &mut f);
    for_each_stem(text, f);
}

fn analyze_with(lex: &mut impl Interner, text: &str) -> (Set, Set) {
    let mut names: Set = Vec::new();
    for_each_word(text, |w| names.push(lex.id(w)));
    names.sort_unstable();
    names.dedup();
    let mut out = names.clone();
    for_each_stem(text, |stem| out.push(lex.id(stem)));
    out.sort_unstable();
    out.dedup();
    (out, names)
}

#[inline]
fn next_char(text: &str, i: usize) -> Option<(char, usize)> {
    let b = *text.as_bytes().get(i)?;
    if b < 0x80 {
        Some((b as char, i + 1))
    } else {
        let c = text[i..].chars().next()?;
        Some((c, i + c.len_utf8()))
    }
}

/// Calls `f` for each slice cut where an ASCII lower-case letter meets an upper-case one (camelCase).
#[inline]
fn for_each_hump<'a>(tok: &'a str, mut f: impl FnMut(&'a str)) {
    let b = tok.as_bytes();
    let mut start = 0;
    for k in 1..b.len() {
        if b[k - 1].is_ascii_lowercase() && b[k].is_ascii_uppercase() {
            f(&tok[start..k]);
            start = k;
        }
    }
    f(&tok[start..]);
}

pub(super) fn distinctive(w: &str) -> bool {
    if w.is_ascii() {
        let b = w.as_bytes();
        if b.len() < 4 {
            return false;
        }
        if b.iter().all(u8::is_ascii_digit) {
            if b.len() == 4 {
                let v = u32::from(b[0] - b'0') * 1000
                    + u32::from(b[1] - b'0') * 100
                    + u32::from(b[2] - b'0') * 10
                    + u32::from(b[3] - b'0');
                return !(1900..=2099).contains(&v);
            }
            return true;
        }
        let mut has_tail_upper = false;
        let mut has_tail_lower = false;
        for (idx, &ch) in b.iter().enumerate() {
            if ch == b'_' || ch == b'$' || ch.is_ascii_digit() {
                return true;
            }
            if idx > 0 {
                has_tail_upper |= ch.is_ascii_uppercase();
                has_tail_lower |= ch.is_ascii_lowercase();
                if has_tail_upper && has_tail_lower {
                    return true;
                }
            }
        }
        return false;
    }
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

/// Calls `f` for each match of `[A-Za-z_$][\w$]*(?:[./-][\w$]+)*|\d+(?:\.\d+)+|\d{4,}` without allocating a char table.
fn for_each_word_match<'a>(text: &'a str, mut f: impl FnMut(&'a str)) {
    let bytes = text.as_bytes();
    let len = bytes.len();
    let mut i = 0;
    while i < len {
        let b = bytes[i];
        if b < 0x80 {
            if b.is_ascii_alphabetic() || b == b'_' || b == b'$' {
                let mut k = i + 1;
                while let Some((c, nk)) = next_char(text, k) {
                    if py::is_word(c) {
                        k = nk;
                    } else {
                        break;
                    }
                }
                while k < len && matches!(bytes[k], b'.' | b'/' | b'-') {
                    if let Some((c, nk)) = next_char(text, k + 1) {
                        if py::is_word(c) {
                            k = nk;
                            while let Some((c2, nk2)) = next_char(text, k) {
                                if py::is_word(c2) {
                                    k = nk2;
                                } else {
                                    break;
                                }
                            }
                            continue;
                        }
                    }
                    break;
                }
                f(&text[i..k]);
                i = k;
                continue;
            }
            if b.is_ascii_digit() {
                let mut k = i + 1;
                let mut digits = 1usize;
                while let Some((c, nk)) = next_char(text, k) {
                    if py::is_decimal(c) {
                        digits += 1;
                        k = nk;
                    } else {
                        break;
                    }
                }
                let run = k;
                while k < len && bytes[k] == b'.' {
                    if let Some((c, nk)) = next_char(text, k + 1) {
                        if py::is_decimal(c) {
                            k = nk;
                            while let Some((c2, nk2)) = next_char(text, k) {
                                if py::is_decimal(c2) {
                                    k = nk2;
                                } else {
                                    break;
                                }
                            }
                            continue;
                        }
                    }
                    break;
                }
                if k > run {
                    f(&text[i..k]);
                    i = k;
                } else if digits >= 4 {
                    f(&text[i..run]);
                    i = run;
                } else {
                    i = run;
                }
                continue;
            }
            i += 1;
        } else {
            let c = text[i..].chars().next().unwrap();
            let next_i = i + c.len_utf8();
            if py::is_decimal(c) {
                let mut k = next_i;
                let mut digits = 1usize;
                while let Some((c2, nk)) = next_char(text, k) {
                    if py::is_decimal(c2) {
                        digits += 1;
                        k = nk;
                    } else {
                        break;
                    }
                }
                let run = k;
                while k < len && bytes[k] == b'.' {
                    if let Some((c2, nk)) = next_char(text, k + 1) {
                        if py::is_decimal(c2) {
                            k = nk;
                            while let Some((c3, nk2)) = next_char(text, k) {
                                if py::is_decimal(c3) {
                                    k = nk2;
                                } else {
                                    break;
                                }
                            }
                            continue;
                        }
                    }
                    break;
                }
                if k > run {
                    f(&text[i..k]);
                    i = k;
                } else if digits >= 4 {
                    f(&text[i..run]);
                    i = run;
                } else {
                    i = run;
                }
            } else {
                i = next_i;
            }
        }
    }
}

/// Distinctive tokens: paths, file names, versions, long numbers and code-like
/// identifiers (`_`, `$`, digits, camelCase), at least 4 characters; dotted
/// names split, names any model knows left out.
pub(super) fn words<'a>(text: &'a str, out: &mut Vec<&'a str>) {
    for_each_word(text, |w| out.push(w));
}

pub(super) fn for_each_word<'a>(text: &'a str, mut f: impl FnMut(&'a str)) {
    let common = general();
    let mut ext_buf = [0u8; 16];
    for_each_word_match(text, |w| {
        let first_digit = if w.as_bytes()[0] < 0x80 {
            w.as_bytes()[0].is_ascii_digit()
        } else {
            w.chars().next().is_some_and(py::is_digit)
        };
        if w.contains('/') || first_digit {
            let ok = if w.is_ascii() {
                w.len() >= 4 && (!w.as_bytes().iter().all(u8::is_ascii_digit) || distinctive(w))
            } else {
                py::len(w) >= 4 && (!w.chars().all(py::is_digit) || distinctive(w))
            };
            if ok && !common.contains(w) {
                f(w);
            }
            return;
        }
        if let Some((_, ext)) = w.rsplit_once('.') {
            let is_known_ext = |ext_low: &str| {
                FILE_EXT.contains(&ext_low)
                    || (w.as_bytes().iter().filter(|&&b| b == b'.').count() >= 2 && TLD.contains(&ext_low))
            };
            let matched_ext = if ext.is_ascii() && ext.len() <= ext_buf.len() {
                for (dst, &src) in ext_buf.iter_mut().zip(ext.as_bytes()) {
                    *dst = src.to_ascii_lowercase();
                }
                let ext_low = std::str::from_utf8(&ext_buf[..ext.len()]).unwrap();
                is_known_ext(ext_low)
            } else {
                let ext_low = py::lower(ext);
                is_known_ext(&ext_low)
            };
            if matched_ext {
                if py::len(w) >= 4 && !common.contains(w) {
                    f(w); // a file name or a host name
                }
                return;
            }
            for part in w.split('.') {
                if distinctive(part) && !common.contains(part) {
                    f(part);
                }
            }
        } else if distinctive(w) && !common.contains(w) {
            f(w);
        }
    });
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
    let mut k = 0;
    while let Some((c, nk)) = next_char(line, k) {
        if py::is_space(c) {
            k = nk;
        } else {
            break;
        }
    }
    let d = k;
    while let Some((c, nk)) = next_char(line, k) {
        if py::is_decimal(c) {
            k = nk;
        } else {
            break;
        }
    }
    if k == d {
        return line;
    }
    match next_char(line, k) {
        Some(('\t' | '→', nk)) => &line[nk..],
        Some((':', nk)) => match next_char(line, nk) {
            Some((c2, nk2)) if py::is_space(c2) => &line[nk2..],
            _ => line,
        },
        Some((s, nk)) if py::is_space(s) => match next_char(line, nk) {
            Some(('|', nk2)) => match next_char(line, nk2) {
                Some((c3, nk3)) if py::is_space(c3) => &line[nk3..],
                _ => line,
            },
            _ => line,
        },
        _ => line,
    }
}

/// `"     8│ "`, `"  8\t"`, `"8 | "`: a line-number prefix, as the briefing strips it to weigh a line.
pub(super) fn strip_brief_lineno(line: &str) -> &str {
    let mut k = 0;
    while let Some((c, nk)) = next_char(line, k) {
        if py::is_space(c) {
            k = nk;
        } else {
            break;
        }
    }
    let d0 = k;
    while let Some((c, nk)) = next_char(line, k) {
        if py::is_decimal(c) {
            k = nk;
        } else {
            break;
        }
    }
    if k == d0 {
        return line;
    }
    let mut last_tab_after: Option<usize> = None;
    while let Some((c, nk)) = next_char(line, k) {
        if py::is_space(c) {
            if c == '\t' {
                last_tab_after = Some(nk);
            }
            k = nk;
        } else {
            break;
        }
    }
    let mut end = match next_char(line, k) {
        Some(('│' | '|', nk)) => nk,
        _ => match last_tab_after {
            Some(t) => t,
            None => return line,
        },
    };
    if let Some((c, nk)) = next_char(line, end) {
        if py::is_space(c) {
            end = nk;
        }
    }
    &line[end..]
}

/// Line and byte ranges `(start_line, end_line, start_byte, end_byte)` cut at blank lines (line-number prefixes ignored).
pub(super) fn split_paragraph_bytes(text: &str) -> Vec<(usize, usize, usize, usize)> {
    let mut out: Vec<(usize, usize, usize, usize)> = vec![];
    let mut start_line = 0;
    let mut start_byte = 0;
    let mut count = 0;
    let mut cur_byte = 0;
    for (i, line) in text.split('\n').enumerate() {
        let line_end = cur_byte + line.len();
        count = i + 1;
        let blank = py::strip(strip_mechanical_lineno(line)).is_empty();
        let n = i + 1 - start_line;
        if (blank && n >= 4) || n >= MAX_CHUNK_LINES {
            out.push((start_line, i + 1, start_byte, line_end));
            start_line = i + 1;
            start_byte = (line_end + 1).min(text.len());
        }
        cur_byte = line_end + 1;
    }
    if start_line < count {
        match out.last_mut() {
            Some(last) if count - start_line < 3 => {
                last.1 = count;
                last.3 = text.len();
            }
            _ => out.push((start_line, count, start_byte, text.len())),
        }
    }
    out
}

/// Line ranges `[start, end)` cut at blank lines (line-number prefixes ignored).
#[cfg(test)]
pub(super) fn split_paragraphs(text: &str) -> Vec<(usize, usize)> {
    split_paragraph_bytes(text).into_iter().map(|(a, b, _, _)| (a, b)).collect()
}

pub(super) fn is_error(text: &str) -> bool {
    py::contains_any_folded(
        text,
        &["error", "exception", "traceback", "failed", "failure", "fatal", "panic", "denied", "not found"],
    )
}

// ------------------------------------------------------------ tools
