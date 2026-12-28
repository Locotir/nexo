//! What the next model call sees: everything (`Plain`), everything with a
//! summary when it grows past a size (`Compact`), or what the context curator
//! built into nexo keeps (`BuiltIn`).

use async_trait::async_trait;

use nexo_core::message::Message;

#[cfg(test)]
mod tests;

/// A job that encodes a policy's state (`ContextPolicy::save`): the bytes of the file next to the session.
pub type SaveJob = Box<dyn FnOnce() -> Vec<u8> + Send>;

/// What to send.
#[derive(Debug, Clone, PartialEq)]
pub struct View {
    pub messages: Vec<Message>,
    pub tokens: u64,
    /// Something the person should hear (a fallback, a restart).
    pub note: Option<String>,
    /// What the curator holds and what of it the call takes (only the curator).
    pub memory: Option<Memory>,
    /// Number of request-only (ephemeral) trailing blocks the policy appended to the last message.
    pub trailing_ephemeral: usize,
}

/// The curator's memory: a cell per message of the history, in zones (the
/// anchor and the conversation's topics), as `nexo_race::Reply::memory` gives it.
#[derive(Debug, Clone, PartialEq, serde::Deserialize)]
pub struct Memory {
    pub zones: Vec<nexo_core::ContextZone>,
    pub cells: Vec<MemoryCell>,
    /// What the call carries beyond the conversation and what it holds back (set by the policy, not read
    /// from the curator's memory).
    #[serde(skip)]
    pub curated: Vec<nexo_core::CuratedItem>,
    #[serde(skip)]
    pub relation_quotes: Option<usize>,
    /// What the curator masked and what was recalled (counts only; never sent to the model).
    #[serde(skip)]
    pub meter: Option<nexo_core::CuratorMeter>,
}

#[derive(Debug, Clone, PartialEq, serde::Deserialize)]
pub struct MemoryCell {
    pub zone: u32,
    pub tokens: u64,
    /// `whole`, `cut`, `recalled` or `out`.
    pub state: String,
}

pub type Overhead = Box<dyn FnOnce(&[Message], usize) -> Vec<u64> + Send>;

#[async_trait]
pub trait ContextPolicy: Send {
    fn name(&self) -> &str;
    async fn view(&mut self, system_tokens: u64, history: &[Message]) -> anyhow::Result<View>;
    /// Meter after validating any saved state. Only a permanently evicted prefix (except the
    /// anchor) can be left out of the count. Other policies get the full count as before.
    async fn view_metered(&mut self, system_tokens: u64, history: &[Message], meter: Overhead) -> anyhow::Result<View> {
        self.msg_overhead(meter(history, 0));
        self.view(system_tokens, history).await
    }
    /// The version of the history the next `view` gets (see `History::version`): the same version
    /// as the last view's, with no fewer messages, says only appends happened. Optional; without it
    /// the policy compares the whole history.
    fn history_version(&mut self, _version: u64) {}
    /// The mask and recall events since the last call, for the session record only (never part of a request).
    fn race_events(&mut self) -> Vec<nexo_race::events::MaskEvent> {
        Vec::new()
    }
    /// Read-only bounded preview of the live curator; empty for other policies.
    fn race_snapshot(&self) -> Vec<nexo_core::agent::RaceItem> {
        Vec::new()
    }
    /// Whether [`Self::view_with`] actually consumes pre-serialized JSON message values.
    /// Policies that ignore them (`Plain`, `Compact`) return `false` to skip wasted `serde_json::to_value` work.
    fn uses_values(&self) -> bool {
        false
    }
    /// The tail `view` has not seen, so its serialization can run off the runtime. The default is
    /// the whole history.
    fn fresh_tail<'a>(&self, history: &'a [Message]) -> &'a [Message] {
        history
    }
    /// [`Self::view`] with the new messages already turned into values. The default ignores them and
    /// views as usual: only a policy whose view is the serialization uses them.
    async fn view_with(
        &mut self,
        system_tokens: u64,
        history: &[Message],
        _values: Vec<serde_json::Value>,
    ) -> anyhow::Result<View> {
        self.view(system_tokens, history).await
    }
    /// The loop replaced the history with a summary of it (compaction).
    fn compacted(&mut self) {
        self.reset()
    }
    /// A compaction replaced `old_history[..from]` with `summary_len` messages, leaving the rest unchanged.
    fn compacted_prefix(&mut self, _old_history: &[Message], _from: usize, _summary_len: usize) {
        self.compacted();
    }
    /// Prepare the policy state for a prospective compaction without changing the active policy.
    /// Bytes must be committed together with `replacement`; `None` means no persistent policy state.
    fn prepare_compaction_snapshot(
        &self,
        _old: &[Message],
        _from: usize,
        _replacement: &[Message],
    ) -> anyhow::Result<Option<Vec<u8>>> {
        Ok(None)
    }
    /// Whether a saved state is usable with this history and this policy's settings.
    fn accepts_snapshot(&self, _bytes: &[u8], _history: &[Message]) -> bool {
        false
    }
    fn can_cut(&self) -> bool {
        false
    }
    /// Perform an explicit one-shot RACE trim on `history` without calling a model or mutating
    /// history on disk. Returns `Ok(None)` when the active policy does not support RACE trimming.
    async fn force_trim(
        &mut self,
        _history: &[Message],
        _goal: nexo_race::TrimGoal,
    ) -> anyhow::Result<Option<nexo_race::TrimReport>> {
        Ok(None)
    }

    /// Render the Zone 0 Pinned Ledger (literal user rules, obligations, unresolved dead ends)
    /// so explicit LLM compaction can anchor it verbatim without prose drift.
    fn pinned_ledger_block(&self, _max_tokens: i64) -> Option<String> {
        None
    }
    /// The history was replaced (compaction, a new session).
    fn reset(&mut self);
    /// Tokens of history above which the loop should compact (the `compact` policy).
    fn compact_at(&self) -> Option<u64> {
        None
    }
    /// Fixed instructions this policy adds at the end of the system prompt
    /// (the same on every request, so they stay in the cache). `tools`: the
    /// names of the tools the model is offered, which decide how it is asked to
    /// keep its notes.
    fn directives(&self, _tools: &[&str]) -> Option<&'static str> {
        None
    }
    /// Whether the model is offered the `recall` tool (a message the view left out, back as it was).
    fn recall(&self) -> bool {
        false
    }
    /// The tools the model is offered (their names), before each view.
    fn tools(&mut self, _names: &[String]) {}
    /// Pin appended tail blocks per prefix epoch (for automatic prefix-cache providers without
    /// explicit cache breakpoints, where replacing an ephemeral tail invalidates the KV cache).
    fn pin_tails(&mut self, _on: bool) {}
    /// Optional host coordination digest folded into the pinned tail when `pin_tails` is active.
    fn host_tail(&mut self, _tail: Option<String>) {}
    /// The tokens the model takes in one call, less its reply, before each view (the curator keeps
    /// the view under it).
    fn window(&mut self, _tokens: u64) {}
    /// Extra per-message admission tokens the provider's serializer adds beyond RACE's own `est()`
    /// (for example, historical signed thinking blocks echoed by Anthropic and 1-byte/token opaque
    /// reasoning reserves). Indexed by `history` passed to the next `view`.
    fn msg_overhead(&mut self, _extra: Vec<u64>) {}
    /// The model's prices per million input tokens, uncached and read from the cache, before each view
    /// (the curator weighs what a cut saves against what it costs the cache at their ratio).
    fn prices(&mut self, _input: f64, _cache_read: f64) {}
    /// Full cache pricing from the provider: uncached input, cache read, effective cache write
    /// (5m or 1h when active), and optional `LongTier` prompt threshold in estimated tokens.
    fn cache_pricing(&mut self, input: f64, cache_read: f64, _cache_write: f64, _long_above: Option<u64>) {
        self.prices(input, cache_read);
    }
    /// Provider prompt-cache TTL in seconds (e.g. 300s Anthropic 5m, 3600s Anthropic 1h,
    /// 1800s OpenAI/Codex warm cache). Policies that track cache lifetime use it to time cuts.
    fn cache_ttl(&mut self, _secs: f64) {}
    /// What the provider said of the call made with the last view: the input tokens it read from its
    /// cache, and all of them, from which the curator learns how long the cache keeps a view.
    fn usage(&mut self, _read: u64, _input: u64) {}
    /// The model calls left, the next one included, when the loop knows them (a sub-agent's rounds left),
    /// before each view; `None` when it does not (the curator then estimates them, as it always has).
    fn calls_left(&mut self, _calls: Option<u64>) {}
    /// Whether the view keeps under the tokens `window` gives it, so a window learned smaller needs a
    /// new view rather than a compaction.
    fn fits_window(&self) -> bool {
        false
    }
    /// What the last view changed: messages the curator brought back and ones it took out or cut.
    fn activity(&self) -> Option<(usize, usize)> {
        None
    }
    /// Why this policy sends what it sends, when that is not what was asked for
    /// (`auto` or `curator` with settings the curator cannot run, an unknown policy).
    fn detail(&self) -> Option<String> {
        None
    }
    /// What of the settings asked for this policy does not run (it runs with the rest).
    fn caveat(&self) -> Option<String> {
        None
    }
    /// The curator spec that runs (what was asked less what it cannot run); `None` for a policy with no spec.
    fn spec(&self) -> Option<String> {
        None
    }
    async fn shutdown(&mut self) {}
    /// The policy's state, saved next to the session so that a resume starts from it instead of rebuilding it
    /// from the whole history (`restore`): a job that encodes it, to run off the agent's lock, or `None` when
    /// the policy keeps no such state or nothing was added to it since the last time.
    fn save(&mut self) -> Option<SaveJob> {
        None
    }
    /// What `save` wrote for this session, before the first view of a resumed one: that view starts from it
    /// when it still fits the history, and rebuilds the state as before when it does not.
    fn restore(&mut self, _saved: Vec<u8>) {}
    /// Permit a later retry when a synchronous save failed.
    fn save_failed(&mut self) {}
}

mod describe;
mod directives;
mod pictures;
mod policies;
pub mod saved;

pub use describe::{describe, describe_since, saving};

/// What a policy is told a token costs before each view, from how the provider charges and the model's
/// prices `(input, cache read, cache write, long-tier threshold)`: one price for every token when the plan
/// counts them alike (`billing = "tokens"`, so the cache saves nothing), else the prices, else zeros, which
/// the curator reads as unknown (it then weighs the view at its default, not at the last model's prices).
pub fn told_prices(
    billing: nexo_core::config::Billing,
    prices: Option<(f64, f64, f64, Option<u64>)>,
) -> (f64, f64, f64, Option<u64>) {
    match (billing, prices) {
        (nexo_core::config::Billing::Tokens, _) => (1.0, 1.0, 1.0, None),
        (_, Some(p)) => p,
        (_, None) => (0.0, 0.0, 0.0, None),
    }
}
pub use directives::{CURATOR_DIRECTIVES, CURATOR_DIRECTIVES_SAID};
pub use policies::{from_config, working_set_spec, BuiltIn, Compact, Plain, PolicyKind, POLICY_NAMES};

/// What the session file says of the policy that runs: `asked` is `[context] policy` as configured.
pub fn record_of(policy: &dyn ContextPolicy, asked: &str) -> crate::session::ContextRecord {
    crate::session::ContextRecord {
        policy: policy.name().to_string(),
        asked: asked.trim().to_string(),
        spec: policy.spec().unwrap_or_default(),
        caveat: policy.caveat().or_else(|| policy.detail()),
    }
}

/// Writes the setup of `policy` to `session` (nothing when it is the one the file already ends with).
pub fn record(session: &mut crate::session::Session, policy: &dyn ContextPolicy, asked: &str) {
    if let Err(e) = session.record_context(&record_of(policy, asked)) {
        tracing::warn!("context: the setup was not recorded: {e}");
    }
}
