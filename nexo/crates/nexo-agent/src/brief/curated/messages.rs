use nexo_core::message::{ImageSource, Part};

use super::*;

// ------------------------------------------------------------ messages

pub(super) fn has_cache_control(v: &Value) -> bool {
    match v {
        Value::Object(m) => m.contains_key("cache_control") || m.values().any(has_cache_control),
        Value::Array(a) => a.iter().any(has_cache_control),
        _ => false,
    }
}

pub(super) fn strip_cache_control(v: &Value) -> Value {
    match v {
        Value::Object(m) => Value::Object(
            m.iter().filter(|(k, _)| *k != "cache_control").map(|(k, v)| (k.clone(), strip_cache_control(v))).collect(),
        ),
        Value::Array(a) => Value::Array(a.iter().map(strip_cache_control).collect()),
        v => v.clone(),
    }
}

/// Content as a list of blocks (a plain string becomes one text block).
pub(super) fn blocks(content: Option<&Value>) -> Vec<Cow<'_, Value>> {
    match content {
        Some(Value::String(s)) => vec![Cow::Owned(serde_json::json!({"type": "text", "text": s}))],
        Some(Value::Array(a)) => a.iter().map(Cow::Borrowed).collect(),
        _ => vec![],
    }
}

pub(super) fn str_of<'a>(o: &'a Map<String, Value>, k: &str) -> &'a str {
    o.get(k).and_then(Value::as_str).unwrap_or("")
}

pub(super) fn type_of(v: &Value) -> Option<&str> {
    v.get("type").and_then(Value::as_str)
}

/// The text of a content value (string, block list, nested tool results).
pub(super) fn text_of(content: Option<&Value>) -> String {
    match content {
        Some(Value::String(s)) => s.clone(),
        Some(Value::Array(a)) => {
            let mut out: Vec<Cow<str>> = vec![];
            for b in a.iter().filter_map(Value::as_object) {
                match b.get("type").and_then(Value::as_str) {
                    Some("text") => out.push(Cow::Borrowed(str_of(b, "text"))),
                    Some("tool_result") => out.push(Cow::Owned(text_of(b.get("content")))),
                    Some(t @ ("image" | "document")) => out.push(Cow::Owned(format!("[{t}]"))),
                    _ => {}
                }
            }
            out.join("\n")
        }
        _ => String::new(),
    }
}

pub(super) const SKIP_KEYS: &[&str] =
    &["type", "id", "tool_use_id", "signature", "data", "cache_control", "source", "is_error", "citations"];

pub(super) fn strings<'a>(v: &'a Value, out: &mut Vec<&'a str>) {
    match v {
        Value::String(s) => out.push(s),
        Value::Object(m) => {
            for (k, v) in m {
                if !SKIP_KEYS.contains(&k.as_str()) {
                    strings(v, out);
                }
            }
        }
        Value::Array(a) => a.iter().for_each(|v| strings(v, out)),
        _ => {}
    }
}

/// All the text of a value, without ids, signatures and other metadata.
pub(super) fn flat(v: Option<&Value>) -> String {
    let mut out = vec![];
    if let Some(v) = v {
        strings(v, &mut out);
    }
    out.join("\n")
}

// ------------------------------------------------------------ token estimate

/// Length of a string in canonical JSON (non-ASCII kept as is).
pub(super) fn json_str_len(s: &str) -> usize {
    if s.is_ascii() {
        let mut len = 2;
        for &b in s.as_bytes() {
            len += match b {
                b'"' | b'\\' | b'\n' | b'\r' | b'\t' | 0x08 | 0x0c => 2,
                0..=0x1f => 6,
                _ => 1,
            };
        }
        return len;
    }
    2 + s
        .chars()
        .map(|c| match c {
            '"' | '\\' | '\n' | '\r' | '\t' | '\u{8}' | '\u{c}' => 2,
            c if (c as u32) < 0x20 => 6,
            _ => 1,
        })
        .sum::<usize>()
}

pub(super) fn json_obj_len(entries: impl Iterator<Item = (usize, usize)>) -> usize {
    let (mut n, mut len) = (0usize, 2);
    for (k, v) in entries {
        len += k + 1 + v;
        n += 1;
    }
    len + n.saturating_sub(1)
}

/// Length of a value in canonical JSON (sorted keys, no spaces), `cache_control` left out.
pub(super) fn json_len(v: &Value) -> usize {
    match v {
        Value::Null => 4,
        Value::Bool(b) => {
            if *b {
                4
            } else {
                5
            }
        }
        Value::Number(n) => match (n.as_i64(), n.as_u64()) {
            (Some(i), _) => i.to_string().len(),
            (_, Some(u)) => u.to_string().len(),
            _ => py::float_repr(n.as_f64().unwrap_or(0.0)).len(),
        },
        Value::String(s) => json_str_len(s),
        Value::Array(a) => 2 + a.iter().map(json_len).sum::<usize>() + a.len().saturating_sub(1),
        Value::Object(m) => {
            json_obj_len(m.iter().filter(|(k, _)| *k != "cache_control").map(|(k, v)| (json_str_len(k), json_len(v))))
        }
    }
}

/// `json_len` of the value without base64 payloads, signatures and reasoning text; and its media blocks.
pub(super) fn stripped_len(v: &Value, media: &mut usize) -> usize {
    match v {
        Value::Object(m) => {
            let ty = m.get("type").and_then(Value::as_str);
            if let (Some("image" | "document"), Some(Value::Object(src))) = (ty, m.get("source")) {
                *media += 1;
                let source = json_obj_len(
                    src.iter()
                        .filter(|(k, _)| *k != "data" && *k != "cache_control")
                        .map(|(k, v)| (json_str_len(k), json_len(v))),
                );
                return json_obj_len(
                    m.iter()
                        .filter(|(k, _)| *k != "cache_control")
                        .map(|(k, v)| (json_str_len(k), if k == "source" { source } else { json_len(v) })),
                );
            }
            if let Some(t @ ("thinking" | "redacted_thinking")) = ty {
                return json_obj_len(std::iter::once((json_str_len("type"), json_str_len(t))));
            }
            json_obj_len(
                m.iter()
                    .filter(|(k, _)| *k != "signature" && *k != "cache_control")
                    .map(|(k, v)| (json_str_len(k), stripped_len(v, media)))
                    .collect::<Vec<_>>()
                    .into_iter(),
            )
        }
        Value::Array(a) => 2 + a.iter().map(|v| stripped_len(v, media)).sum::<usize>() + a.len().saturating_sub(1),
        v => json_len(v),
    }
}

/// Estimated tokens of a block (~4 characters each, images and documents at a nominal size).
pub(super) fn est(b: &Value) -> usize {
    let mut media = 0;
    let len = stripped_len(b, &mut media);
    len / 4 + MEDIA_TOKENS * media
}

/// The text of a tool result's typed parts, matching [`text_of`] on serialized `Part` JSON without allocating when single-part.
pub(super) fn text_of_parts(parts: &[Part]) -> Cow<'_, str> {
    fn push<'a>(single: &mut Option<Cow<'a, str>>, joined: &mut Option<String>, piece: Cow<'a, str>) {
        if let Some(out) = joined.as_mut() {
            out.push('\n');
            out.push_str(&piece);
        } else if let Some(prev) = single.take() {
            let mut out = String::with_capacity(prev.len() + 1 + piece.len());
            out.push_str(&prev);
            out.push('\n');
            out.push_str(&piece);
            *joined = Some(out);
        } else {
            *single = Some(piece);
        }
    }
    let mut single: Option<Cow<'_, str>> = None;
    let mut joined: Option<String> = None;
    for p in parts {
        match p {
            Part::Text { text } => push(&mut single, &mut joined, Cow::Borrowed(text.as_str())),
            Part::ToolResult { content, .. } => push(&mut single, &mut joined, text_of_parts(content)),
            Part::Image { .. } => push(&mut single, &mut joined, Cow::Borrowed("[image]")),
            _ => {}
        }
    }
    match (joined, single) {
        (Some(out), _) => Cow::Owned(out),
        (None, Some(one)) => one,
        (None, None) => Cow::Borrowed(""),
    }
}

/// `stripped_len` of a [`Part::ToolResult`] with a given content slice (e.g. emptied for read stubs), matching [`stripped_len`].
pub(super) fn stripped_len_tool_result(
    call_id: &str,
    name: Option<&str>,
    content: &[Part],
    is_error: bool,
    media: &mut usize,
) -> usize {
    let content_len =
        2 + content.iter().map(|p| stripped_len_part(p, media)).sum::<usize>() + content.len().saturating_sub(1);
    let mut n = 3usize;
    let mut len = 2 + (6 + 1 + 13) + (13 + 1 + json_str_len(call_id)) + (9 + 1 + content_len);
    if let Some(nm) = name {
        n += 1;
        len += 6 + 1 + json_str_len(nm);
    }
    if is_error {
        n += 1;
        len += 10 + 1 + 4;
    }
    len + n - 1
}

/// `stripped_len` of a typed [`Part`], matching [`stripped_len`] on its serialized JSON without allocating a [`Value`].
pub(super) fn stripped_len_part(p: &Part, media: &mut usize) -> usize {
    match p {
        Part::Text { text } => 23 + json_str_len(text),
        Part::Reasoning { .. } => 19,
        Part::RedactedReasoning { .. } => 28,
        Part::ToolCall { id, name, args } => {
            2 + (6 + 1 + 10)
                + (4 + 1 + json_str_len(id))
                + (6 + 1 + json_str_len(name))
                + (7 + 1 + stripped_len(args, media))
                + 3
        }
        Part::ToolResult { call_id, name, content, is_error } => {
            stripped_len_tool_result(call_id, name.as_deref(), content, *is_error, media)
        }
        Part::Image { source } => {
            *media += 1;
            let src_len = match source {
                ImageSource::Base64 { media_type, .. } => 31 + json_str_len(media_type),
                ImageSource::Url { url } => 21 + json_str_len(url),
            };
            26 + src_len
        }
    }
}

/// Estimated tokens of a typed [`Part`], matching [`est`] on its serialized JSON.
pub(super) fn est_part(p: &Part) -> usize {
    let mut media = 0;
    let len = stripped_len_part(p, &mut media);
    len / 4 + MEDIA_TOKENS * media
}

/// Estimated tokens of a [`Part::ToolResult`] whose `content` may have been emptied for a read/dedup stub.
pub(super) fn est_tool_result(call_id: &str, name: Option<&str>, content: &[Part], is_error: bool) -> usize {
    let mut media = 0;
    let len = stripped_len_tool_result(call_id, name, content, is_error, &mut media);
    len / 4 + MEDIA_TOKENS * media
}
