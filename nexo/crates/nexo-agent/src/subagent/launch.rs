//! Starting a sub-agent, for the `task` tool and the workflow runner alike.

use super::*;

impl SubAgent {
    /// Starts one sub-agent as a job and a task of its own and returns at once with the way to its end. The
    /// `task` tool and the workflow runner both start theirs here, so a sub-agent has the same hooks,
    /// briefing, claims, registry entry and permission questions whoever started it.
    pub(crate) fn exclusive_launches(&self) -> Option<tokio::sync::OwnedRwLockWriteGuard<()>> {
        self.launch_gate.clone().try_write_owned().ok()
    }

    pub(crate) async fn launch(&self, l: Launch<'_>, ctx: &ToolContext) -> Result<Started, String> {
        let guard = self.launch_gate.clone().try_read_owned().map_err(|_| "ultracode plan in progress".to_string())?;
        self.launch_inner(l, ctx, None, Some(guard), None).await
    }

    // Only the executor calls this while holding exclusive_launches for its entire turn.
    pub(crate) async fn launch_approved(
        &self,
        guard: std::sync::Arc<tokio::sync::OwnedRwLockWriteGuard<()>>,
        l: Launch<'_>,
        ctx: &ToolContext,
        permissions: &crate::ask::PlanCell,
        approved_mode: nexo_core::PermissionMode,
        permit: crate::turn::approval::InternalTaskPermit,
    ) -> Result<Started, String> {
        let args = json!({"agent": l.agent, "prompt": l.prompt, "provider": l.provider, "model": l.model, "start_clean": l.start_clean});
        self.launch_inner(l, ctx, Some((permissions, approved_mode, permit, &args)), None, Some(guard)).await
    }

    async fn launch_inner(
        &self,
        l: Launch<'_>,
        ctx: &ToolContext,
        approved: Option<(
            &crate::ask::PlanCell,
            nexo_core::PermissionMode,
            crate::turn::approval::InternalTaskPermit,
            &Value,
        )>,
        active_guard: Option<tokio::sync::OwnedRwLockReadGuard<()>>,
        exclusive_guard: Option<std::sync::Arc<tokio::sync::OwnedRwLockWriteGuard<()>>>,
    ) -> Result<Started, String> {
        let snapshot_check = approved.as_ref().map(|(_, _, permit, _)| permit.snapshot_check());
        let approved_check = approved.as_ref().map(|(p, mode, _, _)| (*p, *mode));
        // a run in the background belongs to the session once its job is registered: a stop of the turn (Esc, or
        // Enter on a queued request) does not undo it, while one the call waits for ends with the call
        let background = l.background;
        let mut registered = false;
        let check = |registered: bool| -> Result<(), String> {
            if ctx.cancel.is_cancelled() && !(registered && background) {
                return Err("cancelled".into());
            }
            if let Some((permissions, mode)) = approved_check {
                let current = permissions.lock().unwrap_or_else(|e| e.into_inner()).mode;
                if current.reads_only() || (mode == nexo_core::PermissionMode::Auto && current != mode) {
                    return Err("permission mode changed".into());
                }
            }
            Ok(())
        };
        check(registered)?;
        let Launch {
            agent: name,
            prompt,
            skill,
            skill_arguments,
            provider,
            model,
            effort,
            description,
            title,
            background: asked,
            detachable,
            start_clean,
            bound_node,
        } = l;
        let Some(profile) = self.profiles.iter().find(|p| p.name == name).cloned() else {
            // the text of `task` in a request holds the start of each description: here they are whole, so
            // the next call can name the right kind
            let kinds: Vec<String> = self
                .profiles
                .iter()
                .map(|p| match p.description.trim() {
                    "" => format!("- {}", p.name),
                    d => format!("- {}: {d}", p.name),
                })
                .collect();
            return Err(format!("no sub-agent `{name}`; there are:\n{}", kinds.join("\n")));
        };
        if self.lead && profile.name == LEAD {
            return Err(
                "a lead cannot start another lead: split the work among workers (`general`, `explore`) yourself".into(),
            );
        }
        // Apply `[agent] explore_model` for read-only `explore` runs when neither the caller nor
        // the profile picked an explicit provider/model. Format: `"model"` or `"provider/model"`.
        let (provider_arg, model_arg) = match (provider, model) {
            (None, None) if profile.model.is_none() && profile.name == "explore" => {
                match self.explore_model.as_deref() {
                    Some(spec) => {
                        if let Some((p, m)) = spec.split_once('/') {
                            if self.providers.keys().any(|k| k.eq_ignore_ascii_case(p)) {
                                (Some(p), Some(m))
                            } else {
                                (None, Some(spec))
                            }
                        } else {
                            (None, Some(spec))
                        }
                    }
                    None => (None, None),
                }
            }
            other => other,
        };
        let provider = match provider_arg {
            None => None,
            Some(p) => match self.providers.get_key_value(p).or_else(|| {
                let mut matches = self.providers.iter().filter(|(n, _)| n.eq_ignore_ascii_case(p));
                let first = matches.next();
                if matches.next().is_some() {
                    None
                } else {
                    first
                }
            }) {
                Some((n, c)) => Some((n.clone(), c.clone())),
                None => {
                    let names: Vec<&str> = self.providers.keys().map(String::as_str).collect();
                    let set_up = if names.is_empty() { "none".to_string() } else { names.join(", ") };
                    return Err(format!("no provider `{p}` is set up; there are: {set_up}"));
                }
            },
        };
        let catalog = nexo_providers::modellist::Snapshot::load();
        let model = model_arg.map(str::to_string);
        // a model only another provider lists runs there, when no provider was named
        let provider = match (provider, &model) {
            (None, Some(m)) => {
                let (main_provider, main_cfg, _) = self.target.get();
                match provider_of_with(m, (&main_provider, &main_cfg), &self.providers, &catalog) {
                    Ok(None) => None,
                    Ok(Some(n)) => self.providers.get_key_value(n).map(|(n, c)| (n.clone(), c.clone())),
                    Err(on) => return Err(format!("model {m} is set up on: {}; pass provider", on.join(", "))),
                }
            }
            (p, _) => p,
        };
        // Never send an invented model to a configured endpoint. A trusted profile may
        // explicitly name its own model even when the provider has no model list.
        let (main, cfg, current) = self.target.get();
        let (endpoint, cfg) = provider.as_ref().map_or((main.as_str(), &cfg), |(n, c)| (n.as_str(), c));
        let model = if let Some(m) = model {
            // `NAME-fast` of the ChatGPT subscription is the model NAME with the fast option: the run sets it
            let base = nexo_core::fast::option_base(cfg, &m);
            let wanted = base.unwrap_or(&m);
            let preset = cfg.login.as_deref() != Some("codex") || !catalog.has_list(endpoint, cfg);
            let known = listed(cfg)
                .filter(|_| preset)
                .chain(catalog.ids(endpoint, cfg).iter().map(String::as_str))
                .chain((endpoint == main && preset).then_some(current.as_str()))
                .chain(
                    (endpoint == main && preset)
                        .then_some(profile.model.as_deref())
                        .flatten()
                        .filter(|_| !profile.soft_model),
                )
                .find(|n| n.eq_ignore_ascii_case(wanted));
            let known = known.ok_or_else(|| format!("model `{m}` is not configured for `{endpoint}`"))?;
            Some(if base.is_some() { format!("{known}-fast") } else { known.to_owned() })
        } else if endpoint != main {
            Some(
                (cfg.login.as_deref() != Some("codex") || !catalog.has_list(endpoint, cfg))
                    .then_some(cfg.default_model.as_ref())
                    .flatten()
                    .as_ref()
                    .copied()
                    .or_else(|| {
                        (cfg.login.as_deref() != Some("codex") || !catalog.has_list(endpoint, cfg))
                            .then(|| cfg.models.first())
                            .flatten()
                    })
                    .or(catalog.ids(endpoint, cfg).first())
                    .ok_or_else(|| format!("no worker model configured for `{endpoint}`"))?
                    .clone(),
            )
        } else {
            None
        };
        if let Some(value) = effort {
            let m = model
                .as_deref()
                .or_else(|| {
                    profile.model.as_deref().filter(|m| !profile.soft_model || cfg.models.iter().any(|id| id == *m))
                })
                .unwrap_or(&current);
            let m = nexo_core::fast::option_base(cfg, m).unwrap_or(m);
            let mut checked = cfg.clone();
            nexo_providers::efforts::resolve(cfg, m, catalog.detail(endpoint, cfg, m).as_ref())
                .install(&mut checked, m);
            nexo_providers::efforts::check_choice(&checked, m, value).map_err(|e| format!("`effort`: {e}"))?;
        }
        // Register before SubagentStart hooks, briefing, or worktree setup. If any
        // preparation fails, dropping the handle ends the registered job.
        let label = description.unwrap_or(prompt);
        let label: String = label.lines().next().unwrap_or("").chars().take(80).collect();
        // Serialize mode changes with the job registration itself. CancellationToken
        // has no shared lock with its cancel() operation: cancellation can still race
        // this registration; the executor must kill a newly registered job afterward.
        let mut workers = if self.lead { Some(self.lead_workers.lock().await) } else { None };
        if let Some(ids) = workers.as_mut() {
            ids.retain(|id| ctx.jobs.get(*id).is_some_and(|j| j.status.running()));
            if ids.len() >= LEAD_WORKERS {
                return Err(format!(
                    "{} workers are running: at most {LEAD_WORKERS} at once. Wait for one to end \
                     (jobs {{\"action\": \"output\", \"id\": N, \"wait\": 60}}) and start this one then",
                    ids.len()
                ));
            }
        }
        let job = if let Some((_, _, permit, args)) = approved {
            permit.register(args, ctx, label.clone()).await?
        } else {
            if ctx.cancel.is_cancelled() {
                return Err("cancelled".into());
            }
            ctx.jobs.start(JobKind::Agent, label.clone())
        };
        if let Some(ids) = workers.as_mut() {
            ids.push(job.id());
        }
        drop(workers);
        registered = true;
        check(registered)?;
        if let Some(snapshot) = &snapshot_check {
            snapshot.check_snapshot(ctx).await?;
        }
        let host = self.host.get().cloned();
        // SubagentStart hooks: what they print is added to the task
        let prompt_owned = {
            let o = crate::hooks::run(
                &self.hooks,
                "subagent_start",
                Some(&profile.name),
                &json!({"agent_type": profile.name, "prompt": prompt}),
                &ctx.cwd,
                &ctx.session_id,
            )
            .await;
            for f in &o.failures {
                ctx.report(f.clone());
            }
            let base = if start_clean || o.context.is_empty() {
                prompt.to_string()
            } else {
                format!("{prompt}\n\n{}", o.context.join("\n\n"))
            };
            if let Some((proj, nid)) = bound_node {
                let store = nexo_core::projects::ProjectStore::open_default();
                if let Some(pkg) = nexo_core::projects::worker_node_package(
                    &store,
                    proj,
                    nid,
                    nexo_core::projects::digest::WORKER_PACKAGE_TOKENS,
                ) {
                    format!("{pkg}\n\n{base}")
                } else {
                    base
                }
            } else {
                base
            }
        };
        check(registered)?;
        if let Some(snapshot) = &snapshot_check {
            snapshot.check_snapshot(ctx).await?;
        }
        // what names the run in the claims is the person's or model's own words, before the hooks add to them
        let own_words = description.unwrap_or(prompt);
        let prompt = prompt_owned.as_str();
        // the briefing is made by the started job, not by the call: on a long session it takes a while, and a
        // batch of background starts would hold the turn (and the person's Esc or queued request) that long
        let brief_with =
            host.clone().filter(|_| !start_clean && self.brief.tokens > 0).map(|h| (h, self.brief.clone()));
        // where this run's lane is named once it has one, for the `task` tool of a lead
        let own_lane: Arc<OnceLock<String>> = Default::default();
        let mut run = Run {
            client: self.client.clone(),
            target: self.target.clone(),
            provider,
            model,
            effort: effort.map(str::to_owned),
            checkout: None,
            skill: skill.map(|s| (s.to_owned(), skill_arguments.unwrap_or("").to_owned())),
            tools: self.tools_for_launch(&profile, start_clean, &own_lane),
            profile,
            host,
            claims: ctx.claims.clone(),
            id: String::new(),
            sub: None,
            context: self.context.clone(),
            max_tokens: self.max_tokens,
            report_tokens: self.report_tokens,
            label: own_words.lines().next().unwrap_or("").chars().take(60).collect(),
            bound_node: None,
            lease: None,
            lane: None,
        };
        let writes = self.can_write(&run.profile);
        // an isolated one works in a worktree of its own, on its own branch
        let isolated = if writes && run.profile.isolation {
            let (cwd, setup) = (ctx.cwd.clone(), self.worktree_setup.clone());
            let name = format!("agent-{}-{}", run.profile.name, nexo_core::worktree::random_name());
            match tokio::task::spawn_blocking(move || nexo_core::worktree::create(&cwd, Some(&name), &setup)).await {
                Ok(Ok(wt)) => Some(wt),
                Ok(Err(e)) => return Err(format!("could not make the sub-agent a worktree: {e}")),
                Err(e) => return Err(format!("could not make the sub-agent a worktree: {e}")),
            }
        } else {
            None
        };
        let phase_check = match check(registered) {
            Ok(()) => match &snapshot_check {
                Some(snapshot) => snapshot.check_snapshot(ctx).await,
                None => Ok(()),
            },
            Err(e) => Err(e),
        };
        if let Err(e) = phase_check {
            if let Some(wt) = isolated {
                let _ = tokio::task::spawn_blocking(move || worktree_note(&wt)).await;
            }
            return Err(e);
        }
        let mut ictx = ctx.clone();
        if let Some(wt) = &isolated {
            // The checkout containing the launch directory, not necessarily git's main checkout.
            run.checkout = Some(ctx.cwd.ancestors().find(|a| a.join(".git").exists()).unwrap_or(&ctx.cwd).to_owned());
            ictx.cwd = wt.path.clone();
        }
        let id = job.id();
        // this run's own id: the provider's call id can come again in a later turn
        run.id = format!("{}#{id}", ctx.call_id);
        let run_id = run.id.clone();
        if let Some((proj, nid)) = bound_node {
            let recorded = Arc::new(std::sync::Mutex::new(None::<nexo_core::projects::NodeReport>));
            let store = nexo_core::projects::ProjectStore::open_default();
            // A node of a work run is claimed under a lease: a done node is refused with its evidence, and
            // only the holder of the token may report. Any other project keeps the plain claim.
            let in_work_run = store.load(proj).map(|p| p.work.is_some()).unwrap_or(false);
            let mut report_tool = crate::project_tool::NodeReportTool::new(
                proj.to_string(),
                nid.to_string(),
                format!("agent:{run_id}"),
                recorded.clone(),
            );
            if in_work_run {
                match nexo_core::projects::work::claim(&store, proj, nid, &run_id) {
                    Ok(lease) => {
                        report_tool = report_tool.with_lease(lease.token.clone());
                        let _ = nexo_core::projects::work::set_job(&store, proj, nid, Some(id));
                        run.lease = Some(lease.token);
                    }
                    Err(e) => {
                        if let Some(wt) = isolated {
                            let _ = tokio::task::spawn_blocking(move || worktree_note(&wt)).await;
                        }
                        return Err(format!("node {proj}/{nid} was not claimed: {e}"));
                    }
                }
            } else {
                let _ = store.claim_node_working(proj, nid, &run_id, &run.label);
            }
            run.tools.add(Arc::new(report_tool));
            run.bound_node = Some((proj.to_string(), nid.to_string(), recorded));
        }
        let subs = ctx.jobs.subs();
        let sub = match title {
            Some(t) => subs.begin_titled(&run_id, &run.profile.name, t, prompt, asked),
            None => subs.begin(&run_id, &run.profile.name, prompt, asked),
        };
        let meter = sub.meter();
        run.sub = Some(sub);
        // Where it starts from, taken now and not by the started job: the conversation as it stands at this call
        // is all of it the sub-agent may ever read, and its lane lies beside the session that holds it.
        let origin = match &run.host {
            Some(h) => h.origin().await,
            None => None,
        };
        if let Some((session, path)) = origin.as_ref().and_then(|o| o.session.as_ref()) {
            let head = crate::session::lane::LaneHead {
                id: String::new(),
                parent: session.clone(),
                parent_path: path.clone(),
                seq_ceiling: origin.as_ref().map_or(0, |o| o.history.len()),
                by: self.own_lane.get().cloned(),
                run: run_id.clone(),
                profile: run.profile.name.clone(),
                provider: String::new(),
                model: String::new(),
                spawned: String::new(),
            };
            match crate::session::lane::Lane::start(path, head) {
                Ok(lane) => {
                    let _ = own_lane.set(lane.id().to_string());
                    run.lane = Some(Arc::new(lane));
                }
                // a run never fails for its lane
                Err(e) => tracing::warn!("sub-agent {run_id} keeps no lane beside {}: {e}", path.display()),
            }
        }
        // the agent that started it is told the lane's name when it can read it: it is offered `recall`
        let told = origin.as_ref().is_some_and(|o| o.recall);
        let lane = run.lane.as_ref().filter(|_| told).map(|l| l.id().to_string());
        // a clean start is given no conversation, so none to read either
        let parent = origin.filter(|_| !start_clean).map(|o| o.history);
        let (hooks, agent_name) = (self.hooks.clone(), run.profile.name.clone());
        let (main_cwd, session_id, call_id) = (ctx.cwd.clone(), ctx.session_id.clone(), ctx.call_id.clone());
        let mut jctx = ictx;
        jctx.cancel = job.cancel();
        let (sub_provider, sub_cfg, sub_model) = match &run.provider {
            Some((name, cfg)) => (name.clone(), cfg.clone(), run.model.clone().unwrap_or_else(|| run.target.model())),
            None => {
                let (p, c, m) = run.target.get();
                (p, c, run.model.clone().unwrap_or(m))
            }
        };
        jctx.vision = nexo_providers::supports_tool_images(&sub_cfg, &sub_model)
            && nexo_providers::model_supports_vision(&sub_provider, &sub_cfg, &sub_model).unwrap_or(true);
        // lines go to the call's progress only while this call waits; the sender is held weakly so the
        // call's own end closes the channel
        let progress = if asked || !detachable { None } else { ctx.progress.as_ref().map(|p| p.downgrade()) };
        jctx.progress = None;
        let attached = Arc::new(AtomicBool::new(!asked));
        let detach = ctx.detach.clone();
        // one asked to run in the background is one from the start: its questions stay open on Esc
        if let (Some(d), true) = (&detach, detachable) {
            d.begin(&run_id, asked);
        }
        let ended_id = run_id.clone();
        let prompt = prompt.to_string();
        let (tx, rx) = tokio::sync::oneshot::channel::<Ended>();
        let flag = attached.clone();
        tokio::spawn(async move {
            // Keep the launch gate until the runner and its cleanup have finished.
            let _active_guard = active_guard;
            let _exclusive_guard = exclusive_guard;
            let job = Arc::new(job);
            let say = {
                let job = job.clone();
                let call_id = call_id.clone();
                move |l: String| {
                    job.line(&l);
                    if flag.load(Ordering::Relaxed) {
                        if let Some(p) = progress.as_ref().and_then(|p| p.upgrade()) {
                            let _ = p.send(nexo_core::tool::ToolProgress { call_id: call_id.clone(), line: l });
                        }
                    }
                }
            };
            // a stop does not wait for the briefing: its work off the runtime cannot be cut short, only left
            let briefing = match brief_with {
                Some((h, cfg)) => tokio::select! {
                    biased;
                    _ = jctx.cancel.cancelled() => None,
                    b = async {
                        let (history, version) = h.history_versioned().await;
                        brief::build_versioned(&prompt, &history, version, &main_cwd, &cfg).await
                    } => b,
                },
                None => None,
            };
            if let Some(b) = &briefing {
                say(b.line());
            }
            let res = {
                // Only go can claim files. Release them before the job handle drops, even on panic or task abort.
                let _release = Release { claims: run.claims.clone(), owner: run.id.clone() };
                run.go(&prompt, briefing.as_ref(), parent, &jctx, &say).await
            };
            // its lane is closed, and flushed off the runtime, before anyone hears that it ended
            let kept = match run.lane.clone() {
                Some(l) => {
                    let end = match &res {
                        Ok(_) => crate::session::lane::LaneEnd::Ok,
                        Err(_) if jctx.cancel.is_cancelled() => crate::session::lane::LaneEnd::Cancelled,
                        Err(_) => crate::session::lane::LaneEnd::Error,
                    };
                    let closed = tokio::task::spawn_blocking(move || l.close(end).map(|n| (l.id().to_string(), n)));
                    closed.await.ok().flatten().filter(|_| told)
                }
                None => None,
            };
            let unread = run.sub.as_ref().map_or(0, |s| {
                s.end(match &res {
                    Ok(_) => SubState::Ok,
                    Err(_) if jctx.cancel.is_cancelled() => SubState::Killed,
                    Err(_) => SubState::Failed,
                })
            });
            // an isolated one is finished here, also when it was stopped: no worktree is left behind
            let tail = match isolated {
                Some(wt) => tokio::task::spawn_blocking(move || worktree_note(&wt)).await.unwrap_or_default(),
                None => String::new(),
            };
            let lane_note = kept.map_or_else(String::new, |(id, n)| lane_note(&id, n));
            let tail = format!("{tail}{}{lane_note}", unread_note(unread));
            if let Ok(report) = &res {
                for f in stop_hooks(&hooks, &main_cwd, &session_id, &agent_name, report).await {
                    say(f);
                }
            }
            // from here on the call cannot let go of it: the report goes to the one that is still waiting
            if let Some(d) = &detach {
                d.end(&ended_id);
            }
            drop(say);
            let Ok(job) = Arc::try_unwrap(job) else { return };
            let ended = match res {
                Ok(report) => {
                    let full = format!("{report}{tail}");
                    job.line("--- report ---");
                    job.text(&full);
                    job.set_report(&full);
                    job.finish(true, "reported");
                    Ended::Report(full)
                }
                // Drop publishes the requested outcome.
                Err(e) if jctx.cancel.is_cancelled() => {
                    drop(job);
                    Ended::Stopped(e, tail)
                }
                Err(e) => {
                    job.line(&e);
                    job.set_report(&format!("failed: {e}{tail}"));
                    job.finish(false, "failed");
                    Ended::Failed(e, tail)
                }
            };
            let _ = tx.send(ended);
        });
        Ok(Started { id, label, run_id, rx, attached, meter, lane })
    }
}
