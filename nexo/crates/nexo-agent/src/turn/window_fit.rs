//! Part of the agent loop; see the parent module.
//!
//! The last look at a built request before it goes: what it takes with the room its reply asks, against the model's
//! window. A request that fits, or one to a model whose window is not known, goes exactly as it was built.

use super::*;

/// A policy can squeeze a user block to a small recall pointer before `fit` sees it. Check the minimum
/// input using the unaltered words first, even before deciding whether to spend a model call on compaction.
/// History (including files, tool results, and earlier failed turns) isn't part of this lower bound.
pub(super) fn check_words(st: &State, specs: &[nexo_core::provider::ToolSpec], extra: u64) -> anyhow::Result<()> {
    let Some(window) = st.limits.context_window.map(u64::from) else { return Ok(()) };
    if st.turn_words_tokens == 0 {
        return Ok(());
    }
    let ratio = fit_ratio(st.tok_ratio, window);
    let fixed = fixed_tokens(&st.system, specs);
    let conversation = st.turn_words_tokens.saturating_add(extra);
    let input = provider_tokens(fixed.saturating_add(conversation), ratio);
    let reply = reply_tokens(st).min(limits::REPLY_FLOOR);
    if input.saturating_add(u64::from(reply)) > window {
        let system = st.system.len() as u64 / 4;
        anyhow::bail!(
            "request not sent: preserving your words needs about {input} input tokens for a {window}-token window \
             (system {}, tools {}, conversation {}, plus {reply} for the reply). Try a shorter request; your session history is unchanged.",
            provider_tokens(system, ratio), provider_tokens(fixed.saturating_sub(system), ratio), provider_tokens(conversation, ratio),
        );
    }
    Ok(())
}

/// How many views the fitting curator cuts before the request is refused as over the window.
const FIT_TRIES: u32 = 3;

/// What a request takes, in the provider's tokens as far as they are known: `est` estimated tokens (4 characters a
/// token) through the ratio learned from the provider's counts.
pub(super) fn provider_tokens(est: u64, ratio: Option<f64>) -> u64 {
    match ratio {
        Some(r) => (est as f64 * r).ceil() as u64,
        None => est,
    }
}

/// The provider tokens per estimated token before the provider has counted any: code and text in scripts such as
/// Chinese run about 3 characters a token where the estimate counts 4.
const FIRST_RATIO: f64 = 4.0 / 3.0;

/// The ratio [`fit`] goes by: the one learned from the provider's counts, or before the first count, in a small
/// window (32k and under, where a third more passes the window), [`FIRST_RATIO`].
fn fit_ratio(learned: Option<f64>, window: u64) -> Option<f64> {
    learned.or_else(|| prompt::is_compact(Some(window)).then_some(FIRST_RATIO))
}

/// Whether a shorter reply is what the next pass can change under `window`: the request the session last built leaves a
/// useful reply (at least `limits::REPLY_FLOOR`) but not the `wanted` one, so [`fit`] shortens it. A window learned
/// from the provider's error says it was the reply's room that went over, not the history, and no compaction is
/// needed then. When the estimate has the whole `wanted` reply fitting, [`fit`] would send the same request again, so
/// this says no and the history is compacted.
pub(super) fn room_left(st: &State, window: u64, wanted: u32) -> bool {
    let used = provider_tokens(st.est_sent, fit_ratio(st.tok_ratio, window));
    used + u64::from(limits::REPLY_FLOOR) <= window && used + u64::from(wanted) > window
}

/// Admit the assembled request, including request-only notes, before it can reach a provider.
/// Only the outbound copy is shortened. The newest request and tool call/result pairs stay intact.
pub(super) async fn fit(st: &mut State, req: &mut ModelRequest, notes: Option<&str>, extra: u64) -> anyhow::Result<()> {
    req.output_ceiling = st.limits.max_output;
    let Some(window) = st.limits.context_window.map(u64::from) else { return Ok(()) };
    let (_, provider, _) = st.target.get();
    let opaque = |ms: &[Message]| opaque_reserve(ms, &provider.protocol, &req.model);
    let generic_admit = |ms: &[Message]| generic_admission_tokens(ms, &provider.protocol, &req.model);
    let admit = |ms: &[Message]| admission_tokens(ms, &provider.protocol, &req.model);
    let wanted = req.max_tokens;
    let floor = wanted.min(limits::REPLY_FLOOR);
    let fixed = fixed_tokens(&req.system, &req.tools);
    let estimate = |ms: &[Message]| fixed.saturating_add(admit(ms));
    let learned_ratio = st.tok_ratio;
    // Opaque blocks and images are not ordinary prose: learned text ratios must never discount
    // their reserves, and opaque reserves (already 1 token per UTF-8 byte) must not be inflated
    // above 1:1 by a text ratio > 1.0.
    let ratio_for = |ms: &[Message]| {
        fit_ratio(learned_ratio, window).map(|r| {
            if opaque(ms) > 0 || ms.iter().any(|m| contains_images(&m.content)) {
                r.max(1.0)
            } else {
                r
            }
        })
    };
    let used_for = |ms: &[Message]| {
        let op = opaque(ms);
        let gen = fixed.saturating_add(generic_admit(ms));
        provider_tokens(gen, ratio_for(ms)).saturating_add(op)
    };
    st.est_sent = estimate(&req.messages);
    let mut used = used_for(&req.messages);
    let useful = wanted.min(limits::REPLY_FLOOR.max((window / 8) as u32));
    // a policy that keeps to the window only does when its view ran: after it failed the request carries the whole
    // history, and the fitting curator is what still brings it under the window
    let fitted = st.policy.fits_window() && !st.view_failed;
    // a fitting policy's view is measured in its own estimate; admission also counts opaque reasoning byte for byte
    // and never discounts images below 1.0, so its view can still pass the window by a little. Then the fitting
    // curator cuts it again, smaller each time by what the last view went over, before any refusal
    let mut shrink = 0u64;
    let mut cap: Option<u64> = None;
    let mut tries = 0;
    // Prefer image-only historical recovery to a curator view that may
    // omit an entire tool result. Only use it when it already fits the reply floor.
    let mut recovered_images = false;
    if used + u64::from(useful) > window {
        // Prefer a complete raw transcript with only old images omitted. If its current
        // results are too large, shorten those bodies before comparing it with a curated
        // view: their unpaged size must not disqualify an otherwise intact history.
        if let Some(mut messages) = historical_image_view(st, notes) {
            trim_result_text(&mut messages, st.turn_start, |ms| used_for(ms) + u64::from(wanted) <= window);
            let recovered = used_for(&messages);
            // Removing media must not undo the policy's text selection merely
            // because the raw transcript fits the physical model window.
            if recovered <= used && recovered + u64::from(floor) <= window {
                req.messages = messages;
                req.trailing_ephemeral = usize::from(notes.is_some());
                st.est_sent = estimate(&req.messages);
                st.fit_tokens = Some(nexo_core::message::estimate_tokens(&req.messages));
                used = recovered;
                recovered_images = true;
            }
        }
        // Raw history may contain megabytes of historical text that RACE already
        // paged. Recover in that smaller assembled view instead, without undoing it.
        if !recovered_images {
            if let Some(cut) = turn_boundary(st, &req.messages, notes) {
                let mut changed = false;
                for message in &mut req.messages[..cut] {
                    changed |= remove_images(&mut message.content);
                }
                if changed {
                    st.est_sent = estimate(&req.messages);
                    st.fit_tokens = Some(nexo_core::message::estimate_tokens(&req.messages));
                    used = used_for(&req.messages);
                    recovered_images = used + u64::from(floor) <= window;
                }
            }
        }
    }
    while !recovered_images
        && used + u64::from(useful) > window
        && (!fitted || used + u64::from(floor) > window)
        && tries < FIT_TRIES
        && !known_too_long(st)
    {
        tries += 1;
        let reply_target = if tries == 1 { wanted } else { floor };
        let cur_ratio = ratio_for(&req.messages);
        let base_cap = if window > u64::from(reply_target) {
            view_window((window - u64::from(reply_target)) as u32, cur_ratio).max(1)
        } else {
            1
        };
        let target_cap = cap.map_or(base_cap, |c| c.min(base_cap)).max(1);
        let Some((messages, tokens, trailing)) = curator_view(st, req, notes, extra, cur_ratio, target_cap).await
        else {
            break;
        };
        st.fit_tokens = Some(tokens);
        req.messages = messages;
        req.trailing_ephemeral = trailing;
        st.est_sent = estimate(&req.messages);
        used = used_for(&req.messages);
        let over = (used + u64::from(floor)).saturating_sub(window);
        if over == 0 {
            break;
        }
        // Compute the next curator window cap without collapsing straight to 1 token when admission
        // tokens (`used`) exceed curator tokens (`fixed + tokens`) by a large factor: take the tighter
        // of linear overshoot reduction and proportional scaling, strictly decreasing each retry.
        let r = cur_ratio.unwrap_or(1.0).max(f64::EPSILON);
        let step = (over as f64 / r * 1.1) as u64 + 256;
        let linear = target_cap.saturating_sub(step);
        let cur_total = fixed.saturating_add(tokens).max(1);
        let room = window.saturating_sub(u64::from(floor));
        let proportional = ((cur_total as f64) * (room as f64 / used.max(1) as f64) * 0.90) as u64;
        let next = if linear > 0 { linear.min(proportional.max(1)) } else { proportional.max(1) };
        let next = next.min(target_cap.saturating_sub(1)).max(1);
        cap = Some(next);
        shrink = base_cap.saturating_sub(next);
    }
    if used + u64::from(floor) > window {
        // Keep this turn's tools usable even when many results land in one round. Never change
        // call IDs, input arguments, or the stored transcript. Prefer newer results at equal size.
        // Verify the turn before replacing any of its result bodies.
        let has_hist_images = st
            .history
            .get(..st.turn_start)
            .is_some_and(|history| history.iter().any(|message| contains_images(&message.content)));
        let prefix_used = |ms: &[Message], cut: usize| {
            let from = nexo_core::message::latest_person(ms).map_or(0, |i| i + 1);
            let turn = from.saturating_sub(1);
            let generic = ms[..cut]
                .iter()
                .enumerate()
                .map(|(i, m)| message_generic_admission_tokens(m, i, from, &provider.protocol, &req.model))
                .fold(fixed, u64::saturating_add);
            let op = ms[..cut]
                .iter()
                .enumerate()
                .map(|(i, m)| message_opaque_reserve(m, i, turn, &provider.protocol, &req.model))
                .fold(0, u64::saturating_add);
            provider_tokens(generic, ratio_for(ms)).saturating_add(op)
        };
        let cut = turn_boundary(st, &req.messages, notes);
        // The immutable raw prefix must fit including reasoning/opaque reserves, not
        // just prose. Never replace a smaller curated request by a larger raw view.
        let emergency = historical_image_view(st, notes)
            .filter(|messages| {
                prefix_used(messages, st.turn_start) + u64::from(floor) <= window && used_for(messages) <= used
            })
            .is_some_and(|messages| {
                req.messages = messages;
                req.trailing_ephemeral = usize::from(notes.is_some());
                st.est_sent = estimate(&req.messages);
                true
            });
        // If raw history contains old media and full image recovery did not run, never delete
        // historical text or strip unrecovered historical media. Only a curated view whose prefix
        // already dropped those old images may proceed to trim current-turn tool results.
        // The policy's view failed (or dropped a current image) and the curator could not give a provable view
        // either: the request is the whole stored history. Send the newest turns that fit instead, on a person
        // message boundary so no call is parted from its result, old images marked as omitted and the current
        // turn whole. Only then may its result bodies be shortened below; the session history stays as it is.
        let mut rebuilt_at = None;
        if !emergency && st.view_failed {
            let fits = |ms: &[Message]| used_for(ms) + u64::from(floor) <= window;
            if let Some((messages, at)) = newest_turns_view(st, notes, fits) {
                req.messages = messages;
                req.trailing_ephemeral = usize::from(notes.is_some());
                st.est_sent = estimate(&req.messages);
                rebuilt_at = Some(at);
                if st.noticed.insert("newest turns only".to_string()) {
                    notice(
                        &st.events,
                        Level::Warn,
                        "the context view was not available for this request: sent the newest turns that fit the window; older ones stay in the session".to_string(),
                    );
                }
            }
        }
        let view_prefix_has_images =
            cut.is_none_or(|b| req.messages[..b].iter().any(|message| contains_images(&message.content)));
        if !emergency && rebuilt_at.is_none() && has_hist_images && view_prefix_has_images {
            req.max_tokens = floor;
            let message = over_window(st, req, window, ratio_for(&req.messages));
            wire_fit(window, used, floor, tries, shrink, Some(&message));
            anyhow::bail!("{message}");
        }
        // Preserve the emergency view's historical prefix (and any curated prefix when raw history
        // had old media). Only proven current-turn result bodies may be shortened there; calls,
        // sibling instructions and IDs stay intact.
        {
            let result_start = if emergency {
                st.turn_start
            } else if let Some(at) = rebuilt_at {
                at
            } else if has_hist_images {
                cut.unwrap_or(req.messages.len())
            } else {
                0
            };
            let mut results = Vec::new();
            let needs_trim = used_for(&req.messages) + u64::from(floor) > window;
            for (i, m) in req.messages.iter().enumerate().skip(result_start).filter(|_| needs_trim) {
                for (j, part) in m.content.iter().enumerate() {
                    if let Part::ToolResult { content, .. } = part {
                        let Some(n) = trimmable_text_bytes(content) else { continue };
                        if n > 256 {
                            results.push((std::cmp::Reverse(n), i, j));
                        }
                    }
                }
            }
            results.sort_unstable();
            let mut sizes: Vec<_> = req.messages.iter().map(|m| admit(std::slice::from_ref(m))).collect();
            for (_, i, j) in results {
                let Part::ToolResult { content, .. } = &mut req.messages[i].content[j] else { continue };
                // Only text was measured for this reduction. Keep every non-text part
                // (and its order) rather than silently dropping media or opaque data.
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
                let new = admit(std::slice::from_ref(&req.messages[i]));
                st.est_sent = st.est_sent - sizes[i] + new;
                sizes[i] = new;
                if used_for(&req.messages) + u64::from(wanted) <= window {
                    break;
                }
            }
            used = used_for(&req.messages);
            // Drop only the prefix before the verified turn, never up to a later queued request or
            // job note, and never when raw history carries old media (which must fail closed rather
            // than silently deleting historical text).
            if !emergency && rebuilt_at.is_none() && !has_hist_images && used + u64::from(floor) > window {
                if let Some(i) = cut.filter(|i| *i > 0) {
                    req.messages.drain(..i);
                    st.est_sent = estimate(&req.messages);
                }
            }
        }
        used = used_for(&req.messages);
        if used + u64::from(floor) > window {
            req.max_tokens = floor;
            let message = over_window(st, req, window, ratio_for(&req.messages));
            wire_fit(window, used, floor, tries, shrink, Some(&message));
            anyhow::bail!("{message}");
        }
        st.fit_tokens = Some(nexo_core::message::estimate_tokens(&req.messages));
    }
    if st.fit_tokens.is_some() {
        st.reads.note_view(&req.messages);
        st.outputs.note_view(&req.messages);
        st.last_sent.follow(&req.messages);
    }
    let room = (window - used) as u32;
    req.output_ceiling = Some(room.min(st.limits.max_output.unwrap_or(u32::MAX)));
    req.max_tokens = wanted.min(req.output_ceiling.unwrap());
    wire_fit(window, used, req.max_tokens, tries, shrink, None);
    Ok(())
}

/// `nexo --wire`: how this request was fitted under the window, beside the request itself in the report.
fn wire_fit(window: u64, used: u64, reply: u32, tries: u32, shrink: u64, refused: Option<&str>) {
    if !nexo_providers::wire::on() {
        return;
    }
    let over = (used + u64::from(reply)).saturating_sub(window);
    nexo_providers::wire::note(
        "fit",
        serde_json::json!({"window": window, "used": used, "reply": reply, "tries": tries, "shrink": shrink, "over": over}),
    );
    if let Some(message) = refused {
        nexo_providers::wire::note("refused", serde_json::json!({ "message": message }));
    }
}

fn has_reasoning_part(parts: &[Part]) -> bool {
    parts.iter().any(|p| match p {
        Part::Reasoning { .. } | Part::RedactedReasoning { .. } => true,
        Part::ToolResult { content, .. } => has_reasoning_part(content),
        _ => false,
    })
}

fn part_opaque_reserve(ps: &[Part]) -> u64 {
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

fn message_opaque_reserve(m: &Message, i: usize, turn: usize, protocol: &str, model: &str) -> u64 {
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

fn nested_reasoning_text_tokens(parts: &[Part]) -> u64 {
    parts
        .iter()
        .map(|p| match p {
            Part::Reasoning { text, .. } => text.chars().count() as u64 / 4,
            Part::ToolResult { content, .. } => nested_reasoning_text_tokens(content),
            _ => 0,
        })
        .fold(0, u64::saturating_add)
}

fn message_reasoning_generic_extra(m: &Message, i: usize, from: usize, protocol: &str, model: &str) -> u64 {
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
fn opaque_reserve(messages: &[Message], protocol: &str, model: &str) -> u64 {
    let turn = nexo_core::message::latest_person(messages).unwrap_or(0);
    messages
        .iter()
        .enumerate()
        .map(|(i, m)| message_opaque_reserve(m, i, turn, protocol, model))
        .fold(0, u64::saturating_add)
}

fn message_generic_admission_tokens(message: &Message, i: usize, from: usize, protocol: &str, model: &str) -> u64 {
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

fn generic_admission_tokens(messages: &[Message], protocol: &str, model: &str) -> u64 {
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

fn admission_tokens(messages: &[Message], protocol: &str, model: &str) -> u64 {
    generic_admission_tokens(messages, protocol, model).saturating_add(opaque_reserve(messages, protocol, model))
}

/// The text of a result that can be omitted to make room: its own text parts. Images and opaque blocks stay in
/// place, in order, and are counted by the caller (a request never goes over the window: the text is what gives);
/// `None` when the result has no text to give.
fn trimmable_text_bytes(content: &[Part]) -> Option<usize> {
    let n = content.iter().map(|p| if let Part::Text { text } = p { text.len() } else { 0 }).sum();
    (n > 0).then_some(n)
}

/// Shorten only proven current-turn result text, never media, call IDs or instructions.
fn trim_result_text(messages: &mut [Message], start: usize, fits: impl Fn(&[Message]) -> bool) {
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

fn contains_images(parts: &[Part]) -> bool {
    parts.iter().any(|part| match part {
        Part::Image { .. } => true,
        Part::ToolResult { content, .. } => contains_images(content),
        _ => false,
    })
}

fn remove_images(parts: &mut Vec<Part>) -> bool {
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
fn historical_image_view(st: &State, notes: Option<&str>) -> Option<Vec<Message>> {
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
fn newest_turns_view(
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

fn collect_images<'a>(parts: &'a [Part], out: &mut Vec<&'a Part>) {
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
fn curated_turn_boundary(turn: &[Message], view: &[Message], notes: Option<&str>) -> Option<usize> {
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
fn turn_boundary(st: &State, view: &[Message], notes: Option<&str>) -> Option<usize> {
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

/// Silent optional calls use a clone of the last request with new messages. The old ceiling
/// cannot be reused: skip the optional call if its own reply no longer fits.
pub(super) fn side_fits(st: &State, req: &mut ModelRequest) -> bool {
    let Some(w) = st.limits.context_window.map(u64::from) else {
        req.output_ceiling = st.limits.max_output;
        return req.max_tokens <= req.output_ceiling.unwrap_or(u32::MAX);
    };
    let (_, provider, _) = st.target.get();
    let op = opaque_reserve(&req.messages, &provider.protocol, &req.model);
    let est = fixed_tokens(&req.system, &req.tools).saturating_add(generic_admission_tokens(
        &req.messages,
        &provider.protocol,
        &req.model,
    ));
    let ratio = fit_ratio(st.tok_ratio, w).map(|r| {
        if op > 0 || req.messages.iter().any(|m| contains_images(&m.content)) {
            r.max(1.0)
        } else {
            r
        }
    });
    let used = provider_tokens(est, ratio).saturating_add(op);
    let room = w.saturating_sub(used) as u32;
    req.output_ceiling = Some(room.min(st.limits.max_output.unwrap_or(u32::MAX)));
    req.max_tokens <= req.output_ceiling.unwrap()
}

/// The curator spec of the view that fits a request to the window: the engine of the turn itself (`relations`, or any
/// other setting of the previous engine, would run that one instead), without `recall`.
const FIT_SPEC: &str = "recall=0";

/// `req`'s messages as the curator would send them under the window, with the room `reply` asked for, and
/// the tokens the curator counts them at, or `None` when the curator fails or its view does not hold the person's
/// newest message whole.
async fn curator_view(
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
    let (overhead, _) = message_overheads(&st.history, &cfg.protocol, &model, ratio);
    // `recall` is offered only with the curator's own policy: this view leaves out what it cannot hold without
    // pointing at a tool the model does not have
    let cur = st.fit_view.get_or_insert_with(|| context::BuiltIn::lenient(FIT_SPEC));
    cur.tools(&names);
    cur.msg_overhead(overhead);
    cur.window(target_cap.max(1));
    if let Some(p) = prices {
        let long_ttl = cfg.extra.get("cache_ttl_1h").and_then(|v| v.as_bool()).unwrap_or(true)
            && super::cache_ttl::wants_long(
                st.pauses.seen(),
                fixed_tokens(&st.system, &req.tools).saturating_add(st.history.tokens()),
                st.config.agent.long_cache_over,
                Some(&p),
            );
        let cache_write = if long_ttl { p.write_1h() } else { p.write_5m() };
        let long_above = p.long.map(|t| view_window(t.above, st.tok_ratio));
        cur.cache_pricing(p.input, p.cache_read, cache_write, long_above);
    }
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

/// The notice of a request that goes over the window: its parts in tokens against the window, and its largest part.
fn over_window(st: &State, req: &ModelRequest, window: u64, ratio: Option<f64>) -> String {
    let t = |est: u64| provider_tokens(est, ratio);
    let (_, provider, _) = st.target.get();
    let system = t(req.system.len() as u64 / 4);
    let tools = t(serde_json::to_string(&req.tools).map_or(0, |s| s.len() as u64) / 4);
    let op = opaque_reserve(&req.messages, &provider.protocol, &req.model);
    let fixed = fixed_tokens(&req.system, &req.tools);
    let total = t(fixed.saturating_add(generic_admission_tokens(&req.messages, &provider.protocol, &req.model)))
        .saturating_add(op);
    let conversation = total.saturating_sub(system + tools);
    let reply = u64::from(req.max_tokens);
    let mut largest = ("the system prompt".to_string(), system);
    if tools > largest.1 {
        largest = ("the tool list".to_string(), tools);
    }
    let turn = nexo_core::message::latest_person(&req.messages).unwrap_or(0);
    let from = nexo_core::message::latest_person(&req.messages).map_or(0, |i| i + 1);
    for (i, m) in req.messages.iter().enumerate() {
        let n = t(message_generic_admission_tokens(m, i, from, &provider.protocol, &req.model))
            .saturating_add(message_opaque_reserve(m, i, turn, &provider.protocol, &req.model));
        if n > largest.1 {
            largest = (part_name(m, i + 1), n);
        }
    }
    format!(
        "request over the window: about {} tokens with the reply, for a {window}-token window (system {system}, \
         tools {tools}, conversation {conversation}, reply {reply}); the largest part is {} at {} tokens. Not sent. Try a shorter request; your session history is unchanged.",
        total + reply,
        largest.0,
        largest.1
    )
}

/// What message `n` (from 1) of a request is, for the person.
fn part_name(m: &Message, n: usize) -> String {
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_estimate_goes_through_the_learned_ratio_only_when_one_is_known() {
        assert_eq!(provider_tokens(1_000, None), 1_000);
        assert_eq!(provider_tokens(1_000, Some(1.3)), 1_300);
    }

    #[test]
    fn before_the_first_count_a_small_window_takes_the_estimate_as_a_third_more_and_a_large_one_as_it_is() {
        assert_eq!(fit_ratio(None, 8_000), Some(FIRST_RATIO));
        assert_eq!(provider_tokens(3_000, fit_ratio(None, 8_000)), 4_000);
        assert_eq!(fit_ratio(None, 200_000), None);
        assert_eq!(fit_ratio(Some(1.1), 8_000), Some(1.1), "a learned ratio wins");
    }

    #[test]
    fn emergency_trimming_counts_only_text_and_leaves_images_in_place() {
        let image = Part::Image {
            source: nexo_core::message::ImageSource::Url { url: "https://example.invalid/a.png".into() },
        };
        let parts = vec![Part::text("a".repeat(300)), image.clone(), Part::text("caption b")];
        assert_eq!(trimmable_text_bytes(&parts), Some(309));
        assert_eq!(trimmable_text_bytes(&[image]), None);
        assert_eq!(trimmable_text_bytes(&[Part::text("x".repeat(300))]), Some(300));
    }

    #[test]
    fn a_part_is_named_by_what_it_is() {
        let result = Message::tool_results(vec![Part::ToolResult {
            call_id: "c1".into(),
            name: Some("read".into()),
            content: vec![Part::text("x")],
            is_error: false,
        }]);
        assert_eq!(part_name(&result, 3), "the read result in message 3");
        assert_eq!(part_name(&Message::user("hi"), 1), "your message (message 1)");
        assert_eq!(part_name(&Message::assistant("ok"), 2), "a reply of the model (message 2)");
    }
}

#[cfg(test)]
mod opaque_tests {
    use super::*;
    use nexo_core::Role;

    #[test]
    fn responses_reserves_current_but_not_old_encrypted_reasoning() {
        let opaque =
            Part::Reasoning { text: String::new(), signature: None, encrypted: Some("E".repeat(188_423)), model: None };
        let history = vec![
            Message { role: Role::User, content: vec![Part::text("x".repeat(348_000))] },
            Message { role: Role::Assistant, content: vec![opaque.clone(), Part::text("answer")] },
            Message { role: Role::User, content: vec![Part::text("continue")] },
        ];
        let after = admission_tokens(&history, "openai-responses", "m");
        let before = after + serde_json::to_vec(&opaque).unwrap().len() as u64;
        println!("session-shaped admission before={before} after={after}");
        assert!(before > 272_000 && after < 272_000);
        assert_eq!(opaque_reserve(&history, "openai-responses", "m"), 0);
        assert!(opaque_reserve(&history, "anthropic", "m") > 188_423);
        assert!(opaque_reserve(&history, "gemini", "m") > 188_423);
        let mut current = history;
        current.push(Message { role: Role::Assistant, content: vec![opaque] });
        assert!(opaque_reserve(&current, "openai-responses", "m") > 188_423);
        assert!(admission_tokens(&current, "openai-responses", "m") > 272_000);
    }
}

#[cfg(test)]
mod fit_spec_tests {
    use super::FIT_SPEC;

    #[test]
    fn the_fit_view_runs_the_same_engine_as_the_turn() {
        assert_eq!(
            nexo_race::masking::uses_legacy_spec(FIT_SPEC),
            nexo_race::masking::uses_legacy_spec(""),
            "{FIT_SPEC}"
        );
    }
}
