use super::*;

impl Run {
    /// One call of the sub-agent: its hooks, its permission, its run, and its line in the audit log.
    pub(in crate::subagent) async fn call(
        &self,
        id: &str,
        name: &str,
        args: &Value,
        ctx: &ToolContext,
        say: &(dyn Fn(String) + Send + Sync),
        gate: &tokio::sync::Mutex<()>,
    ) -> ToolOutput {
        self.call_record(id, name, args, ctx, say, gate).await.out
    }

    pub(super) async fn call_record(
        &self,
        id: &str,
        name: &str,
        args: &Value,
        ctx: &ToolContext,
        say: &(dyn Fn(String) + Send + Sync),
        gate: &tokio::sync::Mutex<()>,
    ) -> Done {
        let t0 = std::time::Instant::now();
        let done = self.call_one(id, name, args, ctx, say, gate).await;
        if let Some(h) = &self.host {
            if h.has_audit() {
                let status = if done.denied {
                    "denied"
                } else if done.out.is_error {
                    "error"
                } else {
                    "ok"
                };
                let call = AuditCall {
                    tool: name,
                    args: &done.args,
                    summary: &done.summary,
                    why: done.why,
                    status,
                    duration_ms: t0.elapsed().as_millis() as u64,
                };
                h.audit(call).await;
            }
        }
        done
    }

    pub(in crate::subagent) async fn call_one(
        &self,
        id: &str,
        name: &str,
        args: &Value,
        ctx: &ToolContext,
        say: &(dyn Fn(String) + Send + Sync),
        gate: &tokio::sync::Mutex<()>,
    ) -> Done {
        // hooks and the permission ask take turns: calls that overlap ask one at a time, in the order they came
        let turn = gate.lock().await;
        // the hooks of the main turn hold here too: PreToolUse may block a call, decide its permission or
        // replace its input, and PostToolUse adds a note after the output (they are told which sub-agent)
        let mut args = args.clone();
        let mut decision = None;
        if let Some(h) = &self.host {
            if h.has_hook("pre_tool") {
                let o = h.hook("pre_tool", name, self.fields(name, &args)).await;
                if let Some(why) = o.blocked {
                    let out = ToolOutput::error(format!("Blocked by a hook: {why}"));
                    return Done::denied(out, args, name, Why::denied("hook"));
                }
                if let Some(u) = o.updated_input {
                    args = u;
                }
                decision = o.decision;
            }
        }
        let Some(t) = self.tools.get(name) else {
            let can = if self.profile.read_only { " (it can only read)" } else { "" };
            let out = ToolOutput::error(format!("the sub-agent has no tool `{name}`{can}"));
            return Done::denied(out, args, name, Why::denied("rule"));
        };
        let summary = t.summary(&args);
        let args = &args;
        let refused = |out: ToolOutput| Done {
            out,
            args: args.clone(),
            summary: summary.clone(),
            why: Why::denied("rule"),
            denied: true,
        };
        // with an agent above it, the main agent's rules decide where it reads, as for the main agent
        // (keys and credentials asked for); alone, nothing outside the project
        if self.profile.read_only && self.host.is_none() {
            if let Some(p) = outside(args, &ctx.cwd) {
                return refused(ToolOutput::error(format!("`{p}` is outside the project")));
            }
        }
        // a file another sub-agent at work is changing stays its own: two at once would lose a change
        // (every file the call names: an `edit` of several files or a `paths` list claims each of them)
        let paths = if t.kind() == ToolKind::Write { nexo_core::tool::call_paths(args) } else { Vec::new() };
        if !paths.is_empty() {
            let keys: Vec<PathBuf> = paths.iter().map(|p| plain_path(p, &ctx.cwd)).collect();
            if let Err((i, label)) = self.claims.hold_all(&keys, &self.id, &self.label) {
                let p = &paths[i];
                return refused(ToolOutput::error(ledger::claim_refusal(p, &label)));
            }
        }
        // the main agent's rules hold for every sub-agent: its deny rules, and its asks (keys, writes)
        let call_id = format!("{}.{id}", self.id);
        let verdict = match &self.host {
            Some(h) => h.permit(&call_id, &self.profile.name, t.as_ref(), args, &ctx.cancel, decision).await,
            // Internal completion-gate reporting writes only to the bound project node, never workspace files.
            None if name == "node_report" => Ok(Why::RULE),
            // Network access requires the parent's permission policy; without a host there is no policy to ask.
            None if self.profile.read_only && t.kind() != ToolKind::Network && name != "web_search" => Ok(Why::RULE),
            None => Err(("no one to ask for leave".into(), Why::denied("rule"))),
        };
        let why = match verdict {
            Ok(why) => why,
            Err((reason, why)) => {
                return Done {
                    out: ToolOutput::error(format!("Permission denied: {reason}")),
                    args: args.clone(),
                    summary,
                    why,
                    denied: true,
                };
            }
        };
        if let Some(h) = &self.host {
            for p in &paths {
                let path = if Path::new(p).is_absolute() { PathBuf::from(p) } else { ctx.cwd.join(p) };
                h.before_write(path).await;
            }
        }
        // A file-backed skill is a second, separately authorized read. Keep hooks and
        // permission questions serialized until it has been checked.
        let skill = if name == "skill" {
            match self.worker_skill(&call_id, t.as_ref(), args, ctx).await {
                Ok(skill) => Some(skill),
                Err((reason, why)) => return Done::denied(ToolOutput::error(reason), args.clone(), name, why),
            }
        } else {
            None
        };
        drop(turn);
        // the stop can come while the hooks or the permission were waited for; the tools that watch the token
        // end on their own, the others (a write, an edit) would still land after it
        if ctx.cancel.is_cancelled() {
            return Done { out: interrupted(), args: args.clone(), summary, why, denied: false };
        }
        // as in the main turn: the call runs with the values its masks stand for, and its output gets masks
        let real = match nexo_core::secrets::reveal(name, t.server().is_some(), args) {
            Ok(real) => real.into_owned(),
            Err(e) => return Done { out: ToolOutput::error(e), args: args.clone(), summary, why, denied: false },
        };
        let carried = nexo_core::secrets::Carried::of(args);
        say(format!("→ {summary}"));
        let started = std::time::Instant::now();
        // as the main turn does: a tool that does not watch the token itself (the browser, a file read) is
        // left when the person stops, so one slow call does not hold the round and the calls started with it
        let mut out = if let Some(skill) = skill {
            match skill.instructions(args.get("arguments").and_then(Value::as_str).unwrap_or("")) {
                Ok(text) => ToolOutput::ok(text),
                Err(_) => ToolOutput::error("cannot safely read the skill file"),
            }
        } else if t.handles_cancel() {
            nexo_core::secrets::within(carried.clone(), t.run(real, ctx)).await
        } else {
            tokio::select! {
                o = nexo_core::secrets::within(carried.clone(), t.run(real, ctx)) => o,
                _ = ctx.cancel.cancelled() => {
                    // it had started: the words of the main turn, which do not say that it did not run
                    let out = ToolOutput::error("interrupted by the person");
                    return Done { out, args: args.clone(), summary, why, denied: false };
                }
            }
        };
        carried.hide_output(name, &mut out);
        let hidden = nexo_core::secrets::has_mask(&out.content);
        if let Some(h) = &self.host {
            if h.has_hook("post_tool") {
                let mut fields = self.fields(name, args);
                let response = if name == "skill" { "[worker skill]" } else { &out.content };
                fields["output"] = json!(response);
                fields["tool_response"] = json!(response);
                fields["is_error"] = json!(out.is_error);
                fields["elapsed_ms"] = json!(started.elapsed().as_millis() as u64);
                let o = h.hook("post_tool", name, fields).await;
                let notes: Vec<String> = o.context.into_iter().chain(o.blocked).collect();
                if !notes.is_empty() {
                    out.content = format!("{}\n\n[hook] {}", out.content, notes.join("\n[hook] "));
                }
            }
        }
        if hidden {
            out.content = format!("{}\n\n{}", out.content, nexo_core::secrets::NOTE);
        }
        Done { out, args: args.clone(), summary, why, denied: false }
    }

    /// The payload of a tool hook: the call, and which sub-agent makes it.
    pub(in crate::subagent) fn fields(&self, name: &str, args: &Value) -> Value {
        let mut f = crate::hooks::tool_fields(name, args);
        f["agent"] = json!(self.profile.name);
        f
    }
}
