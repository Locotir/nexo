use super::*;

/// Pages the longest texts of a view until ``over`` tokens are gone: each keeps its head and tail and
/// says which lines were left out and why. Only for what the window cannot take. The messages it changed.
#[cfg(test)]
pub(crate) fn page(view: &mut [Value], over: i64) -> Vec<usize> {
    page_with(view, over, true)
}

pub(super) fn page_with(view: &mut [Value], over: i64, evict_media: bool) -> Vec<usize> {
    const MAX_PASSES: usize = 256;
    let mut left = over;
    let mut changed = Vec::new();
    let mut exhausted: rustc_hash::FxHashSet<(usize, Vec<usize>)> = rustc_hash::FxHashSet::default();

    // Pass 0: long texts other than the person's (same generous floor), so the person's instructions are
    // only paged when tool output and assistant prose cannot clear the overflow.
    page_plain_pass(view, &mut left, &mut changed, &mut exhausted, 2000, 800, false, false, false, true, MAX_PASSES);

    // Pass 1: page long plain texts (>= 2,000 chars) keeping generous head/tail context (floor 800 chars).
    // No 8-pass cap: bursts of many results arriving together all get paged until the overflow is cleared.
    if left > 0 {
        exhausted.clear();
        page_plain_pass(
            view,
            &mut left,
            &mut changed,
            &mut exhausted,
            2000,
            800,
            false,
            false,
            false,
            false,
            MAX_PASSES,
        );
    }

    // Pass 2a: tight-window fallback for shorter tool results (>= 240 chars). Human messages and assistant
    // prose stay verbatim; only tool_result strings are shortened so bursts of small results fit tight windows.
    if left > 0 {
        exhausted.clear();
        page_plain_pass(view, &mut left, &mut changed, &mut exhausted, 240, 160, true, true, false, false, MAX_PASSES);
    }

    // Pass 2b: under extreme tight budgets where head+tail context on tool results still overflows,
    // collapse remaining tool_result texts to a single-line omission marker.
    if left > 0 {
        exhausted.clear();
        page_plain_pass(view, &mut left, &mut changed, &mut exhausted, 180, 0, true, true, true, false, MAX_PASSES);
    }

    // Pass 3: if plain text alone cannot satisfy the window and media eviction is enabled, replace
    // media blocks (image/document/audio) in place with a clear text placeholder, preferring older
    // messages and tool results before `m0`. Multimodal captions are never cut in half.
    if left > 0 && evict_media {
        page_media_pass(view, &mut left, &mut changed, MAX_PASSES);
    }

    changed
}

#[allow(clippy::too_many_arguments)]
fn page_plain_pass(
    view: &mut [Value],
    left: &mut i64,
    changed: &mut Vec<usize>,
    exhausted: &mut rustc_hash::FxHashSet<(usize, Vec<usize>)>,
    min_chars: usize,
    min_keep: usize,
    skip_anchor: bool,
    tool_results_only: bool,
    allow_stub: bool,
    skip_person: bool,
    max_passes: usize,
) {
    let start = usize::from(skip_anchor && view.len() > 1);
    for _ in 0..max_passes {
        if *left <= 0 {
            break;
        }
        work!(PageCalls, 1);
        let mut best: Option<(usize, Vec<usize>, usize)> = None;
        for (i, m) in view.iter().enumerate().skip(start) {
            if skip_person && json::is_person(m) {
                continue;
            }
            let mut visit = |path: &[usize], n: usize| {
                work!(PageByte, n);
                if n >= min_chars && best.as_ref().is_none_or(|b| n > b.2) && !exhausted.contains(&(i, path.to_vec())) {
                    best = Some((i, path.to_vec(), n));
                }
            };
            if tool_results_only {
                walk_tool_results(m, None, false, &mut Vec::new(), &mut visit);
            } else {
                longest(m, &mut Vec::new(), &mut visit);
            }
        }
        let Some((i, path, n)) = best else { break };
        let before_tok = json::est(&view[i]);
        let Some(Value::String(s)) = at(&mut view[i], &path) else { break };
        let Some(paged) = format_paged_text(s, n, *left, min_keep, allow_stub) else {
            exhausted.insert((i, path));
            continue;
        };
        let orig = std::mem::replace(s, paged);
        let after_tok = json::est(&view[i]);
        let saved = before_tok - after_tok;
        if saved <= 0 {
            if let Some(Value::String(slot)) = at(&mut view[i], &path) {
                *slot = orig;
            }
            exhausted.insert((i, path));
            continue;
        }
        *left -= saved;
        if !changed.contains(&i) {
            changed.push(i);
        }
    }
}

fn walk_tool_results(
    v: &Value,
    key: Option<&str>,
    in_tool_result: bool,
    path: &mut Vec<usize>,
    f: &mut dyn FnMut(&[usize], usize),
) {
    match v {
        Value::String(s) => {
            if in_tool_result && matches!(key, Some("text") | Some("content")) {
                f(path, s.chars().count())
            }
        }
        Value::Array(a) => {
            for (k, x) in a.iter().enumerate() {
                path.push(k);
                walk_tool_results(x, key, in_tool_result, path, f);
                path.pop();
            }
        }
        Value::Object(o) => {
            let kind = o.get("type").and_then(Value::as_str).unwrap_or("");
            if ((kind == "tool_result" || o.get("role").and_then(Value::as_str) == Some("user")) && has_media(v))
                || matches!(
                    kind,
                    "image" | "document" | "audio" | "thinking" | "redacted_thinking" | "tool_use" | "server_tool_use"
                )
            {
                return;
            }
            let next_in_result = in_tool_result || kind == "tool_result";
            for (k, (name, x)) in o.iter().enumerate() {
                path.push(k);
                walk_tool_results(x, Some(name.as_str()), next_in_result, path, f);
                path.pop();
            }
        }
        _ => {}
    }
}

fn format_paged_text(s: &str, n: usize, left: i64, min_keep: usize, allow_stub: bool) -> Option<String> {
    // what is kept steps down by eighths of the text, not with the overflow: the overflow changes with
    // every request, and a text cut otherwise each time is read again without the cache each time
    let nl = if s.contains("\r\n") { "\r\n" } else { "\n" };
    let lines: Vec<&str> = s.split_inclusive('\n').collect();
    let total = lines.len();
    if allow_stub {
        let stub = if total > 1 {
            format!("{MARK} lines 1-{total} of {total} left out here: the whole text does not fit the model's window.")
        } else {
            format!("{MARK} characters 1-{n} of {n} left out here: the whole text does not fit the model's window.")
        };
        return (stub.chars().count() < n).then_some(stub);
    }
    let (need, mut keep) = (n as i64 - left * 4 - 400, n as i64);
    while keep > need && keep > n as i64 / 8 {
        keep = keep * 7 / 8;
    }
    let keep = keep.max(n as i64 / 8).max(min_keep as i64) as usize;
    let (mut head, mut tail, mut size) = (0usize, total, 0usize);
    while head < tail {
        let take = if head <= total - tail { lines[head].len() } else { lines[tail - 1].len() };
        if size + take > keep {
            break;
        }
        size += take;
        if head <= total - tail {
            head += 1;
        } else {
            tail -= 1;
        }
    }
    // the line form only when it keeps a line: a first line past what is kept goes by characters
    let paged = if head < tail && total > 2 && (head > 0 || tail < total) {
        format!(
            "{}{MARK} lines {}-{} of {} left out here: the whole text does not fit the model's window. Ask for them by line number if they are needed.{nl}{}",
            lines[..head].concat(),
            head + 1,
            tail,
            total,
            lines[tail..].concat()
        )
    } else {
        // one long line: keep its ends by characters
        let chars: Vec<char> = s.chars().collect();
        let h = keep / 2;
        let t = chars.len().saturating_sub(keep - h);
        if t <= h {
            return None;
        }
        format!(
            "{}\n{MARK} characters {}-{} of {} left out here: the whole text does not fit the model's window.\n{}",
            chars[..h].iter().collect::<String>(),
            h + 1,
            t,
            chars.len(),
            chars[t..].iter().collect::<String>()
        )
    };
    ((n as i64 - paged.chars().count() as i64) / 4 > 0).then_some(paged)
}

fn page_media_pass(view: &mut [Value], left: &mut i64, changed: &mut Vec<usize>, max_passes: usize) {
    let last = view.len().saturating_sub(1);
    for _ in 0..max_passes {
        if *left <= 0 {
            break;
        }
        // Priority order: older messages (1..last) first, then latest message (last, if > 0), then m0 (0) last.
        let mut chosen: Option<(u8, usize, Vec<usize>, String, String)> = None;
        for (i, m) in view.iter().enumerate() {
            let prio = if i > 0 && i < last {
                0
            } else if i > 0 {
                1
            } else {
                2
            };
            find_media_blocks(m, &mut Vec::new(), &mut |path, kind, media_type| {
                if chosen.as_ref().is_none_or(|c| (prio, i) < (c.0, c.1)) {
                    chosen = Some((prio, i, path.to_vec(), kind.to_string(), media_type.to_string()));
                }
            });
        }
        let Some((_, i, path, kind, media_type)) = chosen else { break };
        let before_tok = json::est(&view[i]);
        let Some(slot) = at(&mut view[i], &path) else { break };
        let detail = if media_type.is_empty() { String::new() } else { format!(" ({media_type})") };
        *slot = json!({
            "type": "text",
            "text": format!("{MARK} {kind}{detail} left out here: the whole text does not fit the model's window.")
        });
        let after_tok = json::est(&view[i]);
        let saved = (before_tok - after_tok).max(0);
        if saved == 0 {
            break;
        }
        *left -= saved;
        if !changed.contains(&i) {
            changed.push(i);
        }
    }
}

fn find_media_blocks(v: &Value, path: &mut Vec<usize>, f: &mut dyn FnMut(&[usize], &str, &str)) {
    match v {
        Value::Array(a) => {
            for (k, x) in a.iter().enumerate() {
                path.push(k);
                find_media_blocks(x, path, f);
                path.pop();
            }
        }
        Value::Object(o) => {
            let kind = o.get("type").and_then(Value::as_str).unwrap_or("");
            if matches!(kind, "image" | "document" | "audio") && o.get("source").is_some_and(Value::is_object) {
                let mt = o.get("source").and_then(|s| s.get("media_type")).and_then(Value::as_str).unwrap_or("");
                f(path, kind, mt);
                return;
            }
            for (k, (_, x)) in o.iter().enumerate() {
                path.push(k);
                find_media_blocks(x, path, f);
                path.pop();
            }
        }
        _ => {}
    }
}

/// Calls ``f`` with the path and length (characters) of every string inside ``v``.
/// Only text the model reads as text: the ``text`` and ``content`` strings. Images, thinking, signatures,
/// ids and tool inputs are never visited, cutting them would make the request invalid.
pub(crate) fn longest(v: &Value, path: &mut Vec<usize>, f: &mut dyn FnMut(&[usize], usize)) {
    walk(v, None, path, f)
}

/// Detect media in message or result content, including nested results.
pub(crate) fn has_media(v: &Value) -> bool {
    match v {
        Value::Array(a) => a.iter().any(has_media),
        Value::Object(o) => {
            matches!(o.get("type").and_then(Value::as_str), Some("image" | "document" | "audio"))
                || o.get("content").is_some_and(has_media)
        }
        _ => false,
    }
}

pub(crate) fn walk(v: &Value, key: Option<&str>, path: &mut Vec<usize>, f: &mut dyn FnMut(&[usize], usize)) {
    match v {
        Value::String(s) => {
            if matches!(key, Some("text") | Some("content")) {
                f(path, s.chars().count())
            }
        }
        Value::Array(a) => {
            for (k, x) in a.iter().enumerate() {
                path.push(k);
                walk(x, key, path, f);
                path.pop();
            }
        }
        Value::Object(o) => {
            let kind = o.get("type").and_then(Value::as_str).unwrap_or("");
            if ((kind == "tool_result" || o.get("role").and_then(Value::as_str) == Some("user")) && has_media(v))
                || matches!(
                    kind,
                    "image" | "document" | "audio" | "thinking" | "redacted_thinking" | "tool_use" | "server_tool_use"
                )
            {
                return;
            }
            for (k, (name, x)) in o.iter().enumerate() {
                path.push(k);
                walk(x, Some(name.as_str()), path, f);
                path.pop();
            }
        }
        _ => {}
    }
}

/// The value at ``path`` (indices into arrays and objects, in order).
pub(crate) fn at<'a>(v: &'a mut Value, path: &[usize]) -> Option<&'a mut Value> {
    let Some((&k, rest)) = path.split_first() else { return Some(v) };
    match v {
        Value::Array(a) => at(a.get_mut(k)?, rest),
        Value::Object(o) => at(o.values_mut().nth(k)?, rest),
        _ => None,
    }
}
