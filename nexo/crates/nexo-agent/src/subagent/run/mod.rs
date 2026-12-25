use super::*;

/// Times a round whose model call broke off is asked again before the sub-agent gives up.
pub(super) const ROUND_RETRIES: u32 = 3;

/// The same for a round that failed with `e`. One that never reached the provider has one more, a minute in all (4, 8, 16
/// and 32 s): a PC that woke from sleep can take half of that to get its network back.
fn round_retries(e: &ProviderError, cfg: &ProviderConfig) -> u32 {
    ROUND_RETRIES + u32::from(e.may_be_network(cfg))
}

fn retry_wait(e: &ProviderError, attempt: u32) -> Duration {
    e.retry_after.unwrap_or(Duration::from_secs(2u64 << attempt))
}

/// Why a request of a round gave no reply.
pub(super) enum Failure {
    /// The person stopped the sub-agent.
    Stopped,
    Model(ProviderError),
    /// The reply broke off at the output limit with no call under way: what it wrote (maybe nothing, when it was
    /// still reasoning), which `rounds` asks again with more room or keeps as the report.
    Cut(String),
    /// A local resource watchdog stopped an uncapped backend. Never resend this round.
    Guarded(&'static str),
}

fn uncapped(cfg: &ProviderConfig) -> bool {
    // Only the Responses adapter can leave the limit out, and only a Codex credential makes it. That credential is
    // read inside the client, after this decision, so a Responses provider that names neither a login nor a key is
    // guarded conservatively. `auth` alone says nothing: loading the configuration gives one to every provider.
    // Explicit false is preserved by login::apply. This is not a remote token/spend guarantee.
    cfg.extra.get("omit_max_tokens").and_then(|v| v.as_bool()).unwrap_or_else(|| {
        cfg.protocol == nexo_providers::openai_responses::ID
            && cfg.login.as_deref().map_or(cfg.auth.is_some() && !cfg.needs_key(), |l| l == "codex")
    })
}

/// A local byte/event/time bound, NOT a token limit or a guarantee of remote spend. Count even
/// ignored reasoning and argument fragments before retaining text, calls or UI deltas. Dropping the
/// stream also drops the parser's partial calls. No partial call may execute after this guard fires.
struct StreamGuard {
    bytes: usize,
    events: usize,
    deadline: tokio::time::Instant,
    // Only open calls. A digest lets us recognize an exact replay without buffering the arguments again.
    fragments: std::collections::HashMap<String, Fragments>,
}

#[derive(Default)]
struct Fragments {
    len: usize,
    digest: sha2::Sha256,
}

impl StreamGuard {
    fn new(req: &ModelRequest) -> Self {
        Self {
            bytes: (req.max_tokens as usize).saturating_mul(16).clamp(1024, 8 * 1024 * 1024),
            events: (req.max_tokens as usize).saturating_mul(4).clamp(1024, 262_144),
            deadline: tokio::time::Instant::now() + Duration::from_secs(300),
            fragments: Default::default(),
        }
    }

    fn observe(&mut self, ev: &StreamEvent) -> Result<(), &'static str> {
        // Bound the per-event cost of matching an id (up to a 256-bit hex string). Larger
        // or missing ids keep their full byte charges, including on orphan deltas.
        let track = |id: &str| !id.is_empty() && id.len() <= 64;
        use sha2::{Digest, Sha256};
        use std::io::Write;
        // Serializing into a bounded counter avoids allocating another copy of a completed argument.
        struct Counter(usize, Sha256);
        impl Write for Counter {
            fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
                if bytes.len() > self.0 {
                    return Err(std::io::Error::other("stream byte budget exhausted"));
                }
                self.0 -= bytes.len();
                self.1.update(bytes);
                Ok(bytes.len())
            }
            fn flush(&mut self) -> std::io::Result<()> {
                Ok(())
            }
        }
        if self.events == 0 {
            return Err("event limit");
        }
        self.events -= 1;
        let (size, reason) = match ev {
            StreamEvent::TextDelta(d) => (d.len(), "byte limit during text"),
            StreamEvent::ReasoningDelta(d) | StreamEvent::RedactedReasoning { data: d } => {
                (d.len(), "byte limit during reasoning")
            }
            StreamEvent::ToolCallStart { id, name } => {
                // Parsers copy the opening id onto each delta. Remember only bounded open
                // calls. A duplicate start discards prior credit; an orphan can't create any.
                if track(id)
                    && self.fragments.remove(id).is_none()
                    && self.fragments.len() < self.bytes / size_of::<Fragments>()
                {
                    self.fragments.insert(id.clone(), Fragments::default());
                }
                (id.len().saturating_add(name.len()), "byte limit opening tool call")
            }
            StreamEvent::ToolCallDelta { id, partial_json } => {
                let reason = "byte limit streaming tool arguments";
                let part = if track(id) { self.fragments.get_mut(id) } else { None };
                if let Some(part) = part {
                    self.bytes = self.bytes.checked_sub(partial_json.len()).ok_or(reason)?;
                    part.len += partial_json.len();
                    part.digest.update(partial_json);
                    return Ok(());
                }
                (id.len().saturating_add(partial_json.len()), reason)
            }
            StreamEvent::ToolCallEnd { id, name, args } => {
                // A provider can replace the fragments at completion. Only identical JSON gets
                // credit, once, for this call. Even the comparison is limited to the available bytes.
                let part = if track(id) { self.fragments.remove(id) } else { None };
                let limit = self.bytes + part.as_ref().map_or(0, |p| p.len);
                let mut counter = Counter(limit, Sha256::new());
                let reason = "byte limit completing tool call";
                serde_json::to_writer(&mut counter, args).map_err(|_| reason)?;
                let len = limit - counter.0;
                if !part.is_some_and(|p| p.len == len && p.digest.finalize() == counter.1.finalize()) {
                    self.bytes = self.bytes.checked_sub(len).ok_or(reason)?;
                }
                (id.len().saturating_add(name.len()), reason)
            }
            StreamEvent::ReasoningMeta { signature, encrypted } => (
                signature.as_ref().map_or(0, String::len).saturating_add(encrypted.as_ref().map_or(0, String::len)),
                "byte limit during reasoning metadata",
            ),
            StreamEvent::Start { response_id, model } => (
                response_id.as_ref().map_or(0, String::len).saturating_add(model.as_ref().map_or(0, String::len)),
                "byte limit during response metadata",
            ),
            _ => return Ok(()),
        };
        self.bytes = self.bytes.checked_sub(size).ok_or(reason)?;
        Ok(())
    }
}

/// The line a report cut at the output limit ends with: `n` is the size asked for, `why` what stopped the ask
/// again with more room, when there was one.
fn cut_line(n: u32, why: Option<&str>) -> String {
    let again = why.map_or_else(String::new, |w| format!("; asking again with more room failed: {w}"));
    format!("[the report was cut at the output limit of {n} tokens; the rest was not written{again}]")
}

/// The least tokens of its task a sub-agent is given, however small its window.
const TASK_FLOOR_TOKENS: u64 = 256;

/// `prompt` as a sub-agent whose model has `window` tokens (`None`: unknown, nothing is cut) can be given it: at
/// most half of what its view leaves after the system prompt and tools (`fixed` tokens), the reply (`reply`) and
/// the briefing (`brief` tokens), so the rounds that follow have the other half. A task that does not fit keeps
/// its head, and the second value says how much was cut.
fn fit_task(prompt: &str, window: Option<u32>, reply: u32, fixed: u64, brief: u64) -> (String, Option<String>) {
    let Some(w) = window else { return (prompt.to_string(), None) };
    let view = crate::turn::view_window(w.saturating_sub(reply), None);
    let room = (view.saturating_sub(fixed) / 2).saturating_sub(brief).max(TASK_FLOOR_TOKENS);
    let cap = usize::try_from(room).unwrap_or(usize::MAX).saturating_mul(4);
    let whole = prompt.chars().count();
    if whole <= cap {
        return (prompt.to_string(), None);
    }
    let kept = crate::prompt::fit::head(prompt, cap);
    let note = format!("task cut to {} of {whole} characters for a {w}-token window", kept.chars().count());
    (kept.to_string(), Some(note))
}

/// Admit the final, protocol-repaired request as the meter counts the body it goes out as (`crate::meter`), not the
/// policy's token estimate. Plain and Compact do not enforce a window, and a failed policy falls back to the full
/// history. Keep every input word: shorten only the reply, or refuse before reserving money or opening a provider
/// stream. Returns the request's count in the provider's tokens (for the spend reservation) and the physical room
/// for a retry's reply.
fn admit_request(
    req: &mut ModelRequest,
    limits: &crate::limits::Limits,
    meters: &crate::meter::Meters,
    cfg: &nexo_core::ProviderConfig,
) -> Result<(u64, u32), String> {
    let input = crate::turn::window_fit_count(meters, cfg, req).upper;
    let mut room = limits.max_output.unwrap_or(u32::MAX);
    if let Some(window) = limits.context_window {
        let floor = req.max_tokens.min(crate::limits::REPLY_FLOOR);
        if input.saturating_add(u64::from(floor)) > u64::from(window) {
            return Err(format!(
                "sub-agent request not sent: preserving its messages needs about {input} input tokens \
                 for a {window}-token context window, plus {floor} for the reply; ask for a narrower task or shorter message"
            ));
        }
        room = room.min((u64::from(window) - input) as u32);
    }
    req.max_tokens = req.max_tokens.min(room);
    // Also needed with an unknown window: adapters may otherwise increase a deliberately small
    // reply, and a known model output cap must still hold.
    req.output_ceiling = Some(req.max_tokens);
    Ok((input, room))
}

#[cfg(test)]
mod admission_tests;

pub(super) fn join_person(messages: &mut Vec<Message>, text: String) {
    match messages.last_mut() {
        Some(m) if m.role == Role::User => m.content.push(Part::text(text)),
        _ => messages.push(Message::user(text)),
    }
}

/// A message from the agent that started the sub-agent, as its model reads it: whose it is, then the text.
fn from_parent(text: &str) -> String {
    format!("[nexo: a message from the agent that started you, not from the person]\n{text}")
}

pub(super) fn stopped(messages: &[Message]) -> String {
    format!("stopped{}", progress(messages, usize::MAX, 0))
}

/// The answer to a call the person's stop came before (it never started): the text the main turn gives such a call, so the call
/// and its result still pair up.
fn interrupted() -> ToolOutput {
    ToolOutput::error("The call did not run: interrupted by the person.")
}

/// What a sub-agent that ends without a report had done: what its tool log shows of its calls (their effects
/// stay on disk) and its last words, so whoever started it goes on from there instead of doing it all again.
/// Empty when it had done nothing.
pub(super) fn progress(messages: &[Message], round: usize, rounds: usize) -> String {
    let fx = ledger::Effects::of(messages);
    let said = messages
        .iter()
        .rfind(|m| m.role == Role::Assistant && m.content.iter().any(|p| matches!(p, Part::Text { .. })))
        .map(Message::text)
        .unwrap_or_default();
    if fx.calls == 0 {
        return String::new();
    }
    let at = if round == usize::MAX { String::new() } else { format!(" in round {}/{rounds}", round + 1) };
    let mut out = format!(
        "{at}. Before that it made {} calls; what they changed stays as they left it, so go on from there rather \
         than start over:\n",
        fx.calls
    );
    for l in fx.lines() {
        out.push_str(&format!("- {l}\n"));
    }
    let said = said.trim();
    if !said.is_empty() {
        let tail: String = said.chars().rev().take(600).collect::<Vec<_>>().into_iter().rev().collect();
        out.push_str(&format!("Its last words: {tail}\n"));
    }
    out
}

/// A tool call of a sub-agent for the audit log: what it was, who let it run, how it ended.
pub struct AuditCall<'a> {
    pub tool: &'a str,
    pub args: &'a Value,
    /// What `Tool::summary` says of the call.
    pub summary: &'a str,
    pub why: Why,
    /// `ok`, `error` or `denied`.
    pub status: &'a str,
    pub duration_ms: u64,
}

/// How one call ended.
pub(super) struct Done {
    pub(super) out: ToolOutput,
    /// The input it ran with (a hook may have replaced it).
    pub(super) args: Value,
    pub(super) summary: String,
    pub(super) why: Why,
    /// Refused before it ran.
    pub(super) denied: bool,
}

impl Done {
    pub(super) fn denied(out: ToolOutput, args: Value, name: &str, why: Why) -> Done {
        Done { out, args, summary: name.to_string(), why, denied: true }
    }
}

/// One sub-agent at work.
pub(super) type BoundNode = (String, String, Arc<std::sync::Mutex<Option<nexo_core::projects::NodeReport>>>);

pub(super) struct Run {
    pub(super) client: Arc<dyn ModelClient>,
    pub(super) target: Target,
    /// Asked for this sub-agent: another provider (name and configuration) and another model.
    pub(super) provider: Option<(String, ProviderConfig)>,
    pub(super) model: Option<String>,
    pub(super) effort: Option<String>,
    pub(super) checkout: Option<PathBuf>,
    pub(super) skill: Option<(String, String)>,
    pub(super) tools: ToolSet,
    pub(super) profile: Profile,
    pub(super) host: Option<Arc<dyn Host>>,
    /// The files of the sub-agents at work, and this one's label in them.
    pub(super) claims: Claims,
    pub(super) label: String,
    /// This run's own id (the task call's id and the job's): the owner of its claims and the start of the
    /// ids of its questions. A provider's call id alone can repeat, so it never names a run.
    pub(super) id: String,
    /// Its conversation, kept for whoever watches it, and its inbox (see [`nexo_core::subs`]).
    pub(super) sub: Option<SubRun>,
    /// The session's context policy, run over this sub-agent's own messages (none: everything is sent).
    pub(super) context: Option<nexo_core::config::ContextConfig>,
    /// The reply size it asks for (`[agent] max_tokens`), under its model's limits.
    pub(super) max_tokens: u32,
    /// Token cap for the final report returned to the parent (`[agent] subagent_report`; 0 = uncapped).
    pub(super) report_tokens: usize,
    /// Optional `(project_slug, node_id, recorded_report)` for automatic lifecycle + completion gate.
    pub(super) bound_node: Option<BoundNode>,
    /// Lease token of a node claimed through a work run; heartbeats and the report carry it.
    pub(super) lease: Option<String>,
    /// Its lane beside the session, where every message it adds is written as it goes (none: no session to lie
    /// beside, or the lane could not be made; the run is the same without it).
    pub(super) lane: Option<Arc<crate::session::lane::Lane>>,
}

impl Run {
    /// Writes to the lane what `messages` holds that it does not, when the run keeps one.
    fn keep(&self, messages: &[Message]) {
        if let Some(lane) = &self.lane {
            lane.record(messages);
        }
    }

    /// The answer to a `recall` call of this run: one of its own messages (`m00042`), one of the conversation that
    /// sent it as that stood then (`p:m00042`), or one of a sub-agent this run started itself (`a3:m00002`).
    async fn recall(&self, own: &[Message], parent: Option<&[Message]>, args: &Value) -> ToolOutput {
        let name = args.get("message").and_then(Value::as_str).unwrap_or_default();
        match crate::recall::lane_of(name) {
            None if parent.is_some() => crate::recall::answer_sub(own, args),
            None => crate::recall::answer(own, args),
            Some((lane, _)) if lane.eq_ignore_ascii_case(crate::recall::PARENT) => {
                crate::recall::answer_parent(parent, args)
            }
            Some(_) => {
                // a lane is a file: read off the runtime. With no lane of its own it started none to read
                let (session, by) = match &self.lane {
                    Some(l) => (l.session().to_path_buf(), l.id().to_string()),
                    None => Default::default(),
                };
                let args = args.clone();
                tokio::task::spawn_blocking(move || crate::recall::answer_lane(&session, Some(&by), &args, None))
                    .await
                    .unwrap_or_else(|e| ToolOutput::error(format!("recall did not finish: {e}")))
            }
        }
    }
}

mod lifecycle;
mod rounds;
mod stream;
mod tools;

#[cfg(test)]
mod argument_guard_tests;

#[cfg(test)]
mod late_login_guard_tests;

#[cfg(test)]
mod retry_tests;
