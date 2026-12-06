//! Cheap token estimates of messages, with media at a nominal size.

use super::*;

/// The tokens an image counts for in [`estimate_tokens`], whatever its bytes (the curator's figure).
pub const MEDIA_TOKENS: u64 = 1500;

/// A cheap token estimate (about four characters per token), the curator's rule with one
/// difference: the visible text of reasoning counts here, while the curator counts a reasoning
/// block as its type alone. Sizes agree for a history without reasoning text. The opaque data of
/// reasoning counts only for the messages after the latest one the person wrote: that is the
/// reasoning a request sends back (see [`reasoning_tokens`]).
pub fn estimate_tokens(messages: &[Message]) -> u64 {
    let from = latest_person(messages).map_or(0, |i| i + 1);
    messages.iter().map(message_tokens).sum::<u64>() + messages[from..].iter().map(reasoning_tokens).sum::<u64>()
}

/// The tokens of the opaque reasoning in `m` (signatures, encrypted and withheld blocks), at the same
/// four characters a token as the rest: what the message adds to a request while it is sent back.
/// Where the vendor counted the reasoning itself the provider's own count replaces this through the
/// ratio the loop learns from every response.
pub fn reasoning_tokens(m: &Message) -> u64 {
    let chars: usize = m
        .content
        .iter()
        .map(|p| match p {
            Part::Reasoning { signature, encrypted, .. } => {
                signature.as_ref().map_or(0, |s| s.chars().count())
                    + encrypted.as_ref().map_or(0, |s| s.chars().count())
            }
            Part::RedactedReasoning { data, .. } => data.chars().count(),
            _ => 0,
        })
        .sum();
    chars as u64 / 4
}

/// [`estimate_tokens`] of one message: the characters of its JSON over 4, with each image at
/// [`MEDIA_TOKENS`] and the opaque data of reasoning (signatures, encrypted or withheld blocks) left out.
pub fn message_tokens(m: &Message) -> u64 {
    let mut media = 0;
    let light;
    let m = if m.content.iter().any(heavy) {
        light = Message { role: m.role, content: m.content.iter().map(|p| lighten(p, &mut media)).collect() };
        &light
    } else {
        m
    };
    serde_json::to_string(m).map(|s| s.chars().count() as u64 / 4).unwrap_or(0) + MEDIA_TOKENS * media
}

fn heavy(p: &Part) -> bool {
    match p {
        Part::Image { .. } | Part::RedactedReasoning { .. } => true,
        Part::Reasoning { signature, encrypted, .. } => signature.is_some() || encrypted.is_some(),
        Part::ToolResult { content, .. } => content.iter().any(heavy),
        _ => false,
    }
}

/// `p` without its opaque data; images are counted in `media` and left out.
fn lighten(p: &Part, media: &mut u64) -> Part {
    match p {
        Part::Image { .. } => {
            *media += 1;
            Part::text("")
        }
        Part::RedactedReasoning { model, .. } => Part::RedactedReasoning { data: String::new(), model: model.clone() },
        Part::Reasoning { text, model, .. } => {
            Part::Reasoning { text: text.clone(), signature: None, encrypted: None, model: model.clone() }
        }
        Part::ToolResult { call_id, name, content, is_error } => Part::ToolResult {
            call_id: call_id.clone(),
            name: name.clone(),
            content: content.iter().map(|c| lighten(c, media)).collect(),
            is_error: *is_error,
        },
        other => other.clone(),
    }
}
