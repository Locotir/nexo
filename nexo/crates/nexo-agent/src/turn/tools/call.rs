//! One tool call: its permission result, its run, and its line in the audit log.

use super::*;

/// One call: its permission result, its run, and its line in the audit log.
#[allow(clippy::too_many_arguments)]
pub(super) async fn run_one(
    state: &Shared,
    events: &EventTx,
    tools: &ToolSet,
    cwd: &Path,
    session_id: &str,
    id: &str,
    name: &str,
    args: &Value,
    verdict: &Verdict,
    why: Why,
    cancel: &CancellationToken,
) -> (Part, bool) {
    let t0 = Instant::now();
    let done = run_call(state, events, tools, cwd, session_id, id, name, args, verdict, cancel).await;
    if let Part::ToolResult { is_error, .. } = &done.0 {
        let mut st = state.lock().await;
        if st.config.agent.time_report && matches!(verdict, Verdict::Run) {
            let nonzero = matches!(
                st.session.outputs().get(id).map(|o| &o.display),
                Some(ToolDisplay::Shell { exit_code: Some(c), .. }) if *c != 0
            );
            let waiting = (name == "jobs" && args.get("wait").and_then(Value::as_u64).is_some_and(|w| w > 0))
                || (name == "bash" && args.get("wait_until").is_some());
            let summary = super::time_report::label(name, args);
            let key = super::time_report::call_key(name, args);
            let failed = *is_error || nonzero;
            st.time.record(name, &summary, key, t0.elapsed(), failed, waiting);
            if !failed && tools.get(name).is_some_and(|t| t.call_kind(args) == ToolKind::Write) {
                st.time.edit(&super::goal::written_paths(args));
            }
        }
    }
    let audit = state.lock().await.audit.clone();
    if let Some(audit) = audit {
        let (provider, model, exit_code) = {
            let st = state.lock().await;
            let (p, _, m) = st.target.get();
            let exit = match st.session.outputs().get(id).map(|o| &o.display) {
                Some(ToolDisplay::Shell { exit_code, .. }) => *exit_code,
                _ => None,
            };
            (p.to_string(), m.to_string(), exit)
        };
        let is_error = matches!(&done.0, Part::ToolResult { is_error: true, .. });
        let status = if matches!(verdict, Verdict::Run) {
            if is_error {
                "error"
            } else {
                "ok"
            }
        } else {
            "denied"
        };
        let summary = summary_of(tools, name, args);
        audit.tool(ToolRecord {
            session: session_id,
            cwd,
            provider: &provider,
            model: &model,
            tool: name,
            args,
            summary: &summary,
            why,
            status,
            exit_code,
            duration_ms: t0.elapsed().as_millis() as u64,
        });
    }
    done
}

#[allow(clippy::too_many_arguments)]
pub(super) async fn run_call(
    state: &Shared,
    events: &EventTx,
    tools: &ToolSet,
    cwd: &Path,
    session_id: &str,
    id: &str,
    name: &str,
    args: &Value,
    verdict: &Verdict,
    cancel: &CancellationToken,
) -> (Part, bool) {
    let result = |out: &ToolOutput| {
        let mut content =
            vec![Part::text(if out.content.is_empty() { "(no output)".to_string() } else { out.content.clone() })];
        content.extend(out.images.iter().cloned().map(|source| Part::Image { source }));
        Part::ToolResult { call_id: id.to_string(), name: Some(name.to_string()), content, is_error: out.is_error }
    };
    let output = match verdict {
        Verdict::Denied(reason) => ToolOutput::error(format!("Permission denied: {reason}")),
        Verdict::Blocked(why) => ToolOutput::error(format!("Blocked by a hook: {why}")),
        Verdict::Run => {
            let tool = tools.get(name).cloned();
            let Some(tool) = tool else {
                let out = ToolOutput::error(format!("unknown tool `{name}`"));
                emit(events, AgentEvent::ToolDone { id: id.into(), output: out.clone(), elapsed_ms: 0 });
                return (result(&out), false);
            };
            // an MCP tool a skill binds is not there until that skill is loaded
            if let Some(skill) = tools.locked_by(name, &state.lock().await.unlocked) {
                let out = ToolOutput::error(format!("`{name}` is not available yet: load skill {skill} first"));
                emit(events, AgentEvent::ToolDone { id: id.into(), output: out.clone(), elapsed_ms: 0 });
                return (result(&out), false);
            }
            // a file a running sub-agent is changing is its own until it ends
            if tool.kind() == ToolKind::Write {
                let claims = state.lock().await.claims.clone();
                for p in nexo_core::tool::call_paths(args) {
                    if let Some(label) = claims.holder(&nexo_core::claims::plain_path(&p, cwd)) {
                        let out = ToolOutput::error(format!(
                            "`{p}` is being changed by a sub-agent that is still running ({label}); leave it to that \
                             one until it ends, or stop it with the `jobs` tool"
                        ));
                        emit(events, AgentEvent::ToolDone { id: id.into(), output: out.clone(), elapsed_ms: 0 });
                        return (result(&out), false);
                    }
                }
            }
            // what a file looked like before the agent writes it, for a rewind
            if tool.kind() == ToolKind::Write {
                for p in nexo_core::tool::call_paths(args).iter().map(String::as_str) {
                    let path = if Path::new(p).is_absolute() { PathBuf::from(p) } else { cwd.join(p) };
                    let before = pre_image(&path);
                    let mut st = state.lock().await;
                    match before {
                        Some(before) => {
                            let at = st.history.len();
                            st.checkpoints.push((at, path, before));
                        }
                        None => notice(
                            &st.events,
                            Level::Warn,
                            format!("could not read {} before the edit; a rewind will not restore it", path.display()),
                        ),
                    }
                }
            }
            emit(events, AgentEvent::ToolStart { id: id.into() });
            // the call as it runs: the masks the model wrote are the values again (see `nexo_core::secrets`)
            let real = match nexo_core::secrets::reveal(name, tool.server().is_some(), args) {
                Ok(real) => real,
                Err(why) => {
                    let out = ToolOutput::error(why);
                    emit(events, AgentEvent::ToolDone { id: id.into(), output: out.clone(), elapsed_ms: 0 });
                    return (result(&out), false);
                }
            };
            let carried = nexo_core::secrets::Carried::of(args);
            let (ptx, mut prx) = tokio::sync::mpsc::unbounded_channel::<ToolProgress>();
            let fwd_events = events.clone();
            let mut masks = nexo_core::secrets::Lines::new(carried.clone());
            let forwarder = tokio::spawn(async move {
                while let Some(p) = prx.recv().await {
                    let line = masks.hide(&p.line);
                    emit(&fwd_events, AgentEvent::ToolProgress { id: p.call_id, line });
                }
            });
            // the rules as they stand now, for a tool that is led somewhere it was not asked about
            let (
                jobs,
                claims,
                detach,
                seen,
                perm,
                rules_cwd,
                vision,
                post_check,
                check_secs,
                tool_names,
                result_room,
                filter_test_output,
                outline_over_lines,
            ) = {
                let mut st = state.lock().await;
                let tool_names = super::state::offered_names(&st);
                count_step(&mut st);
                let (provider, cfg, model) = st.target.get();
                // a picture is withheld where the protocol cannot carry images in tool results, or the override/live/catalogue metadata says the model cannot see it
                let vision = nexo_providers::supports_tool_images(&cfg, &model)
                    && nexo_providers::model_supports_vision(&provider, &cfg, &model).unwrap_or(true);
                let check_secs = st.config.tools.post_write_check_secs;
                // the per-edit diagnostics give way only where the step-level check will run
                let post_check = st.config.tools.post_write_check
                    && nexo_tools::project::check_command_within(cwd, Some(cwd)).is_some();
                (
                    st.jobs.clone(),
                    st.claims.clone(),
                    st.detach.clone(),
                    st.seen.clone(),
                    st.perm.clone(),
                    cwd.to_path_buf(),
                    vision,
                    post_check,
                    check_secs,
                    tool_names,
                    super::room::result_room(&st),
                    st.config.tools.filter_test_output,
                    st.config.tools.outline_over_lines,
                )
            };
            let ctx = ToolContext {
                cwd: cwd.to_path_buf(),
                session_id: session_id.to_string(),
                call_id: id.to_string(),
                cancel: cancel.child_token(),
                progress: Some(ptx),
                env: Default::default(),
                jobs,
                claims,
                detach: Some(detach),
                tool_names,
                room: result_room,
                filter_test_output,
                outline_over_lines,
                seen,
                vision,
                post_check,
                check_secs,
                check: Some(Arc::new(move |tool: &str, kind, args: &Value| {
                    match perm.decide(tool, kind, args, &rules_cwd) {
                        Decision::Allow => nexo_core::tool::Check::Allow,
                        Decision::Ask => nexo_core::tool::Check::Ask,
                        Decision::Deny(_) => nexo_core::tool::Check::Deny,
                    }
                })),
            };
            let t0 = Instant::now();
            let out = if name == "recall" {
                recall(state, args, ctx.room).await
            } else if name == "goal_brief" {
                goal_brief(state, args).await
            } else if let Some(recorded) = repeated_check(state, name, args, cwd).await {
                recorded
            } else {
                let run = nexo_core::secrets::within(carried.clone(), tool.run(real.into_owned(), &ctx));
                if tool.handles_cancel() {
                    // it ends itself, with its cleanup done (a sub-agent's worktree)
                    run.await
                } else {
                    tokio::select! {
                        o = run => o,
                        _ = cancel.cancelled() => ToolOutput::error("interrupted by the person"),
                    }
                }
            };
            drop(ctx);
            let _ = forwarder.await;
            let out = nexo_core::tool::name_args(tool.as_ref(), args, out);
            // a failed call to an MCP tool this agent was offered by name only carries its whole schema
            let out = if out.is_error && tool.server().is_some() {
                nexo_core::tool::with_schema(tool.as_ref(), &state.lock().await.mcp_short, out)
            } else {
                out
            };
            // a skill that binds MCP tools reveals them: they join the next request, and this answer names them
            let out = if name == "skill" && !out.is_error {
                let mut out = out;
                let skill =
                    args.get("name").and_then(Value::as_str).and_then(|n| tool.named_skill(n)).map(|s| s.name.clone());
                if let Some(skill) = skill {
                    let mut st = state.lock().await;
                    out.content.push_str(&tools.reveal_note(&skill, &st.unlocked));
                    if !tools.revealed(&skill, &[]).is_empty() && !st.unlocked.contains(&skill) {
                        st.unlocked.push(skill);
                    }
                }
                out
            } else {
                out
            };
            if name == "exit_plan" {
                let mut st = state.lock().await;
                let switch = st.plan.lock().unwrap_or_else(|e| e.into_inner()).switch.take();
                if let Some(mode) = switch {
                    set_mode(&mut st, mode);
                }
            }
            let elapsed_ms = t0.elapsed().as_millis() as u64;
            // a read of one file, however it is spelled (`path`, or `paths` with one entry: that answer has no
            // `=== name ===` header either)
            let one_read = if name == "read" { crate::reads::one_read_path(args) } else { None };
            // the file the call printed (part of), if that is all it did
            let file = match (name, one_read.as_deref()) {
                ("read", Some(p)) => {
                    Some((if Path::new(p).is_absolute() { PathBuf::from(p) } else { cwd.join(p) }, p.to_string()))
                }
                ("bash", _) => {
                    args.get("command").and_then(Value::as_str).and_then(crate::reads::shell_print).map(|(rel, _)| {
                        (
                            if rel.is_absolute() { rel.clone() } else { cwd.join(&rel) },
                            rel.to_string_lossy().into_owned(),
                        )
                    })
                }
                _ => None,
            };
            // the screen, the session and the model get the masks; what is told of the file's lines needs its own text
            let raw = nexo_core::secrets::on().then(|| out.clone());
            let mut out = out;
            carried.hide_output(name, &mut out);
            let hidden = nexo_core::secrets::has_mask(&out.content);
            if hidden {
                let mut st = state.lock().await;
                // once a request: a value shown only once by its service would be lost with this process
                if st.noticed.insert("hidden value".into()) {
                    notice(
                        events,
                        Level::Info,
                        "a key or password was hidden from the model. To see it, type `!` and its mask ([hidden:…]); \
                         nexo keeps it only until it closes",
                    );
                }
            }
            let mut chained: Option<String> = None;
            let mut dedup_note: Option<String> = None;
            let seen = {
                let mut st = state.lock().await;
                st.session.hold_output(id, &out);
                saving(&mut st);
                let own = raw.as_ref().unwrap_or(&out);
                let res = match (name, &file) {
                    ("read", Some((path, p))) if !out.is_error => {
                        let offset = args.get("offset").and_then(Value::as_u64);
                        let limit = args.get("limit").and_then(Value::as_u64).unwrap_or(READ_LIMIT);
                        let symbol = args.get("symbol").is_some();
                        st.reads.after_read_result(path, p, offset, limit, symbol, id, own)
                    }
                    ("bash", Some((path, p))) if !out.is_error => {
                        let span = args.get("command").and_then(Value::as_str).and_then(crate::reads::shell_print);
                        let printed = crate::reads::printed(own);
                        span.and_then(|(_, span)| st.reads.after_lines(path, p, span, id, printed))
                    }
                    ("edit" | "write", _) if !out.is_error => {
                        // the result carries a short file whole: a later read of it, unchanged, needs no lines
                        for p in changed_paths(args) {
                            let path = if Path::new(&p).is_absolute() { PathBuf::from(&p) } else { cwd.join(&p) };
                            st.reads.after_change(&path, id, name == "write");
                        }
                        st.outputs.note_mutation();
                        None
                    }
                    ("read", None) if !out.is_error && nexo_core::tool::has_paths(args) => {
                        // several files in one answer: each one's lines are registered, a repeated one is a note
                        let offset = args.get("offset").and_then(Value::as_u64);
                        let limit = args.get("limit").and_then(Value::as_u64).unwrap_or(READ_LIMIT);
                        let paths = nexo_core::tool::call_paths(args);
                        chained = st.reads.after_paths(cwd, &paths, offset, limit, &own.content, id);
                        None
                    }
                    ("bash", None) => {
                        // several commands chained: the prints among them are checked one by one
                        if let Some(cmd) = args.get("command").and_then(Value::as_str) {
                            chained = st.reads.after_chain(cwd, cmd, &own.content, id);
                        }
                        None
                    }
                    _ => None,
                };
                if res.is_none() && chained.is_none() {
                    if matches!(name, "bash" | "grep" | "glob" | "web_fetch") {
                        dedup_note = st.outputs.check(name, args, id, &out);
                    }
                    if name == "bash" && tool.call_kind(args) == ToolKind::Exec {
                        st.outputs.note_mutation();
                    }
                }
                res
            };
            emit(events, AgentEvent::ToolDone { id: id.into(), output: out.clone(), elapsed_ms });
            let mut todo_report: Option<String> = None;
            let mut todo_line: Option<String> = None;
            if name == "todo" && !out.is_error {
                if let Some((done, total)) = todo_counts(args) {
                    emit(events, AgentEvent::TodoChanged { done, total });
                    let mut st = state.lock().await;
                    if let Some(items) = tool.todo_items() {
                        project_sync::send(&st, crate::project_sync::Event::Todo(items));
                    }
                    if st.config.agent.goal_todo_note {
                        let running =
                            st.goal.is_some() && matches!(st.goal_state, GoalState::Active | GoalState::Waiting);
                        todo_line = st.todo_note.todo_seen(args, running);
                    }
                    if st.config.agent.time_report {
                        let task = args
                            .get("items")
                            .and_then(Value::as_array)
                            .map(|a| {
                                a.iter()
                                    .filter_map(|i| i.as_str().or_else(|| i.get("text").and_then(Value::as_str)))
                                    .collect::<Vec<_>>()
                                    .join("; ")
                            })
                            .unwrap_or_default();
                        todo_report = st.time.todo_seen(done, total, &task);
                    }
                }
            }
            // PostToolUse hooks: their text (a note, or the reason of exit 2) goes to the model after the output
            let mut hook_notes: Vec<String> = Vec::new();
            {
                let mut fields = crate::hooks::tool_fields(name, args);
                fields["output"] = serde_json::json!(out.content);
                fields["tool_response"] = serde_json::json!(out.content);
                fields["is_error"] = serde_json::json!(out.is_error);
                fields["elapsed_ms"] = serde_json::json!(elapsed_ms);
                let o = fire_cancellable(state, "post_tool", Some(name), fields, cancel).await;
                hook_notes.extend(o.context);
                hook_notes.extend(o.blocked);
            }
            // the person sees the lines; the model, which has them, a note
            let out = match chained {
                Some(content) => ToolOutput { content: carried.hide(&content).into_owned(), ..out },
                None => out,
            };
            let was_dedup = seen.is_some() || dedup_note.is_some();
            let mut sent = match seen {
                Some(note) => ToolOutput::ok(note),
                None => match dedup_note {
                    Some(note) => ToolOutput { content: note, ..out },
                    None if !out.is_error => match digest(state, events, name, args, file, &out, cancel).await {
                        Some(notes) => ToolOutput::ok(notes),
                        None => out,
                    },
                    None => out,
                },
            };
            // Zero-mutation intake capping: bound noisy oversized outputs once at admission with a
            // content-addressed `ref:sha256` archive on disk (never mutating prefix history later).
            if !was_dedup && sent.images.is_empty() {
                let archive_dir = nexo_core::paths::cache_dir().join("intake");
                if let Some(capped) =
                    crate::intake::cap_at_intake(name, &sent.content, &archive_dir, crate::intake::DEFAULT_CAP_CHARS)
                {
                    sent.content = capped;
                }
            }
            if hidden && !was_dedup {
                sent.content = format!("{}\n\n{}", sent.content, nexo_core::secrets::NOTE);
            }
            if let Some(report) = todo_report {
                sent.content = format!("{}\n\n{report}", sent.content);
            }
            if let Some(line) = todo_line {
                sent.content = format!("{}\n\n{line}", sent.content);
            }
            if !hook_notes.is_empty() {
                sent.content = format!("{}\n\n[hook] {}", sent.content, hook_notes.join("\n[hook] "));
            }
            return (result(&sent), cancel.is_cancelled());
        }
    };
    emit(events, AgentEvent::ToolDone { id: id.into(), output: output.clone(), elapsed_ms: 0 });
    (result(&output), false)
}

/// The answer to the main agent's `recall`: a message of its own conversation, or, with a lane before the name
/// (`a3:m00002`), one of a sub-agent it started, read from that lane's file as it stands.
async fn recall(state: &Shared, args: &Value, room: Option<nexo_core::ResultRoom>) -> ToolOutput {
    let name = args.get("message").and_then(Value::as_str).unwrap_or_default();
    if crate::recall::lane_of(name).is_none() {
        return crate::recall::answer_within(&state.lock().await.history, args, room);
    }
    // a lane is a file: read off the runtime, and not under the session lock
    let (session, args) = (state.lock().await.session.path().to_path_buf(), args.clone());
    tokio::task::spawn_blocking(move || crate::recall::answer_lane(&session, None, &args, room))
        .await
        .unwrap_or_else(|e| ToolOutput::error(format!("recall did not finish: {e}")))
}
