use super::super::*;

impl App {
    pub fn run_command(&mut self, cmd: Command) {
        // commands belong to the main chat: they act on it, whichever view is open
        if self.in_sub() {
            return self.on_main(|a| a.run_command(cmd));
        }
        // the first screen runs what needs no model; the rest asks for one
        if self.locked && !cmd.works_without_model() {
            return self.open_setup();
        }
        match cmd {
            Command::Loop(input) => self.send(AgentCommand::Loop { input: input.unwrap_or_default() }),
            Command::Help => self.modal = Some(Modal::Help { scroll: 0, query: String::new() }),
            Command::Model(Some(name)) => {
                let (provider, model) = self.model_target(name);
                self.set_model(provider, model);
            }
            Command::Model(None) => self.open_setup(),
            Command::Login => {
                self.open_setup();
                self.flash("pick the provider to sign in or add its key");
            }
            Command::Logout(name) => self.logout(name.as_deref()),
            Command::Doctor => self.run_doctor(),
            Command::Effort(Some(level)) => {
                let level = level.trim().to_ascii_lowercase();
                let effort = (level != "default" && level != "reset").then_some(level);
                self.send(AgentCommand::SetEffort { effort });
            }
            Command::Effort(None) => self.open_effort_picker(),
            Command::Fast(arg) => match arg.as_deref().map(str::to_ascii_lowercase).as_deref() {
                None => self.send(AgentCommand::SetFast { on: None }),
                Some("on") => self.send(AgentCommand::SetFast { on: Some(true) }),
                Some("off") => self.send(AgentCommand::SetFast { on: Some(false) }),
                Some(other) => self.notice(Level::Warn, format!("/fast takes on or off, not `{other}`")),
            },
            Command::Permissions(Some(mode)) => self.send(AgentCommand::SetPermissionMode(mode)),
            Command::AddDir(arg) => match arg.as_deref().map(str::trim).filter(|a| !a.is_empty()) {
                Some(dir) => self.send(AgentCommand::AddDir(dir.into())),
                None => self.notice(Level::Warn, "/add-dir <folder>: name the folder to add"),
            },
            Command::Plan(arg) => match arg.as_deref().map(str::trim) {
                Some("off") | Some("exit") | Some("done") => {
                    self.send(AgentCommand::SetPermissionMode(PermissionMode::Ask));
                }
                Some(text) if !text.is_empty() => {
                    if self.permission_mode != PermissionMode::Plan {
                        self.send(AgentCommand::SetPermissionMode(PermissionMode::Plan));
                    }
                    self.submit_expanded(text, false);
                }
                _ if self.permission_mode == PermissionMode::Plan => {
                    self.notice(Level::Info, "already in plan mode · /plan off or Shift+Tab leaves it")
                }
                _ => self.send(AgentCommand::SetPermissionMode(PermissionMode::Plan)),
            },
            Command::Ultracode(arg) => {
                let Some(task) = arg.as_deref().map(str::trim).filter(|s| !s.is_empty()) else {
                    self.notice(Level::Info, "/ultracode <task>: describe the work to coordinate");
                    return;
                };
                // while a turn runs the agent queues it (and sets plan mode itself when the turn ends)
                if !self.busy
                    && !matches!(
                        self.permission_mode,
                        PermissionMode::Plan | PermissionMode::ReadOnly | PermissionMode::Auto
                    )
                {
                    self.send(AgentCommand::SetPermissionMode(PermissionMode::Plan));
                }
                self.submit_expanded(
                    &format!(
                        "Plan this multi-agent task and submit it using ultracode_execute. \
                    Do not launch agents directly. Consider configured providers and model prices; \
                    mark unavailable information unknown and never invent it. Use start_clean only if requested; \
                    it does not isolate project files or remove the agent profile.\n\nTask:\n{task}"
                    ),
                    true,
                );
            }
            Command::Prompt => self.send(AgentCommand::ShowPrompt),
            Command::PromptEdit => self.prompt_edit(),
            Command::Memory { user } => self.memory_edit(user),
            Command::Remember(text) => self.remember(text.as_deref()),
            Command::Pricing(None) => self.send(AgentCommand::ShowModel),
            Command::Pricing(Some(args)) => match parse_pricing(&args) {
                Ok(pricing) => {
                    self.send(AgentCommand::SetPricing { pricing });
                    self.flash_toast("prices saved");
                }
                Err(e) => self.notice(Level::Warn, format!("/pricing: {e}")),
            },
            Command::Settings => self.modal = Some(self.settings_picker(None)),
            Command::Mouse => self.toggle_mouse(),
            Command::Timestamps => {
                self.timestamps = !self.timestamps;
                self.invalidate_all();
                self.flash(if self.timestamps { "timestamps on" } else { "timestamps off" });
            }
            Command::ContextLive => self.toggle_live(self.term_width),
            Command::Goal(GoalArg::Set(text)) => {
                // the files the goal names go with it, as they do with a message
                let attachments = self.attachments_in(&text);
                self.send(AgentCommand::SetGoal { text: Some(text), attachments })
            }
            Command::Goal(GoalArg::Clear) => self.send(AgentCommand::SetGoal { text: None, attachments: vec![] }),
            Command::Goal(GoalArg::Pause) => self.send(AgentCommand::PauseGoal),
            Command::Goal(GoalArg::Resume) => self.send(AgentCommand::ResumeGoal),
            Command::Goal(GoalArg::Show) => match &self.goal {
                // quiet: one short line, no lesson in keys; the chip and its window have the goal
                Some(g) if self.quiet() => {
                    let text = match &g.state {
                        GoalState::Active => "goal set",
                        GoalState::Waiting => "goal set · waiting for your answer",
                        GoalState::Paused(_) => "goal paused",
                        GoalState::Done => "goal met",
                    };
                    self.notice(Level::Info, text)
                }
                None if self.quiet() => self.notice(Level::Info, "goal off"),
                Some(g) => {
                    let t = &g.text;
                    let sleep = crate::views::goal::sleep_text(&self.goal_log);
                    let text = match &g.state {
                        GoalState::Active if sleep.is_some() => format!("goal: {t} · {}", sleep.unwrap_or_default()),
                        GoalState::Active if g.round > 0 => {
                            format!(
                                "goal: {t} (round {}/{}) · /goal pause holds it, /goal off clears it",
                                g.round, g.max
                            )
                        }
                        GoalState::Active => format!("goal: {t} · /goal pause holds it, /goal off clears it"),
                        GoalState::Waiting => {
                            let why = crate::views::goal::waiting_text(self.goal_log.wait.as_deref(), 200);
                            format!("goal: {t} · {why}: your next message resumes it")
                        }
                        GoalState::Paused(why) => format!("goal: {t} · paused ({why}) · /goal resume goes on"),
                        GoalState::Done => format!("goal: {t} · met · /goal resume reopens it, /goal off clears it"),
                    };
                    self.notice(Level::Info, text)
                }
                None => self.notice(Level::Info, "no goal set: /goal <text> keeps the agent on it across turns"),
            },
            Command::Permissions(None) => {
                let items = [
                    PermissionMode::Ask,
                    PermissionMode::AcceptEdits,
                    PermissionMode::Plan,
                    PermissionMode::Auto,
                    PermissionMode::ReadOnly,
                ]
                .iter()
                .map(|m| PickItem {
                    label: format!("{} {}", crate::modal::tone::mode_look(&self.theme, *m).0, m.as_str()),
                    value: m.as_str().to_string(),
                    hint: mode_hint(*m).to_string(),
                })
                .collect();
                let cur = self.permission_mode.as_str().to_string();
                self.modal =
                    Some(Modal::Picker(Picker::new(PickKind::PermissionMode, "Permission mode", items, Some(&cur))));
            }
            Command::Compact(_) if self.user_messages.is_empty() => {
                self.notice(Level::Info, "nothing to compact");
            }
            Command::Compact(mode) => {
                if matches!(mode, nexo_core::agent::CompactMode::Auto) {
                    self.send(AgentCommand::Compact);
                } else {
                    self.send(AgentCommand::CompactWith { mode });
                }
                self.flash(if matches!(mode, nexo_core::agent::CompactMode::Summary) {
                    "compacting…"
                } else {
                    "trimming context…"
                });
            }
            Command::Clear => {
                self.clear_transcript();
                self.send(AgentCommand::Clear);
            }
            Command::Rewind => self.open_rewind_picker(),
            Command::Fork => self.open_fork_picker(),
            Command::Tree => self.send(AgentCommand::ShowTree),
            Command::Undo => self.undo(),
            Command::Init => {
                // the session is named for the command, not for the long prompt it sends
                if self.session_title.is_empty() {
                    self.send(AgentCommand::Rename { title: "/init".into() });
                }
                self.submit_expanded(INIT_PROMPT, false);
            }
            Command::Review(arg) => self.git_prompt(
                "/review",
                nexo_agent::gitcmds::Target::parse(arg.as_deref(), &self.cwd)
                    .and_then(|t| nexo_agent::gitcmds::review_prompt(&self.cwd, &t)),
            ),
            Command::Commit(arg) => {
                self.git_prompt("/commit", nexo_agent::gitcmds::commit_prompt(&self.cwd, arg.as_deref()))
            }
            Command::Pr(arg) => self.git_prompt("/pr", nexo_agent::gitcmds::pr_prompt(&self.cwd, arg.as_deref(), "gh")),
            Command::Status => self.send(AgentCommand::ShowStatus),
            Command::Tools => self.send(AgentCommand::ShowTools),
            Command::Sent => self.send(AgentCommand::ShowSent),
            Command::Explore(query) => self.explore(query.as_deref()),
            Command::Work(arg) => self.work_command(arg.as_deref()),
            Command::Worktree => self.open_worktrees(),
            Command::Voice => self.toggle_voice(),
            Command::Hooks => self.send(AgentCommand::ShowHooks),
            Command::Mcp => self.open_mcp(),
            Command::Chrome => self.open_chrome(),
            Command::Team => self.open_team(),
            Command::Skills => self.show_skills(),
            Command::Plugins => {
                let text = nexo_core::plugins::describe(&nexo_core::paths::config_dir(), &Default::default());
                self.notice(Level::Info, text);
            }
            Command::Jobs(None) => self.open_jobs(),
            Command::Jobs(Some(id)) => self.send(AgentCommand::KillJob { id }),
            Command::Budget(None) => self.send(AgentCommand::ShowBudget),
            Command::Budget(Some(arg)) => {
                let a = arg.trim().trim_start_matches('$').to_ascii_lowercase();
                match a.as_str() {
                    _ if a.ends_with('%') => self.notice(
                        Level::Warn,
                        "/budget: percentage budgets are not supported; no percentage protection was set. Use a dollar amount (e.g. /budget 1.50) or /budget off",
                    ),
                    "off" | "none" | "0" => self.send(AgentCommand::SetBudget { limit: None }),
                    _ => match a.replace(',', ".").parse::<f64>() {
                        Ok(v) if v > 0.0 && v.is_finite() => self.send(AgentCommand::SetBudget { limit: Some(v) }),
                        _ => self.notice(
                            Level::Warn,
                            format!("/budget: '{arg}' is not an amount of dollars (e.g. /budget 1.50, /budget off)"),
                        ),
                    },
                }
            }
            Command::Vim => {
                let on = self.input.vim.is_none();
                self.input.vim = on.then_some(crate::input::VimMode::Insert);
                let _ = crate::config_edit::set_raw(
                    &nexo_core::paths::user_config_file(),
                    "ui",
                    "vim",
                    if on { "true" } else { "false" },
                );
                self.flash(if on {
                    "vim keys on (saved): Esc for normal mode, i/a/o to type"
                } else {
                    "vim keys off (saved)"
                });
            }
            Command::Export(arg) => {
                // `/export html`, `/export json out.json`, `/export notes.md`
                let arg = arg.unwrap_or_default();
                let (first, rest) = arg.trim().split_once(char::is_whitespace).unwrap_or((arg.trim(), ""));
                let (format, path) =
                    if ["html", "md", "markdown", "json"].contains(&first.to_ascii_lowercase().as_str()) {
                        (Some(first.to_ascii_lowercase()), rest.trim())
                    } else {
                        (None, arg.trim())
                    };
                let path = (!path.is_empty()).then(|| PathBuf::from(path));
                self.send(AgentCommand::Export { path, format });
                self.flash("exporting…");
            }
            Command::Msg(None) => {
                self.send(AgentCommand::ListPeers);
                self.input.set_text("/msg ");
                self.refresh_palette();
            }
            Command::Msg(Some(arg)) => match arg.trim().split_once(char::is_whitespace) {
                Some((to, text)) if !text.trim().is_empty() => {
                    self.send(AgentCommand::SendMail { to: to.to_string(), text: text.trim().to_string() })
                }
                _ => self.notice(Level::Info, "write to a session: /msg <session> <text>"),
            },
            Command::Rename(None) => self.notice(Level::Info, "give the session a name: /rename <name>"),
            Command::Rename(Some(title)) => self.send(AgentCommand::Rename { title }),
            Command::Diff => self.open_diffview(),
            Command::Resume(what) => {
                let w = what.trim();
                let found = self.opts.sessions.iter().find(|r| r.id == w).or_else(|| {
                    let mut by_title = self.opts.sessions.iter().filter(|r| r.title.eq_ignore_ascii_case(w));
                    by_title.next().filter(|_| by_title.next().is_none())
                });
                match found {
                    Some(r) => {
                        let id = r.id.clone();
                        self.send(AgentCommand::Resume { id });
                    }
                    // The list is a snapshot: a session made since it was read (by this process before a /new or a
                    // /fork, or in another terminal) is not in it. A word shaped like an id goes to the agent, which
                    // knows the files and says so when there is no such session.
                    None if !w.is_empty() && w.chars().all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_') => {
                        self.send(AgentCommand::Resume { id: w.to_string() })
                    }
                    None => self.notice(Level::Warn, format!("/resume: no session '{w}' · /resume lists them")),
                }
            }
            Command::Sessions => {
                // Read again from disk: the list from the start lacks the sessions made since. The picker opens at
                // once on what is known and takes the fresh list when it comes; with nothing known it waits for it.
                self.send(AgentCommand::ListSessions);
                self.sessions_asked = self.opts.sessions.is_empty();
                if !self.sessions_asked {
                    self.open_sessions();
                }
            }
            // `/shared-memory` alone picks the sessions whose memory joins the next message; `read` and `write` are the
            // coordination notes (so no session can be called that); anything else is `/mem`'s `list`, `off` or `<id> [focus]`
            Command::SharedMemory(arg) => {
                let Some(arg) = arg else { return self.run_command(Command::Mem(None)) };
                let (op, rest) = arg.split_once(char::is_whitespace).map_or((arg.as_str(), ""), |(a, b)| (a, b.trim()));
                match op {
                    "read" if rest.is_empty() => self.send(AgentCommand::ReadSharedMemory { since: 0 }),
                    "read" => match rest.parse::<u64>() {
                        Ok(since) => self.send(AgentCommand::ReadSharedMemory { since }),
                        Err(_) => self.notice(Level::Error, "shared memory epoch must be a non-negative integer"),
                    },
                    "write" if !rest.is_empty() => self.send(AgentCommand::WriteSharedMemory { text: rest.into() }),
                    "write" => self.notice(Level::Error, "usage: /shared-memory write <text>"),
                    _ => self.run_command(Command::Mem(Some(arg.trim().to_string()))),
                }
            }
            Command::Mem(None) => {
                let here = self.session_id.clone().unwrap_or_default();
                // the sessions of every folder: what another project learned is a fair thing to share
                let items: Vec<PickItem> = self.session_items().into_iter().filter(|it| it.value != here).collect();
                if items.is_empty() {
                    self.notice(Level::Info, "no other session to share from");
                } else {
                    let picker = Picker::new(PickKind::Memory, "Share memory from", items, None).multiple();
                    self.modal = Some(Modal::Picker(picker));
                }
            }
            Command::Mem(Some(arg)) if arg == "list" => self.open_shared(),
            Command::Project(arg) => self.run_project_command(arg),
            Command::Todo => self.open_todo(),
            Command::Queue => self.open_queue(),
            Command::Mem(Some(arg)) => {
                let (id, focus) = match arg.split_once(char::is_whitespace) {
                    Some((i, f)) => (i.to_string(), Some(f.trim().to_string()).filter(|f| !f.is_empty())),
                    None => (arg.clone(), None),
                };
                if id == "off" || id == "clear" {
                    self.send(AgentCommand::ShareMemory { id: None, focus: None });
                } else {
                    self.send(AgentCommand::ShareMemory { id: Some(id), focus });
                }
            }
            Command::Undelete(id) => match id.or_else(|| self.trashed.last().cloned()) {
                Some(id) => self.send(AgentCommand::RestoreSession { id }),
                // nothing deleted in this run: show what the trash holds
                None => self.send(AgentCommand::ListTrash),
            },
            Command::Panel => {
                let panel = self.panel_handle();
                let mut view = crate::agents_view::AgentsView::new(Some(panel), !self.fx_on())
                    .remembering(self.panel_filter.clone())
                    .with_mission_control(self.mounted_projects.clone())
                    .with_session_graph(
                        self.goal.as_ref().map(|g| g.headline().to_string()),
                        self.todo.clone(),
                        self.session_id.as_deref().unwrap_or_default(),
                    );
                view.set_monitor_count(self.monitors.len());
                self.modal = Some(Modal::Agents(Box::new(view)))
            }
            Command::Cost => {
                self.insights.invalidate();
                // the window opens on what is known; the fresh figure follows without blocking
                self.quota.want = Some(crate::quota_refresh::Why::Manual);
                self.modal = Some(Modal::Info(Box::new(crate::overlay::Info::new(1).still(!self.opts.animations))))
            }
            Command::Context => {
                self.insights.invalidate();
                self.modal = Some(Modal::Info(Box::new(crate::overlay::Info::new(0).still(!self.opts.animations))))
            }
            Command::Theme(Some(name)) => self.set_theme(&name, true),
            Command::Theme(None) => {
                let items = crate::theme::NAMES
                    .iter()
                    .map(|n| PickItem {
                        label: n.to_string(),
                        value: n.to_string(),
                        hint: Theme::by_name(n).map(|t| t.description.to_string()).unwrap_or_default(),
                    })
                    .collect();
                let cur = self.theme.name.to_string();
                self.theme_before_preview = Some(self.theme.clone());
                self.modal = Some(Modal::Picker(Picker::new(PickKind::Theme, "Theme", items, Some(&cur))));
            }
            Command::Copy(what) => self.copy_last(what.as_deref() == Some("code")),
            Command::Quit => self.quit(),
            Command::Unknown(name) => {
                let hint = match crate::commands::closest(&name) {
                    Some(s) => format!("did you mean /{s}? (/help lists the commands)"),
                    None => "try /help".to_string(),
                };
                self.notice(Level::Warn, format!("unknown command /{name} ({hint})"));
            }
            Command::BadArgument(cmd, arg) => {
                let valid: Vec<&str> = crate::commands::fixed_args(&cmd).iter().map(|(v, _)| *v).collect();
                let tail = if valid.is_empty() { String::new() } else { format!(". Use one of: {}", valid.join(", ")) };
                self.notice(Level::Warn, format!("/{cmd}: cannot read '{arg}'{tail}"))
            }
        }
        self.dirty = true;
    }
}
