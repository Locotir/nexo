//! Making room without the curator: trimming current-turn result text, dropping images, and the turn boundaries.

use super::*;

/// The text of a result that can be omitted to make room: its own text parts. Images and opaque blocks stay in
/// place, in order, and are counted by the caller (a request never goes over the window: the text is what gives);
/// `None` when the result has no text to give.
pub(super) fn trimmable_text_bytes(content: &[Part]) -> Option<usize> {
    let n = content.iter().map(|p| if let Part::Text { text } = p { text.len() } else { 0 }).sum();
    (n > 0).then_some(n)
}

/// Shorten only proven current-turn result text, never media, call IDs or instructions.
pub(super) fn trim_result_text(messages: &mut [Message], start: usize, fits: impl Fn(&[Message]) -> bool) {
    let mut results = Vec::new();
    for (i, message) in messages.iter().enumerate().skip(start) {
        for (j, part) in message.content.iter().enumerate() {
            if let Part::ToolResult { content, .. } = part {
                if let Some(n) = trimmable_text_bytes(content).filter(|n| *n > 256) {
                    results.push((std::cmp::Reverse(n), i, j));
                }
            }
        }
    }
    results.sort_unstable();
    for (_, i, j) in results {
        if fits(messages) {
            break;
        }
        let Part::ToolResult { content, .. } = &mut messages[i].content[j] else { continue };
        let mut marked = false;
        content.retain_mut(|part| {
            if matches!(part, Part::Text { .. }) {
                if marked {
                    return false;
                }
                *part = Part::text(
                    "[curator] Tool output omitted to fit the context window. Request a smaller range if needed.",
                );
                marked = true;
            }
            true
        });
    }
}

pub(super) fn contains_images(parts: &[Part]) -> bool {
    parts.iter().any(|part| match part {
        Part::Image { .. } => true,
        Part::ToolResult { content, .. } => contains_images(content),
        _ => false,
    })
}

pub(super) fn remove_images(parts: &mut Vec<Part>) -> bool {
    let mut changed = false;
    let mut previous_image = false;
    let mut replacement = Vec::with_capacity(parts.len());
    for mut part in std::mem::take(parts) {
        if matches!(part, Part::Image { .. }) {
            changed = true;
            // Mark every contiguous run in place, including mixed text/image bodies.
            // Otherwise the model can mistake incomplete evidence for a complete record.
            if !previous_image {
                replacement.push(Part::text("[Historical image content omitted to fit the context window.]"));
            }
            previous_image = true;
            continue;
        }
        previous_image = false;
        if let Part::ToolResult { content, .. } = &mut part {
            changed |= remove_images(content);
        }
        replacement.push(part);
    }
    *parts = replacement;
    changed
}

/// Emergency image-only recovery from raw history, using the recorded source index.
/// No policy selection, paging, role merging, or synthetic tail can discard historical
/// instructions. Image-only bodies get an explicit omission marker, never a silent
/// deletion. Ambiguous frontiers and histories needing protocol repair fail closed.
pub(super) fn historical_image_view(st: &State, notes: Option<&str>) -> Option<Vec<Message>> {
    if st.person_turn_version != Some(st.history.version()) {
        return None;
    }
    let turn = st.history.get(st.turn_start..)?;
    if !turn.first()?.is_person() {
        return None;
    }
    // Preserve the ENTIRE suffix by recorded source index, including queued asks,
    // loop-generated text and mixed result/instruction messages. Its contents need
    // not prove their origin: none of them is removed, merged or transformed.
    let mut messages = st.history.to_vec();
    if !nexo_core::message::is_well_formed(&messages) {
        return None;
    }
    let mut changed = false;
    for message in &mut messages[..st.turn_start] {
        changed |= remove_images(&mut message.content);
        // Pre-existing empty messages are not repaired by this image-only recovery.
        if message.content.is_empty() {
            return None;
        }
    }
    if !changed || !nexo_core::message::is_well_formed(&messages) {
        return None;
    }
    if let Some(note) = notes {
        attach_hidden(&mut messages, note.to_string());
    }
    Some(messages)
}

/// The newest part of the stored history that fits, for a request whose curated view is gone: it starts at a
/// message the person wrote (so no call is parted from its result), keeps the current turn whole, and marks the
/// images of older turns as omitted. Returns the messages and where the current turn starts in them; `None` when
/// the history is not well formed or has no current turn.
pub(super) fn newest_turns_view(
    st: &State,
    notes: Option<&str>,
    fits: impl Fn(&[Message]) -> bool,
) -> Option<(Vec<Message>, usize)> {
    let at = st.turn_start;
    let mut all = st.history.to_vec();
    if at >= all.len() || !nexo_core::message::is_well_formed(&all) {
        return None;
    }
    for message in &mut all[..at] {
        remove_images(&mut message.content);
    }
    let starts: Vec<usize> = (0..at).filter(|i| all[*i].is_person()).collect();
    let first = starts.partition_point(|s| !fits(&all[*s..]));
    let best = starts.get(first).copied().unwrap_or(at);
    let mut out = all[best..].to_vec();
    if let Some(note) = notes {
        attach_hidden(&mut out, note.to_string());
    }
    Some((out, at - best))
}

pub(super) fn collect_images<'a>(parts: &'a [Part], out: &mut Vec<&'a Part>) {
    for p in parts {
        match p {
            Part::Image { .. } => out.push(p),
            Part::ToolResult { content, .. } => collect_images(content, out),
            _ => {}
        }
    }
}

/// Structural match for a RACE-curated suffix of the current turn (where RACE may have applied
/// birth-squeeze, `[curator]` tool-result stubs, or ephemeral trailing text notes, while preserving
/// human messages, non-result user instructions, message order/roles, tool calls, result IDs, and
/// current-turn images).
pub(super) fn curated_turn_boundary(turn: &[Message], view: &[Message], notes: Option<&str>) -> Option<usize> {
    // When `attach_hidden` appended a synthetic user note message after an assistant message,
    // match `turn` right before that trailing note.
    let body = match (notes, turn.last(), view.split_last()) {
        (Some(note), Some(last), Some((end, prior)))
            if last.role == Role::Assistant
                && end.role == Role::User
                && end.content.len() == 1
                && matches!(&end.content[0], Part::Text { text } if text == note) =>
        {
            prior
        }
        _ => view,
    };
    let idx = body.len().checked_sub(turn.len())?;
    let suffix = &body[idx..];
    if !nexo_core::message::is_well_formed(suffix) {
        return None;
    }
    for (vm, hm) in suffix.iter().zip(turn) {
        if vm.role != hm.role {
            return None;
        }
        if hm.is_person() {
            if !vm.is_person() || vm.content.len() < hm.content.len() {
                return None;
            }
            if vm.content[..hm.content.len()] != hm.content[..] {
                return None;
            }
            if !vm.content[hm.content.len()..].iter().all(|p| matches!(p, Part::Text { .. })) {
                return None;
            }
        } else if hm.role == Role::User {
            // Preserve tool-result call IDs in order and every non-ToolResult instruction part verbatim.
            let v_ids: Vec<_> = vm
                .content
                .iter()
                .filter_map(|p| match p {
                    Part::ToolResult { call_id, .. } => Some(call_id.as_str()),
                    _ => None,
                })
                .collect();
            let h_ids: Vec<_> = hm
                .content
                .iter()
                .filter_map(|p| match p {
                    Part::ToolResult { call_id, .. } => Some(call_id.as_str()),
                    _ => None,
                })
                .collect();
            if v_ids != h_ids {
                return None;
            }
            for hp in hm.content.iter().filter(|p| !matches!(p, Part::ToolResult { .. })) {
                if !vm.content.contains(hp) {
                    return None;
                }
            }
        }
        let v_calls: Vec<_> = vm.tool_calls().collect();
        let h_calls: Vec<_> = hm.tool_calls().collect();
        if v_calls != h_calls {
            return None;
        }
        let (mut v_imgs, mut h_imgs) = (Vec::new(), Vec::new());
        collect_images(&vm.content, &mut v_imgs);
        collect_images(&hm.content, &mut h_imgs);
        if v_imgs != h_imgs {
            return None;
        }
    }
    Some(idx)
}

/// `turn_start` indexes history, not the outbound view. Match the complete tail from the end (including
/// queued requests), allowing only `attach_hidden`'s known final addition or a structurally verified
/// RACE-curated current turn. A missing/rewritten tail or replaced history gives no proven boundary.
pub(super) fn turn_boundary(st: &State, view: &[Message], notes: Option<&str>) -> Option<usize> {
    if st.person_turn_version != Some(st.history.version()) {
        return None;
    }
    let turn = st.history.get(st.turn_start..)?;
    let (last, prefix) = turn.split_last()?;
    if !turn[0].is_person() {
        return None;
    }
    let exact = match notes {
        None => view.strip_suffix(turn).map(|b| b.len()),
        Some(note) => (|| {
            let (end, prior) = view.split_last()?;
            let (added, original) = end.content.split_last()?;
            if end.role != Role::User || !matches!(added, Part::Text { text } if text == note) {
                return None;
            }
            if last.role == Role::User && original == last.content {
                Some(prior.strip_suffix(prefix)?.len())
            } else if last.role == Role::Assistant && original.is_empty() {
                Some(prior.strip_suffix(turn)?.len())
            } else {
                None
            }
        })(),
    };
    exact.or_else(|| curated_turn_boundary(turn, view, notes))
}
