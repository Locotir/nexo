use super::*;

// ---- words ----

pub(super) enum Word {
    Path(String),
    Name(String),
}

pub(super) struct Ident {
    pub(super) name: String,
    /// A name with `-`: a folder is looked up, never a definition.
    pub(super) dash: bool,
}

pub(super) struct Parsed {
    pub(super) words: Vec<Word>,
    pub(super) idents: Vec<Ident>,
    /// Every word of the message, lowercased and stripped of what is not a letter or a digit.
    pub(super) tokens: Vec<String>,
}

pub(super) fn has_alnum(s: &str) -> bool {
    s.chars().any(char::is_alphanumeric)
}

/// `w` without a trailing compiler or panic location (`:12` or `:12:5`).
pub(super) fn without_location(w: &str) -> &str {
    let mut s = w;
    for _ in 0..2 {
        match s.rsplit_once(':') {
            Some((head, tail)) if !head.is_empty() && !tail.is_empty() && tail.bytes().all(|b| b.is_ascii_digit()) => {
                s = head
            }
            _ => break,
        }
    }
    s
}

/// A word of the message as a path or a name: trimmed as the words of a message are, a location removed.
pub(super) fn cleaned(raw: &str) -> String {
    let strip =
        |c: char| matches!(c, '"' | '\'' | '`' | '(' | ')' | '[' | ']' | '<' | '>' | ',' | ';' | ':' | '!' | '?');
    // a closing bracket may stand before a sentence's full stop: `(src/lib.rs:12).`
    let w = raw.trim_matches(strip).trim_end_matches('.').trim_end_matches(strip);
    let w = without_location(w);
    w.trim_end_matches('.').to_string()
}

/// Whether `w` is a path word: it has a separator and a letter or a digit.
pub(super) fn is_path_word(w: &str) -> bool {
    !w.is_empty()
        && !w.starts_with('@')
        && !w.contains("://")
        && !w.contains('*')
        && (w.contains('/') || cfg!(windows) && w.contains('\\'))
        && has_alnum(w)
}

/// Whether `w` is a file-name word: a stem, a dot and an extension of letters and digits with a letter in it.
pub(super) fn is_name_word(w: &str) -> bool {
    if w.is_empty() || w.starts_with('@') || w.starts_with('.') || w.contains("://") || w.contains('*') {
        return false;
    }
    if w.contains('/') || cfg!(windows) && w.contains('\\') {
        return false;
    }
    match w.rsplit_once('.') {
        Some((stem, ext)) => {
            !stem.is_empty()
                && !ext.is_empty()
                && ext.chars().all(|c| c.is_ascii_alphanumeric())
                && ext.chars().any(|c| c.is_ascii_alphabetic())
        }
        None => false,
    }
}

/// The identifier a word is, when it is a distinctive one (never a plain word).
pub(super) fn ident_of(raw: &str) -> Option<Ident> {
    let core =
        raw.trim_matches(|c: char| matches!(c, '"' | '\'' | '[' | ']' | '<' | '>' | ',' | ';' | ':' | '!' | '?' | '.'));
    let mut core = core.trim_start_matches('(');
    while core.ends_with(')') && core.matches(')').count() > core.matches('(').count() {
        core = &core[..core.len() - 1];
    }
    let written = core.chars().count();
    let ticked = core.len() >= 3 && core.starts_with('`') && core.ends_with('`');
    let inner = core.trim_matches('`');
    let call = inner.ends_with("()");
    let inner = inner.strip_suffix("()").unwrap_or(inner);
    let colons = inner.contains("::");
    let name = inner.rsplit("::").next().unwrap_or(inner);
    if written < 4 || name.is_empty() || !name.chars().any(char::is_alphabetic) {
        return None;
    }
    if !name.chars().all(|c| c.is_alphanumeric() || c == '_' || c == '-') {
        return None;
    }
    if !name.starts_with(|c: char| c.is_alphanumeric() || c == '_') {
        return None;
    }
    let dash = name.contains('-');
    let inner_underscore = name.trim_matches('_').contains('_');
    let camel = name.chars().zip(name.chars().skip(1)).any(|(a, b)| a.is_lowercase() && b.is_uppercase());
    if !(inner_underscore || camel || colons || call || ticked || dash) {
        return None;
    }
    Some(Ident { name: name.to_string(), dash })
}

pub(super) fn parse(text: &str) -> Parsed {
    let mut words: Vec<Word> = Vec::new();
    let mut idents: Vec<Ident> = Vec::new();
    let mut tokens = Vec::new();
    for raw in text.split_whitespace() {
        let token = raw.trim_matches(|c: char| !c.is_alphanumeric()).to_lowercase();
        if !token.is_empty() {
            tokens.push(token);
        }
        let w = cleaned(raw);
        if w.is_empty() || w.starts_with('@') || w.contains("://") || w.contains('*') {
            continue;
        }
        let word = if is_path_word(&w) {
            Some(Word::Path(w))
        } else if is_name_word(&w) {
            Some(Word::Name(w))
        } else {
            None
        };
        match word {
            Some(word) => {
                let same = |x: &Word| match (x, &word) {
                    (Word::Path(a), Word::Path(b)) | (Word::Name(a), Word::Name(b)) => a == b,
                    _ => false,
                };
                if words.len() < WORDS && !words.iter().any(same) {
                    words.push(word);
                }
            }
            None => {
                if let Some(id) = ident_of(raw) {
                    if idents.len() < IDENTS && !idents.iter().any(|i| i.name == id.name) {
                        idents.push(id);
                    }
                }
            }
        }
    }
    Parsed { words, idents, tokens }
}

/// Whether the words of the project's check command (`cargo test`) come in a row in the message, without case.
pub(super) fn check_hit(tokens: &[String], check_words: &[String]) -> bool {
    let want: Vec<String> = check_words.iter().map(|w| w.to_lowercase()).collect();
    match want.len() {
        0 => false,
        // a lone word counts only when it is not a word of plain speech (`pytest`, not `make`)
        1 => want[0].chars().count() >= 6 && tokens.iter().any(|t| *t == want[0]),
        n => tokens.windows(n).any(|w| w == want.as_slice()),
    }
}

// ---- paths that are never read, listed or followed ----

/// Whether `p` is a path nothing here lists or reads, written or resolved: keys and credentials, other programs'
/// account folders, shell histories, `.git` (its config can hold a token), and the system's secret files.
pub(in crate::turn) fn refused(p: &Path) -> bool {
    if nexo_core::paths::is_private(p) {
        return true;
    }
    let parts: Vec<String> = p.components().map(|c| c.as_os_str().to_string_lossy().to_ascii_lowercase()).collect();
    if parts.iter().any(|c| c == ".git") {
        return true;
    }
    if let Some(name) = parts.last() {
        if name.starts_with(".env") || name.ends_with("_history") || name == ".histfile" {
            return true;
        }
    }
    const FILES: &[&str] = &["/etc/environment", "/etc/shadow", "/etc/gshadow", "/etc/sudoers"];
    const TREES: &[&str] = &["/etc/sudoers.d", "/proc", "/sys", "/dev"];
    FILES.iter().any(|f| p == Path::new(f)) || TREES.iter().any(|t| p.starts_with(t))
}

// ---- where a word points ----
