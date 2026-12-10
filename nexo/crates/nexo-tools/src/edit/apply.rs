use serde_json::Value;

use super::miss::not_found;
use crate::util::bool_arg;

/// `text` with `changes` made in order, each on the text the ones before it left, and the note
/// for the answer (" (3 changes)", " (4 occurrences)"); the error of the first that fails.
pub fn apply(text: &str, changes: &[Change], shown: &str) -> Result<(String, String), String> {
    let raws: Vec<Raw> = changes.iter().cloned().map(Raw::Text).collect();
    resolve_raw(text, &raws, shown).map(|r| (r.edited, r.note))
}

/// The changes of a call made on `text`, with every `symbol` turned into the real text of its item.
pub struct Resolved {
    /// What each change replaces (the item's own text for a `symbol`), by what, and whether every occurrence goes.
    pub changes: Vec<Change>,
    /// The text with all of them made, and the note for the answer.
    pub edited: String,
    pub note: String,
}

/// What a call asks for, as written: a text to replace or a Rust item to replace whole.
#[derive(Clone)]
pub(super) enum Raw {
    Text(Change),
    Symbol { name: String, new: String },
}

/// The changes of `args` made on `text` (the file as it is now): the same list `apply` makes, with the
/// `old` of a `symbol` change being the item's real text, so what is shown for approval is what goes.
pub fn resolve(args: &Value, text: &str, shown: &str) -> Result<Resolved, String> {
    resolve_raw(text, &parse(args)?, shown)
}

pub(super) fn resolve_raw(text: &str, raws: &[Raw], shown: &str) -> Result<Resolved, String> {
    let mut edited = text.to_string();
    let mut last = 0;
    let mut done_changes = Vec::new();
    for (i, raw) in raws.iter().enumerate() {
        let done = match raw {
            Raw::Symbol { name, new } => replace_symbol(&edited, name, new, shown).map(|(t, old)| {
                done_changes.push((old, new.clone(), false));
                (t, 1)
            }),
            Raw::Text((old, new, all)) => replace(&edited, old, new, *all, shown).inspect(|_| {
                done_changes.push((old.clone(), new.clone(), *all));
            }),
        };
        match done {
            Ok((t, n)) => (edited, last) = (t, n),
            Err(e) if raws.len() > 1 => {
                // the near-miss lines are numbered in the text the earlier changes made, which is not on disk
                let numbers = if i > 0 && (e.contains("The file has there:") || e.contains("; matches at lines ")) {
                    let suffix = if e.contains("The file has there:") {
                        "; the text shown is what `old_string` must match."
                    } else {
                        "."
                    };
                    format!(
                        ". Its line numbers count the text as changes 1-{i} left it in memory, not the file on disk{suffix}"
                    )
                } else {
                    String::new()
                };
                return Err(format!(
                    "edit: change {} of {}: {}; nothing was written{numbers}",
                    i + 1,
                    raws.len(),
                    e.trim_start_matches("edit: ")
                ));
            }
            Err(e) => return Err(e),
        }
    }
    let note = match raws {
        [Raw::Text((_, _, true))] => format!(" ({last} occurrences)"),
        [_] => String::new(),
        _ => format!(" ({} changes)", raws.len()),
    };
    Ok(Resolved { changes: done_changes, edited, note })
}

/// One change: the text to replace, what replaces it, and whether every occurrence goes.
pub type Change = (String, String, bool);

/// The changes asked for, as written: the one `old_string`/`new_string` pair or `symbol`, or each entry of `edits`.
pub(super) fn parse(args: &Value) -> Result<Vec<Raw>, String> {
    let one = |v: &Value, at: &str| -> Result<Raw, String> {
        if let Some(sym) = v.get("symbol") {
            let Some(name) = sym.as_str().map(str::trim).filter(|n| !n.is_empty()) else {
                return Err(format!("edit: {at}`symbol` must be a non-empty string"));
            };
            if v.get("old_string").is_some() || v.get("replace_all").is_some() {
                return Err(format!("edit: {at}give either `symbol` or `old_string`, not both"));
            }
            let Some(new) = v.get("new_string").and_then(Value::as_str) else {
                return Err(format!("edit: {at}`new_string` (the whole new item) is required with `symbol`"));
            };
            return Ok(Raw::Symbol { name: name.to_string(), new: new.to_string() });
        }
        let (Some(old), Some(new)) =
            (v.get("old_string").and_then(Value::as_str), v.get("new_string").and_then(Value::as_str))
        else {
            return Err(format!("edit: {at}`old_string` and `new_string` (strings) are required"));
        };
        if old.is_empty() {
            return Err(format!("edit: {at}`old_string` is empty; use `write` to create a file"));
        }
        if old == new {
            return Err(format!("edit: {at}`old_string` and `new_string` are the same; the edit would change nothing"));
        }
        Ok(Raw::Text((old.to_string(), new.to_string(), bool_arg(v, "replace_all"))))
    };
    match args.get("edits") {
        Some(Value::Array(list)) if !list.is_empty() => {
            if args.get("old_string").is_some() {
                return Err("edit: give either `old_string`/`new_string` or `edits`, not both".into());
            }
            list.iter().enumerate().map(|(i, v)| one(v, &format!("change {}: ", i + 1))).collect()
        }
        Some(Value::Array(_)) => {
            Err("edit: `edits` is empty, so nothing changes. To only run a command, use `bash`.".into())
        }
        Some(_) => Err("edit: `edits` must be a list of {old_string, new_string} objects".into()),
        None => one(args, "").map(|c| vec![c]),
    }
}

/// `text` with the Rust item `name` replaced by `new`, and the item's own text. The item is
/// the whole lines from its first attribute or doc comment to its last line, as `read` shows it; the rest of the
/// file stays as it was.
pub(super) fn replace_symbol(text: &str, name: &str, new: &str, shown: &str) -> Result<(String, String), String> {
    let found = crate::rust_items::find(text, name)
        .map_err(|e| format!("edit: cannot parse {shown} as Rust: {e}; use old_string and new_string instead"))?;
    let (start, end) = match found.spans.as_slice() {
        [] => {
            let close = crate::rust_items::close(&found.names, name);
            let hint = if close.is_empty() { String::new() } else { format!("; close: {}", close.join(", ")) };
            return Err(format!("edit: symbol {name:?} not found in {shown}{hint}"));
        }
        [one] => *one,
        spans => {
            let ranges = spans.iter().take(20).map(|(a, b)| format!("{a}-{b}")).collect::<Vec<_>>().join(", ");
            return Err(format!(
                "edit: symbol {name:?} is ambiguous in {shown} ({} matches): lines {ranges}; qualify it (`Type::method`) or use old_string",
                spans.len()
            ));
        }
    };
    let (mut from, mut to, mut at) = (0, text.len(), 0);
    for (i, line) in text.split_inclusive('\n').enumerate() {
        if i + 1 == start {
            from = at;
        }
        if i + 1 == end {
            to = at + line.trim_end_matches(['\n', '\r']).len();
            break;
        }
        at += line.len();
    }
    let (_, new) = match_line_ends(text, "", new);
    let new = new.trim_end_matches(['\n', '\r']);
    Ok((format!("{}{new}{}", &text[..from], &text[to..]), text[from..to].to_string()))
}

/// `text` with `old` replaced by `new` (every occurrence with `all`), and how many there were.
pub(super) fn replace(text: &str, old: &str, new: &str, all: bool, shown: &str) -> Result<(String, usize), String> {
    // the file's text is matched as it is; only the strings given adapt to its line ends
    let (old, new) = match_line_ends(text, old, new);
    let (old, new) = (old.as_str(), new.as_str());
    let Some(first) = text.find(old) else { return Err(not_found(text, old, shown)) };
    if all {
        return Ok((text.replace(old, new), text.matches(old).count()));
    }
    // a second match may overlap the first (`aa` in `aaa`), which a count of separate matches misses
    let step = text[first..].chars().next().map_or(1, char::len_utf8);
    if text[first + step..].contains(old) {
        let mut n = 0;
        let mut line = 1;
        let mut lines = Vec::new();
        for (i, ch) in text.char_indices() {
            if text[i..].starts_with(old) {
                n += 1;
                if lines.len() < 10 {
                    lines.push(line.to_string());
                }
            }
            if ch == '\n' {
                line += 1;
            }
        }
        let more = if n > 10 { format!(" and {} more", n - 10) } else { String::new() };
        return Err(format!(
            "edit: `old_string` occurs {n} times in {shown}; matches at lines {}{more}; include more surrounding lines to make it unique, or set replace_all",
            lines.join(", ")
        ));
    }
    Ok((text.replacen(old, new, 1), 1))
}

/// `old` and `new` as they fit `text`'s line ends: as given when `old` is found so, else with
/// CRLF ends (a CRLF file edited with `\n` strings), else with plain ends. `new` follows the
/// ends of the `old` that matched, and a file that ends every line with CRLF gives them to it.
pub fn match_line_ends(text: &str, old: &str, new: &str) -> (String, String) {
    let lf = |s: &str| s.replace("\r\n", "\n");
    let crlf = |s: &str| lf(s).replace('\n', "\r\n");
    let file_crlf = text.contains("\r\n");
    let all_crlf = file_crlf && text.matches('\n').count() == text.matches("\r\n").count();
    if all_crlf && old.contains('\n') && text.contains(&crlf(old)) {
        return (crlf(old), crlf(new));
    }
    // Mixed-ending files: if `old` contains LF only and every match splits a `\r\n` pair,
    // upgrade both `old` and `new` to CRLF so we never leave a stray LF or dangling CR.
    if file_crlf && !all_crlf && old.contains('\n') && !old.contains("\r\n") && text.contains(&crlf(old)) {
        let has_standalone_lf = text
            .match_indices(old)
            .any(|(at, _)| !(old.starts_with('\n') && at > 0 && text.as_bytes()[at - 1] == b'\r'));
        if !has_standalone_lf {
            return (crlf(old), crlf(new));
        }
    }
    if !text.contains(old) {
        if file_crlf && old.contains('\n') && text.contains(&crlf(old)) {
            return (crlf(old), crlf(new));
        }
        if old.contains("\r\n") && text.contains(&lf(old)) {
            return (lf(old), lf(new));
        }
    }
    if all_crlf && !old.contains('\n') {
        (old.to_string(), crlf(new))
    } else {
        (old.to_string(), new.to_string())
    }
}
