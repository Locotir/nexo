//! Part of the agent loop; see the parent module.
//!
//! What the loop holds while the session lives, and how it is built from the setup before the first command: the
//! tools the agent adds, the session opened or resumed, the events that tell the interface where it starts, the
//! shared state, and the tasks that start with the session.

use super::*;

/// Everything the loop's branches act on besides the command channel.
pub(super) struct Runtime {
    pub(super) loops: scheduled::Loops,
    pub(super) monitors: monitor::Monitors,
    pub(super) monitor_lines: tokio::sync::broadcast::Receiver<(u32, usize, String)>,
    pub(super) monitor_lines_open: bool,
    pub(super) control_rx: tokio::sync::mpsc::UnboundedReceiver<control_tool::Request>,
    pub(super) state: Shared,
    pub(super) events: EventTx,
    /// Answers the permission asks the interface resolves; a headless run gives its own gate to the state.
    pub(super) chan_gate: Arc<ChannelGate>,
    pub(super) asker: Arc<crate::ask::ChannelAsker>,
    /// No interface answers: the agent asks no questions and permission goes through the gate it was given.
    pub(super) headless: bool,
    /// What a workflow the person starts by name runs its sub-agents with.
    pub(super) flow_sub: Option<Arc<crate::subagent::SubAgent>>,
    pub(super) jobs: Jobs,
    pub(super) services: services::Services,
    pub(super) detach: nexo_core::jobs::Detach,
    pub(super) job_changes: tokio::sync::broadcast::Receiver<nexo_core::jobs::JobChange>,
    pub(super) sub_changes: tokio::sync::broadcast::Receiver<nexo_core::subs::SubChange>,
    /// The registry lives as long as `jobs`, so its channel does not close; if it ever did, the branch stops
    /// (a closed channel answers at once, and the loop would spin).
    pub(super) subs_open: bool,
    /// The write of the context policy's state a resume's replay or a turn's end started (`saved_state`).
    pub(super) saving: Option<std::thread::JoinHandle<std::io::Result<()>>>,
    pub(super) turn: Option<JoinHandle<super::start::TurnResult>>,
    /// A read of the plan the goal waits for, with the hour of that wait: whether it has room again.
    pub(super) plan_look: Option<(i64, JoinHandle<Option<bool>>)>,
    /// A sign-in waiting for the browser, so Esc in the setup can drop it.
    pub(super) signing_in: Option<tokio::task::AbortHandle>,
    pub(super) checking: Option<tokio::task::AbortHandle>,
    pub(super) cancel: CancellationToken,
    /// The running turn was stopped to run the queued request now, not to wait for the person.
    pub(super) run_queue: bool,
    /// A `/ultracode` the person sent while a turn ran: it starts when that turn ends, before anything else.
    pub(super) ultracode_next: Option<(String, Vec<nexo_core::agent::Attachment>)>,
    /// When the person stopped the running turn (Esc or Enter on a queued request), until its end records it.
    pub(super) stopped: Option<SystemTime>,
    /// Who or what stopped it (`stopped` is set along with it).
    pub(super) stopper: Option<nexo_core::agent::Stopper>,
    /// What a check-in decided, back to this loop (the only place a turn starts).
    pub(super) resume_tx: tokio::sync::mpsc::UnboundedSender<Resume>,
    pub(super) resume_rx: tokio::sync::mpsc::UnboundedReceiver<Resume>,
}

impl Runtime {
    /// Builds what the loop holds, in the order the interface sees it: the tools, the session, the events of the
    /// start, the shared state, then the tasks that start with the session and the `session_start` hook.
    pub(super) async fn build(events: EventTx, setup: AgentSetup) -> anyhow::Result<Runtime> {
        let AgentSetup {
            mut config,
            cwd,
            mut provider,
            mut model,
            mut tools,
            client,
            resume,
            gate,
            mail,
            mcp,
            model_pinned,
        } = setup;
        // whoever built the setup (the interface, a script, ACP), the managed policy is applied once more here
        config.enforce_managed();
        sweep_scratch_once();
        let headless = gate.is_some();
        let chan_gate = ChannelGate::new(events.clone());
        let asker = crate::ask::ChannelAsker::with_timeout(events.clone(), config.agent.ask_timeout_secs);
        let gate: Arc<dyn PermissionGate> = gate.unwrap_or_else(|| chan_gate.clone());
        let launch_model = (provider.clone(), model.clone());
        let mut named_fast = take_fast_name(&config, &provider, &mut model);
        let (mut session, replay) = open_session(resume.as_deref(), &cwd, &provider, &model, &events)?;
        // Select the saved model before Ready and the replay, using the same availability checks as /model.
        if replay && !model_pinned {
            let (p, mut m) = (session.meta().provider.clone(), session.meta().model.clone());
            let fast = take_fast_name(&config, &p, &mut m);
            if setup::offered(&config, &p, &m) {
                (provider, model, named_fast) = (p, m, fast);
            }
        }
        config.check_model(&provider, &model).map_err(|e| anyhow::anyhow!(e))?;
        let pcfg =
            config.providers.get(&provider).cloned().ok_or_else(|| anyhow::anyhow!("unknown provider `{provider}`"))?;
        let audit = Audit::from_config(&config.audit);
        let vendor = nexo_providers::modellist::Snapshot::load();
        let limits = limits::resolve(&provider, &pcfg, &model, Some(vendor.models(&provider, &pcfg)));
        let startup_default =
            !replay && !model_pinned && nexo_providers::modellist::Snapshot::preset_default(&config, &provider, &model);
        let wait_for_list =
            startup_default && pcfg.login.as_deref() == Some("codex") && !vendor.has_list(&provider, &pcfg);
        let target = Target::new(&provider, pcfg, &model);
        let tools_enabled = add_shared_memory(&mut tools);
        let mounted_projects = session.mounted_projects().to_vec();
        let restored_loops = session.loops().to_vec();
        let mounted_mirror: crate::project_tool::MountedProjects =
            Arc::new(std::sync::Mutex::new(mounted_projects.clone()));
        if tools_enabled {
            tools.add(Arc::new(crate::project_tool::ProjectBoardTool::new(mounted_mirror.clone())));
            tools.add(Arc::new(crate::project_tool::ProjectKnowledgeTool::new(mounted_mirror.clone())));
        }
        let (control_tx, control_rx) = tokio::sync::mpsc::unbounded_channel();
        // Register after the sub-agent snapshot, so children cannot control the parent session.
        // the sub-agents, when there are tools to give them; they reach the state once it exists
        let host: crate::subagent::HostCell = Arc::new(OnceLock::new());
        let flow_sub = add_subagents(&config, &cwd, &client, &target, &mut tools, &host, mounted_mirror.clone());
        if tools_enabled {
            tools.add(Arc::new(control_tool::ControlTool::new("goal", control_tx.clone())));
            tools.add(Arc::new(control_tool::ControlTool::new("loop", control_tx.clone())));
            tools.add(Arc::new(control_tool::ControlTool::new("monitor", control_tx)));
        }
        let plan = add_ask_tools(&mut tools, tools_enabled, headless, &asker);
        // the coordinator's `work` tool: registered after the sub-agent snapshot, so workers never get it
        if tools_enabled {
            let cell = plan.clone();
            let mode: crate::work_tool::ModeFn = Arc::new(move || cell.lock().unwrap_or_else(|e| e.into_inner()).mode);
            tools.add(Arc::new(
                crate::work_tool::WorkTool::new(mounted_mirror.clone(), (!headless).then(|| asker.clone()), mode)
                    .with_config(config.work.clone()),
            ));
        }
        apply_title(&mut session, config.agent.session_title.as_deref(), &events);
        let mut history = crate::history::History::default();
        history.replace_shared(session.shared_messages());
        let bin_told = crate::bin_hint::told(&history);
        let dbg_told = crate::dbg_hint::told(&history);
        let ask_told = crate::ask_hint::told(&history);
        let prefix = prefix::settle(&mut session, &cwd, &config.agent, &mut tools);
        let system = prompt::system_prompt_with(&cwd, &config.agent, &tools, window_of(&limits), &prefix.volatile);
        let policy = context::from_config(&config.context);
        context::record(&mut session, policy.as_ref(), &config.context.policy);
        let perm = Policy::from_config(&config.permissions);
        plan.lock().unwrap_or_else(|e| e.into_inner()).set(perm.mode);
        if let Some(m) = &mail {
            m.set_bypass(perm.mode == PermissionMode::Auto);
            m.rebind(session.id(), &mail_name(session.meta().title.as_str(), &cwd));
            // a session that has just started is between turns: mail may be handed over right away
            m.set_idle(true);
        }
        announce_session(&events, &session, &provider, &model, &cwd, perm.mode);
        if (provider.as_str(), model.as_str()) != (launch_model.0.as_str(), launch_model.1.as_str()) {
            emit(&events, AgentEvent::ModelChanged { provider: provider.clone(), model: model.clone() });
        }
        warn_setup(&events, &config);
        // the goal before the replay: the interface draws the replayed goal against the one it now has
        let goal_log = reopened_goal(&mut session, &events);
        let goal = session.goal().map(String::from);
        let goal_state = session.goal_state().clone();
        let goal_wait = session.goal_wait().map(String::from);
        if goal.is_some() {
            emit(&events, AgentEvent::GoalLog(goal_log.clone()));
            emit(
                &events,
                AgentEvent::Goal {
                    text: goal_log.original.clone().or_else(|| goal.clone()),
                    round: 0,
                    max: goal_rounds(),
                    state: goal_state.clone(),
                },
            );
        }
        if !mounted_projects.is_empty() {
            emit(&events, AgentEvent::ProjectsMounted { slugs: mounted_projects.clone() });
        }
        // a resumed session has its bound MCP tools again: the skills it loaded stay loaded
        let unlocked = tools.unlocked_from(&history);
        if replay {
            emit(&events, AgentEvent::HistoryCleared);
            replay_history(&events, &session, &tools, history.tokens());
        }
        announce_model(&events, &config, &provider, &model);
        if named_fast {
            emit(&events, AgentEvent::Fast { on: true });
        }
        let resumed_at = if replay { std::fs::metadata(session.path()).and_then(|m| m.modified()).ok() } else { None };
        // Marks the end of startup, including replay, for consumers such as ACP.
        emit(&events, limits.event(&provider, &model));
        let (usage, cost) = (session.usage(), session.cost());
        let max_cost = config.agent.max_cost;
        // the machine map is indexed only where the request would carry from it
        let machine = crate::machine_map::MachineMap::start(
            config.agent.attach_named_files && config.agent.attach_budget > 0 && !config.agent.hermetic,
        );
        let jobs = Jobs::new();
        let detach = nexo_core::jobs::Detach::default();
        let job_changes = jobs.changes();
        let monitor_lines = jobs.lines();
        let sub_changes = jobs.subs().changes();
        let tok_ratio = session.learned_tok_ratio();
        let task_context = {
            let (p, c, m) = target.get();
            super::start::task_model_context(&config, &p, &c, &m)
        };
        let state: Shared = Arc::new(Mutex::new(State {
            config,
            cwd,
            tools,
            client,
            target,
            session,
            prefix,
            history,
            lines: Default::default(),
            policy,
            fit_view: None,
            last_view: (0, 0),
            view_failed: false,
            fit_tokens: None,
            last_sent: crate::history::Sent::default(),
            last_request: None,
            startup_default,
            startup_list: None,
            mended: HashSet::new(),
            perm,
            gate,
            alone: headless,
            events: events.clone(),
            usage,
            cost,
            system,
            task_context,
            limits,
            loaded_window: None,
            fast: named_fast,
            vendor,
            live: None,
            last_person_at: resumed_at,
            turn_start: 0,
            page_rounds: None,
            meters: Default::default(),
            sent: Default::default(),
            person_turn_version: None,
            person_at: 0,
            turn_words_tokens: 0,
            request_in: false,
            loop_mark: None,
            turns: 0,
            goal_log,
            goal_cost0: cost,
            goal_idle: GoalIdle::default(),
            goal_counts: GoalCounts::new(cost),
            time: super::time_report::Tracker::new(),
            todo_note: Default::default(),
            script_nudge: Default::default(),
            goal_unread: false,
            goal_typed: false,
            goal_pending: None,
            failure: None,
            goal_sleep: None,
            goal_tries: GoalTries::default(),
            goal,
            goal_round: 0,
            goal_state,
            goal_wait,
            checkpoints: Vec::new(),
            budget: max_cost,
            budget_warned: false,
            login_warned: false,
            unpriced_warned: false,
            ck_used: 0,
            ck_stop: None,
            inbox: VecDeque::new(),
            shared: Vec::new(),
            mounted_projects,
            project_sync: None,
            mounted_mirror,
            reads: Reads::default(),
            outputs: Default::default(),
            worked: VecDeque::new(),
            digests: HashMap::new(),
            jobs: jobs.clone(),
            claims: Default::default(),
            detach: detach.clone(),
            seen: Default::default(),
            post: Arc::new(nexo_tools::postcheck::Guard::with_store(nexo_core::paths::cache_dir().join("slow-checks"))),
            repeats: Default::default(),
            bin_told,
            dbg_told,
            ask_told,
            ask_again: None,
            machine,
            epoch: 0,
            flow_slot: Default::default(),
            plan,
            last_prompt: None,
            pauses: Default::default(),
            est_sent: 0,
            estimated_input: None,
            compact_failed_at: None,
            tok_ratio,
            refused: None,
            last_call: None,
            // the tools given may predate servers that connected since: the first turn brings them in
            mcp_gen: 0,
            mcp: mcp.clone(),
            mail,
            mail_wait: Vec::new(),
            mail_turn: Vec::new(),
            hook_context: Vec::new(),
            hidden: Vec::new(),
            hidden_told: 0,
            noticed: HashSet::new(),
            mcp_short: Vec::new(),
            mcp_told: String::new(),
            unlocked,
            checked_in: false,
            held: false,
            reply_boost: 1,
            audit,
            constraints: SessionConstraints::default(),
            reroute_warned: None,
        }));
        project_sync::start(&state).await;
        let state_host = {
            let st = state.lock().await;
            Arc::new(StateHost {
                state: Arc::downgrade(&state),
                events: events.clone(),
                has_pre_tool_hook: crate::hooks::listens(&st.config.hooks, "pre_tool"),
                has_post_tool_hook: crate::hooks::listens(&st.config.hooks, "post_tool"),
                has_audit: st.audit.is_some(),
                gate: st.gate.clone(),
                cwd: st.cwd.clone(),
            })
        };
        let _ = host.set(state_host);
        if let Some(hub) = &mcp {
            watch_mcp(hub.clone(), events.clone());
        }
        {
            let mut st = state.lock().await;
            session_opened(&st);
            st.system = full_system(&st);
            // a resumed history already carries files put whole in earlier requests
            orient::adopt_attached(&mut st);
            // with a limit set, the interface shows the spending against it from the start
            if st.budget.is_some() || st.config.agent.max_cost_day.is_some() {
                emit(&st.events, budget_event(&st, budget::spent_today()));
            }
        }
        let mut saving: Option<std::thread::JoinHandle<std::io::Result<()>>> = None;
        if replay {
            restore_model(&state, model_pinned).await;
            settle_replay(&mut *state.lock().await, &mut saving).await;
        }
        spawn_catalogue_fill(&state);
        if state.lock().await.config.refreshes_models_on_start() {
            let mut st = state.lock().await;
            let cold = wait_for_list.then(|| st.target.provider());
            st.startup_list = spawn_startup_model_refresh(&state, headless, cold);
        }
        spawn_local_context_probe(&state);
        spawn_job_review(&state, jobs.clone());
        {
            let source = if replay { "resume" } else { "startup" };
            let o = fire(&state, "session_start", Some(source), serde_json::json!({"source": source})).await;
            state.lock().await.hook_context.extend(o.context);
        }
        // a pasted key that a killed run was trying must not stay on disk until the setup opens again
        tokio::task::spawn_blocking(setup::sweep_trial_keys);
        let (resume_tx, resume_rx) = tokio::sync::mpsc::unbounded_channel::<Resume>();
        Ok(Runtime {
            loops: scheduled::restored(&restored_loops, &events),
            monitors: monitor::Monitors::default(),
            monitor_lines,
            monitor_lines_open: true,
            control_rx,
            state,
            events,
            chan_gate,
            asker,
            headless,
            flow_sub,
            jobs,
            services: Default::default(),
            detach,
            job_changes,
            sub_changes,
            subs_open: true,
            saving,
            turn: None,
            plan_look: None,
            signing_in: None,
            checking: None,
            cancel: CancellationToken::new(),
            run_queue: false,
            ultracode_next: None,
            stopped: None,
            stopper: None,
            resume_tx,
            resume_rx,
        })
    }
}

/// Removes the scratch folders of dead processes, once per process, off the first frame.
fn sweep_scratch_once() {
    static ONCE: std::sync::Once = std::sync::Once::new();
    ONCE.call_once(|| {
        let _ = std::thread::Builder::new().name("scratch-sweep".into()).spawn(nexo_tools::bash::sweep_tmp);
    });
}

/// Adds the shared-memory tools to a session that has tools, and tells whether it has any.
fn add_shared_memory(tools: &mut ToolSet) -> bool {
    // An explicitly empty tool set is a tool-free session, including agent-provided tools.
    let tools_enabled = tools.names().next().is_some();
    // Register before taking the sub-agent tool snapshot; the ordinary permission policy applies.
    if tools_enabled {
        tools.add(Arc::new(crate::share_tool::ReadSharedMemory));
        tools.add(Arc::new(crate::share_tool::WriteSharedMemory));
    }
    tools_enabled
}

/// Adds the sub-agent tool (and the workflow tool where a workflow is saved) when sub-agents are on and there
/// are tools to give them, and returns what a workflow the person starts by name runs its sub-agents with.
fn add_subagents(
    config: &Config,
    cwd: &Path,
    client: &Arc<dyn ModelClient>,
    target: &Target,
    tools: &mut ToolSet,
    host: &crate::subagent::HostCell,
    mounted_projects: crate::project_tool::MountedProjects,
) -> Option<Arc<crate::subagent::SubAgent>> {
    if !(config.agent.subagents && tools.specs().iter().any(|s| s.name == "read" || s.name == "grep")) {
        return None;
    }
    let profiles = crate::subagent::load(cwd);
    let sub = crate::subagent::SubAgent::new(client.clone(), target.clone(), tools, profiles, host.clone())
        .with_brief(crate::brief::BriefConfig::from_agent(&config.agent))
        .with_providers(config.providers.clone())
        .with_parallel(config.agent.parallel_tasks)
        .with_hooks(config.hooks.clone())
        .with_worktree_setup(config.agent.worktree_setup.clone())
        .with_context(config.context.clone())
        .with_max_tokens(config.agent.max_tokens)
        .with_explore_model(config.agent.explore_model.clone())
        .with_report_tokens(config.agent.subagent_report)
        .with_mounted_projects(mounted_projects);
    let sub = Arc::new(sub);
    tools.add(sub.clone());
    let flow_sub = Some(sub.clone());
    // offered only where a workflow is saved: it costs a description in every request
    if crate::workflow::Workflow::any_saved(cwd) {
        tools.add(Arc::new(crate::workflow::Workflow::new(sub, cwd.to_path_buf())));
    }
    flow_sub
}

/// Adds the tools that ask the person and leave plan mode, and the goal brief, after the sub-agents: questions
/// are the main agent's alone. Returns the cell plan mode is kept in.
fn add_ask_tools(
    tools: &mut ToolSet,
    tools_enabled: bool,
    headless: bool,
    asker: &Arc<crate::ask::ChannelAsker>,
) -> crate::ask::PlanCell {
    let plan: crate::ask::PlanCell = Arc::default();
    if tools_enabled {
        if !headless {
            tools.add(Arc::new(crate::ask::AskUser::new(asker.clone())));
        }
        tools.add(Arc::new(crate::ask::ExitPlan::new((!headless).then(|| asker.clone()), plan.clone())));
    }
    plan
}

/// The session this run writes: the one `resume` names, else a new one, else one that is not saved.
/// Also tells the caller whether to replay it to the interface.
fn open_session(
    resume: Option<&str>,
    cwd: &Path,
    provider: &str,
    model: &str,
    events: &EventTx,
) -> anyhow::Result<(Session, bool)> {
    Ok(match resume {
        Some(id) => {
            // taken before anything is spent: a session another nexo writes is not resumed here
            // an open error already names the session file, so the id is said once; only a claim needs it
            let mut s = Session::open(id).map_err(|e| anyhow::anyhow!("cannot resume: {e}"))?;
            s.claim().map_err(|e| anyhow::anyhow!("cannot resume session {id}: {e}"))?;
            skipped_note(events, id, &s);
            (s, true)
        }
        None => match Session::create(cwd, provider, model) {
            Ok(s) => (s, false),
            Err(e) => {
                notice(events, Level::Warn, format!("the session is not being saved: {e}"));
                (Session::ephemeral(cwd, provider, model), false)
            }
        },
    })
}

/// `--name`: the title of the session this run writes, set as `nexo sessions rename` does. It is set before the
/// first announcement, so every view shows it at once.
pub(crate) fn apply_title(session: &mut Session, title: Option<&str>, events: &EventTx) {
    if let Some(t) = title.map(str::trim).filter(|t| !t.is_empty()) {
        if let Err(e) = session.set_title(t) {
            notice(events, Level::Warn, format!("the session name was not saved: {e}"));
        }
    }
}

/// The first events of a session: which session, model and folder it is, and its name.
fn announce_session(
    events: &EventTx,
    session: &Session,
    provider: &str,
    model: &str,
    cwd: &Path,
    permission_mode: PermissionMode,
) {
    emit(
        events,
        AgentEvent::Ready {
            session_id: session.id().to_string(),
            provider: provider.to_string(),
            model: model.to_string(),
            cwd: cwd.to_path_buf(),
            permission_mode,
        },
    );
    emit(
        events,
        AgentEvent::SessionChanged { session_id: session.id().to_string(), title: session.meta().title.clone() },
    );
}

/// The warnings of the configuration.
fn warn_setup(events: &EventTx, config: &Config) {
    for n in &config.notices {
        notice(events, Level::Warn, n.clone());
    }
}

/// Puts the model in the place of a name earlier versions made up for its fast option, and says whether it did.
fn take_fast_name(config: &Config, provider: &str, model: &mut String) -> bool {
    let base = config.providers.get(provider).and_then(|c| fast::option_base(c, model)).map(str::to_string);
    let named = base.is_some();
    if let Some(b) = base {
        *model = b;
    }
    named
}

/// The model's effort levels and, when the model has a fast twin, that fast mode is on.
fn announce_model(events: &EventTx, config: &Config, provider: &str, model: &str) {
    if let Some(c) = config.providers.get(provider) {
        let mut c = c.clone();
        setup::fill_levels(provider, &mut c, model);
        let c = &c;
        if let Some(n) = setup::effort_clamp_note(c, model, &config.agent.reasoning) {
            notice(events, Level::Info, n);
        }
        emit(
            events,
            AgentEvent::Effort {
                model: model.to_string(),
                current: setup::effective_effort(c, model, &config.agent.reasoning),
                levels: c.efforts.get(model).cloned().unwrap_or_default(),
            },
        );
        if matches!(fast::twin(model, c.models.iter().map(String::as_str)), Twin::Base(_)) {
            emit(events, AgentEvent::Fast { on: true });
        }
    }
}

/// The interface learns of every change of an MCP server (its lists, a login, a failure).
fn watch_mcp(hub: Arc<nexo_tools::mcp_hub::McpHub>, events: EventTx) {
    tokio::spawn(async move {
        let mut rx = hub.watch();
        emit(&events, AgentEvent::Mcp { servers: hub.info() });
        while rx.changed().await.is_ok() {
            emit(&events, AgentEvent::Mcp { servers: hub.info() });
        }
    });
}

/// After a resume's replay: calls left open are closed, and the context policy's saved state and view are
/// rebuilt, then written again in the background.
async fn settle_replay(st: &mut State, saving: &mut Option<std::thread::JoinHandle<std::io::Result<()>>>) {
    close_open_calls(st);
    if !st.history.is_empty() {
        saved_state::load(st);
        view_now(st, 0).await;
        // a view shown, not sent: the next request finds no cache of it
        st.last_sent.clear();
        // what the replay rebuilt is kept even when this nexo is closed before its first turn ends
        saved_state::save_in_background(st, saving);
    }
}

#[cfg(test)]
mod name_tests {
    use super::*;

    #[test]
    fn the_name_is_set_on_a_new_session_and_a_resumed_one_and_a_blank_one_changes_nothing() {
        let d = tempfile::tempdir().unwrap();
        let (_h, ends) = nexo_core::agent::channels();
        let mut s = Session::create_in(d.path(), Path::new("/p"), "mock", "m1").unwrap();
        s.append(&nexo_core::message::Message::user("one")).unwrap();
        apply_title(&mut s, Some("  api cleanup "), &ends.events);
        assert_eq!(s.meta().title, "api cleanup");
        assert_eq!(Session::open_path(s.path()).unwrap().meta().title, "api cleanup", "it is on the file");
        apply_title(&mut s, None, &ends.events);
        apply_title(&mut s, Some("   "), &ends.events);
        assert_eq!(s.meta().title, "api cleanup");
        let mut again = Session::open_path(s.path()).unwrap();
        apply_title(&mut again, Some("second"), &ends.events);
        assert_eq!(Session::open_path(s.path()).unwrap().meta().title, "second", "a resumed session is renamed");
    }
}
