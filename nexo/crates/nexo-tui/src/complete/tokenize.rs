use super::*;

pub(super) fn is_unit(c: char) -> bool {
    c.is_alphanumeric() || JOIN.contains(c)
}

/// Pieces of a unit: runs of letters and digits, split again at camelCase boundaries.
fn pieces(unit: &str, mut emit: impl FnMut(&str)) {
    let cs: Vec<(usize, char)> = unit.char_indices().collect();
    let mut from: Option<usize> = None;
    for i in 0..=cs.len() {
        let here = cs.get(i).map(|x| x.1);
        let alnum = here.is_some_and(char::is_alphanumeric);
        let boundary = alnum && i > 0 && from.is_some() && {
            let prev = cs[i - 1].1;
            let next = cs.get(i + 1).map(|x| x.1);
            let c = here.unwrap_or(' ');
            (prev.is_lowercase() && c.is_uppercase())
                || (prev.is_uppercase() && c.is_uppercase() && next.is_some_and(char::is_lowercase))
        };
        if (!alnum || boundary) && from.is_some() {
            let s = from.take().unwrap_or(0);
            let e = cs.get(i).map(|x| x.0).unwrap_or(unit.len());
            let p = &unit[s..e];
            if p.chars().count() >= MIN_LEN && p.len() < unit.len() {
                emit(p);
            }
        }
        if alnum && from.is_none() {
            from = Some(cs[i].0);
        }
    }
}

/// A word that says the next value is a secret.
fn secret_word(unit: &str, sep_after: bool) -> bool {
    let low: String = unit.chars().flat_map(char::to_lowercase).collect();
    if low == "key" {
        return sep_after;
    }
    let mut hit = false;
    let mut parts: Vec<String> = Vec::new();
    pieces_all(unit, |p| parts.push(p.chars().flat_map(char::to_lowercase).collect()));
    for p in &parts {
        if p.starts_with("passw")
            || p.starts_with("secret")
            || p.starts_with("credential")
            || p.starts_with("authorization")
            || matches!(p.as_str(), "token" | "bearer" | "apikey" | "key" | "pwd" | "passwd")
        {
            hit = true;
        }
    }
    hit
}

/// Every piece of a unit, whatever its length.
fn pieces_all(unit: &str, mut emit: impl FnMut(&str)) {
    let mut from: Option<usize> = None;
    let cs: Vec<(usize, char)> = unit.char_indices().collect();
    for i in 0..=cs.len() {
        let c = cs.get(i).map(|x| x.1);
        let alnum = c.is_some_and(char::is_alphanumeric);
        let camel = alnum && i > 0 && from.is_some() && cs[i - 1].1.is_lowercase() && c.is_some_and(char::is_uppercase);
        if (!alnum || camel) && from.is_some() {
            let s = from.take().unwrap_or(0);
            emit(&unit[s..cs.get(i).map(|x| x.0).unwrap_or(unit.len())]);
        }
        if alnum && from.is_none() {
            from = Some(cs[i].0);
        }
    }
}

fn secret_value(unit: &str) -> bool {
    let low: String = unit.chars().take(12).flat_map(char::to_lowercase).collect();
    if ["sk-", "sk_", "ghp_", "gho_", "ghs_", "ghu_", "github_pat_", "xoxb", "xoxp", "xoxa", "akia", "eyj", "-----"]
        .iter()
        .any(|p| low.starts_with(p))
    {
        return true;
    }
    // a long unit of mixed case and digits that is not a hash: base64, a key, a session id
    let n = unit.chars().count();
    if n >= 32 && !unit.chars().all(|c| c.is_ascii_hexdigit()) {
        let seps = unit.chars().filter(|c| JOIN.contains(*c) && *c != '+' && *c != '=').count();
        let up = unit.chars().any(char::is_uppercase);
        let lo = unit.chars().any(char::is_lowercase);
        let dg = unit.chars().any(|c| c.is_ascii_digit());
        if up && lo && dg && seps <= 2 {
            return true;
        }
    }
    // https://x/?api_key=...: a query with a secret key
    if let Some((_, q)) = unit.split_once('?') {
        for kv in q.split('&') {
            if let Some((k, _)) = kv.split_once('=') {
                if secret_word(k, true) {
                    return true;
                }
            }
        }
    }
    false
}

fn keep_lead(lead: &str) -> bool {
    matches!(lead, "-" | "--" | "/" | "//" | "~/" | "./" | "../" | "~")
}

pub(super) fn unit_tokens(raw: &str, sep_after: bool, skip: &mut u8, emit: &mut impl FnMut(&str)) {
    let Some(first) = raw.find(char::is_alphanumeric) else { return };
    let lead = &raw[..first];
    let start = if keep_lead(lead) { 0 } else { first };
    let unit = raw[start..].trim_end_matches(|c: char| c != '/' && !c.is_alphanumeric());
    let n = unit.chars().count();
    if unit.is_empty() || n > MAX_UNIT {
        *skip = 0;
        return;
    }
    // key=value: the value of a secret key is not a word
    if let Some((k, _)) = unit.split_once('=') {
        if secret_word(k, true) {
            *skip = 0;
            return;
        }
    }
    let kw = secret_word(unit, sep_after || raw.len() > unit.len());
    if *skip > 0 {
        *skip = if kw { SKIP_UNITS } else { *skip - 1 };
        return;
    }
    if kw {
        *skip = SKIP_UNITS;
    }
    if secret_value(unit) {
        return;
    }
    if n >= MIN_LEN {
        emit(unit);
    }
    // path:line and path:line:col also as the bare path
    let mut bare = unit;
    for _ in 0..2 {
        if let Some((head, tail)) = bare.rsplit_once(':') {
            if !tail.is_empty() && tail.chars().all(|c| c.is_ascii_digit()) {
                bare = head;
            }
        }
    }
    if bare.len() < unit.len() && bare.chars().count() >= MIN_LEN {
        emit(bare);
    }
    // what follows each slash, so a path is findable from any directory in it
    for (i, c) in unit.char_indices() {
        if c == '/' {
            let tail = &unit[i + 1..];
            if !tail.starts_with('/') && tail.chars().count() >= MIN_LEN && tail.len() < unit.len() {
                emit(tail);
            }
        }
    }
    if unit.chars().any(|c| !c.is_alphanumeric()) || unit.chars().skip(1).any(char::is_uppercase) {
        pieces(unit, |p| emit(p));
    }
}

/// Every word of a text worth keeping, whole units first and then their pieces.
pub fn tokens(text: &str, mut emit: impl FnMut(&str)) {
    let mut skip = 0u8;
    let mut last_end = 0usize;
    let mut start: Option<usize> = None;
    let run = |s: usize, e: usize, last_end: &mut usize, skip: &mut u8, emit: &mut dyn FnMut(&str)| {
        if text[*last_end..s].contains('\n') {
            *skip = 0;
        }
        let rest = text[e..].trim_start_matches(['"', '\'', ' ']);
        let sep_after = rest.starts_with(':') || rest.starts_with('=');
        unit_tokens(&text[s..e], sep_after, skip, &mut |w| emit(w));
        *last_end = e;
    };
    for (i, c) in text.char_indices() {
        if is_unit(c) {
            if start.is_none() {
                start = Some(i);
            }
        } else if let Some(s) = start.take() {
            run(s, i, &mut last_end, &mut skip, &mut emit);
        }
    }
    if let Some(s) = start {
        run(s, text.len(), &mut last_end, &mut skip, &mut emit);
    }
}
