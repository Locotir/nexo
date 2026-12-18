//! What a request takes against the window: the meter's count of the body it goes out as (`crate::meter`). No rule of
//! any protocol is kept here: what the adapter leaves out of the body is not counted, what it puts in is.

use super::*;
use crate::meter::Count;

pub(super) fn has_reasoning_part(parts: &[Part]) -> bool {
    parts.iter().any(|p| match p {
        Part::Reasoning { .. } | Part::RedactedReasoning { .. } => true,
        Part::ToolResult { content, .. } => has_reasoning_part(content),
        _ => false,
    })
}

/// `req` without its messages, to count other messages with what it sends besides them. The messages, the bulk of
/// a request, are not copied.
pub(super) fn shell(req: &mut ModelRequest) -> ModelRequest {
    let messages = std::mem::take(&mut req.messages);
    let shell = req.clone();
    req.messages = messages;
    shell
}

/// The meter's count of `req` as `cfg` sends it.
pub(crate) fn count(meters: &crate::meter::Meters, cfg: &ProviderConfig, req: &ModelRequest) -> Count {
    let c = nexo_providers::compiled::compile(cfg, req);
    meters.with(cfg, &req.model, |m| m.count(&c))
}

/// Per message of `messages`, the reasoning the body sends of it, in the curator's estimated tokens (provider tokens
/// over `ratio`): the curator's own estimate leaves reasoning out. Only what the compiled body carries is counted.
pub(crate) fn reasoning_overheads(
    meters: &crate::meter::Meters,
    cfg: &ProviderConfig,
    model: &str,
    messages: &[Message],
    ratio: Option<f64>,
) -> Vec<u64> {
    if !messages.iter().any(|m| has_reasoning_part(&m.content)) {
        return vec![0; messages.len()];
    }
    let req = ModelRequest::new(model, "", messages.to_vec());
    let c = nexo_providers::compiled::compile(cfg, &req);
    let sent = meters.with(cfg, model, |m| m.sent_reasoning(&c, messages));
    let r = ratio.unwrap_or(1.0).max(f64::EPSILON);
    sent.into_iter().map(|n| (n as f64 / r).ceil() as u64).collect()
}

/// Estimated tokens (four characters a token) of `m` without its reasoning: what the curator's own estimate counts.
pub(crate) fn plain_tokens(m: &Message) -> u64 {
    if !m.content.iter().any(|p| matches!(p, Part::Reasoning { .. } | Part::RedactedReasoning { .. })) {
        return nexo_core::message::message_tokens(m);
    }
    let content = m
        .content
        .iter()
        .filter(|p| !matches!(p, Part::Reasoning { .. } | Part::RedactedReasoning { .. }))
        .cloned()
        .collect();
    nexo_core::message::message_tokens(&Message { role: m.role, content })
}

/// The provider counted `total` input tokens for `req`, sent as `cfg` sends it: the meter keeps the count for the
/// requests that start the same way and calibrates its BPE counts by it. Returns `ratio`, the provider's tokens per
/// token of the curator's estimate, learned on what that estimate counts (the reasoning the body carried taken off:
/// the curator is told it apart, `reasoning_overheads`).
pub(crate) fn learn_counts(
    meters: &crate::meter::Meters,
    cfg: &ProviderConfig,
    req: &ModelRequest,
    total: u64,
    ratio: Option<f64>,
) -> Option<f64> {
    if total == 0 {
        return ratio;
    }
    let c = nexo_providers::compiled::compile(cfg, req);
    let reasoning: u64 = meters.with(cfg, &req.model, |m| {
        let r = m.sent_reasoning(&c, &req.messages).iter().sum();
        m.learn(&c, total);
        r
    });
    let est = fixed_tokens(&req.system, &req.tools).saturating_add(req.messages.iter().map(plain_tokens).sum());
    learn_ratio(ratio, est, total.saturating_sub(reasoning))
}
