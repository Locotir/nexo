use super::*;

/// The window the view is kept under, in estimated tokens (4 characters a token): `room` provider
/// tokens divided by the ratio learned, with 5% to spare; before any count, 15% to spare.
pub(crate) fn view_window(room: u32, ratio: Option<f64>) -> u64 {
    match ratio {
        Some(r) => (f64::from(room) * 0.95 / r) as u64,
        None => u64::from(room) * 17 / 20,
    }
}

/// The ceiling of every view once a request of `refused` estimated tokens was refused as too long with no number:
/// three quarters of it. The estimate counts 4 characters a token and dense text (code, logs, Chinese) runs about 3,
/// so a later request under it takes no more of the provider's tokens than the refused one did, whatever its mix. At least 1: a window of 0 means no limit to the curator.
pub(in crate::turn) fn refused_cap(refused: u64) -> u64 {
    (refused * 3 / 4).max(1)
}

/// The most estimated tokens a request may take under the model's window alone: what it leaves after the reply
/// (`view_window`). None when the window is not known, or the reply takes all of it.
pub(in crate::turn) fn window_ceiling_with(st: &State, ratio: Option<f64>) -> Option<u64> {
    let reply = reply_tokens(st);
    st.limits.context_window.filter(|w| *w > reply).map(|w| view_window(w - reply, ratio))
}

pub(in crate::turn) fn window_ceiling(st: &State) -> Option<u64> {
    window_ceiling_with(st, st.tok_ratio)
}

/// The most estimated tokens a request may take, the system prompt and tools included: what the model's window
/// leaves after the reply (`window_ceiling`), and under the curator `refused_cap` of the smallest request refused
/// without a number. None when neither is known.
pub(in crate::turn) fn view_ceiling_with(st: &State, ratio: Option<f64>) -> Option<u64> {
    // only the curator learns from a refusal with no number (`lesson::refit`); the other policies keep their rooms
    let refused = st.refused.filter(|_| st.policy.fits_window()).map(refused_cap);
    window_ceiling_with(st, ratio).into_iter().chain(refused).min()
}

pub(in crate::turn) fn view_ceiling(st: &State) -> Option<u64> {
    view_ceiling_with(st, st.tok_ratio)
}

/// The ratio of provider tokens to estimated tokens after a request of `est` estimated tokens the
/// provider counted as `real`: the largest of the last ones weighs most, so a request of code after
/// one of prose does not pass the window; small requests, whose count is mostly framing, teach nothing.
pub(crate) fn learn_ratio(prev: Option<f64>, est: u64, real: u64) -> Option<f64> {
    if est < 500 || real == 0 {
        return prev;
    }
    let r = (real as f64 / est as f64).clamp(0.5, 3.0);
    Some(match prev {
        None => r,
        Some(p) if r > p => r,
        Some(p) => p * 0.8 + r * 0.2,
    })
}

/// Where the `compact` policy compacts: `at` tokens of request, or less when the model's window
/// (`window`, less the reply's `reply` tokens) would be passed first.
pub(in crate::turn) fn compact_threshold(at: u64, window: Option<u32>, reply: u32) -> u64 {
    match window {
        Some(w) if w > reply => at.min(u64::from(w - reply)),
        _ => at,
    }
}

/// The tokens of the next request: the provider's count of the last one (prompt and reply) plus an
/// estimate of what came after it, or, before any count, an estimate of the system prompt, the tools
/// and the history (4 characters a token).
pub(in crate::turn) fn request_tokens(st: &State, specs: &[nexo_core::provider::ToolSpec]) -> u64 {
    match st.last_prompt {
        Some((tokens, len)) if len <= st.history.len() => tokens + st.history.tokens_from(len),
        _ => {
            let tools = serde_json::to_string(specs).map(|s| s.len() as u64).unwrap_or(0);
            (st.system.len() as u64 + tools) / 4 + st.history.tokens()
        }
    }
}

/// Estimated tokens of what every request carries besides the conversation: the system prompt and the tools.
pub(crate) fn fixed_tokens(system: &str, specs: &[nexo_core::provider::ToolSpec]) -> u64 {
    (system.len() as u64 + serde_json::to_string(specs).map(|s| s.len() as u64).unwrap_or(0)) / 4
}

/// The blocks that ride on this request only, as messages, to count what the view's budget must leave room for.
pub(in crate::turn) fn request_only_tokens(blocks: &[&String]) -> u64 {
    let msgs: Vec<Message> = blocks.iter().map(|t| Message::user((*t).clone())).collect();
    nexo_core::message::estimate_tokens(&msgs)
}

// Memory describes the policy's original view, not a repaired one.
pub(in crate::turn) fn mend_view(view: &mut View) -> Vec<String> {
    if nexo_core::message::is_well_formed(&view.messages) {
        return Vec::new();
    }
    let original = std::mem::take(&mut view.messages);
    let (messages, mends) = nexo_core::message::well_formed(original);
    view.memory = None;
    view.messages = messages;
    mends
}

// The inventory has no per-item carrier here. Do not remove goal words from a
// possible carrier; retaining those words twice is preferable to false provenance.
pub(in crate::turn) fn bare_goal_if_inventory_safe(view: &mut View, words: &str) -> bool {
    let has_inventory =
        view.memory.as_ref().is_some_and(|m| !m.curated.is_empty() || m.relation_quotes.is_some_and(|n| n > 0));
    if !has_inventory {
        bare_goal_set(&mut view.messages, words)
    } else {
        false
    }
}

/// What the next call will see, announced to the interface: on every call, and
/// when a conversation is loaded, so its numbers are there before the first call.
pub(in crate::turn) async fn view_now(st: &mut State, extra_tokens: u64) -> View {
    view_with_map(st, extra_tokens, true).await
}

pub(in crate::turn) async fn view_with_map(st: &mut State, extra_tokens: u64, announce_map: bool) -> View {
    let specs = offered(st);
    // what is not the history but rides on the request: the system prompt, the tools and `extra_tokens` (the
    // blocks added to this request only)
    let system_tokens = fixed_tokens(&st.system, &specs) + extra_tokens;
    let names: Vec<String> = specs.iter().map(|s| s.name.clone()).collect();
    st.policy.tools(&names);
    let (_, cfg, model) = st.target.get();
    if announce_map {
        // Previewing the view on open/load: keep pin_tails in sync with the protocol without
        // injecting a transient host tail.
        st.policy.pin_tails(
            st.policy.name() == "curator"
                && matches!(cfg.protocol.as_str(), "openai-responses" | "openai-chat" | "copilot"),
        );
        st.policy.host_tail(None);
    }
    let has_images = st.history.iter().any(|m| contains_media(&m.content));
    let view_ratio = if has_images { st.tok_ratio.map(|r| r.max(1.0)) } else { st.tok_ratio };
    // the view never passes the model's window (what it takes less the reply, in estimated tokens through the ratio
    // learned from the provider's counts), nor three quarters of a request refused as too long without a number
    // (0 is no limit: a model switch to one with no ceiling must not keep the last one the policy was given)
    st.policy.window(view_ceiling_with(st, view_ratio).unwrap_or(0));
    let mut long_ttl_active = false;
    let prices = st.limits.pricing.or_else(|| cfg.pricing_for(&model)).map(|p| {
        let long_ttl = cfg.extra.get("cache_ttl_1h").and_then(|v| v.as_bool()).unwrap_or(true)
            && super::cache_ttl::wants_long(
                st.pauses.seen(),
                system_tokens.saturating_add(st.history.tokens()),
                st.config.agent.long_cache_over,
                Some(&p),
            );
        long_ttl_active = long_ttl;
        let cache_write = if long_ttl { p.write_1h() } else { p.write_5m() };
        (p.input, p.cache_read, cache_write, p.long.map(|t| view_window(t.above, st.tok_ratio)))
    });
    let (input, cache_read, cache_write, long_above) = crate::context::told_prices(cfg.billing(), prices);
    st.policy.cache_pricing(input, cache_read, cache_write, long_above);
    let cache_ttl_secs = match cfg.protocol.as_str() {
        "anthropic" => {
            if long_ttl_active {
                3600.0
            } else {
                300.0
            }
        }
        "copilot" if nexo_providers::copilot::route(&model) == nexo_providers::copilot::Route::Messages => {
            if long_ttl_active {
                3600.0
            } else {
                300.0
            }
        }
        "openai-responses" | "openai-chat" | "copilot" => 1800.0,
        _ => 300.0,
    };
    st.policy.cache_ttl(cache_ttl_secs);
    st.policy.history_version(st.history.version());
    let mut failed = None;
    let (meters, ratio) = (st.meters.clone(), st.tok_ratio);
    let meter: crate::context::Overhead =
        Box::new(move |history, start| super::window_fit::view_overheads(&meters, &cfg, &model, history, ratio, start));
    let mut view = match st.policy.view_metered(system_tokens, &st.history, meter).await {
        Ok(v) => {
            // Current-turn images are never silently dropped by policy paging: if tight-window
            // paging evicted a current-turn image, hand the raw history to `window_fit::fit`
            // so admission can recover historical media or fail closed cleanly.
            if current_turn_media_dropped(st, &v.messages) {
                st.view_failed = true;
                View {
                    messages: st.history.to_vec(),
                    tokens: st.history.tokens(),
                    note: None,
                    memory: None,
                    trailing_ephemeral: 0,
                }
            } else {
                st.view_failed = false;
                // what RACE masked or gave back goes to the session record only, after the view is built
                let events = st.policy.race_events();
                if !events.is_empty() {
                    st.session.record_race(events);
                }
                v
            }
        }
        Err(e) => {
            st.view_failed = true;
            failed = Some(format!("{e:#}"));
            notice(&st.events, Level::Warn, format!("context policy failed ({e}); sending what fits the window"));
            View {
                messages: st.history.to_vec(),
                tokens: st.history.tokens(),
                note: None,
                memory: None,
                trailing_ephemeral: 0,
            }
        }
    };
    crate::cpu::run(|| {
        if let Some(n) = &view.note {
            notice(&st.events, Level::Warn, n.clone());
        }
        // a request with a call and no result, or a result and no call, fails on every provider: the view
        // is mended (what it holds stays, as text when it must) and each mend is said once
        let unchanged_fallback =
            st.view_failed && st.last_sent.is_empty() && nexo_core::message::is_well_formed(&view.messages);
        let mends = if unchanged_fallback { Vec::new() } else { mend_view(&mut view) };
        for m in mends {
            if st.mended.insert(m.clone()) {
                notice(&st.events, Level::Warn, format!("history mended before sending: {m}"));
            }
        }
        st.reads.note_view(&view.messages);
        st.outputs.note_view(&view.messages);
        // what repeats the last request is neither copied nor measured again
        let (same, view_bytes) = if unchanged_fallback {
            // Media admission can leave the entire raw history here on resume. Its
            // exact serialized sizes are already cached, and there is no prior prefix.
            (0, st.history.bytes())
        } else {
            st.last_sent.compare(&view.messages)
        };
        let history_tokens = st.history.tokens();
        let last = std::mem::replace(&mut st.last_view, (history_tokens, view.tokens));
        st.fit_tokens = None;
        st.est_sent = system_tokens + view.tokens;
        if nexo_providers::wire::on() {
            nexo_providers::wire::note(
                "view",
                serde_json::json!({
                    "policy": st.policy.name(),
                    "history_tokens": history_tokens,
                    "view_tokens": view.tokens,
                    "system_tokens": system_tokens,
                    "ceiling": view_ceiling(st),
                    "ratio": st.tok_ratio,
                    "messages_in_view": view.messages.len(),
                    "messages_total": st.history.len(),
                    "failed": failed,
                    "note": view.note,
                }),
            );
        }
        let (label, detail) =
            crate::context::describe_since(st.policy.as_ref(), history_tokens, view.tokens, Some(last));
        emit(
            &st.events,
            AgentEvent::Context {
                view_tokens: view.tokens,
                history_tokens,
                history_bytes: st.history.bytes(),
                view_bytes,
                messages_in_view: view.messages.len(),
                messages_total: st.history.len(),
                policy: st.policy.name().to_string(),
                note: view.note.clone(),
                label,
                detail: Some(detail),
            },
        );
        if announce_map {
            let (cells, zones) =
                match view.memory.as_ref().and_then(|m| crate::context_map::from_memory(&st.history, m)) {
                    Some(map) => map,
                    None => (crate::context_map::map(&st.history, &view.messages), Vec::new()),
                };
            let calls = crate::context_map::calls(&st.history, &cells, &view.messages, same);
            let call_tokens = crate::context_map::call_tokens(&st.history, &cells);
            emit(&st.events, AgentEvent::ContextMap { cells, zones, calls, call_tokens });
            if let Some(m) = &view.memory {
                let quote_heat = None;
                emit(
                    &st.events,
                    AgentEvent::Curated { items: m.curated.clone(), relation_quotes: m.relation_quotes, quote_heat },
                );
                if let Some(meter) = m.meter.clone() {
                    emit(&st.events, AgentEvent::Meter { meter });
                }
            }
        }
        view
    })
}

pub(in crate::turn) fn contains_media(parts: &[Part]) -> bool {
    parts.iter().any(|p| match p {
        Part::Image { .. } => true,
        Part::ToolResult { content, .. } => contains_media(content),
        _ => false,
    })
}

pub(in crate::turn) fn collect_media<'a>(parts: &'a [Part], out: &mut Vec<&'a Part>) {
    for p in parts {
        match p {
            Part::Image { .. } => out.push(p),
            Part::ToolResult { content, .. } => collect_media(content, out),
            _ => {}
        }
    }
}

pub(in crate::turn) fn current_turn_media_dropped(st: &State, view: &[Message]) -> bool {
    let Some(turn) = st.history.get(st.turn_start..) else { return false };
    let mut want = Vec::new();
    for m in turn {
        collect_media(&m.content, &mut want);
    }
    if want.is_empty() {
        return false;
    }
    // A curator may page text-only messages within a long turn. Its message count is
    // not a source index: comparing an equally long suffix can report lost images
    // even when every current image is still present. Match result images by call ID,
    // and top-level images by their containing message, never by view length.
    // A tool result the model has already answered (a reply of the model follows it) may be
    // paged like any older tool output, behind a recall pointer: that is not a drop. Only the
    // person's images of this turn and results the model has not seen answered yet must stay.
    let answered_before = turn.iter().rposition(|m| m.role == Role::Assistant).unwrap_or(0);
    turn.iter().enumerate().any(|(at, message)| {
        message.content.iter().any(|part| {
            if matches!(part, Part::ToolResult { .. }) && at < answered_before {
                return false;
            }
            let mut expected = Vec::new();
            collect_media(std::slice::from_ref(part), &mut expected);
            if expected.is_empty() {
                return false;
            }
            !view.iter().filter(|m| m.role == message.role).any(|m| match part {
                Part::ToolResult { call_id, .. } => m.content.iter().any(|candidate| {
                    let Part::ToolResult { call_id: id, .. } = candidate else { return false };
                    let mut actual = Vec::new();
                    collect_media(std::slice::from_ref(candidate), &mut actual);
                    id == call_id && actual == expected
                }),
                // Person messages and assistant image blocks retain their original parts;
                // request-only text may be appended, but historical duplicates cannot stand
                // in for a different current message.
                _ => m.content.starts_with(&message.content),
            })
        })
    })
}

/// The words of the project's check command up to its first flag, at most two (`cargo test`); none when there is no
/// check.
pub(in crate::turn) fn check_words_of(cwd: &Path) -> Vec<String> {
    match nexo_tools::project::check_command_within(cwd, Some(cwd)) {
        Some(c) => {
            c.command.split_whitespace().take_while(|w| !w.starts_with('-')).take(2).map(str::to_string).collect()
        }
        None => Vec::new(),
    }
}

#[cfg(test)]
mod provenance_regressions {
    use super::*;
    use crate::context::Memory;
    fn memory() -> Memory {
        Memory { zones: vec![], cells: vec![], curated: vec![], relation_quotes: Some(1), meter: None }
    }
    #[test]
    fn repair_invalidates_memory() {
        let result = Message::tool_results(vec![Part::ToolResult {
            call_id: "orphan".into(),
            name: None,
            content: vec![Part::text("x")],
            is_error: false,
        }]);
        let mut view =
            View { messages: vec![result], tokens: 0, note: None, memory: Some(memory()), trailing_ephemeral: 0 };
        assert!(!mend_view(&mut view).is_empty());
        assert!(view.memory.is_none());
    }
    #[test]
    fn goal_does_not_invalidate_inventory() {
        let mut view = View {
            messages: vec![Message::user("[goal set] hello")],
            tokens: 0,
            note: None,
            memory: Some(memory()),
            trailing_ephemeral: 0,
        };
        let original = view.messages.clone();
        bare_goal_if_inventory_safe(&mut view, "hello");
        assert_eq!(view.messages, original);
        view.memory = None;
        bare_goal_if_inventory_safe(&mut view, "hello");
        assert_ne!(view.messages, original);
    }
}
