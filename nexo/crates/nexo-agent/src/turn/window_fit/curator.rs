//! The curator's view that fits a request, and the notice of one that does not.

use super::*;

/// The curator spec of the view that fits a request to the window: the engine of the turn itself (`relations`, or any
/// other setting of the previous engine, would run that one instead), without `recall`.
pub(super) const FIT_SPEC: &str = "recall=0";

/// `req`'s messages as the curator would send them under the window, with the room `reply` asked for, and
/// the tokens the curator counts them at, or `None` when the curator fails or its view does not hold the person's
/// newest message whole.
pub(super) async fn curator_view(
    st: &mut State,
    req: &ModelRequest,
    notes: Option<&str>,
    extra: u64,
    ratio: Option<f64>,
    target_cap: u64,
) -> Option<(Vec<Message>, u64, usize)> {
    let _window = st.limits.context_window?;
    let names: Vec<String> = req.tools.iter().map(|s| s.name.clone()).collect();
    let (_, cfg, model) = st.target.get();
    let prices = st.limits.pricing.or_else(|| cfg.pricing_for(&model));
    let overhead = reasoning_overheads(&st.meters, &cfg, &model, &st.history, ratio);
    // `recall` is offered only with the curator's own policy: this view leaves out what it cannot hold without
    // pointing at a tool the model does not have
    let cur = st.fit_view.get_or_insert_with(|| context::BuiltIn::lenient(FIT_SPEC));
    cur.tools(&names);
    cur.msg_overhead(overhead);
    cur.window(target_cap.max(1));
    let prices = prices.map(|p| {
        let long_ttl = cfg.extra.get("cache_ttl_1h").and_then(|v| v.as_bool()).unwrap_or(true)
            && super::cache_ttl::wants_long(
                st.pauses.seen(),
                fixed_tokens(&st.system, &req.tools).saturating_add(st.history.tokens()),
                st.config.agent.long_cache_over,
                Some(&p),
            );
        let cache_write = if long_ttl { p.write_1h() } else { p.write_5m() };
        (p.input, p.cache_read, cache_write, p.long.map(|t| view_window(t.above, st.tok_ratio)))
    });
    let (input, cache_read, cache_write, long_above) = context::told_prices(cfg.billing(), prices);
    cur.cache_pricing(input, cache_read, cache_write, long_above);
    cur.history_version(st.history.version());
    let view = match cur.view(fixed_tokens(&st.system, &req.tools) + extra, &st.history).await {
        Ok(v) => v,
        Err(e) => {
            tracing::warn!("the curator could not fit a request to the window: {e}");
            return None;
        }
    };
    let tokens = view.tokens;
    let mut trailing = view.trailing_ephemeral;
    let (mut messages, _) = nexo_core::message::well_formed(view.messages);
    // the person's newest words always go as they wrote them
    if let Some(i) = nexo_core::message::latest_person(&st.history) {
        if !messages.contains(&st.history[i]) {
            return None;
        }
    }
    if let Some(n) = notes {
        attach_hidden(&mut messages, n.to_string());
        trailing += 1;
    }
    Some((messages, tokens, trailing))
}

pub(super) const ROUNDS_OMITTED: &str =
    "[curator] Earlier completed tool rounds of this turn omitted to fit the context window.";

/// Page only a run of completed tool rounds after the original ask. Keep the newest
/// round verbatim, including reasoning, signatures and every result. Never page over
/// a queued instruction or a harness note, even one carried beside tool results.
pub(super) fn continued_view(
    st: &State,
    notes: Option<&str>,
    bound_thinking: bool,
    fits: impl Fn(&[Message]) -> bool,
) -> Option<(Vec<Message>, usize)> {
    if st.person_turn_version != Some(st.history.version())
        || st.history.get(..st.turn_start)?.iter().any(|m| contains_images(&m.content))
    {
        return None;
    }
    let (ask, rounds) = st.history.get(st.turn_start..)?.split_first()?;
    if !ask.is_person() || !nexo_core::message::is_well_formed(rounds) {
        return None;
    }
    let last = rounds.iter().rposition(|m| m.role == Role::Assistant)?;
    if !rounds[last].has_tool_calls() {
        return None;
    }
    let mut view = vec![ask.clone()];
    let mut starts = Vec::new();
    for (i, [call, results]) in rounds[..last].as_chunks::<2>().0.iter().enumerate() {
        if call.role != Role::Assistant
            || !call.has_tool_calls()
            || contains_images(&call.content)
            || !results.is_tool_results()
            || !results.content.iter().all(Part::is_tool_result)
        {
            break;
        }
        let at = 2 * (i + 1);
        if at >= st.page_rounds.unwrap_or_default() {
            starts.push(at);
        }
    }
    // Like newest_turns_view, keep as much recent history as fits, at whole boundaries.
    let mut select = |at: usize| {
        view.truncate(1);
        view.extend_from_slice(&rounds[at..]);
        if let Some(note) = notes {
            attach_hidden(&mut view, note.to_string());
        }
        !(bound_thinking && view.iter().any(|m| has_reasoning_part(&m.content))) && fits(&view)
    };
    let first = starts.partition_point(|&at| !select(at));
    let start = *starts.get(first)?;
    select(start).then_some((view, start))
}

/// The notice of a request that goes over the window: its parts in the provider's tokens as the meter counts the
/// body it would go out as, against the window, how much of it the provider has counted, and its largest part.
pub(super) fn over_window(st: &State, req: &ModelRequest, window: u64) -> String {
    let (_, cfg, _) = st.target.get();
    let c = nexo_providers::compiled::compile(&cfg, req);
    let tools = serde_json::to_string(&req.tools).unwrap_or_default();
    let (count, system, tools, parts) = st.meters.with(&cfg, &req.model, |m| {
        let count = m.count(&c);
        let reasoning = m.sent_reasoning(&c, &req.messages);
        let parts: Vec<u64> = req.messages.iter().zip(reasoning).map(|(msg, r)| m.message_tokens(msg) + r).collect();
        (count, m.tokens(&req.system), m.tokens(&tools), parts)
    });
    let total = count.upper;
    let conversation = total.saturating_sub(system + tools);
    let reply = u64::from(req.max_tokens);
    let mut largest = ("the system prompt".to_string(), system);
    if tools > largest.1 {
        largest = ("the tool list".to_string(), tools);
    }
    for (i, (m, n)) in req.messages.iter().zip(parts).enumerate() {
        if n > largest.1 {
            largest = (part_name(m, i + 1), n);
        }
    }
    let basis = if count.exact {
        "as the provider counted it".to_string()
    } else if count.counted > 0 {
        format!("the provider counted {} of its {} messages, the rest measured", count.counted, count.items)
    } else {
        "measured; the provider has counted none of it yet".to_string()
    };
    format!(
        "request over the window: {} tokens with the reply ({basis}), for a {window}-token window (system {system}, \
         tools {tools}, conversation {conversation}, reply {reply}); the largest part is {} at {} tokens. Not sent. Your session history is unchanged.",
        total + reply,
        largest.0,
        largest.1
    )
}

/// What message `n` (from 1) of a request is, for the person.
pub(super) fn part_name(m: &Message, n: usize) -> String {
    let tool = m.content.iter().find_map(|p| match p {
        Part::ToolResult { name, .. } => Some(name.clone().unwrap_or_else(|| "tool".into())),
        _ => None,
    });
    match tool {
        Some(name) => format!("the {name} result in message {n}"),
        None if m.is_person() => format!("your message (message {n})"),
        None if m.role == Role::Assistant => format!("a reply of the model (message {n})"),
        None => format!("message {n}"),
    }
}
