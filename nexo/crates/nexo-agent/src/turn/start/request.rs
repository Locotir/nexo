use super::*;

pub(crate) fn reasoning_of(s: &Option<String>) -> Option<ReasoningConfig> {
    let s = s.as_deref()?.trim().to_ascii_lowercase();
    match s.as_str() {
        "" => None,
        "off" => Some(ReasoningConfig::Off),
        // a model that only thinks or not takes `on` as its middle setting
        "on" => Some(ReasoningConfig::Effort(Effort::Medium)),
        n => Effort::parse(n).map(ReasoningConfig::Effort).or_else(|| n.parse().ok().map(ReasoningConfig::Budget)),
    }
}

/// The context window of the model in use, in tokens, when known.
pub(in crate::turn) fn window_of(limits: &crate::limits::Limits) -> Option<u64> {
    limits.context_window.map(u64::from)
}

/// Delegation catalogue appended to the `task` tool: one line per provider, no credentials.
/// The active target can change during the session; a line is not an access guarantee.
pub(in crate::turn) fn task_model_context(
    config: &Config,
    provider: &str,
    _current: &ProviderConfig,
    model: &str,
) -> String {
    const CATALOGUE_LIMIT: usize = 12_000;
    let short = |s: &str| one_line(s).chars().take(256).collect::<String>();
    let mut text =
        format!("\nCurrent session target: {}/{}. Auth and availability not checked.", short(provider), short(model));
    let vendor = nexo_providers::modellist::Snapshot::load();
    let mut catalogue_size = 0;
    let mut truncated = false;
    for (name, cfg) in &config.providers {
        let explicit = config.explicit_providers.as_ref().and_then(|p| p.get(name));
        let entry = format!("\n{}", catalogue_line(name, cfg, explicit, &vendor));
        if catalogue_size + entry.len() > CATALOGUE_LIMIT {
            truncated = true;
            continue;
        }
        catalogue_size += entry.len();
        text.push_str(&entry);
    }
    if truncated {
        text.push_str("\nCatalogue truncated due to size; omitted entries are not necessarily unavailable.");
    }
    text.push('\n');
    text.push_str("task takes provider/model/effort; prefer the cheapest adequate target; honor the person's choice.");
    let limit = if config.agent.on_limit == OnLimit::Checkpoint && config.agent.max_checkpoints != Some(0) {
        format!(
            " Main turn checkpoint interval: {} tool rounds; a checkpoint can reset the round count.",
            config.agent.max_turns
        )
    } else {
        format!(" Main turn tool-round limit: {}.", config.agent.max_turns)
    };
    text.push_str(&limit);
    text
}

/// A name or id on one catalogue line: control characters would break the line, and nothing else is escaped.
pub(in crate::turn) fn one_line(s: &str) -> String {
    s.chars().map(|c| if c.is_control() { ' ' } else { c }).collect()
}

/// Model ids the line must name: listed models, the default, chosen efforts, known levels, and the same from
/// explicit settings. Known levels on the explicit snapshot are not a second list; the effective map is.
pub(in crate::turn) fn catalogue_models(cfg: &ProviderConfig, explicit: Option<&ProviderConfig>) -> Vec<String> {
    let mut models = cfg.models.clone();
    models.extend(cfg.default_model.iter().cloned());
    models.extend(cfg.effort.keys().cloned());
    models.extend(cfg.efforts.keys().cloned());
    if let Some(e) = explicit {
        models.extend(e.models.iter().cloned());
        models.extend(e.default_model.iter().cloned());
        models.extend(e.effort.keys().cloned());
    }
    models.retain(|m| fast::option_base(cfg, m).is_none());
    models.sort();
    models.dedup();
    models
}

/// `a=low|medium|high (default high)` for each model that has known levels, a chosen effort, or both. The levels
/// come from [`setup::resolve_levels`], the resolver the picker and the request use: the provider's own list, the
/// vendor table, then what the configuration lists.
pub(in crate::turn) fn effort_field(
    name: &str,
    cfg: &ProviderConfig,
    vendor: &nexo_providers::modellist::Snapshot,
) -> String {
    let mut names: Vec<&str> =
        cfg.efforts.keys().map(String::as_str).chain(cfg.effort.keys().map(String::as_str)).collect();
    names.extend(cfg.models.iter().map(String::as_str));
    names.extend(cfg.default_model.as_deref());
    if nexo_providers::codex::authoritative(cfg, vendor.has_list(name, cfg)) {
        names.clear();
    }
    names.extend(vendor.ids(name, cfg).iter().map(String::as_str));
    names.retain(|m| fast::option_base(cfg, m).is_none());
    names.sort_unstable();
    names.dedup();
    names
        .into_iter()
        .filter_map(|model| {
            let detail = vendor.detail(name, cfg, model);
            let options = nexo_providers::efforts::resolve(cfg, model, detail.as_ref());
            // A saved effort is the announced default when the model has no level list. A known list that
            // does not contain it is not advertised as if the provider accepted it.
            let chosen = cfg
                .effort
                .get(model)
                .filter(|e| options.levels.as_ref().is_none_or(|ls| ls.contains(e)))
                .or(options.default.as_ref())
                .map(|s| one_line(s));
            let levels = options.levels.unwrap_or_default().iter().map(|s| one_line(s)).collect::<Vec<_>>().join("|");
            let shown = one_line(model);
            match (Some(levels).filter(|s| !s.is_empty()), chosen) {
                (Some(levels), Some(chosen)) => Some(format!("{shown}={levels} (default {chosen})")),
                (Some(levels), None) => Some(format!("{shown}={levels}")),
                (None, Some(chosen)) => Some(format!("{shown} (default {chosen})")),
                (None, None) => None,
            }
        })
        .collect::<Vec<_>>()
        .join(", ")
}

/// The explicit `(default, effort)` tuple, only when it differs from the effective values.
pub(in crate::turn) fn explicit_field(e: &ProviderConfig) -> String {
    let default = e.default_model.as_deref().map(one_line).unwrap_or_else(|| "unset".to_string());
    let effort = if e.effort.is_empty() {
        "unset".to_string()
    } else {
        e.effort.iter().map(|(k, v)| format!("{}={}", one_line(k), one_line(v))).collect::<Vec<_>>().join(", ")
    };
    format!("explicit default {default}, effort {effort}")
}

pub(in crate::turn) fn catalogue_line(
    name: &str,
    cfg: &ProviderConfig,
    explicit: Option<&ProviderConfig>,
    vendor: &nexo_providers::modellist::Snapshot,
) -> String {
    let ids = vendor.ids(name, cfg);
    let authoritative = nexo_providers::codex::authoritative(cfg, vendor.has_list(name, cfg));
    let mut models = if ids.is_empty() && !authoritative {
        catalogue_models(cfg, explicit)
    } else {
        let mut ms = ids.to_vec();
        if let Some(e) = explicit.filter(|_| cfg.login.as_deref() != Some("codex")) {
            ms.extend(e.models.iter().cloned());
            ms.extend(e.default_model.iter().cloned());
        }
        ms
    };
    models.retain(|m| fast::option_base(cfg, m).is_none());
    models.sort();
    models.dedup();
    let mut parts = Vec::new();
    if let Some(m) = cfg.default_model.as_ref().filter(|m| !authoritative || ids.contains(m)) {
        parts.push(format!("default {}", one_line(m)));
    }
    if !models.is_empty() {
        let listed = models.iter().map(|m| one_line(m)).collect::<Vec<_>>().join(", ");
        parts.push(format!("models {listed}"));
    }
    let efforts = effort_field(name, cfg, vendor);
    if !efforts.is_empty() {
        parts.push(format!("efforts {efforts}"));
    }
    if let Some(e) = explicit.filter(|_| !authoritative) {
        if e.default_model != cfg.default_model || e.effort != cfg.effort {
            parts.push(explicit_field(e));
        }
    }
    let name = one_line(name);
    if parts.is_empty() {
        name
    } else {
        format!("{name}: {}", parts.join("; "))
    }
}

/// The tools the model is offered: `exit_plan` only in plan mode, `recall` only when the policy asks for it.
pub(in crate::turn) fn offered(st: &State) -> Vec<nexo_core::provider::ToolSpec> {
    let plan = st.perm.mode == PermissionMode::Plan;
    // `recall` answers from the whole history what the curator left out: only the curator leaves anything
    // out, and it offers the tool unless `recall=0` (which keeps the tool list the same as without the
    // curator, so that a comparison measures the view alone)
    let curator = st.policy.recall();
    let window = window_of(&st.limits);
    // Automatic goal-board bookkeeping is presentation-only; keep tool list and `task` schema
    // byte-identical unless an explicit detached project is mounted.
    let has_prompt_projects = !prompt_projects(st).is_empty();
    // in a small window the MCP tools are held to their share of this model's window
    let compact = prompt::is_compact(window);
    let specs = st.tools.specs_unlocked(compact, compact.then(|| nexo_core::tool::mcp_share(window)), &st.unlocked);
    specs
        .into_iter()
        .map(|mut s| {
            if s.name == "task" {
                s.description.push_str(&st.task_context);
                if !has_prompt_projects {
                    if let Some(props) = s.parameters.get_mut("properties").and_then(Value::as_object_mut) {
                        props.remove("project");
                        props.remove("node_id");
                    }
                }
            }
            s
        })
        .filter(|s| {
            !prompt::left_out(window, &s.name)
                && (plan || s.name != "exit_plan")
                && (st.tools.get("ultracode_execute").is_none() || super::tools::ultracode_planning_tool(&s.name))
                && (curator || s.name != "recall")
                && s.name != "goal_brief"
                && (has_prompt_projects || !matches!(s.name.as_str(), "project_board" | "project_knowledge"))
        })
        .collect()
}

/// Notes which MCP tools this request offers by name and one line ([`offered`] in a small window), and tells the
/// person what was shortened, with its numbers, once for as long as that stays the same.
pub(in crate::turn) fn mcp_offered_short(st: &mut State) {
    let window = window_of(&st.limits);
    let short = if prompt::is_compact(window) {
        st.tools.without_gated().mcp_shortened(true, nexo_core::tool::mcp_share(window))
    } else {
        None
    };
    st.mcp_short = short.as_ref().map_or_else(Vec::new, |s| s.names());
    if let Some(s) = short {
        let note = s.note(window);
        if note != st.mcp_told {
            notice(&st.events, Level::Info, note.clone());
            st.mcp_told = note;
        }
    }
}

/// The request for the next model call, through the context policy.
#[cfg(test)]
pub(in crate::turn) async fn prepare(
    state: &Shared,
    cancel: &CancellationToken,
    no_tool_call: bool,
) -> anyhow::Result<(ModelRequest, ProviderConfig, Arc<dyn ModelClient>, u32)> {
    let (req, cfg, client, retries, ..) = prepare_priced(state, cancel, no_tool_call).await?;
    Ok((req, cfg, client, retries))
}

/// Like `prepare`, retaining the request's prices and window across concurrent model switches.
pub(in crate::turn) async fn prepare_priced(
    state: &Shared,
    cancel: &CancellationToken,
    no_tool_call: bool,
) -> anyhow::Result<(ModelRequest, ProviderConfig, Arc<dyn ModelClient>, u32, Option<Pricing>, Option<u32>)> {
    let mut guard = state.lock().await;
    let st = &mut *guard;
    let specs = offered(st);
    let (provider, cfg, model) = st.target.get();
    let explicit = cfg.requested_effort.get(&model).or(st.config.agent.requested_effort.as_ref());
    let saved = setup::effort_of(&cfg, &model, &st.config.agent.reasoning);
    let selected = explicit.or(saved.as_ref()).map(String::as_str);
    let mut multi_agent_note: Option<String> = None;
    let effort = if selected == Some(setup::MULTI_AGENT) {
        let wire = setup::multi_agent_level(&cfg, &model, super::super::settings::preset_available(st, &specs));
        match wire {
            Ok(wire) => {
                // Implement the *local* part of the preset via a request-only ephemeral note instead of
                // mutating the `task` tool spec so toggling `/effort ultra-multi-agent` keeps the KV cache intact.
                if specs.iter().any(|t| t.name == "task") {
                    multi_agent_note = Some(
                        "[effort: ultra-multi-agent] Consider independent work for delegation via `task` when useful, following the user's constraints; handle simple work yourself.".into(),
                    );
                }
                Some(wire.to_string())
            }
            Err(e) if explicit.is_some() => return Err(e),
            Err(_) => cfg.advertised_effort.get(&model).cloned(),
        }
    } else if let Some(value) = explicit {
        if value == "default" {
            None
        } else {
            nexo_providers::efforts::check_choice(&cfg, &model, value)?;
            Some(value.clone())
        }
    } else {
        setup::effective_effort(&cfg, &model, &st.config.agent.reasoning)
    };
    mcp_offered_short(st);
    // what rides on this request only is worked out first, so the view's budget leaves room for it
    let hidden = (!st.hidden.is_empty()).then(|| nexo_supervise::watch::hidden_block(&st.hidden));
    // a goal: its restatement and, while it is active, the counts of its run and, once its work brings nothing new,
    // the facts of that (see `goal_note`)
    let goal_facts = goal_note(st);
    // the task list, as it stands now: with this request only, so a change in it leaves the cached prefix alone
    let todo = todo_note(st);
    // mounted detached projects digest: bounded and request-only so cached prefix stays intact
    let projects = project_note(st);
    // dual-graph coordination digest: on explicit-cache providers (Anthropic) it rides in the
    // request-only ephemeral tail; on automatic prefix-cache providers (OpenAI/Codex) it is
    // folded into RACE's append-only pinned tail so subsequent calls stay byte-identical and
    // preserve the provider's KV cache.
    let (_, proto_cfg, _) = st.target.get();
    let pin_ephemeral = st.policy.name() == "curator"
        && matches!(proto_cfg.protocol.as_str(), "openai-responses" | "openai-chat" | "copilot");
    let coord = coordination_note(st, window_of(&st.limits), goal_facts.is_some());
    let (pinned_coord, ephemeral_coord) = if pin_ephemeral { (coord, None) } else { (None, coord) };
    let extra = request_only_tokens(
        &hidden
            .iter()
            .chain(&multi_agent_note)
            .chain(&goal_facts)
            .chain(&todo)
            .chain(&projects)
            .chain(&ephemeral_coord)
            .chain(&pinned_coord)
            .collect::<Vec<_>>(),
    );
    super::window_fit::check_words(st, &specs, extra)?;
    if let Some(at) = st.policy.compact_at() {
        let at = compact_threshold(at, st.limits.context_window, reply_tokens(st));
        if request_tokens(st, &specs) > at {
            // a compaction is worth its call only when what it replaces holds enough that the last one
            // did not: a request kept over the threshold by its tail, the system prompt or the tools is
            // not summarised again every round
            if let Some(keep) = compact::keep_recent(&st.history) {
                let fresh = compact::fresh_tokens(&st.history[..keep]);
                let step = at / COMPACT_MARGIN;
                // after a failed attempt the history is as it was: try again only once it has grown by a step
                let waiting = st.compact_failed_at.is_some_and(|f| fresh >= f && fresh < f + step);
                if fresh >= step && !waiting {
                    st.compact_failed_at = (!compact_locked(st, keep, cancel).await).then_some(fresh);
                }
            }
        }
    }
    st.policy.pin_tails(pin_ephemeral);
    st.policy.host_tail(pinned_coord);
    let mut view = view_with_map(st, extra, false).await;
    // the goal's words are in the system prompt: the goal's request carries the mark and not the words a second time
    // (the history and the session file keep them)
    let goal_changed = goal_words(st).is_some_and(|words| bare_goal_if_inventory_safe(&mut view, words));
    // The goal guard must inspect the policy inventory before it is moved out.
    let memory = view.memory.take();
    let mut req = ModelRequest::new(model, st.system.clone(), view.messages);
    req.trailing_ephemeral = view.trailing_ephemeral;
    if let Some(block) = &hidden {
        // the person may read what rides on this request only, apart from what they typed
        if st.hidden.len() != st.hidden_told {
            st.hidden_told = st.hidden.len();
            let mut part = AddedPart::new(AddedKind::Supervisor, "supervisor note", block.clone());
            part.request_only = true;
            emit(&st.events, AgentEvent::Added { index: st.turn_start, parts: vec![part] });
        }
    }
    // the notes of this request only go as one text part, and `req.trailing_ephemeral` counts both
    // any trailing block RACE appended and this note so explicit-cache providers place their
    // breakpoint strictly before all request-only blocks
    let notes: Vec<String> = hidden
        .into_iter()
        .chain(multi_agent_note)
        .chain(ephemeral_coord)
        .chain(goal_facts)
        .chain(todo)
        .chain(projects)
        .collect();
    let notes = (!notes.is_empty()).then(|| notes.join("\n\n"));
    if let Some(n) = &notes {
        attach_hidden(&mut req.messages, n.clone());
        req.trailing_ephemeral += 1;
    }
    req.tools = specs;
    req.no_tool_call = no_tool_call;
    req.max_tokens = reply_tokens(st);
    // Measure the actual adapter settings too: effort, session cache key and tier can take
    // the last tokens of a request whose reply will be capped to the remaining room.
    if st.constraints.omit_temperature {
        req.temperature = None;
        for k in ["temperature", "top_p", "top_k"] {
            req.extra.remove(k);
        }
    } else {
        req.temperature = st.config.agent.temperature;
    }
    if st.constraints.omit_reasoning {
        req.reasoning = None;
        req.named_effort = None;
    } else {
        req.reasoning = reasoning_of(&effort);
        if req.reasoning.is_none() {
            req.named_effort = effort;
        }
    }
    req.session_id = Some(st.session.id().to_string());
    let detail = st.vendor.detail(&provider, &cfg, &req.model);
    if let (true, Some((key, value))) = (st.fast, fast::model_option(&cfg, detail.as_ref())) {
        req.extra.insert(key.into(), Value::from(value));
    }
    // the request and its reply within the window, or the person told why not
    let fit_changed = super::window_fit::fit(st, &mut req, notes.as_deref(), extra).await?;
    // Strip only the known request-only note for history attribution. Keep the actual
    // request for prefix comparison: cache marks must reflect what is sent.
    let own = crate::turn::goal::own_system(st);
    crate::cpu::run(|| {
        let unchanged = !goal_changed && !fit_changed;
        let (cells, zones) = if unchanged {
            memory
                .as_ref()
                .and_then(|m| crate::context_map::from_memory(&st.history, m))
                .unwrap_or_else(|| map_without_note(&st.history, &mut req.messages, notes.as_deref()))
        } else {
            map_without_note(&st.history, &mut req.messages, notes.as_deref())
        };
        let same = st.last_sent.messages().iter().zip(&req.messages).take_while(|(a, b)| a == b).count();
        let calls = crate::context_map::calls(&st.history, &cells, &req.messages, same);
        let call_tokens = crate::context_map::call_tokens(&st.history, &cells);
        emit(&st.events, AgentEvent::ContextMap { cells, zones, calls, call_tokens });
        emit(&st.events, crate::context_map::composition(&req, &own));
        // The policy inventory is valid only if the final request kept its view intact.
        let meter = if unchanged { memory.as_ref().and_then(|m| m.meter.clone()) } else { None };
        let (items, relation_quotes) = if unchanged {
            memory.map(|m| (m.curated, m.relation_quotes)).unwrap_or_default()
        } else {
            (Vec::new(), None)
        };
        emit(&st.events, AgentEvent::Curated { items, relation_quotes, quote_heat: None });
        if let Some(meter) = meter {
            emit(&st.events, AgentEvent::Meter { meter });
        }
        st.last_sent.follow(&req.messages);
        // the hour write is for a conversation that has shown it pauses: the prices and the pauses seen decide, the
        // provider decides whether it has one
        st.pauses.start(Instant::now());
        let prices = st.limits.pricing.or_else(|| cfg.pricing_for(&req.model));
        req.cache_long = super::cache_ttl::wants_long(
            st.pauses.seen(),
            request_tokens(st, &req.tools),
            st.config.agent.long_cache_over,
            prices.as_ref(),
        );
        st.startup_default = false;
        st.last_request = Some(req.clone());
        Ok((req, cfg, st.client.clone(), st.config.agent.retries, prices, st.limits.context_window))
    })
}

/// Computes `context_map::map` while temporarily stripping the trailing request-only note in place,
/// avoiding cloning the full message list.
fn map_without_note(
    history: &crate::history::History,
    messages: &mut Vec<Message>,
    notes: Option<&str>,
) -> (Vec<nexo_core::ContextCell>, Vec<nexo_core::ContextZone>) {
    enum Popped {
        None,
        Part(Part),
        Msg(Message),
    }
    let popped = match notes {
        Some(note)
            if messages
                .last()
                .is_some_and(|last| matches!(last.content.last(), Some(Part::Text { text }) if text == note)) =>
        {
            let last = messages.last_mut().unwrap();
            if last.content.len() == 1 {
                Popped::Msg(messages.pop().unwrap())
            } else {
                Popped::Part(last.content.pop().unwrap())
            }
        }
        _ => Popped::None,
    };
    let result = (crate::context_map::map(history, messages), Vec::new());
    match popped {
        Popped::None => {}
        Popped::Part(p) => messages.last_mut().unwrap().content.push(p),
        Popped::Msg(m) => messages.push(m),
    }
    result
}
