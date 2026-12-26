//! Repairing a history so every protocol takes it: calls answered right after, no orphan results.

use super::*;

/// Whether every protocol takes `messages` as they are: the calls of each assistant message answered
/// in the user message right after it, once each, and no result without its call there.
pub fn is_well_formed(messages: &[Message]) -> bool {
    let mut open: Vec<&str> = Vec::new();
    for m in messages {
        match m.role {
            Role::Assistant => {
                if !open.is_empty() {
                    return false;
                }
                open = m.tool_calls().map(|(id, _, _)| id).collect();
            }
            Role::User => {
                let mut calls = std::mem::take(&mut open);
                for p in &m.content {
                    if let Part::ToolResult { call_id, .. } = p {
                        match calls.iter().position(|c| c == call_id) {
                            Some(i) => {
                                calls.swap_remove(i);
                            }
                            None => return false,
                        }
                    }
                }
                if !calls.is_empty() {
                    return false;
                }
            }
        }
    }
    open.is_empty()
}

/// `messages` as every protocol takes them, and one line per mend. A history cut short (a session that
/// stopped between a call and its result, a message lost or left out) is mended without losing what it
/// holds: a call with no result gets an error result saying so, a result found in a later user message
/// moves to the one right after its call, and a result whose call is not right before becomes text with
/// the tool's name. A well formed history comes back as it is, with no lines.
pub fn well_formed(messages: Vec<Message>) -> (Vec<Message>, Vec<String>) {
    if is_well_formed(&messages) {
        return (messages, Vec::new());
    }
    let mut fixes = Vec::new();
    let mut src: std::collections::VecDeque<Message> = messages.into();
    let mut out: Vec<Message> = Vec::with_capacity(src.len() + 1);
    while let Some(m) = src.pop_front() {
        if m.role == Role::User {
            out.push(orphans_to_text(m, &mut fixes));
            continue;
        }
        let calls: Vec<(String, String)> = m.tool_calls().map(|(i, n, _)| (i.to_string(), n.to_string())).collect();
        out.push(m);
        if calls.is_empty() {
            continue;
        }
        // the results of these calls, wherever they are in the user messages that follow
        let run = src.iter().take_while(|m| m.role == Role::User).count();
        let mut found = vec![false; calls.len()];
        let mut taken = Vec::new();
        for (j, um) in src.iter_mut().take(run).enumerate() {
            let mut keep = Vec::with_capacity(um.content.len());
            for p in std::mem::take(&mut um.content) {
                let at = match &p {
                    Part::ToolResult { call_id, .. } => calls.iter().position(|(id, _)| id == call_id),
                    _ => None,
                };
                match at {
                    Some(c) if !found[c] => {
                        found[c] = true;
                        if j > 0 {
                            fixes.push(format!("the result of {} was moved next to its call", calls[c].1));
                        }
                        taken.push(p);
                    }
                    _ => keep.push(p),
                }
            }
            um.content = keep.into();
        }
        for (id, name) in calls.iter().zip(&found).filter(|(_, f)| !**f).map(|(c, _)| c) {
            fixes.push(format!("the call {id} ({name}) had no result; it may have run, and its answer says so"));
            taken.push(Part::ToolResult {
                call_id: id.clone(),
                name: Some(name.clone()),
                content: vec![Part::text(NO_RESULT)],
                is_error: true,
            });
        }
        let first = if run > 0 { src.pop_front().map(|m| orphans_to_text(m, &mut fixes)) } else { None };
        let mut content = taken;
        content.extend(first.map(|m| m.content).unwrap_or_default());
        out.push(Message::new(Role::User, content));
    }
    // a user message left empty by a move says nothing: it goes
    out.retain(|m| m.role == Role::Assistant || !m.content.is_empty());
    (out, fixes)
}

/// `m` with each tool result in it turned into text (its call is not right before it).
fn orphans_to_text(mut m: Message, fixes: &mut Vec<String>) -> Message {
    if !m.content.iter().any(Part::is_tool_result) {
        return m;
    }
    let mut parts = Vec::with_capacity(m.content.len());
    for p in std::mem::take(&mut m.content) {
        match p {
            Part::ToolResult { call_id, name, content, is_error } => {
                let name = name.unwrap_or_else(|| "a call".into());
                fixes.push(format!("a result of {name} had no call before it; it is kept as text"));
                let what = if is_error { "error" } else { "output" };
                parts.push(Part::text(format!("[{what} of {name} (call {call_id})]\n")));
                orphan_content(content, &mut parts);
            }
            other => parts.push(other),
        }
    }
    m.content = parts.into();
    m
}

// Nested results cannot remain protocol results without their calls. Retain their
// labels (especially errors), readable text, and images when flattening them.
fn orphan_content(content: Vec<Part>, parts: &mut Vec<Part>) {
    fn append(parts: &mut Vec<Part>, value: &str) {
        if let Some(Part::Text { text }) = parts.last_mut() {
            if !text.ends_with('\n') {
                text.push('\n');
            }
            text.push_str(value);
        } else {
            parts.push(Part::text(value));
        }
    }
    for part in content {
        match part {
            Part::ToolResult { call_id, name, content, is_error } => {
                let what = if is_error { "error" } else { "output" };
                append(parts, &format!("[{what} of {} (call {call_id})]\n", name.as_deref().unwrap_or("a call")));
                orphan_content(content, parts);
                append(parts, &format!("[end result of call {call_id}]"));
            }
            Part::ToolCall { id, name, args } => {
                append(parts, &format!("[call {id} ({name}) with args {args}]"));
            }
            image @ Part::Image { .. } => parts.push(image),
            other => {
                if let Some(value) = other.as_text() {
                    append(parts, value);
                }
            }
        }
    }
}
