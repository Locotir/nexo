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

/// Whether `p` is a thinking block of this model as Anthropic takes it back: its text and signature go in every
/// request, and the provider counts them as it counts text, so the generic estimate holds them through the ratio
/// learned from its counts. A byte-for-byte reserve on top put a long run's thinking at about three times what the
/// provider counted, and refused requests that took 40 % of the window.
pub(super) fn anthropic_thinking(p: &Part, protocol: &str, model: &str) -> bool {
    protocol == "anthropic" && matches!(p, Part::Reasoning { .. }) && !p.is_foreign_reasoning(model)
}

/// The protocol these estimates read for a chat-completions provider that is not sent the model's earlier
/// reasoning (`send_reasoning`, off by default but on DeepSeek's own API): its reasoning parts never reach the
/// provider, so they count for nothing. Counting them put a thinking model's long session, whose reasoning is
/// often most of its history, at about twice what the provider counted, and refused requests well inside the window.
pub(crate) const CHAT_WITHOUT_REASONING: &str = "openai-chat without reasoning";

/// `cfg`'s protocol as these estimates read it: [`CHAT_WITHOUT_REASONING`] for a chat-completions provider the
/// adapter sends no reasoning to, the protocol itself otherwise.
pub(crate) fn sent_protocol(cfg: &nexo_core::ProviderConfig) -> &str {
    if cfg.protocol == nexo_providers::openai_chat::ID && !nexo_providers::openai_chat::sends_reasoning(cfg) {
        CHAT_WITHOUT_REASONING
    } else {
        &cfg.protocol
    }
}

/// Both adapters drop foreign reasoning. Anthropic also drops unsigned thinking entirely, and a chat-completions
/// provider without `send_reasoning` every reasoning part at the top of a message.
fn omitted(p: &Part, protocol: &str, model: &str) -> bool {
    (matches!(protocol, "anthropic" | "openai-responses") && p.is_foreign_reasoning(model))
        || (protocol == "anthropic" && matches!(p, Part::Reasoning { signature: None, .. }))
        || (protocol == CHAT_WITHOUT_REASONING && matches!(p, Part::Reasoning { .. } | Part::RedactedReasoning { .. }))
}

/// The top-level parts of message `i` the protocol sends with their opaque data.
fn sent_parts<'a>(
    m: &'a Message,
    i: usize,
    turn: usize,
    protocol: &'a str,
    model: &'a str,
) -> impl Iterator<Item = &'a Part> + 'a {
    m.content
        .iter()
        .filter(move |p| {
            !(protocol == "openai-responses"
                && i < turn
                && matches!(p, Part::Reasoning { .. } | Part::RedactedReasoning { .. }))
        })
        .filter(move |p| !omitted(p, protocol, model))
}

pub(super) fn message_opaque_reserve(m: &Message, i: usize, turn: usize, protocol: &str, model: &str) -> u64 {
    if !has_reasoning_part(&m.content) {
        return 0;
    }
    sent_parts(m, i, turn, protocol, model)
        .filter(|p| !anthropic_thinking(p, protocol, model))
        .map(|p| part_opaque_reserve(std::slice::from_ref(p)))
        .fold(0, u64::saturating_add)
}

/// Whether message `i` sends opaque reasoning at all, reserved byte for byte or (Anthropic's own thinking) counted
/// as text: a learned prose ratio below one discounts neither.
fn message_sends_opaque(m: &Message, i: usize, turn: usize, protocol: &str, model: &str) -> bool {
    fn opaque(p: &Part) -> bool {
        match p {
            Part::Reasoning { signature, encrypted, .. } => signature.is_some() || encrypted.is_some(),
            Part::RedactedReasoning { .. } => true,
            Part::ToolResult { content, .. } => content.iter().any(opaque),
            _ => false,
        }
    }
    sent_parts(m, i, turn, protocol, model).any(opaque)
}

/// [`message_sends_opaque`] of any message of a request.
pub(super) fn sends_opaque(messages: &[Message], protocol: &str, model: &str) -> bool {
    let turn = nexo_core::message::latest_person(messages).unwrap_or(0);
    messages.iter().enumerate().any(|(i, m)| message_sends_opaque(m, i, turn, protocol, model))
}

/// The signatures of top-level thinking in `m` at four characters a token: what
/// Anthropic's thinking blocks before the latest person message add to a request beyond their text.
fn thinking_opaque_tokens(m: &Message) -> u64 {
    let chars: usize = m
        .content
        .iter()
        .map(|p| match p {
            Part::Reasoning { signature: Some(s), .. } => s.chars().count(),
            _ => 0,
        })
        .sum();
    chars as u64 / 4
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
    let mut extra = 0u64;
    for p in &m.content {
        if omitted(p, protocol, model) {
            continue;
        }
        match p {
            Part::Reasoning { text, signature, encrypted, .. } => {
                extra = extra.saturating_add(text.chars().count() as u64 / 4);
                // Anthropic sends its own thinking back with every message, not only after the person's newest
                if i >= from || protocol == "anthropic" {
                    let mut op_chars = signature.as_ref().map_or(0, |s| s.chars().count());
                    if protocol != "anthropic" {
                        op_chars += encrypted.as_ref().map_or(0, |s| s.chars().count());
                    }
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
/// every reasoning block this `(protocol, model)` actually transmits (Anthropic's own thinking at four
/// characters a token, see [`anthropic_thinking`]). Returns `(per_message_extra, sends_opaque)` so
/// the caller can also clamp low learned prose ratios to `>= 1.0`.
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
        any_opaque |= op > 0 || message_sends_opaque(m, i, turn, protocol, model);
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
/// except top-level foreign blocks that Anthropic and Responses unconditionally omit, and
/// Anthropic's own top-level thinking, which the generic estimate counts as text ([`anthropic_thinking`]).
/// Nested blocks stay conservative: result_text can transmit their readable text.
/// Other protocols, and untagged legacy blocks outside Anthropic, retain the full reserve. No field is changed.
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
    let filtered;
    let message = if matches!(protocol, "anthropic" | "openai-responses" | CHAT_WITHOUT_REASONING)
        && message.content.iter().any(|p| {
            omitted(p, protocol, model)
                || (protocol == "anthropic" && matches!(p, Part::Reasoning { encrypted: Some(_), .. }))
        }) {
        let content = message
            .content
            .iter()
            .filter(|p| !omitted(p, protocol, model))
            .map(|p| match p {
                Part::Reasoning { text, signature, model, .. } if protocol == "anthropic" => Part::Reasoning {
                    text: text.clone(),
                    signature: signature.clone(),
                    model: model.clone(),
                    encrypted: None,
                },
                _ => p.clone(),
            })
            .collect();
        filtered = Message { role: message.role, content };
        &filtered
    } else {
        message
    };
    nexo_core::message::message_tokens(message).saturating_add(if i >= from {
        nexo_core::message::reasoning_tokens(message)
    } else if protocol == "anthropic" {
        thinking_opaque_tokens(message)
    } else {
        0
    })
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
