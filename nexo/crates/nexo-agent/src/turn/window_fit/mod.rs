//! Part of the agent loop; see the parent module.
//!
//! The last look at a built request before it goes: what it takes with the room its reply asks, against the model's
//! window. A request that fits, or one to a model whose window is not known, goes exactly as it was built.

use super::*;

mod admission;
mod curator;
mod images;
#[cfg(test)]
mod tests;

use admission::*;
pub(crate) use admission::{message_overheads, sent_protocol};
use curator::*;
use images::*;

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
pub(super) async fn fit(
    st: &mut State,
    req: &mut ModelRequest,
    notes: Option<&str>,
    extra: u64,
) -> anyhow::Result<bool> {
    req.output_ceiling = st.limits.max_output;
    let Some(window) = st.limits.context_window.map(u64::from) else { return Ok(false) };
    let mut modified = false;
    let (_, provider, _) = st.target.get();
    let protocol = sent_protocol(&provider);
    let opaque = |ms: &[Message]| opaque_reserve(ms, protocol, &req.model);
    let generic_admit = |ms: &[Message]| generic_admission_tokens(ms, protocol, &req.model);
    let admit = |ms: &[Message]| admission_tokens(ms, protocol, &req.model);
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
            if sends_opaque(ms, protocol, &req.model) || ms.iter().any(|m| contains_images(&m.content)) {
                r.max(1.0)
            } else {
                r
            }
        })
    };
    let used_with = |fixed: u64, ms: &[Message]| {
        let op = opaque(ms);
        let gen = fixed.saturating_add(generic_admit(ms));
        provider_tokens(gen, ratio_for(ms)).saturating_add(op)
    };
    let used_for = |ms: &[Message]| used_with(fixed, ms);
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
    // Once paging, skip the retries that rebuilt the same oversized protected turn.
    let rolling = st.page_rounds.is_some() && used + u64::from(floor) > window;
    if !rolling && used + u64::from(useful) > window {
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
                modified = true;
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
                    modified = true;
                    st.est_sent = estimate(&req.messages);
                    st.fit_tokens = Some(nexo_core::message::estimate_tokens(&req.messages));
                    used = used_for(&req.messages);
                    recovered_images = used + u64::from(floor) <= window;
                }
            }
        }
    }
    while !rolling
        && !recovered_images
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
        modified = true;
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
    if !rolling && used + u64::from(floor) > window {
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
                .map(|(i, m)| message_generic_admission_tokens(m, i, from, protocol, &req.model))
                .fold(fixed, u64::saturating_add);
            let op = ms[..cut]
                .iter()
                .enumerate()
                .map(|(i, m)| message_opaque_reserve(m, i, turn, protocol, &req.model))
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
                modified = true;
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
                modified = true;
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
                if marked {
                    modified = true;
                }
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
                    modified = true;
                    st.est_sent = estimate(&req.messages);
                }
            }
        }
        used = used_for(&req.messages);
        st.fit_tokens = Some(nexo_core::message::estimate_tokens(&req.messages));
    }
    if used + u64::from(floor) > window || known_too_long(st) {
        // A text part beside tool results goes out as a new user message on some protocols.
        // Count the notice in the system prompt instead, only on the request that pages.
        let system = format!("{}\n\n{ROUNDS_OMITTED}", req.system);
        let fixed = fixed_tokens(&system, &req.tools);
        let cap = st.refused.filter(|_| st.policy.fits_window()).map(refused_cap);
        let fits = |ms: &[Message]| {
            used_with(fixed, ms) + u64::from(floor) <= window
                && cap.is_none_or(|c| fixed.saturating_add(admit(ms)) <= c)
        };
        // The adapter normally asks Claude 5.5 to drop thinking bound to a different prefix.
        let bound = matches!(provider.protocol.as_str(), "anthropic" | "copilot")
            && nexo_providers::anthropic::modern(&req.model)
            && provider.extra.get("block_binding").and_then(|v| v.as_bool()) == Some(false);
        if let Some((messages, start)) = continued_view(st, notes, bound, fits) {
            st.page_rounds = Some(start);
            req.system = system;
            req.messages = messages;
            req.trailing_ephemeral = usize::from(notes.is_some());
            modified = true;
            st.est_sent = fixed.saturating_add(admit(&req.messages));
            used = used_with(fixed, &req.messages);
            st.fit_tokens = Some(nexo_core::message::estimate_tokens(&req.messages));
        } else if used + u64::from(floor) > window {
            req.max_tokens = floor;
            let message = over_window(st, req, window, ratio_for(&req.messages));
            wire_fit(window, used, floor, tries, shrink, Some(&message));
            anyhow::bail!("{message}");
        }
    }
    if st.fit_tokens.is_some() {
        st.reads.note_view(&req.messages);
        st.outputs.note_view(&req.messages);
    }
    let room = (window - used) as u32;
    req.output_ceiling = Some(room.min(st.limits.max_output.unwrap_or(u32::MAX)));
    req.max_tokens = wanted.min(req.output_ceiling.unwrap());
    wire_fit(window, used, req.max_tokens, tries, shrink, None);
    Ok(modified)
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

/// Learn and apply the provider ratio on the same text estimate, including historical thinking
/// signatures on Anthropic. Byte-for-byte reserves are not text and do not go through this ratio.
pub(super) fn text_estimate(req: &ModelRequest, protocol: &str) -> u64 {
    fixed_tokens(&req.system, &req.tools).saturating_add(generic_admission_tokens(&req.messages, protocol, &req.model))
}

/// Silent optional calls use a clone of the last request with new messages. The old ceiling
/// cannot be reused: skip the optional call if its own reply no longer fits.
pub(super) fn side_fits(st: &State, req: &mut ModelRequest) -> bool {
    let Some(w) = st.limits.context_window.map(u64::from) else {
        req.output_ceiling = st.limits.max_output;
        return req.max_tokens <= req.output_ceiling.unwrap_or(u32::MAX);
    };
    let (_, provider, _) = st.target.get();
    let protocol = sent_protocol(&provider);
    let op = opaque_reserve(&req.messages, protocol, &req.model);
    let est = text_estimate(req, protocol);
    let ratio = fit_ratio(st.tok_ratio, w).map(|r| {
        if op > 0
            || sends_opaque(&req.messages, protocol, &req.model)
            || req.messages.iter().any(|m| contains_images(&m.content))
        {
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
