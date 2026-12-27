use super::*;

impl Run {
    /// [`Run::go`]; `cut` gets the line that says the task was cut to fit the window, when it was.
    pub(super) async fn rounds(
        &self,
        prompt: &str,
        brief: Option<&Brief>,
        parent: Option<Arc<Vec<Message>>>,
        ctx: &ToolContext,
        say: &(dyn Fn(String) + Send + Sync),
        cut: &mut Option<String>,
    ) -> Result<String, String> {
        let (main_provider, main_cfg, main_model) = self.target.get();
        // on another provider with no model named, that provider's own default runs, never the main model
        let elsewhere = self.provider.as_ref().filter(|(name, _)| *name != main_provider).map(|(_, cfg)| cfg);
        let (home_cfg, home_model) = match elsewhere {
            Some(cfg) => (cfg, super::provider::listed(cfg).next().map(str::to_string)),
            None => (&main_cfg, Some(main_model.clone())),
        };
        let model = self
            .model
            .clone()
            .or_else(|| {
                let m = self.profile.model.clone()?;
                (!self.profile.soft_model || Some(&m) == home_model.as_ref() || home_cfg.models.contains(&m))
                    .then_some(m)
            })
            .or(home_model)
            .ok_or_else(|| "that provider lists no model: name one with `model`".to_string())?;
        // a name earlier versions made up for the fast option means the model with that option on
        let base = nexo_core::fast::option_base(home_cfg, &model).map(str::to_string);
        let model = base.clone().unwrap_or(model);
        let provider_name = self.provider.as_ref().map_or(main_provider.as_str(), |(n, _)| n.as_str());
        let catalog = nexo_providers::modellist::Snapshot::load();
        if nexo_providers::codex::authoritative(home_cfg, catalog.has_list(provider_name, home_cfg))
            && !catalog.ids(provider_name, home_cfg).contains(&model)
        {
            return Err(format!("model `{model}` is not configured for `{provider_name}`"));
        }
        let detail = catalog.detail(provider_name, home_cfg, &model);
        let speed = base.as_ref().and_then(|_| nexo_core::fast::model_option(home_cfg, detail.as_ref()));
        // a model the managed policy forbids does not run, as a sub-agent either
        {
            let on = self.provider.as_ref().map_or(main_provider.as_str(), |(n, _)| n.as_str());
            if let Some(p) = nexo_core::managed::current() {
                p.check_model(on, &model)?;
            }
        }
        // on another provider, its prices; the same model name there is the same model
        let other = matches!(&self.provider, Some((name, _)) if *name != main_provider);
        let mut cfg = match &self.provider {
            Some((_, cfg)) if other => cfg.clone(),
            _ => main_cfg,
        };
        // the window and prices of the model it runs on: its view is kept under the one and priced at the other
        let name = self.provider.as_ref().map_or(main_provider.as_str(), |(n, _)| n.as_str());
        crate::setup::fill_levels(name, &mut cfg, &model);
        // Recheck after briefing: the catalog may have changed since registration.
        let effort = if let Some(value) = self
            .effort
            .as_ref()
            .or_else(|| cfg.requested_effort.get(&model).filter(|s| s.as_str() != crate::setup::MULTI_AGENT))
        {
            nexo_providers::efforts::check_choice(&cfg, &model, value).map_err(|e| e.to_string())?;
            Some(value.clone())
        } else if cfg.effort.get(&model).is_some_and(|v| v == crate::setup::MULTI_AGENT) {
            // Inherit only its inference level; a child never gains delegation tools from the preset.
            cfg.multi_agent_effort.get(&model).cloned().or_else(|| cfg.advertised_effort.get(&model).cloned())
        } else {
            crate::setup::effective_effort(&cfg, &model, &None)
        };
        if let Some(sub) = &self.sub {
            sub.target(name, &model, effort.as_deref());
        }
        if let Some(lane) = &self.lane {
            lane.begin(name, &model);
        }
        // with what the provider's own list says of the model, as the main agent has it: a smaller largest reply than
        // the presets know, or the only one known for a model newer than them
        let (limits, announced) = {
            let listed = nexo_providers::modellist::Snapshot::load();
            let listed = listed.models(name, &cfg);
            // a larger reply set in the configuration wins in `limits`, but no request asks for more than this
            let announced = listed.iter().find(|m| m.id == model).and_then(|m| m.max_output).unwrap_or(u32::MAX);
            (crate::limits::resolve(name, &cfg, &model, Some(listed)), announced)
        };
        // one set of prices for the reserve and for the bill, so what is held back is what is spent
        let prices = limits.pricing.or_else(|| cfg.pricing_for(&model));
        say(target_line(name, &model, effort.as_deref()));
        let rounds = self.profile.rounds;
        let system = format!("{BASE}\nYou have {rounds} rounds of tool calls.\n\n{}", self.profile.prompt);
        // what it sends is the session's context policy over its own messages, as in the main turn: everything
        // with `plain`, and with the curator what it keeps, under the model's window and priced over the rounds
        // left (a cut the run ends before paying back is not made)
        let mut policy: Box<dyn crate::context::ContextPolicy> = match &self.context {
            Some(c) => crate::context::from_config(c),
            None => Box::new(crate::context::Plain::default()),
        };
        // the tool text of a small window, and without the tools it leaves out, as the main agent is offered them
        let window = limits.context_window.map(u64::from);
        let compact = crate::prompt::is_compact(window);
        let share = compact.then(|| nexo_core::tool::mcp_share(window));
        let mut unlocked: Vec<String> = Vec::new();
        let mut specs: Vec<_> = self
            .tools
            .specs_unlocked(compact, share, &unlocked)
            .into_iter()
            .filter(|s| !crate::prompt::left_out(window, &s.name))
            .collect();
        // the MCP tools it has by name and one line: a failed call to one answers with its whole schema
        let short = share.and_then(|b| self.tools.mcp_shortened(true, b)).map_or_else(Vec::new, |s| s.names());
        // a policy that leaves messages out offers `recall`, answered from this run's own messages
        if policy.recall() && !specs.iter().any(|s| s.name == "recall") {
            // in the text of a small window when the window is small, as the main agent has it; whole otherwise
            if crate::prompt::is_compact(window) {
                let recall = ToolSet::new().with(std::sync::Arc::new(nexo_tools::recall::Recall));
                specs.extend(recall.specs_for(true));
            } else {
                specs.push(nexo_tools::recall::Recall.spec());
            }
        }
        let names: Vec<String> = specs.iter().map(|s| s.name.clone()).collect();
        // the conversation that sent it is its to read only where `recall` is offered; the copy is let go otherwise
        let parent = parent.filter(|p| !p.is_empty() && names.iter().any(|n| n == "recall"));
        let system_tokens = crate::turn::fixed_tokens(&system, &specs);
        // the reply it asks for: the main agent's size, under its model's own limits; the task is cut to what its
        // window leaves
        let default = self.max_tokens == nexo_core::config::DEFAULT_MAX_TOKENS;
        // only the default grows: a size the person set is the one asked for
        let mut reply =
            if default { limits.reply_room(self.max_tokens, 1) } else { limits.max_tokens(self.max_tokens) };
        // this size is also the ceiling, which would undo the room the Claude adapter adds for thinking: asked here,
        // when the model is known to take it
        let claude = matches!(cfg.protocol.as_str(), nexo_providers::anthropic::ID | nexo_providers::copilot::ID);
        let limited = match &self.host {
            Some(h) => h.spend_limited().await,
            None => false,
        };
        if limited {
            // a spend limit holds back the whole reply of every call in flight: a few sub-agents at once would use it
            // up before they wrote a word, so neither that room nor what the list adds makes the reply larger
            reply = reply.min(crate::limits::resolve(name, &cfg, &model, None).reply_room(self.max_tokens, 1));
        } else if claude && default && limits.max_output.is_some() {
            reply = limits.max_tokens(nexo_providers::anthropic::reply_size(&model, reply));
        }
        reply = reply.min(announced);
        let brief_tokens = brief.map_or(0, |b| b.tokens as u64);
        let (task, note) = fit_task(prompt, limits.context_window, reply, system_tokens, brief_tokens);
        if let Some(n) = &note {
            say(n.clone());
            *cut = Some(n.clone());
        }
        let mut parts = vec![];
        if let Some(b) = brief {
            parts.push(Part::text(b.text.clone()));
        }
        parts.push(Part::text(task));
        if let Some(n) = note {
            parts.push(Part::text(format!("[nexo: {n}]")));
        }
        if let Some(p) = &parent {
            parts.push(Part::text(format!(
                "[nexo: the conversation that sent you is yours to read as it stood then: `recall p:m{:05}` is its \
                 last message, `p:m00001` its first]",
                p.len()
            )));
        }
        // a task about a compiled program starts with the line a message of the person's about one carries, for the
        // tools this run is offered (see `ask_hint.rs`): the sub-agent sees no start note of the main agent's. The
        // `debug` of a read-only kind only looks at and steers a session another agent started (`tools_for`), so it
        // runs nothing; without `bin` the line names `nexo bin` in the shell, which a run without `bash` cannot call
        let has = |t: &str| names.iter().any(|n| n == t);
        let offer = crate::hint_cmd::Offer { bin: has("bin"), debug: has("debug") && !self.profile.read_only };
        if let Some(l) = (offer.bin || has("bash")).then(|| crate::ask_hint::line(prompt, &ctx.cwd, offer)).flatten() {
            parts.push(Part::text(l));
        }
        let mut messages = vec![Message::new(Role::User, parts)];
        self.keep(&messages);
        if let Some((name, arguments)) = &self.skill {
            if ctx.cancel.is_cancelled() {
                return Err("skill loading cancelled".into());
            }
            let args = serde_json::json!({"name": name, "arguments": arguments});
            let gate = tokio::sync::Mutex::new(());
            let done = self.call_record("initial-skill", "skill", &args, ctx, say, &gate).await;
            if done.out.is_error {
                return Err(format!("cannot load skill `{name}`: {}", done.out.content));
            }
            let args = done.args;
            let out = done.out;
            // Record the actual loader call/result in the private worker history. In particular,
            // do not concatenate file instructions into a user message (or a system prompt).
            messages.push(Message::new(Role::Assistant, vec![Part::tool_call("initial-skill", "skill", args)]));
            messages.push(Message::tool_results(vec![Part::ToolResult {
                call_id: "initial-skill".into(),
                name: Some("skill".into()),
                content: vec![Part::text(out.content)],
                is_error: false,
            }]));
            self.keep(&messages);
            if let Some(w) = limits.context_window {
                let used = system_tokens + nexo_core::message::estimate_tokens(&messages) + u64::from(reply);
                if used > u64::from(w) {
                    return Err(format!("skill `{name}` does not fit the worker context window"));
                }
            }
        }
        let opening = messages[0].clone();
        let mut tok_ratio: Option<f64> = None;
        // what this run's requests take, measured on the bodies they go out as
        let meters = crate::meter::Meters::default();
        // Completion Gate retries for node-bound workers that try to end without calling `node_report`.
        let mut gate_nudges: u8 = 0;
        // one id for every round of this run: its own prefix, apart from the parent's and the other runs'
        let cache_id = format!("{}-sub-{}", ctx.session_id, &uuid::Uuid::new_v4().simple().to_string()[..8]);
        let mut history_ver: u64 = 0;
        let mut last_activity_at: Option<std::time::Instant> = None;
        // The reply before was cut inside its reasoning and asked for again with `CUT_REASONING`. The rounds go one
        // past the last for the case where that one was cut.
        let mut cut_asked = false;
        for round in 0..=rounds + 1 {
            // what a person wrote to this sub-agent joins it here, between its rounds
            let mut inbox_words = Vec::new();
            if let Some(s) = &self.sub {
                let inbox = s.take_inbox();
                // Keep one delivery together even when the parent wrote first: Chat joins its texts.
                let from_person = inbox.iter().any(|i| matches!(i, SubItem::Person { .. }));
                for item in inbox {
                    let text = match &item {
                        SubItem::Parent { text } => from_parent(text),
                        SubItem::Person { text } if text.trim_start().starts_with("[background jobs ended]") => {
                            format!("{}\n{text}", nexo_core::agent::PERSON_MARK)
                        }
                        SubItem::Person { text } => text.clone(),
                        _ => continue,
                    };
                    s.item(item);
                    inbox_words.push(Message::user(text.clone()));
                    // A tool result or a job report would hide the person's words from the turn boundary.
                    if from_person && messages.last().is_some_and(|m| !m.is_person()) {
                        messages.push(Message::user(text));
                    } else {
                        join_person(&mut messages, text);
                    }
                    history_ver = history_ver.wrapping_add(1);
                }
            }
            // the rounds are over: one more request, told to report what it has
            let last = round >= rounds;
            if round == rounds {
                if let Some(m) = messages.last_mut() {
                    m.content.push(Part::text(LAST_ROUND));
                    history_ver = history_ver.wrapping_add(1);
                }
            }
            // what the rounds before left and what was just added to the last message, before the request goes
            self.keep(&messages);
            if !inbox_words.is_empty() {
                // A policy may turn a large new user block into a recall pointer. Refuse an
                // impossible mailbox delivery before that can hide its size or original words.
                inbox_words.insert(0, opening.clone());
                let mut minimum = ModelRequest::new(model.clone(), system.clone(), inbox_words);
                minimum.tools = specs.clone();
                minimum.max_tokens = reply.min(crate::limits::REPLY_FLOOR);
                admit_request(&mut minimum, &limits, &meters, &cfg)
                    .map_err(|why| format!("{why}{}", progress(&messages, round, rounds)))?;
            }
            policy.tools(&names);
            let ratio_base = tok_ratio.or_else(|| compact.then_some(4.0 / 3.0));
            let overhead = crate::turn::reasoning_overheads(&meters, &cfg, &model, &messages, ratio_base);
            policy.msg_overhead(overhead);
            let ratio = ratio_base;
            if let Some(w) = limits.context_window.filter(|w| *w > reply) {
                policy.window(crate::turn::view_window(w - reply, ratio));
            }
            let told = prices.map(|p| {
                (p.input, p.cache_read, p.write_5m(), p.long.map(|t| crate::turn::view_window(t.above, ratio)))
            });
            let (input, cache_read, cache_write, long_above) = crate::context::told_prices(cfg.billing(), told);
            policy.cache_pricing(input, cache_read, cache_write, long_above);
            policy.calls_left(Some((rounds - round.min(rounds) + 1) as u64));
            policy.history_version(history_ver);
            // A curator must not discard the explicitly requested skill before the first request.
            let view = if round == 0 && self.skill.is_some() {
                crate::context::View {
                    tokens: nexo_core::message::estimate_tokens(&messages),
                    messages: messages.clone(),
                    note: None,
                    memory: None,
                    trailing_ephemeral: 0,
                }
            } else {
                // Serializing the new messages is synchronous and grows with the history. A blocking
                // pool thread keeps that off the runtime the TUI shares; the policy stays here.
                match self.view_off_runtime(&mut policy, system_tokens, &messages).await {
                    Ok(v) => v,
                    Err(e) => {
                        say(format!("context policy failed ({e}); checking the full history against the window"));
                        crate::context::View {
                            tokens: nexo_core::message::estimate_tokens(&messages),
                            messages: messages.clone(),
                            note: None,
                            memory: None,
                            trailing_ephemeral: 0,
                        }
                    }
                }
            };
            let trailing = view.trailing_ephemeral;
            let (sent, _) = nexo_core::message::well_formed(view.messages);
            let mut req = ModelRequest::new(model.clone(), system.clone(), sent);
            req.trailing_ephemeral = trailing;
            req.tools = specs.clone();
            req.max_tokens = reply;
            req.session_id = Some(cache_id.clone());
            // the level set for this model holds for its sub-agents too (their own model's, when it differs)
            req.reasoning = crate::turn::reasoning_of(&effort);
            if req.reasoning.is_none() {
                req.named_effort.clone_from(&effort);
            }
            if let Some((key, value)) = speed {
                req.extra.insert(key.into(), value.into());
            }
            let (sent_tokens, output_room) = admit_request(&mut req, &limits, &meters, &cfg)
                .map_err(|why| format!("{why}{}", progress(&messages, round, rounds)))?;
            // a round whose reply broke off is asked again whole: no call of it ran yet, so nothing is
            // done twice, and the rounds before it (files written, commands run) are not thrown away
            let mut tries = 0u32;
            // a reply cut at the output limit with no call: its text and the size it was cut at, kept while the
            // same round is asked again with more room
            let mut first_cut: Option<(String, u32)> = None;
            // the report this round ends with was cut: the size asked for, and why it was not asked again
            let mut cut_at: Option<(u32, Option<String>)> = None;
            let (text, calls) = loop {
                // the spend limits hold for a sub-agent as for the main agent; the hold lasts until the call is billed
                let hold = match &self.host {
                    Some(h) => match h.reserve(&model, prices, sent_tokens, req.max_tokens).await {
                        Ok((cap, hold)) => {
                            req.max_tokens = req.max_tokens.min(cap);
                            Some(hold)
                        }
                        // what it did stays with the failure, as for any other one of a round; a cut reply that
                        // could not be asked again is the report instead
                        Err(why) => match first_cut.take() {
                            Some((kept, n)) => {
                                cut_at = Some((n, Some(why)));
                                break (kept, Vec::new());
                            }
                            None => return Err(format!("{why}{}", progress(&messages, round, rounds))),
                        },
                    },
                    None => None,
                };
                // For adapters accepting a limit, preserve admission and the spend reservation. Refresh on
                // every attempt, including the larger retry after a reply cut at the output limit.
                req.output_ceiling = Some(req.max_tokens);
                let (got, usage) = self.ask(&cfg, &req, ctx).await;
                let mut cost = 0.0;
                if let (Some(h), false) = (&self.host, usage.is_empty()) {
                    cost = h.spent(&model, usage, prices, other).await;
                }
                drop(hold);
                if let Some(s) = &self.sub {
                    s.spent(&usage, cost);
                }
                // a leased work node carries what its worker spent, round by round
                if let (Some((proj, nid, _)), Some(_), true) = (&self.bound_node, &self.lease, cost > 0.0) {
                    let (proj, nid) = (proj.clone(), nid.clone());
                    tokio::task::spawn_blocking(move || {
                        let store = nexo_core::projects::ProjectStore::open_default();
                        let _ = nexo_core::projects::work::add_cost(&store, &proj, &nid, cost);
                    });
                }
                if got.is_ok() && !usage.is_empty() {
                    policy.usage(usage.cache_read, usage.total_input());
                    tok_ratio = crate::turn::learn_counts(&meters, &cfg, &req, usage.total_input(), tok_ratio);
                }
                if got.is_err() {
                    if let Some(s) = &self.sub {
                        s.reset_partial();
                    }
                }
                match got {
                    Ok(reply) => break reply,
                    Err(Failure::Stopped) => return Err(stopped(&messages)),
                    Err(Failure::Guarded(why)) => {
                        return Err(format!(
                            "sub-agent stopped by local stream guard ({why}); this backend does not accept a client \
                         output limit. The stream was dropped without executing this round's calls or retrying. \
                         Remote generation/cost may continue and final usage may be unavailable.{}",
                            progress(&messages, round, rounds)
                        ))
                    }
                    Err(Failure::Cut(t)) => {
                        let n = req.max_tokens;
                        match first_cut.take() {
                            // cut again: the longer try is the report, or the first one when it wrote nothing
                            Some((first, n1)) => {
                                let (kept, at) =
                                    if t.trim().is_empty() && !first.trim().is_empty() { (first, n1) } else { (t, n) };
                                cut_at = Some((at, None));
                                break (kept, Vec::new());
                            }
                            None => {
                                // twice the room, and no more than the window leaves after what is sent
                                let room = limits.max_tokens(n.saturating_mul(2)).min(announced).min(output_room);
                                // (a reserve that lowered the first ask would lower this one too)
                                if uncapped(&cfg) || room <= n || n < reply {
                                    cut_at = Some((n, None));
                                    break (t, Vec::new());
                                }
                                first_cut = Some((t, n));
                                req.max_tokens = room;
                            }
                        }
                    }
                    // an uncapped backend may still be generating after a failure, so it is not asked again, unless
                    // the request never reached it
                    Err(Failure::Model(e))
                        if (!uncapped(&cfg) || e.unsent())
                            && self.client.worth_retrying(&e)
                            && tries < round_retries(&e, &cfg) =>
                    {
                        tries += 1;
                        // Never shorten a server's requested delay. The client decides whether it is worth waiting.
                        let wait = retry_wait(&e, tries);
                        say(format!("the model call broke off ({}); asking again in {}s", e.human(), wait.as_secs()));
                        tokio::select! {
                            _ = tokio::time::sleep(wait) => {}
                            _ = ctx.cancel.cancelled() => return Err(stopped(&messages)),
                        }
                    }
                    Err(Failure::Model(e)) => match first_cut.take() {
                        // the ask for more room failed: the text it had is the report, and the note says why
                        Some((kept, n)) => {
                            cut_at = Some((n, Some(e.human())));
                            break (kept, Vec::new());
                        }
                        None => {
                            return Err(format!(
                                "the sub-agent's model call failed: {}{}",
                                e.human(),
                                progress(&messages, round, rounds)
                            ));
                        }
                    },
                }
            };
            if !text.is_empty() {
                if let Some(s) = &self.sub {
                    s.item(SubItem::Text { text: text.clone() });
                }
            }
            // a person wrote while it was answering: it reads that before it ends
            if calls.is_empty() && !last && self.sub.as_ref().is_some_and(|s| s.has_mail()) {
                if !text.trim().is_empty() {
                    messages.push(Message::new(Role::Assistant, vec![Part::text(text)]));
                }
                continue;
            }
            // Layer B Completion Gate: a worker bound to a project DAG node may not stop silently
            // without submitting its structured `node_report`.
            if calls.is_empty() && !last {
                if let Some((ref proj, ref nid, ref recorded)) = self.bound_node {
                    let has_report = recorded.lock().unwrap_or_else(|e| e.into_inner()).is_some();
                    if !has_report && gate_nudges < 2 {
                        gate_nudges += 1;
                        if !text.trim().is_empty() {
                            messages.push(Message::new(Role::Assistant, vec![Part::text(text)]));
                        }
                        messages.push(Message::user(format!(
                            "[node completion gate] You are bound to project node `{proj}/{nid}`. Call \
                             `node_report` now with `status` (done|blocked|waiting), a verifiable `summary` \
                             (<=140 chars), `evidence`, and optional `knowledge_proposals` before finishing."
                        )));
                        continue;
                    }
                }
            }
            // the model thought up to the limit and wrote nothing: with work behind it, that is asked for once more
            let thought = calls.is_empty() && text.trim().is_empty() && matches!(cut_at, Some((_, None)));
            if thought && !cut_asked && ledger::Effects::of(&messages).calls > 0 {
                cut_asked = true;
                say("the reply was cut while still reasoning; asking for the next step or the report".into());
                join_person(&mut messages, CUT_REASONING.into());
                history_ver = history_ver.wrapping_add(1);
                continue;
            }
            if calls.is_empty() || last {
                let report = text.trim();
                // the reply a run ends with is not one of its messages: the lane keeps it too, and whole
                if let (Some(lane), false) = (&self.lane, report.is_empty()) {
                    lane.record(&messages);
                    lane.add(messages.len(), Message::assistant(text.clone()));
                }
                return if report.is_empty() {
                    Err(if let Some((n, why)) = &cut_at {
                        let again = why.as_ref().map(|w| format!(" (asking again with more room failed: {w})"));
                        format!(
                            "the sub-agent's reply was cut at the output limit of {n} tokens while it was still \
                             reasoning; it wrote no report{}{}",
                            again.unwrap_or_default(),
                            progress(&messages, usize::MAX, 0)
                        )
                    } else if last {
                        format!(
                            "the sub-agent took {rounds} rounds without an answer; ask it something narrower{}",
                            progress(&messages, usize::MAX, 0)
                        )
                    } else {
                        format!("the sub-agent answered nothing{}", progress(&messages, usize::MAX, 0))
                    })
                } else {
                    let said = brief::compact_report(report, brief.map(|b| b.text.as_str()), self.report_tokens);
                    let did = ledger::Effects::of(&messages).block();
                    let said = if did.is_empty() { said } else { format!("{said}\n\n{did}") };
                    // a report that broke off says so, with the size it was cut at
                    let said = match &cut_at {
                        Some((n, why)) => format!("{said}\n\n{}", cut_line(*n, why.as_deref())),
                        None => said,
                    };
                    // A report forced by the last round looks like a finished one; the parent is told, with the
                    // live round count, so it can tell what was settled from what was cut off.
                    Ok(if last { format!("{said}\n\n{}", cut_note(rounds)) } else { said })
                };
            }
            cut_asked = false;
            let mut asked = vec![];
            if !text.is_empty() {
                asked.push(Part::text(text));
            }
            // every call is asked for and shown first: the calls of a run that overlaps start together, so
            // their lines come before any of their results
            let mut round_activity: Option<String> = None;
            for (id, name, a) in &calls {
                asked.push(Part::tool_call(id, name, a.clone()));
                let summary = self.tools.get(name).map_or_else(|| name.clone(), |t| t.summary(a));
                if name != "node_report" && self.bound_node.is_some() {
                    round_activity = Some(summary.clone());
                }
                if let Some(s) = &self.sub {
                    s.item(SubItem::Call { id: id.clone(), name: name.clone(), summary, args: a.to_string() });
                }
            }
            if let (Some((ref proj, ref nid, _)), Some(summary)) = (&self.bound_node, round_activity) {
                if last_activity_at.is_none_or(|t| t.elapsed() >= Duration::from_secs(2)) {
                    last_activity_at = Some(std::time::Instant::now());
                    let (proj, nid, token) = (proj.clone(), nid.clone(), self.lease.clone());
                    let _ = tokio::task::spawn_blocking(move || {
                        let store = nexo_core::projects::ProjectStore::open_default();
                        let _ = nexo_core::projects::work::touch_and_heartbeat(
                            &store,
                            &proj,
                            &nid,
                            &summary,
                            token.as_deref(),
                        );
                    })
                    .await;
                }
            }
            // as the main turn does: reads, searches, page fetches and pure checks overlap; any other call
            // (and `recall`, which reads this run's own messages) runs alone, in its place in the order
            let overlaps: Vec<bool> = calls
                .iter()
                .map(|(_, name, a)| {
                    name != "recall"
                        && self.tools.get(name).is_some_and(|t| {
                            matches!(t.call_kind(a), ToolKind::Read | ToolKind::Search | ToolKind::Network)
                                || crate::turn::is_pure_check(name, a)
                        })
                })
                .collect();
            let mut outs: Vec<Option<ToolOutput>> = calls.iter().map(|_| None).collect();
            let mut i = 0;
            while i < calls.len() {
                let end = if overlaps[i] { i + overlaps[i..].iter().take_while(|o| **o).count() } else { i + 1 };
                // once the person has stopped it, the calls left are not run (a write would land after the stop)
                if ctx.cancel.is_cancelled() {
                    for out in &mut outs[i..end] {
                        *out = Some(interrupted());
                    }
                } else {
                    let seen = &messages;
                    let from = parent.as_deref().map(Vec::as_slice);
                    let locked = &unlocked;
                    // the hooks and permission asks of the group's calls come one at a time, in order, as in the main
                    // turn; only their runs overlap
                    let gate = tokio::sync::Mutex::new(());
                    let gate = &gate;
                    let runs = calls[i..end].iter().map(|(id, name, a)| async move {
                        if name == "recall" {
                            self.recall(seen, from, a).await
                        } else if let Some(skill) = self.tools.locked_by(name, locked) {
                            ToolOutput::error(format!("`{name}` is not available yet: load skill {skill} first"))
                        } else {
                            self.call(id, name, a, ctx, say, gate).await
                        }
                    });
                    for (k, out) in futures::future::join_all(runs).await.into_iter().enumerate() {
                        outs[i + k] = Some(out);
                    }
                }
                i = end;
            }
            let mut results = vec![];
            for ((id, name, a), out) in calls.into_iter().zip(outs) {
                let mut out = out.unwrap_or_else(interrupted);
                if name == "skill" && !out.is_error {
                    let skill = self
                        .tools
                        .get("skill")
                        .zip(a.get("name").and_then(|n| n.as_str()))
                        .and_then(|(t, n)| t.named_skill(n))
                        .map(|s| s.name.clone());
                    if let Some(skill) = skill {
                        out.content.push_str(&self.tools.reveal_note(&skill, &unlocked));
                        if !self.tools.revealed(&skill, &[]).is_empty() && !unlocked.contains(&skill) {
                            unlocked.push(skill);
                            // the tools it reveals go after the ones already offered
                            for s in self.tools.specs_unlocked(compact, share, &unlocked) {
                                if !crate::prompt::left_out(window, &s.name) && !specs.iter().any(|o| o.name == s.name)
                                {
                                    specs.push(s);
                                }
                            }
                        }
                    }
                }
                let out = match self.tools.get(&name) {
                    Some(t) => {
                        let out = nexo_core::tool::name_args(t.as_ref(), &a, out);
                        nexo_core::tool::with_schema(t.as_ref(), &short, out)
                    }
                    None => out,
                };
                if let Some(s) = &self.sub {
                    s.item(SubItem::Result {
                        id: id.clone(),
                        ok: !out.is_error,
                        bytes: out.content.len(),
                        output: if name == "skill" { "[worker skill]".into() } else { out.content.clone() },
                    });
                }
                let text = if out.content.is_empty() { "(no output)".into() } else { out.content };
                let mut content = vec![Part::text(text)];
                content.extend(out.images.into_iter().map(|source| Part::Image { source }));
                results.push(Part::ToolResult { call_id: id, name: Some(name), content, is_error: out.is_error });
            }
            messages.push(Message::new(Role::Assistant, asked));
            messages.push(Message::tool_results(results));
            self.keep(&messages);
            // stopped during the round: no request of the next one is opened (it would be billed)
            if ctx.cancel.is_cancelled() {
                return Err(stopped(&messages));
            }
        }
        unreachable!("the last round always returns")
    }
}

/// The first line of a run: the model that answers, and the effort when one was asked for.
fn target_line(provider: &str, model: &str, effort: Option<&str>) -> String {
    match effort {
        Some(e) => format!("on {provider}/{model} · effort {e}"),
        None => format!("on {provider}/{model}"),
    }
}

#[cfg(test)]
#[test]
fn the_first_line_names_an_effort_only_when_one_was_asked_for() {
    assert_eq!(target_line("mock", "m", Some("high")), "on mock/m · effort high");
    assert_eq!(target_line("mock", "m", None), "on mock/m");
}
