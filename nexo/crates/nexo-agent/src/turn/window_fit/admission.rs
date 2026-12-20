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
    view_overheads(meters, cfg, model, messages, ratio, 0)
}

pub(in crate::turn) fn view_overheads(
    meters: &crate::meter::Meters,
    cfg: &ProviderConfig,
    model: &str,
    messages: &[Message],
    ratio: Option<f64>,
    start: usize,
) -> Vec<u64> {
    // Message zero is always retained. If it has reasoning, use the ordinary complete path.
    let start = if start > 1 && !has_reasoning_part(&messages[0].content) { start } else { 0 };
    let tail = &messages[start..];
    if !tail.iter().any(|m| has_reasoning_part(&m.content)) {
        return vec![0; messages.len()];
    }
    // String matching is global: a dropped field can match text elsewhere in the body.
    // Only project when the adapter guarantees that every reasoning field survives on its own.
    let signed = start > 0
        && cfg.protocol == "anthropic"
        && tail.iter().flat_map(|m| &m.content).all(|p| {
            !p.is_foreign_reasoning(model)
                && match p {
                    Part::Reasoning { signature, encrypted, .. } => signature.is_some() && encrypted.is_none(),
                    Part::ToolResult { content, .. } => !has_reasoning_part(content),
                    _ => true,
                }
        });
    let input = if signed { tail } else { messages };
    let req = ModelRequest::new(model, "", input.to_vec());
    let c = nexo_providers::compiled::compile(cfg, &req);
    let sent = meters.with(cfg, model, |m| m.sent_reasoning(&c, tail));
    let r = ratio.unwrap_or(1.0).max(f64::EPSILON);
    let mut extra = vec![0; start];
    extra.extend(sent.into_iter().map(|n| (n as f64 / r).ceil() as u64));
    extra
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

/// Whether `e`, the answer to a request for a count, says the endpoint does not count: it refused the request as
/// such (400, 404, 405, 501, a key it does not take) or answered something that is not a count. A request too long
/// to count, a limit, a failure or no answer says nothing of the next one.
fn never_counts(e: &ProviderError) -> bool {
    use nexo_core::error::ErrorKind;
    e.kind != ErrorKind::ContextLength
        && (matches!(e.kind, ErrorKind::BadRequest | ErrorKind::Parse | ErrorKind::Auth)
            || matches!(e.status, Some(400 | 404 | 405 | 501)))
}

/// The longest a request waits for the provider's count of it.
const COUNT_WAIT: std::time::Duration = std::time::Duration::from_secs(15);

/// Ask for an exact count only when the meter's range straddles the preferred or the minimum
/// reply boundary. Don't hold up an admissible short reply for a count when both estimates agree.
/// The provider's count becomes the meter's for this request and for the ones that extend it.
/// An endpoint that does not count is asked only the first time.
pub(super) async fn settled(
    client: &dyn nexo_core::model_client::ModelClient,
    meters: &crate::meter::Meters,
    cfg: &ProviderConfig,
    req: &ModelRequest,
    preferred_limit: u64,
    hard_limit: u64,
) -> Count {
    let c = nexo_providers::compiled::compile(cfg, req);
    let (n, endpoint) = meters.with(cfg, &req.model, |m| (m.count(&c), m.count_endpoint));
    let in_doubt = |limit| n.best <= limit && n.upper > limit;
    if n.exact || endpoint == Some(false) || !(in_doubt(preferred_limit) || in_doubt(hard_limit)) {
        return n;
    }
    // the session waits on this call, so it is given up on after a time whatever the client does
    let asked = tokio::time::timeout(COUNT_WAIT, client.count_input(cfg, req))
        .await
        .unwrap_or_else(|_| Err(ProviderError::new(nexo_core::error::ErrorKind::Network, "no count in time")));
    let (counts, said) = match &asked {
        Ok(Some(total)) => (Some(true), serde_json::json!(total)),
        Ok(None) => (Some(false), serde_json::Value::Null),
        Err(e) => (never_counts(e).then_some(false), serde_json::json!(e.message)),
    };
    let after = meters.with(cfg, &req.model, |m| {
        m.count_endpoint = counts.or(m.count_endpoint);
        if let Ok(Some(total)) = asked {
            m.learn(&c, total);
        }
        m.count(&c)
    });
    if nexo_providers::wire::on() {
        nexo_providers::wire::note(
            "count",
            serde_json::json!({"best": n.best, "upper": n.upper, "limit": preferred_limit, "hard_limit": hard_limit, "provider": said, "used": after.upper}),
        );
    }
    after
}
