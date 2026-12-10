//! Part of the agent loop; see the parent module.

use super::*;

mod run;
pub(super) use run::run_turn;

/// Copy only fields changed after `prepare`, without cloning the prompt a second time.
pub(super) fn sync_prepared(snapshot: &mut Option<ModelRequest>, req: &ModelRequest) {
    if let Some(last) = snapshot {
        last.temperature = req.temperature;
        last.reasoning = req.reasoning;
        last.max_tokens = req.max_tokens;
    }
}

/// Identity of a context retry, only computed after a refusal. Use the adapters' own bodies: a lower
/// estimate or ceiling does not necessarily lower the wire limit (Claude can raise it, a subscription can
/// omit it). Keep just a digest per refused attempt, not another copy of a potentially large prompt.
pub(super) fn refit_key(cfg: &ProviderConfig, req: &mut ModelRequest) -> [u8; 32] {
    use nexo_providers::{anthropic, copilot, gemini, openai_chat, openai_responses};
    use sha2::{Digest, Sha256};

    let shaped;
    let (protocol, cfg) = if cfg.protocol == copilot::ID {
        let route = copilot::route(&req.model);
        shaped = copilot::shape(cfg, Some(req), route);
        let id = match route {
            copilot::Route::Messages => anthropic::ID,
            copilot::Route::Responses => openai_responses::ID,
            copilot::Route::Chat => openai_chat::ID,
        };
        (id, &shaped)
    } else {
        (cfg.protocol.as_str(), cfg)
    };
    // A different cache write lifetime does not make room for a reply.
    let long = std::mem::take(&mut req.cache_long);
    let body = match protocol {
        anthropic::ID => anthropic::Anthropic::body(cfg, req),
        openai_chat::ID => openai_chat::OpenAiChat::body(cfg, req),
        openai_responses::ID => {
            let mut body = openai_responses::OpenAiResponses::body(cfg, req);
            // Codex login supplies this default at send time when it is not explicit in the config.
            if cfg.login.as_deref() == Some("codex") && !cfg.extra.contains_key("omit_max_tokens") {
                body.as_object_mut().unwrap().remove("max_output_tokens");
            }
            body
        }
        gemini::ID => gemini::Gemini::body(cfg, req),
        // Mock and external clients take the protocol-neutral request.
        _ => serde_json::json!([
            req.model,
            req.system,
            req.messages,
            req.tools,
            req.no_tool_call,
            req.reasoning,
            req.extra,
            req.max_tokens.min(req.output_ceiling.unwrap_or(u32::MAX))
        ]),
    };
    req.cache_long = long;
    let mut digest = Sha256::new();
    serde_json::to_writer(&mut digest, &(&cfg.protocol, &cfg.base_url, body)).expect("JSON values into a digest");
    digest.finalize().into()
}

/// Where a request stands after a guard's stop (`agent.guard_answer`): an answer from what was gathered, or the
/// person's word.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Answer {
    /// No guard stopped the tool rounds.
    No,
    /// The model is asked in words (`ANSWER_NOW`) to answer. The call keeps the tools and the tool choice of
    /// every other call: a request that changes them misses the provider's prompt cache (DeepSeek leaves the
    /// tools out of the prompt, Anthropic drops the cached messages), and that one call then costs as much as
    /// the whole view sent anew.
    Asked,
    /// The model called a tool all the same: the protocol is told that none may be called.
    Forced,
}

/// Why the calls of a reply cut at max_tokens did not run, and how to fit the next one in a reply: a model at a
/// low temperature otherwise sends the same call again and is cut at the same place
pub(super) const CUT_NOTE: &str =
    "the reply was cut at max_tokens before its calls were complete. A call has to fit in one \
    reply: write a long file in parts, keep test scripts short, and do not spell out long lists of data";

/// The arguments of the calls of a reply cut at max_tokens, left out of the history: they never run, and a
/// model that looped into the cap (a test spelling out 1..100) copies its own loop when it sees it again
pub(super) fn leave_out_cut_args(msg: &mut Message) {
    for p in &mut msg.content {
        if let Part::ToolCall { args, .. } = p {
            let chars = args.to_string().chars().count();
            *args = serde_json::json!({ "left_out": format!("cut at max_tokens after {chars} characters") });
        }
    }
}

/// The lowest temperature of the request that follows a reply cut at max_tokens while writing its calls
pub(super) const CUT_TEMPERATURE: f32 = 0.6;

/// The temperature of the request after a cut: a low one is raised to `CUT_TEMPERATURE`, because a model at
/// temperature 0 that looped into the cap loops the same way again from the same history; none (the provider's
/// own) and a higher one stay
pub(super) fn retry_temperature(t: Option<f32>) -> Option<f32> {
    t.map(|t| t.max(CUT_TEMPERATURE))
}

/// How many times one request is sent again after its stream broke inside the reasoning (`agent.retries`
/// lower than this, or 0, lowers it).
pub(super) const RECUT_RETRIES: u32 = 2;

/// How many replies in a row that held only reasoning are asked to go on: after them the person is told, and
/// can send "continue".
pub(super) const MUTE_ASKS: u32 = 2;

/// The same with no person there (`nexo -p`): nobody can send "continue" and the request would be lost, so it
/// is asked twice more. Every reply stays under `agent.reasoning_budget`.
pub(super) const MUTE_ASKS_ALONE: u32 = 4;

/// The least reasoning a model lists among its levels (`efforts`): off, then minimal, then low; for the asks
/// after a cut at `agent.reasoning_budget`. Off only where the request acts on it (`off_thinks_less`): an
/// OpenAI protocol sends nothing for it, the same request again, and Opus 5.5 thinks at the server's default
/// effort, more than with no level. None when nothing lower is left, as a provider that takes no level may
/// refuse one; a level returned always asks for less thinking than the first request.
pub(super) fn calm_level(levels: &[String], off_thinks_less: bool) -> Option<ReasoningConfig> {
    let has = |l: &str| levels.iter().any(|x| x == l);
    if off_thinks_less && (has("off") || has("none")) {
        Some(ReasoningConfig::Off)
    } else if has("minimal") {
        Some(ReasoningConfig::Effort(Effort::Minimal))
    } else if has("low") {
        Some(ReasoningConfig::Effort(Effort::Low))
    } else {
        None
    }
}

/// Lower a configured reasoning effort on read-only follow-up rounds without ever switching to
/// `Off` (which drops thinking blocks and breaks prompt caches).
pub(super) fn step_down_effort(cur: Effort, levels: &[String]) -> Option<ReasoningConfig> {
    let low = nexo_core::provider::lowest_non_off_level(levels)?;
    (low < cur).then_some(ReasoningConfig::Effort(low))
}

/// The reply without its reasoning: what a reply cut at the budget keeps.
pub(super) fn without_reasoning(msg: &Message) -> Message {
    let content =
        msg.content.iter().filter(|p| !matches!(p, Part::Reasoning { .. } | Part::RedactedReasoning { .. })).cloned();
    Message { role: msg.role, content: content.collect() }
}

/// Sent after a reply was cut at `agent.reasoning_budget` with nothing said: the cause, and one thing to do now
/// that needs little thought whatever the request is. `again` is the second cut in a row.
pub(super) fn budget_note(budget: u64, again: bool) -> String {
    let what = if again {
        format!(
            "Reasoning reached the {budget}-token limit again before an answer or tool call. \
             Keep reasoning brief: make one tool call, give a short answer, or ask one clarifying question."
        )
    } else {
        format!(
            "Reasoning reached the {budget}-token limit before an answer or tool call and was discarded. \
             Make the next tool call now or answer briefly. For a new task, start with one small step."
        )
    };
    format!("<system-reminder>{what}</system-reminder>")
}

/// Sent when a reply held only reasoning (often cut at max_tokens while thinking): not a request of the person.
pub(super) const MUTE_NOTE: &str =
    "<system-reminder>The previous reply contained only reasoning. Keep further reasoning brief and continue \
     with a tool call or an answer.</system-reminder>";

/// How much of the end of a reasoning-only reply the next ask repeats: a lead to go on from, not the plan again
/// (a provider that sends reasoning back has all of it already).
const MUTE_TAIL: usize = 500;

/// The end of the reasoning, as a quoted block for the ask to go on; empty when there is none.
pub(super) fn reasoning_tail(r: &str) -> String {
    let r = r.trim();
    if r.is_empty() {
        return String::new();
    }
    let mut from = r.len().saturating_sub(MUTE_TAIL);
    while !r.is_char_boundary(from) {
        from += 1;
    }
    let dots = if from > 0 { "..." } else { "" };
    format!("\n<system-reminder>The end of that reasoning:\n{dots}{}</system-reminder>", &r[from..])
}

/// The second time in a row: planning longer is what keeps failing, so the model is told to build first.
pub(super) const MUTE_NOTE_AGAIN: &str =
    "<system-reminder>Several replies have ended without an answer or tool call. Stop planning and make one \
     tool call to build the simplest working version. Then test and refine it.</system-reminder>";

/// What the model reads, after the outputs of the round a guard stopped, before the call that may only answer
/// (`agent.guard_answer`).
pub(super) const ANSWER_NOW: &str =
    "Tool calls are off until you answer: they will not run. Give your answer now, from what you have already seen. \
     They are on again after your answer, or when the person writes.";

/// Sent after `CHECKPOINT STOP` with no summary: the request ends on the model's account of its work.
pub(super) const SUMMARY_NOW: &str =
    "<system-reminder>You stopped at the checkpoint. Tool calls are unavailable. Give a final summary of what \
     you completed, what remains, and how to proceed.</system-reminder>";

/// Sent once when the model chose to continue at a checkpoint but called no tool.
pub(super) const CHECKPOINT_GO_ON: &str =
    "<system-reminder>You chose to continue at the checkpoint. Make the next tool call.</system-reminder>";

/// Whether a tool result is a success: not an error, and not a shell command that ended with a non-zero
/// code (that is no failure to show, but a check that answered no is not a check that passed).
pub(super) fn succeeded(p: &Part) -> bool {
    let Part::ToolResult { content, is_error: false, .. } = p else { return false };
    let text = content.iter().filter_map(Part::as_text).collect::<Vec<_>>().join("\n");
    nexo_core::shell::exit_code_in(&text).is_none_or(|c| c == 0)
}

/// Normalizes a model identifier so date snapshots, vendor prefixes, and `.`/`-` version punctuation
/// compare cleanly when checking for silent backend rerouting.
fn normalize_model_id(raw: &str) -> String {
    let bare = raw.trim().to_ascii_lowercase();
    let bare = bare.rsplit('/').next().unwrap_or(&bare);
    let bare = bare.split('@').next().unwrap_or(bare);
    let bare = bare.split(':').next().unwrap_or(bare);
    let mut s = bare.replace('.', "-");
    if let Some(stripped) = s.strip_suffix("-latest") {
        s = stripped.to_string();
    }
    s
}

/// Returns `true` when the provider's response reports a meaningfully different model than requested
/// (ignoring vendor prefixes, date snapshots like `-2026-04-01`/`-20260401`, and dot/dash variants).
pub(super) fn model_rerouted(requested: &str, actual: &str) -> bool {
    let req = normalize_model_id(requested);
    let act = normalize_model_id(actual);
    if req.is_empty() || act.is_empty() || req == act {
        return false;
    }
    // Same base model with a date/version snapshot suffix (e.g. `gpt-5` -> `gpt-5-2026-04-01`).
    if let Some(rest) = act.strip_prefix(&req) {
        if rest.starts_with('-') && rest[1..].chars().all(|c| c.is_ascii_digit() || c == '-' || c == 'v') {
            return false;
        }
    }
    if let Some(rest) = req.strip_prefix(&act) {
        if rest.starts_with('-') && rest[1..].chars().all(|c| c.is_ascii_digit() || c == '-' || c == 'v') {
            return false;
        }
    }
    true
}

#[cfg(test)]
mod tests;
