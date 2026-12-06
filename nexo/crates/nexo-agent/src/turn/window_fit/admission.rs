//! What a request takes against the window: the generic estimate and the opaque reasoning it carries.

use super::*;

pub(super) fn has_reasoning_part(parts: &[Part]) -> bool {
    parts.iter().any(|p| match p {
        Part::Reasoning { .. } | Part::RedactedReasoning { .. } => true,
        Part::ToolResult { content, .. } => has_reasoning_part(content),
        _ => false,
    })
}

pub(super) fn part_opaque_reserve(ps: &[Part]) -> u64 {
    ps.iter()
        .map(|p| match p {
            Part::Reasoning { signature, encrypted, .. } if signature.is_some() || encrypted.is_some() => {
                serde_json::to_vec(p).map_or(u64::MAX, |s| s.len() as u64)
            }
            Part::RedactedReasoning { .. } => serde_json::to_vec(p).map_or(u64::MAX, |s| s.len() as u64),
            Part::ToolResult { content, .. } => part_opaque_reserve(content),
            _ => 0,
        })
        .fold(0, u64::saturating_add)
}

pub(super) fn message_opaque_reserve(m: &Message, i: usize, turn: usize, protocol: &str, model: &str) -> u64 {
    if !has_reasoning_part(&m.content) {
        return 0;
    }
    m.content
        .iter()
        .filter(|p| {
            !(protocol == "openai-responses"
                && i < turn
                && matches!(p, Part::Reasoning { .. } | Part::RedactedReasoning { .. }))
        })
        .filter(|p| !matches!(protocol, "anthropic" | "openai-responses") || !p.is_foreign_reasoning(model))
        .map(|p| part_opaque_reserve(std::slice::from_ref(p)))
        .fold(0, u64::saturating_add)
}

pub(super) fn nested_reasoning_text_tokens(parts: &[Part]) -> u64 {
    parts
        .iter()
        .map(|p| match p {
            Part::Reasoning { text, .. } => text.chars().count() as u64 / 4,
            Part::ToolResult { content, .. } => nested_reasoning_text_tokens(content),
            _ => 0,
        })
        .fold(0, u64::saturating_add)
}

pub(super) fn message_reasoning_generic_extra(m: &Message, i: usize, from: usize, protocol: &str, model: &str) -> u64 {
    if !has_reasoning_part(&m.content) {
        return 0;
    }
    let filter_foreign = matches!(protocol, "anthropic" | "openai-responses");
    let mut extra = 0u64;
    for p in &m.content {
        if filter_foreign && p.is_foreign_reasoning(model) {
            continue;
        }
        match p {
            Part::Reasoning { text, signature, encrypted, .. } => {
                extra = extra.saturating_add(text.chars().count() as u64 / 4);
                if i >= from {
                    let op_chars = signature.as_ref().map_or(0, |s| s.chars().count())
                        + encrypted.as_ref().map_or(0, |s| s.chars().count());
                    extra = extra.saturating_add(op_chars as u64 / 4);
                }
            }
            Part::RedactedReasoning { data, .. } => {
                if i >= from {
                    extra = extra.saturating_add(data.chars().count() as u64 / 4);
                }
            }
            Part::ToolResult { content, .. } => {
                extra = extra.saturating_add(nested_reasoning_text_tokens(content));
            }
            _ => {}
        }
    }
    extra
}

/// Per-message extra admission tokens (in RACE's estimated-token space) that `window_fit` charges
/// beyond RACE's `est()` — specifically visible thinking text and 1-byte/token opaque reserves for
/// every reasoning block this `(protocol, model)` actually transmits. Returns `(per_message_extra,
/// has_any_opaque_reserve)` so the caller can also clamp low learned prose ratios to `>= 1.0`.
pub(crate) fn message_overheads(
    messages: &[Message],
    protocol: &str,
    model: &str,
    learned_ratio: Option<f64>,
) -> (Vec<u64>, bool) {
    let turn = nexo_core::message::latest_person(messages).unwrap_or(0);
    let from = nexo_core::message::latest_person(messages).map_or(0, |i| i + 1);
    let mut ops = Vec::with_capacity(messages.len());
    let mut any_opaque = false;
    for (i, m) in messages.iter().enumerate() {
        let op = message_opaque_reserve(m, i, turn, protocol, model);
        any_opaque |= op > 0;
        ops.push(op);
    }
    let r = learned_ratio.map(|r| if any_opaque { r.max(1.0) } else { r }).unwrap_or(1.0).max(1.0);
    let extra = messages
        .iter()
        .enumerate()
        .map(|(i, m)| {
            let vis = message_reasoning_generic_extra(m, i, from, protocol, model);
            let op = ops[i];
            if op == 0 {
                vis
            } else {
                vis.saturating_add(((op as f64) / r).ceil() as u64)
            }
        })
        .collect();
    (extra, any_opaque)
}

/// Reserve one token per serialized UTF-8 byte of every opaque reasoning block,
/// recursively. Responses omits top-level reasoning before the latest person message;
/// other protocols may send it. This deliberately double-counts visible reasoning
/// and any opaque data already included in the generic estimate. It also counts
/// JSON escaping (not just Unicode scalar count), signatures and encrypted data,
/// except top-level foreign blocks that Anthropic and Responses unconditionally omit.
/// Nested blocks stay conservative: result_text can transmit their readable text.
/// Other protocols and untagged legacy blocks retain the full reserve. No field is changed.
/// This is a conservative admission heuristic, not a provider token-count API.
pub(super) fn opaque_reserve(messages: &[Message], protocol: &str, model: &str) -> u64 {
    let turn = nexo_core::message::latest_person(messages).unwrap_or(0);
    messages
        .iter()
        .enumerate()
        .map(|(i, m)| message_opaque_reserve(m, i, turn, protocol, model))
        .fold(0, u64::saturating_add)
}

pub(super) fn message_generic_admission_tokens(
    message: &Message,
    i: usize,
    from: usize,
    protocol: &str,
    model: &str,
) -> u64 {
    if matches!(protocol, "anthropic" | "openai-responses") {
        let filtered;
        let message = if message.content.iter().any(|p| p.is_foreign_reasoning(model)) {
            filtered = Message {
                role: message.role,
                content: message.content.iter().filter(|p| !p.is_foreign_reasoning(model)).cloned().collect(),
            };
            &filtered
        } else {
            message
        };
        nexo_core::message::message_tokens(message).saturating_add(if i >= from {
            nexo_core::message::reasoning_tokens(message)
        } else {
            0
        })
    } else {
        nexo_core::message::message_tokens(message).saturating_add(if i >= from {
            nexo_core::message::reasoning_tokens(message)
        } else {
            0
        })
    }
}

pub(super) fn generic_admission_tokens(messages: &[Message], protocol: &str, model: &str) -> u64 {
    // The generic estimate includes current-turn signatures as well as visible
    // reasoning. Exempt exactly the top-level blocks these serializers omit,
    // keeping the original person frontier (and all nested data) conservative.
    let from = nexo_core::message::latest_person(messages).map_or(0, |i| i + 1);
    messages
        .iter()
        .enumerate()
        .map(|(i, message)| message_generic_admission_tokens(message, i, from, protocol, model))
        .fold(0, u64::saturating_add)
}

pub(super) fn admission_tokens(messages: &[Message], protocol: &str, model: &str) -> u64 {
    generic_admission_tokens(messages, protocol, model).saturating_add(opaque_reserve(messages, protocol, model))
}
