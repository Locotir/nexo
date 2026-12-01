use super::*;

#[async_trait]
impl Tool for SubAgent {
    fn name(&self) -> &str {
        "task"
    }

    fn spec(&self) -> ToolSpec {
        // a lead's own `task` does not offer `lead`: it cannot start another
        let offered: Vec<&Profile> = self.profiles.iter().filter(|p| !(self.lead && p.name == LEAD)).collect();
        let kinds: Vec<String> =
            offered.iter().map(|p| format!("`{}`: {}", p.name, p.description.trim_end_matches('.'))).collect();
        let names: Vec<&str> = offered.iter().map(|p| p.name.as_str()).collect();
        let together = if self.parallel {
            "Several task calls in one message run at the same time, also ones that change files: give \
             each its own files, as a file one of them is changing is closed to the others until it ends."
        } else {
            "Several task calls in one message run at the same time when none of them can change files; \
             ones that can run one after another."
        };
        let (main_provider, _, _) = self.target.get();
        let mut params = json!({
            "type": "object",
            "properties": {
                "description": {"type": "string", "description": "Three to six words describing the task."},
                "prompt": {"type": "string", "description": "The task, with what the sub-agent needs to know. It does not see this conversation; nexo hands it the passages of it that bear on the task (files read, failing commands, the person's constraints), so name the files and symbols involved rather than pasting them. A non-empty prompt is required."},
                "skill": {"type": "string", "description": "Skill to load privately inside the worker by name."},
                "skill_arguments": {"type": "string", "description": "Arguments for the worker skill."},
                "agent": {"type": "string", "enum": names, "description": "The kind of sub-agent."},
                "background": {"type": "boolean", "description": "Run it as a background job and go on at once."},
                "start_clean": {"type": "boolean", "description": "No briefing, hook context or shared-memory tools; profile and project tools remain."},
                "effort": {"type": "string", "enum": ["off", "minimal", "low", "medium", "high", "xhigh", "max"], "description": "Reasoning level for this run, overriding its model default; unsupported levels use the nearest configured level. This is a request, not proof of provider-side reasoning."},
                "model": {"type": "string", "description": "Model for this worker. Choose for the task only from known configured options and within applicable policies; do not invent a model catalogue. Respect the person's explicit choice. Omit to use the configured default or profile."}
            },
            "required": ["prompt"]
        });
        // expose project/node_id only while at least one detached project is mounted on this session,
        // matching `project_board`/`project_knowledge` gating so unmounted sessions pay zero schema tokens
        if !self.mounted_projects.lock().unwrap_or_else(|e| e.into_inner()).is_empty() {
            params["properties"]["project"] = json!({"type": "string", "description": "Optional mounted project slug when binding this worker to a DAG node (inferred automatically when one project is mounted)."});
            params["properties"]["node_id"] = json!({"type": "string", "description": "Optional project DAG node ID to bind this worker to: tracks live progress, hydrates surgical node context, and enforces `node_report` on exit."});
        }
        // expose provider only when there is another to go to; its name is checked when the call runs, and a
        // wrong one is answered with the names there are: the list is not paid for in every request
        if self.providers.keys().any(|n| *n != main_provider) {
            params["properties"]["provider"] = json!({"type": "string", "description": "Configured provider for this worker, by name. Respect the person's explicit choice and applicable policies; do not change providers arbitrarily or invent provider names. Omit to retain the default or profile provider."});
        }
        ToolSpec {
            name: "task".into(),
            description: format!(
                "Hand a self-contained piece of work to a sub-agent that works on its own and answers with a \
                 short report; only the report enters the conversation. {} With `background: true` a sub-agent that changes nothing runs as a job while you go on (one \
                 that can change files runs in the foreground): you are told when it \
                 ends and read its report with the `jobs` tool. Kinds ({DEFAULT} when not given): {}.",
                together,
                kinds.join("; ")
            ),
            parameters: params,
        }
    }

    fn compact(&self) -> Option<Compact<'_>> {
        Some(Compact {
            description: &self.short,
            params: &[
                ("skill", "Load by name in worker"),
                ("start_clean", "No briefing, hooks or shared memory"),
                ("effort", "Reasoning level"),
                ("model", "Configured; honor policy and user"),
                ("provider", "Configured; honor user"),
                ("project", "Mounted project slug for node_id"),
                ("node_id", "Bind worker to project DAG node"),
            ],
        })
    }

    /// Seldom called, so the short text goes out in every window, whatever kinds the person has: the full
    /// text describes each kind whole, thousands of characters in every request once there are a dozen.
    fn rare(&self) -> bool {
        true
    }

    fn kind(&self) -> ToolKind {
        ToolKind::Search
    }

    /// A sub-agent that can change files runs on its own, as a write: two at once could edit the same
    /// file and lose a change. Read-only ones still run side by side, and with `parallel` every kind
    /// does, each file held by the first one that changes it.
    fn call_kind(&self, args: &Value) -> ToolKind {
        let name = args.get("agent").and_then(Value::as_str).filter(|a| !a.is_empty()).unwrap_or(DEFAULT);
        self.kind_of(name)
    }

    fn handles_cancel(&self) -> bool {
        true
    }

    fn summary(&self, args: &Value) -> String {
        let d = args.get("description").or_else(|| args.get("prompt")).and_then(Value::as_str).unwrap_or("");
        let d: String = d.chars().take(60).collect();
        let agent = args.get("agent").and_then(Value::as_str).filter(|a| *a != DEFAULT);
        let bg = args.get("background").and_then(Value::as_bool).unwrap_or(false);
        let mut tag = String::new();
        if let Some(a) = agent {
            tag.push_str(&format!(" [{a}]"));
        }
        let on = |k: &str| args.get(k).and_then(Value::as_str).map(str::trim).filter(|s| !s.is_empty());
        match (on("provider"), on("model")) {
            (Some(p), Some(m)) => tag.push_str(&format!(" [{p}/{m}]")),
            (Some(p), None) => tag.push_str(&format!(" [{p}]")),
            (None, Some(m)) => tag.push_str(&format!(" [{m}]")),
            (None, None) => {}
        }
        if bg {
            tag.push_str(" (background)");
        }
        format!("task{tag}: {d}")
    }

    async fn run(&self, args: Value, ctx: &ToolContext) -> ToolOutput {
        let Some(prompt) = args.get("prompt").and_then(Value::as_str).filter(|p| !p.trim().is_empty()) else {
            return ToolOutput::error("`prompt` is required: the task for the sub-agent");
        };
        let name = args.get("agent").and_then(Value::as_str).filter(|a| !a.is_empty()).unwrap_or(DEFAULT);
        let asked_for = |k: &str| args.get(k).and_then(Value::as_str).map(str::trim).filter(|s| !s.is_empty());
        let asked = matches!(args.get("background"), Some(Value::Bool(true)))
            || args.get("background").and_then(Value::as_str).is_some_and(|s| s.eq_ignore_ascii_case("true"));
        let start_clean = match args.get("start_clean") {
            None => false,
            Some(Value::Bool(value)) => *value,
            Some(_) => return ToolOutput::error("`start_clean` must be a boolean"),
        };
        let effort = match args.get("effort") {
            None => None,
            Some(Value::String(s)) if nexo_core::provider::LEVEL_ORDER.contains(&s.as_str()) => Some(s.as_str()),
            Some(_) => return ToolOutput::error("`effort` must be off, minimal, low, medium, high, xhigh or max"),
        };
        for key in ["skill", "skill_arguments"] {
            if args.get(key).is_some_and(|v| !v.is_string()) {
                return ToolOutput::error(format!("`{key}` must be a string"));
            }
        }
        if asked_for("skill").is_some_and(|s| s.len() > 256)
            || args["skill_arguments"].as_str().is_some_and(|s| s.len() > 16 * 1024)
        {
            return ToolOutput::error("worker skill name (256 bytes) or arguments (16 KiB) too long");
        }
        if args.get("skill").is_some() && asked_for("skill").is_none() {
            return ToolOutput::error("`skill` must not be empty");
        }
        if args.get("skill_arguments").is_some() && asked_for("skill").is_none() {
            return ToolOutput::error("`skill_arguments` requires `skill`");
        }
        let bound_owned: Option<(String, String)> = match (asked_for("project"), asked_for("node_id")) {
            (proj, Some(nid)) => {
                let resolved = match proj {
                    Some(p) => match nexo_core::projects::normalize_slug(p) {
                        Ok(s) => s,
                        Err(e) => return ToolOutput::error(e),
                    },
                    None => {
                        let mounted = self.mounted_projects.lock().unwrap_or_else(|e| e.into_inner()).clone();
                        match mounted.as_slice() {
                            [only] => only.clone(),
                            [] => return ToolOutput::error("`node_id` requires `project` or one mounted project"),
                            many => {
                                return ToolOutput::error(format!(
                                    "multiple projects mounted ({}); specify `project` with `node_id`",
                                    many.join(", ")
                                ))
                            }
                        }
                    }
                };
                let store = nexo_core::projects::ProjectStore::open_default();
                match store.load(&resolved) {
                    Ok(p) if p.node(nid).is_some() => Some((resolved, nid.to_string())),
                    Ok(_) => return ToolOutput::error(format!("node `{nid}` not found in project `{resolved}`")),
                    Err(e) => return ToolOutput::error(e),
                }
            }
            (Some(_), None) => return ToolOutput::error("`project` requires `node_id`"),
            (None, None) => None,
        };
        let launch = Launch {
            agent: name,
            prompt,
            skill: asked_for("skill"),
            skill_arguments: args.get("skill_arguments").and_then(Value::as_str),
            provider: asked_for("provider"),
            model: asked_for("model"),
            effort,
            description: args.get("description").and_then(Value::as_str),
            title: None,
            background: asked,
            detachable: true,
            start_clean,
            bound_node: bound_owned.as_ref().map(|(p, n)| (p.as_str(), n.as_str())),
        };
        let Started { id, label, run_id, rx, attached, inline, .. } = match self.launch(launch, ctx).await {
            Ok(s) => s,
            Err(why) => return ToolOutput::error(why),
        };
        let mut rx = rx;
        if asked && !inline {
            return ToolOutput::ok(format!(
                "Started sub-agent job {id} ({name}): \"{label}\". It works while you go on; you will be told when it \
                 ends. Its report is the job's output: jobs {{\"action\": \"output\", \"id\": {id}}} (add \"wait\" to \
                 wait for it), stop it with {{\"action\": \"kill\", \"id\": {id}}}."
            ));
        }
        if asked {
            return ToolOutput::ok(format!(
                "Started sub-agent job {id} ({name}): \"{label}\". It works while you go on; you will be told when it \
                 ends, with its report. Stop it with the jobs tool: {{\"action\": \"kill\", \"id\": {id}}}."
            ));
        }
        let gone = async {
            match &ctx.detach {
                Some(d) => d.wait().await,
                None => std::future::pending::<nexo_core::jobs::DetachWhy>().await,
            }
        };
        let ended = tokio::select! {
            biased;
            r = &mut rx => r,
            _ = ctx.cancel.cancelled() => {
                // Esc: stop it and give its cleanup (the worktree, the hooks) a few seconds
                ctx.jobs.kill(id);
                match tokio::time::timeout(CLEANUP, &mut rx).await {
                    Ok(r) => r,
                    Err(_) => return ToolOutput::error("interrupted by the person"),
                }
            }
            why = gone => {
                if ctx.detach.as_ref().is_some_and(|d| d.to_background(&run_id)) {
                    attached.store(false, Ordering::Relaxed);
                    ctx.jobs.subs().to_background(&run_id);
                    return ToolOutput::ok(why.text(id));
                }
                // it ended in the same moment: this call is the one that gives the model its report
                (&mut rx).await
            }
        };
        // the model has the outcome in this tool result: no ended note for it
        ctx.jobs.tell(id);
        match ended {
            Ok(Ended::Report(r)) => ToolOutput::ok(r),
            Ok(Ended::Failed(e, tail)) => ToolOutput::error(format!("{e}{tail}")),
            Ok(Ended::Stopped(e, tail)) if ctx.cancel.is_cancelled() => {
                ToolOutput::error(format!("interrupted by the person ({e}){tail}"))
            }
            Ok(Ended::Stopped(e, tail)) => ToolOutput::error(format!("the sub-agent was stopped ({e}){tail}")),
            Err(_) => ToolOutput::error("the sub-agent ended without a report"),
        }
    }
}
