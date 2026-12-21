//! Part of the agent loop; see the parent module.

use super::*;

/// Adds what a model call spent to the session and the day, and says so; `call` is the usage of the
/// attempt that answered, without the attempts the client retried, and empty for a side call (a
/// sub-agent, the reader, a compaction) whose request is not the conversation's.
pub(super) fn add_usage(st: &mut State, events: &EventTx, model: &str, usage: Usage, call: Usage, kind: UsageKind) {
    add_usage_priced(st, events, model, usage, call, None, false, kind);
}

/// What a model call cost at `p`. A long-prompt tier is chosen by the size of one request, so the attempt that
/// answered is priced on its own and the attempts the client retried (the rest of `usage`, kept together) apart
/// from it, not as one request as large as all of them.
fn billed(p: &Pricing, usage: &Usage, call: &Usage) -> f64 {
    if call.is_empty() {
        return p.cost(usage);
    }
    let retried = Usage {
        input: usage.input.saturating_sub(call.input),
        output: usage.output.saturating_sub(call.output),
        cache_read: usage.cache_read.saturating_sub(call.cache_read),
        cache_write: usage.cache_write.saturating_sub(call.cache_write),
        cache_write_1h: usage.cache_write_1h.saturating_sub(call.cache_write_1h),
        transformations: usage.transformations.saturating_sub(call.transformations),
        reasoning: usage.reasoning.saturating_sub(call.reasoning),
    };
    p.cost(call) + p.cost(&retried)
}

/// [`add_usage`] with the prices a sub-agent was reserved at (`pricing`; none: the main agent's). `other`: it was
/// sent to another provider than the main agent's, which the audit log says.
#[allow(clippy::too_many_arguments)]
pub(super) fn add_usage_priced(
    st: &mut State,
    events: &EventTx,
    model: &str,
    usage: Usage,
    call: Usage,
    pricing: Option<Pricing>,
    other: bool,
    kind: UsageKind,
) -> f64 {
    let pricing = pricing.or_else(|| main_pricing(st, model));
    add_usage_captured(st, events, model, usage, call, pricing, other, kind)
}

/// Records usage/session/audit state under `st` without running the cross-process `spend.json` file lock.
/// Returns `(call_cost, session_cost, session_limit, day_limit)`.
#[allow(clippy::too_many_arguments)]
fn record_usage_locked(
    st: &mut State,
    events: &EventTx,
    model: &str,
    usage: Usage,
    call: Usage,
    pricing: Option<Pricing>,
    other: bool,
    kind: UsageKind,
) -> (f64, f64, Option<f64>, Option<f64>) {
    st.usage += usage;
    let (prov, _, _) = st.target.get();
    let cost = pricing.map(|p| billed(&p, &usage, &call)).unwrap_or(0.0);
    // A limit counts dollars, and a model with no price adds none: say so once instead of letting the limit sit
    // there never firing. A price of 0 is a price (a free or local model), so it does not count as missing.
    let limited = st.budget.is_some_and(|b| b > 0.0) || st.config.agent.max_cost_day.is_some_and(|d| d > 0.0);
    let spent_tokens = usage.input + usage.output + usage.cache_read + usage.cache_write > 0;
    if pricing.is_none() && limited && spent_tokens && !st.unpriced_warned {
        st.unpriced_warned = true;
        notice(
            events,
            Level::Warn,
            format!("{model} has no price, so the spend limit cannot count it (set one with /pricing in=.. out=..)"),
        );
    }
    st.cost += cost;
    // what the view left out of the history at this call (the conversation's own calls only)
    // and, when the curator cut the request to the window, what it left out: its view's tokens, not the policy's
    let sent = st.fit_tokens.unwrap_or(st.last_view.1);
    let held = (kind == UsageKind::Main).then(|| st.last_view.0.saturating_sub(sent));
    let fallback = (kind == UsageKind::Main && st.view_failed).then_some(true);
    let fitted = (kind == UsageKind::Main && st.fit_tokens.is_some()).then_some(true);
    let estimated_input = if kind == UsageKind::Main { st.estimated_input } else { None };
    let tok_ratio = (kind == UsageKind::Main).then_some(st.tok_ratio).flatten();
    let meta = UsageMeta {
        estimated_input,
        tok_ratio,
        model: Some(model.to_string()),
        kind: Some(kind),
        held,
        fallback,
        fitted,
    };
    let _ = st.session.record_usage_meta(usage, cost, meta);
    saving(st);
    if let Some(audit) = &st.audit {
        let call = match kind {
            UsageKind::Main => "main",
            UsageKind::Sub => "sub",
            UsageKind::Reader => "reader",
            UsageKind::Compact => "compact",
            UsageKind::Suggest => "suggest",
            UsageKind::CheckIn => "check_in",
            UsageKind::GoalCheck => "goal_check",
            UsageKind::Review => "review",
            UsageKind::Sum => "sum",
        };
        let provider = if other { "other" } else { prov.as_str() };
        audit.request(RequestRecord {
            session: st.session.id(),
            cwd: &st.cwd,
            provider,
            model,
            call,
            usage,
            cost_usd: cost,
        });
    }
    emit(events, AgentEvent::Usage { turn: usage, call, session: st.usage, cost_usd: st.cost });
    (cost, st.cost, st.budget, st.config.agent.max_cost_day)
}

/// Bills with exactly the captured prices, including a captured absence of prices. In-flight
/// requests must not fall back to a target selected after the request was sent.
#[allow(clippy::too_many_arguments)]
pub(super) fn add_usage_captured(
    st: &mut State,
    events: &EventTx,
    model: &str,
    usage: Usage,
    call: Usage,
    pricing: Option<Pricing>,
    other: bool,
    kind: UsageKind,
) -> f64 {
    let (cost, ..) = record_usage_locked(st, events, model, usage, call, pricing, other, kind);
    let day = budget::add(cost);
    if let Some(p) = budget::take_problem() {
        notice(events, Level::Warn, p);
    }
    emit(events, budget_event(st, day));
    cost
}

/// The prices of `model` as the main agent bills it: its own limits first, then the provider's table.
pub(super) fn main_pricing(st: &State, model: &str) -> Option<Pricing> {
    let (_, cfg, main) = st.target.get();
    if model == main {
        st.limits.pricing.or_else(|| cfg.pricing_for(model))
    } else {
        cfg.pricing_for(model)
    }
}

/// The sub-agents' way to the agent: its permissions and its bill.
pub(super) struct StateHost {
    pub(super) state: Weak<Mutex<State>>,
    pub(super) events: EventTx,
    pub(super) has_pre_tool_hook: bool,
    pub(super) has_post_tool_hook: bool,
    pub(super) has_audit: bool,
    pub(super) gate: Arc<dyn PermissionGate>,
    pub(super) cwd: PathBuf,
}

#[async_trait::async_trait]
impl crate::subagent::Host for StateHost {
    async fn permit(
        &self,
        call_id: &str,
        agent: &str,
        tool: &dyn Tool,
        args: &Value,
        cancel: &CancellationToken,
        hook: Option<crate::hooks::Decision>,
    ) -> Result<Why, (String, Why)> {
        let Some(state) = self.state.upgrade() else {
            return Err(("the session has ended".into(), Why::denied("rule")));
        };
        let name = tool.name().to_string();
        match permit_why(
            &state,
            &self.events,
            &self.gate,
            &self.cwd,
            call_id,
            &name,
            tool,
            args,
            cancel,
            hook,
            Some(agent),
        )
        .await
        {
            (Verdict::Run, why) => Ok(why),
            (Verdict::Denied(r) | Verdict::Blocked(r), why) => Err((r, why)),
        }
    }

    fn has_hook(&self, event: &str) -> bool {
        match event {
            "pre_tool" => self.has_pre_tool_hook,
            "post_tool" => self.has_post_tool_hook,
            _ => true,
        }
    }

    async fn hook(&self, event: &str, subject: &str, fields: Value) -> crate::hooks::Outcome {
        if !self.has_hook(event) {
            return Default::default();
        }
        match self.state.upgrade() {
            Some(state) => fire(&state, event, Some(subject), fields).await,
            None => Default::default(),
        }
    }

    fn has_audit(&self) -> bool {
        self.has_audit
    }

    async fn audit(&self, call: crate::subagent::AuditCall<'_>) {
        if !self.has_audit {
            return;
        }
        let Some(state) = self.state.upgrade() else { return };
        let st = state.lock().await;
        let Some(audit) = st.audit.clone() else { return };
        let (provider, _, model) = st.target.get();
        audit.tool(ToolRecord {
            session: st.session.id(),
            cwd: &st.cwd,
            provider: &provider,
            model: &model,
            tool: call.tool,
            args: call.args,
            summary: call.summary,
            why: call.why,
            status: call.status,
            exit_code: None,
            duration_ms: call.duration_ms,
        });
    }

    async fn reserve(
        &self,
        model: &str,
        pricing: Option<Pricing>,
        input_tokens: u64,
        max_tokens: u32,
    ) -> Result<(u32, budget::Flight), String> {
        let Some(state) = self.state.upgrade() else { return Ok((max_tokens, budget::Flight::default())) };
        let (sid, session_cost, session_limit, day_limit, pricing) = {
            let st = state.lock().await;
            let pricing = pricing.or_else(|| main_pricing(&st, model));
            (st.session.id().to_string(), st.cost, st.budget, st.config.agent.max_cost_day, pricing)
        };
        if day_limit.is_some_and(|l| l > 0.0) {
            tokio::task::spawn_blocking(move || {
                budget::admit(&sid, session_cost, session_limit, day_limit, pricing, input_tokens, max_tokens)
            })
            .await
            .map_err(|e| format!("budget check failed: {e}"))?
        } else {
            budget::admit(&sid, session_cost, session_limit, day_limit, pricing, input_tokens, max_tokens)
        }
    }

    async fn spend_limited(&self) -> bool {
        let Some(state) = self.state.upgrade() else { return false };
        let st = state.lock().await;
        [st.budget, st.config.agent.max_cost_day].into_iter().flatten().any(|l| l > 0.0)
    }

    async fn spent(&self, model: &str, usage: Usage, pricing: Option<Pricing>, other: bool) -> f64 {
        let Some(state) = self.state.upgrade() else { return 0.0 };
        let (cost, session_cost, session_limit, day_limit) = {
            let mut st = state.lock().await;
            let pricing = pricing.or_else(|| main_pricing(&st, model));
            record_usage_locked(&mut st, &self.events, model, usage, Usage::default(), pricing, other, UsageKind::Sub)
        };
        let day = tokio::task::spawn_blocking(move || budget::add(cost)).await.unwrap_or(0.0);
        if let Some(p) = budget::take_problem() {
            notice(&self.events, Level::Warn, p);
        }
        emit(&self.events, AgentEvent::Budget { session_cost, day_cost: day, session_limit, day_limit });
        cost
    }

    async fn history(&self) -> Arc<Vec<Message>> {
        // The session lock only covers taking the shared snapshot. Copying every message is the
        // caller's work, off this lock and off the runtime.
        match self.state.upgrade() {
            Some(state) => state.lock().await.history.shared(),
            None => Arc::new(Vec::new()),
        }
    }

    async fn history_versioned(&self) -> (Arc<Vec<Message>>, Option<u64>) {
        match self.state.upgrade() {
            Some(state) => {
                let (h, v) = state.lock().await.history.shared_versioned();
                (h, Some(v))
            }
            None => (Arc::new(Vec::new()), None),
        }
    }

    async fn origin(&self) -> Option<crate::subagent::Origin> {
        let state = self.state.upgrade()?;
        let st = state.lock().await;
        // a session saved nowhere has an empty path: its sub-agents keep no lane
        let path = st.session.path();
        let session = path.file_name().is_some().then(|| (st.session.id().to_string(), path.to_path_buf()));
        let recall = st.policy.recall()
            && st.tools.get("recall").is_some()
            && !prompt::left_out(super::start::window_of(&st.limits), "recall");
        Some(crate::subagent::Origin { session, history: st.history.shared(), recall })
    }

    /// A sub-agent's write is put back by a rewind like the main agent's.
    async fn before_write(&self, path: PathBuf) {
        if let Some(state) = self.state.upgrade() {
            let before = tokio::fs::read(&path).await.ok();
            let mut st = state.lock().await;
            let at = st.history.len();
            st.checkpoints.push((at, path, before));
        }
    }
}

/// Changes the permission mode; entering or leaving plan mode changes the system prompt.
pub(super) fn set_mode(st: &mut State, mode: PermissionMode) {
    if let Err(e) = st.config.check_mode(mode) {
        notice(&st.events, Level::Error, e);
        // the interface may already show the new mode: say what it is
        emit(&st.events, AgentEvent::PermissionModeChanged { mode: st.perm.mode });
        return;
    }
    let was = st.perm.mode;
    st.perm.mode = mode;
    st.plan.lock().unwrap_or_else(|e| e.into_inner()).set(mode);
    if (was == PermissionMode::Plan) != (mode == PermissionMode::Plan) {
        st.system = full_system(st);
    }
    if let Some(m) = &st.mail {
        m.set_bypass(mode == PermissionMode::Auto);
    }
    emit(&st.events, AgentEvent::PermissionModeChanged { mode });
}

/// `/add-dir`: the file tools read and write in `dir` without asking, and the system prompt says so
/// (the cached prefix starts again once).
pub(super) fn add_dir(st: &mut State, dir: &std::path::Path) {
    let cwd = st.cwd.clone();
    // `~` is the home folder, as in the file tools
    let dir = nexo_tools::util::resolve(&cwd, &dir.to_string_lossy());
    let (real, rules) = match st.config.add_dir(&cwd, &dir) {
        Ok(r) => r,
        Err(e) => return notice(&st.events, Level::Error, format!("add-dir: {e}")),
    };
    for r in rules {
        if !st.perm.allow.contains(&r) {
            st.perm.allow.push(r);
        }
    }
    let shown = real.display().to_string();
    let note = format!("You may also read and write in this folder: {shown}.");
    let extra = st.config.agent.system_prompt_extra.get_or_insert_with(String::new);
    if !extra.contains(&note) {
        if !extra.trim().is_empty() {
            extra.push_str("\n\n");
        }
        extra.push_str(&note);
        st.system = full_system(st);
    }
    notice(&st.events, Level::Info, format!("added {shown}: the file tools read and write there without asking"));
}

#[cfg(test)]
mod billing_tests {
    use super::*;
    use nexo_core::pricing::LongTier;

    fn haiku_like() -> Pricing {
        let long = LongTier { above: 100_000, input: 2.0, output: 10.0, cache_read: 0.2, cache_write: 2.5 };
        Pricing { input: 1.0, output: 5.0, cache_read: 0.1, cache_write: 1.25, long: Some(long), ..Default::default() }
    }

    #[test]
    fn two_attempts_under_the_line_are_not_priced_as_one_long_request() {
        // the client retried once: 60k billed and thrown away, then 60k that answered; each is under the 100k line
        let each = Usage { input: 60_000, output: 1_000, ..Default::default() };
        let both = each + each;
        let one = haiku_like().cost(&each);
        assert!((billed(&haiku_like(), &both, &each) - 2.0 * one).abs() < 1e-9);
        // priced as the sum, the 120k prompt would have paid the tier
        assert!(haiku_like().cost(&both) > 2.0 * one);
    }

    #[test]
    fn a_call_without_a_split_is_priced_as_one_request() {
        let u = Usage { input: 150_000, output: 1_000, ..Default::default() };
        assert_eq!(billed(&haiku_like(), &u, &Usage::default()), haiku_like().cost(&u));
    }

    #[test]
    fn a_retried_attempt_that_was_itself_long_pays_the_tier() {
        let long = Usage { input: 150_000, ..Default::default() };
        let short = Usage { input: 10_000, output: 500, ..Default::default() };
        let want = haiku_like().cost(&long) + haiku_like().cost(&short);
        assert!((billed(&haiku_like(), &(long + short), &short) - want).abs() < 1e-9);
    }
}
