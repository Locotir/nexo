//! The map `/context live` draws: each message of the history and how much of
//! it the next model call carries; with the curator, also the zone of its
//! memory (anchor or topic) the message is in.

use nexo_core::message::{Message, Part, Role};
use nexo_core::{CallMark, CellKind, CellState, ContextCell, ContextZone};

use crate::context::Memory;
use crate::history::History;

mod composition;

pub(crate) use composition::composition;

fn kind(m: &Message) -> CellKind {
    let has = |f: fn(&Part) -> bool| m.content.iter().any(f);
    match m.role {
        Role::User if has(|p| matches!(p, Part::ToolResult { .. })) => CellKind::Output,
        Role::User => CellKind::Request,
        Role::Assistant if has(|p| matches!(p, Part::ToolCall { .. })) => CellKind::Call,
        Role::Assistant => CellKind::Reply,
    }
}

/// What ties a message to a shortened copy of it: its call ids, or the start of its text.
fn key(m: &Message) -> Vec<String> {
    let ids: Vec<String> = m
        .content
        .iter()
        .filter_map(|p| match p {
            Part::ToolCall { id, .. } => Some(id.clone()),
            Part::ToolResult { call_id, .. } => Some(call_id.clone()),
            _ => None,
        })
        .collect();
    if !ids.is_empty() {
        return ids;
    }
    m.content
        .iter()
        .find_map(|p| match p {
            Part::Text { text } if !text.trim().is_empty() => Some(vec![text.trim().chars().take(40).collect()]),
            _ => None,
        })
        .unwrap_or_default()
}

// Hash every equality-relevant field; fingerprints only select a bucket. Exact
// Message equality still resolves collisions before assigning a shared identity.
fn fingerprint(m: &Message) -> u64 {
    use std::hash::{Hash, Hasher};
    fn part(p: &Part, h: &mut impl Hasher) {
        std::mem::discriminant(p).hash(h);
        match p {
            Part::Text { text } => text.hash(h),
            Part::Reasoning { text, signature, encrypted, model } => {
                text.hash(h);
                signature.hash(h);
                encrypted.hash(h);
                model.hash(h);
            }
            Part::RedactedReasoning { data, model } => {
                data.hash(h);
                model.hash(h);
            }
            Part::ToolCall { id, name, args } => {
                id.hash(h);
                name.hash(h);
                args.hash(h);
            }
            Part::ToolResult { call_id, name, content, is_error } => {
                call_id.hash(h);
                name.hash(h);
                content.len().hash(h);
                for p in content {
                    part(p, h);
                }
                is_error.hash(h);
            }
            Part::Image { source } => match source {
                nexo_core::message::ImageSource::Base64 { media_type, data } => {
                    0u8.hash(h);
                    media_type.hash(h);
                    data.hash(h);
                }
                nexo_core::message::ImageSource::Url { url } => {
                    1u8.hash(h);
                    url.hash(h);
                }
            },
        }
    }
    let mut h = std::collections::hash_map::DefaultHasher::new();
    m.role.hash(&mut h);
    m.content.len().hash(&mut h);
    for p in &m.content {
        part(p, &mut h);
    }
    h.finish()
}

/// Align in order, reporting a match only when every maximum alignment needs
/// that history position and its possible partners agree on its state. Ambiguous
/// duplicates or differing possible states are shown as unknown.
pub fn map(history: &History, view: &[Message]) -> Vec<ContextCell> {
    let mut cells: Vec<_> = history
        .iter()
        .enumerate()
        .map(|(i, h)| ContextCell {
            kind: kind(h),
            tokens: history.message_tokens_at(i).max(1),
            state: CellState::Dropped,
            zone: 0,
        })
        .collect();
    if view.is_empty() {
        return cells;
    }
    let h: Vec<_> = history.iter().collect();
    let (n, m) = (h.len(), view.len());
    // Avoid unbounded quadratic memory for unusually large histories.
    let Some(size) = (n + 1).checked_mul(m + 1).filter(|&s| s <= 2_000_000) else {
        if m > 0 {
            for cell in &mut cells {
                cell.state = CellState::Unknown;
            }
        }
        return cells;
    };
    // Equal messages necessarily share a key. Avoid hashing large payloads for
    // keys occurring at most twice, especially tool results with distinct IDs.
    let keys: Vec<_> = h.iter().copied().chain(view.iter()).map(key).collect();
    let mut key_counts = std::collections::HashMap::new();
    for k in &keys {
        *key_counts.entry(k).or_insert(0usize) += 1;
    }
    // Intern messages once. A fingerprint collision never creates a false match.
    let mut buckets: std::collections::HashMap<u64, Vec<usize>> = std::collections::HashMap::new();
    let mut small_buckets: std::collections::HashMap<&Vec<String>, usize> = std::collections::HashMap::new();
    let mut representatives: Vec<&Message> = Vec::new();
    let mut identity = Vec::with_capacity(n + m);
    for (index, message) in h.iter().copied().chain(view.iter()).enumerate() {
        if key_counts[&keys[index]] <= 2 {
            if let Some(&id) = small_buckets.get(&keys[index]) {
                if representatives[id] == message {
                    identity.push(id);
                    continue;
                }
            }
            let id = representatives.len();
            representatives.push(message);
            small_buckets.insert(&keys[index], id);
            identity.push(id);
            continue;
        }
        let bucket = buckets.entry(fingerprint(message)).or_default();
        let id = bucket.iter().copied().find(|&id| representatives[id] == message).unwrap_or_else(|| {
            let id = representatives.len();
            representatives.push(message);
            bucket.push(id);
            id
        });
        identity.push(id);
    }
    let h_keys: Vec<_> = h
        .iter()
        .map(|message| {
            message
                .content
                .iter()
                .any(|p| matches!(p, Part::ToolCall { .. } | Part::ToolResult { .. }))
                .then(|| key(message))
        })
        .collect();
    let v_keys = &keys[n..];
    // Memoize pair classification: the alignment makes three passes over it.
    let mut states = vec![0u8; n * m];
    for i in 0..n {
        for j in 0..m {
            states[i * m + j] = if identity[i] == identity[n + j] {
                1
            } else if h[i].role == view[j].role && h_keys[i].as_ref().is_some_and(|k| *k == v_keys[j]) {
                2
            } else {
                0
            };
        }
    }
    let state = |i: usize, j: usize| match states[i * m + j] {
        1 => Some(CellState::Whole),
        2 => Some(CellState::Shrunk),
        _ => None,
    };
    let idx = |i: usize, j: usize| i * (m + 1) + j;
    let mut pre = vec![0u32; size];
    for i in 0..n {
        for j in 0..m {
            pre[idx(i + 1, j + 1)] =
                pre[idx(i, j + 1)].max(pre[idx(i + 1, j)]).max(pre[idx(i, j)] + u32::from(state(i, j).is_some()));
        }
    }
    let mut post = vec![0u32; size];
    for i in (0..n).rev() {
        for j in (0..m).rev() {
            post[idx(i, j)] = post[idx(i + 1, j)]
                .max(post[idx(i, j + 1)])
                .max(post[idx(i + 1, j + 1)] + u32::from(state(i, j).is_some()));
        }
    }
    let best = pre[idx(n, m)];
    // Any view message that can be skipped in a maximum alignment may instead
    // be transformed text, even if it matches another history message. Do not
    // assert that an unmatched history message of the same role was dropped.
    let unidentified: Vec<bool> =
        (0..m).map(|j| (0..=n).any(|i| pre[idx(i, j)] + post[idx(i, j + 1)] == best)).collect();
    for i in 0..n {
        let can_skip = (0..=m).any(|j| pre[idx(i, j)] + post[idx(i + 1, j)] == best);
        let mut matched = None;
        let mut conflict = false;
        for j in 0..m {
            if let Some(s) = state(i, j) {
                if pre[idx(i, j)] + 1 + post[idx(i + 1, j + 1)] == best {
                    if matched.is_some_and(|prior| prior != s) {
                        conflict = true;
                    }
                    matched = Some(s);
                }
            }
        }
        cells[i].state = match (can_skip, matched, conflict) {
            (_, None, _) if (0..m).any(|j| unidentified[j] && h[i].role == view[j].role) => CellState::Unknown,
            (_, None, _) => CellState::Dropped,
            (false, Some(s), false) => s,
            _ => CellState::Unknown,
        };
    }
    cells
}

/// The first message of each role and key in `messages`, and whether there are more.
fn places(messages: &[Message]) -> std::collections::HashMap<(Role, Vec<String>), (usize, bool)> {
    let mut out = std::collections::HashMap::with_capacity(messages.len());
    for (i, m) in messages.iter().enumerate() {
        out.entry((m.role, key(m))).and_modify(|p: &mut (usize, bool)| p.1 = true).or_insert((i, false));
    }
    out
}

/// Where the output of each tool call in `history` stands, from its message's cell: sent whole within
/// the first `same` messages of `view` (messages equal to the request before) is `Cached`, sent whole
/// after it `Sent`. `Cached` is a legacy name for a repeated-prefix candidate, not evidence of a
/// provider cache hit: system/tools, cache lifetime and provider confirmation are not checked here.
pub fn calls(history: &[Message], cells: &[ContextCell], view: &[Message], same: usize) -> Vec<(String, CallMark)> {
    let ids = |m: &Message| -> Vec<String> {
        m.content
            .iter()
            .filter_map(|p| match p {
                Part::ToolResult { call_id, .. } => Some(call_id.clone()),
                _ => None,
            })
            .collect()
    };
    let repeated: std::collections::HashSet<String> = view[..same.min(view.len())].iter().flat_map(ids).collect();
    // where each key stands, read once and only when an output was cut: a long session has thousands of those
    let cut = cells.iter().any(|c| c.state == CellState::Shrunk);
    let in_history = if cut { places(history) } else { Default::default() };
    let in_view = if cut { places(view) } else { Default::default() };
    history
        .iter()
        .zip(cells)
        .flat_map(|(h, c)| {
            h.content.iter().filter_map(|part| {
                let Part::ToolResult { call_id: id, .. } = part else { return None };
                let mark = match c.state {
                    CellState::Whole if repeated.contains(id) => CallMark::Cached,
                    CellState::Whole => CallMark::Sent,
                    CellState::Shrunk => {
                        // The cell doesn't retain its alignment. Only infer a per-result
                        // state when its message and ID have unambiguous counterparts.
                        let k = (h.role, key(h));
                        let found = in_view.get(&k).copied();
                        if in_history.get(&k).is_none_or(|p| p.1) || found.is_some_and(|p| p.1) {
                            CallMark::Unknown
                        } else if let Some((j, _)) = found {
                            let v = &view[j];
                            let mut originals = h
                                .content
                                .iter()
                                .filter(|p| matches!(p, Part::ToolResult { call_id, .. } if call_id == id));
                            let mut results = v
                                .content
                                .iter()
                                .filter(|p| matches!(p, Part::ToolResult { call_id, .. } if call_id == id));
                            match (originals.next(), originals.next(), results.next(), results.next()) {
                                (Some(a), None, Some(b), None) if a == b && j < same.min(view.len()) => {
                                    CallMark::Cached
                                }
                                (Some(a), None, Some(b), None) if a == b => CallMark::Sent,
                                (Some(_), None, Some(_), None) => CallMark::Cut,
                                _ => CallMark::Unknown,
                            }
                        } else {
                            CallMark::Unknown
                        }
                    }
                    CellState::Dropped => CallMark::Out,
                    CellState::Recalled => CallMark::Back,
                    CellState::Unknown => CallMark::Unknown,
                };
                Some((id.clone(), mark))
            })
        })
        .collect()
}

/// The tokens of the output of each tool call in `history`, for the messages that carry just that one
/// output (several outputs in a message share one count, so none is given for them).
pub fn call_tokens(history: &[Message], cells: &[ContextCell]) -> Vec<(String, u64)> {
    history
        .iter()
        .zip(cells)
        .filter_map(|(h, c)| {
            let mut ids = h.content.iter().filter_map(|p| match p {
                Part::ToolResult { call_id, .. } => Some(call_id.clone()),
                _ => None,
            });
            let id = ids.next()?;
            ids.next().is_none().then_some((id, c.tokens))
        })
        .collect()
}

/// The curator's own map of its memory, with the kinds taken from `history`;
/// `None` when it does not cover the history message for message.
pub fn from_memory(history: &[Message], mem: &Memory) -> Option<(Vec<ContextCell>, Vec<ContextZone>)> {
    if mem.cells.len() != history.len() || mem.cells.iter().any(|c| c.zone as usize >= mem.zones.len()) {
        return None;
    }
    let cells = history
        .iter()
        .zip(&mem.cells)
        .map(|(h, c)| {
            let state = match c.state.as_str() {
                "whole" => CellState::Whole,
                "cut" => CellState::Shrunk,
                "recalled" => CellState::Recalled,
                _ => CellState::Dropped,
            };
            ContextCell { kind: kind(h), tokens: c.tokens.max(1), state, zone: c.zone }
        })
        .collect();
    Some((cells, mem.zones.clone()))
}

#[cfg(test)]
mod tests;

#[cfg(test)]
mod composition_tests;
