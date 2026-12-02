//! Running a slash command, setup, models and themes.

use super::*;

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
            Command::Sandbox(mode) => self.send(AgentCommand::SetSandbox(mode)),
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
                    let text = match &g.state {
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
            Command::Compact if self.user_messages.is_empty() => {
                self.notice(Level::Info, "nothing to compact");
            }
            Command::Compact => {
                self.send(AgentCommand::Compact);
                self.flash("compacting…");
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

    /// `/doctor`: the checks of `nexo doctor --offline`, run by this same program and shown here.
    /// The live call to the provider stays with the shell command. The checks run on a thread: a key
    /// command that waits for a passphrase must not stop the screen from drawing or the keys from being read.
    pub(super) fn run_doctor(&mut self) {
        if self.doctor.is_some() {
            return self.notice(Level::Info, "/doctor: still checking");
        }
        let exe = std::env::current_exe().ok().filter(|e| {
            e.file_stem().and_then(|s| s.to_str()).is_some_and(|s| s == "nexo" || s.starts_with("nexo-cli"))
        });
        let Some(exe) = exe else {
            return self.notice(Level::Warn, "/doctor: run `nexo doctor` in a shell");
        };
        let cwd = self.cwd.clone();
        let (tx, rx) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let _ = tx.send(doctor_probe(&exe, &cwd, DOCTOR_WAIT));
        });
        self.doctor = Some(rx);
        self.notice(Level::Info, "/doctor: checking...");
    }

    /// `/model`: the configured models to switch to, and the guided setup of a new one.
    /// The provider in use is a subscription (a login): its prices are API value, not money spent.
    /// The interface started with no provider chosen and none has been since.
    /// The request given on the command line: sent at once, or left in the input while no model is
    /// chosen yet, to send once one is.
    pub fn start_with(&mut self, text: &str) {
        if text.trim().is_empty() {
            return;
        }
        // written on the command line by the person: a leading `!` is typed
        self.input.recall(text, text.trim_start().starts_with('!'));
        if !self.opts.provider.is_empty() {
            self.submit();
        }
    }

    /// The line printed when the interface closes on a session something was said in: how to come back to it.
    pub fn resume_hint(&self) -> Option<String> {
        self.resumable_id().map(|id| format!("nexo --resume {id}   (or nexo -c here)"))
    }

    /// The session `nexo --resume` can bring back: one something was said in. An empty one was never written.
    pub fn resumable_id(&self) -> Option<&str> {
        let id = self.session_id.as_deref()?;
        self.blocks.iter().any(|b| matches!(b, Block::User { .. })).then_some(id)
    }

    pub(super) fn nothing_chosen(&self) -> bool {
        self.locked && self.opts.provider.is_empty()
    }

    /// On the first screen, when the provider that was chosen (flag or config) is not usable: what
    /// was tried and why it did not work, from what the start-up already knows (no new call).
    pub fn unreachable_note(&self) -> Option<Vec<String>> {
        let name = self.opts.provider.as_str();
        if !self.locked || name.is_empty() {
            return None;
        }
        let (_, c) = self.opts.providers.iter().find(|(n, _)| n == name)?;
        if let Some(var) = c.api_key_env.as_deref() {
            return Some(vec![format!("{name} has no key: set ${var} or sign in with the setup")]);
        }
        let found = self.scan.as_ref()?;
        if found.iter().any(|(p, _)| p == name) {
            return None;
        }
        let mut out = vec![format!("{name} did not answer at {}", c.base_url)];
        if name == "ollama" {
            out.push("Ollama does not seem to be running: start it with `ollama serve`".into());
        }
        Some(out)
    }

    pub fn on_plan(&self) -> bool {
        self.opts.providers.iter().any(|(n, c)| *n == self.provider && c.login.is_some())
    }

    /// Takes the latest reading of the current provider's plan (or, failing that, of the rate limits its
    /// host reported) from the store the providers fill. A reading that did not change costs nothing.
    pub fn sync_plan_usage(&mut self) {
        self.sync_quota_requests();
        let now = self
            .opts
            .providers
            .iter()
            .find(|(n, _)| *n == self.provider)
            .and_then(|(_, c)| nexo_providers::usage::reading_for(c));
        if now != self.plan_usage {
            self.plan_usage = now;
            self.dirty = true;
        }
    }

    /// Takes the answers of finished quota requests, then starts one when `/usage`, a turn end or the
    /// five-minute clock asks and the rules allow (see `quota_refresh`). Does nothing outside a runtime.
    fn sync_quota_requests(&mut self) {
        use crate::quota_refresh as q;
        let done: Vec<_> = std::mem::take(&mut *self.quota.inbox().lock().unwrap_or_else(|e| e.into_inner()));
        let had = !done.is_empty();
        for (name, out) in done {
            self.quota.finish(Instant::now(), nexo_core::auth::now() as i64, &name, out);
        }
        if had {
            self.dirty = true;
        }
        let Ok(rt) = tokio::runtime::Handle::try_current() else { return };
        if self.quota.take_ticker() {
            rt.spawn(async {
                loop {
                    tokio::time::sleep(q::TICK).await;
                    nexo_providers::usage::changed().notify_one();
                }
            });
        }
        let Some(why) = self.quota.due_why(Instant::now()) else { return };
        let Some((name, cfg)) =
            self.opts.providers.iter().find(|(n, c)| *n == self.provider && c.login.is_some()).cloned()
        else {
            return;
        };
        if !self.quota.begin(Instant::now(), &name, why) {
            return;
        }
        self.dirty = true;
        let inbox = self.quota.inbox();
        rt.spawn(async move {
            let out =
                match tokio::time::timeout(Duration::from_secs(20), nexo_providers::usage::fetch(&name, &cfg)).await {
                    Ok(Ok(p)) => Ok(p.is_some()),
                    Ok(Err(e)) => Err(q::Failure {
                        rate_limited: e.kind == nexo_core::ErrorKind::RateLimit || e.status == Some(429),
                        retry_after: e.retry_after,
                        message: q::short_error(&e.message),
                    }),
                    Err(_) => Err(q::Failure { message: "timed out".into(), rate_limited: false, retry_after: None }),
                };
            inbox.lock().unwrap_or_else(|e| e.into_inner()).push((name, out));
            nexo_providers::usage::changed().notify_one();
        });
    }

    /// A model works: the locked home gives way to the normal one (at once without animations).
    pub fn unlock(&mut self) {
        if self.locked {
            self.locked = false;
            if self.fx_on() {
                self.fx.unlock_at = Some(self.now());
            }
            self.dirty = true;
        }
    }

    /// Asks the agent for a model. Choosing the model already in use while the home is locked opens
    /// the home: the person said that is the model, and the agent has no change to report for it.
    pub fn set_model(&mut self, provider: Option<String>, model: String) {
        let in_use =
            !self.provider.is_empty() && model == self.model && provider.as_deref().is_none_or(|p| p == self.provider);
        if self.locked && in_use {
            self.unlock();
        }
        self.send(AgentCommand::SetModel { provider, model });
    }

    pub fn open_setup(&mut self) {
        let cur = format!("{}/{}", self.provider, self.model);
        let mut setup = Setup::new(self.opts.providers.clone(), self.opts.models.clone(), &cur);
        // a scan that answered before the dialog opened is not waited for again
        if let Some(found) = self.scan.clone() {
            setup.found_local(found);
        }
        self.modal = Some(Modal::Setup(Box::new(setup)));
        let own = crate::modal::setup::own_local_servers(&self.opts.providers);
        self.send(AgentCommand::ScanLocal { own });
    }

    /// `/effort`: the levels the model takes, the default first.
    pub(super) fn open_effort_picker(&mut self) {
        let levels = if self.effort_levels.is_empty() {
            vec!["off".to_string(), "low".into(), "medium".into(), "high".into()]
        } else {
            self.effort_levels.clone()
        };
        let mut items = vec![PickItem {
            label: "default".into(),
            value: "default".into(),
            hint: "what the model does without being told".into(),
        }];
        let known = !self.effort_levels.is_empty();
        items.extend(levels.into_iter().map(|l| PickItem {
            hint: if known { String::new() } else { "not checked for this model (/model checks it)".into() },
            label: l.clone(),
            value: l,
        }));
        let cur = self.effort.clone().unwrap_or_else(|| "default".into());
        let title = format!("Effort · {}", self.model);
        self.modal = Some(Modal::Picker(Picker::new(PickKind::Effort, &title, items, Some(&cur))));
    }

    /// Switches the colours; `persist` remembers the choice in the user's configuration.
    pub fn set_theme(&mut self, name: &str, persist: bool) {
        match Theme::by_name(name) {
            Some(t) => {
                let t = if self.theme.degraded || !crate::theme::truecolor_terminal() { t.downsampled() } else { t };
                let degraded = t.degraded;
                self.apply_theme(t);
                if degraded {
                    self.notice(
                        Level::Info,
                        "this terminal reports no 24-bit colour: the theme is mapped to the 256-colour cube",
                    );
                }
                let name = self.theme.name;
                if persist {
                    match crate::config_edit::set_string(&nexo_core::paths::user_config_file(), "ui", "theme", name) {
                        Ok(()) => self.flash_toast(&format!("theme: {name} (saved)")),
                        Err(e) => {
                            self.flash_level(Level::Error, &format!("theme: {name} (not saved: {e})"));
                            self.toast(crate::toast::Kind::Error, &format!("theme not saved: {e}"));
                        }
                    }
                } else {
                    self.flash(&format!("theme: {name}"));
                }
            }
            None => self.notice(Level::Warn, format!("no theme '{name}' ({})", crate::theme::NAMES.join(", "))),
        }
    }

    pub(super) fn apply_theme(&mut self, t: Theme) {
        if self.theme == t {
            return;
        }
        self.theme = t;
        self.input.set_placeholder_style(self.theme.dim());
        self.invalidate_all();
    }

    /// While the theme picker is open, the transcript shows the hovered theme.
    pub fn sync_theme_preview(&mut self) {
        let Some(Modal::Picker(p)) = &self.modal else { return };
        if p.kind != PickKind::Theme {
            return;
        }
        if let Some(t) = p.current().and_then(|it| Theme::by_name(&it.value)) {
            if self.theme_before_preview.is_none() {
                self.theme_before_preview = Some(self.theme.clone());
            }
            let t = if self.theme.degraded { t.downsampled() } else { t };
            self.apply_theme(t);
        }
    }

    /// Esc on the theme picker: back to the theme before the preview.
    pub(super) fn end_theme_preview(&mut self, keep: bool) {
        if let Some(t) = self.theme_before_preview.take() {
            if !keep {
                self.apply_theme(t);
            }
        }
    }

    /// `/project`: mount/unmount detached projects (checkbox picker), or `new`, `list`, `off`, `archive`, `delete`.
    fn run_project_command(&mut self, arg: Option<String>) {
        let store = nexo_core::projects::ProjectStore::open_default();
        let Some(raw) = arg.map(|s| s.trim().to_string()).filter(|s| !s.is_empty()) else {
            let summaries = store.list_summaries(false);
            if summaries.is_empty() {
                self.notice(
                    Level::Info,
                    "no detached projects yet · create one with `/project new <slug> [title]` (e.g. `/project new nexo-race Nexo & RACE`) or open `/panel`",
                );
                return;
            }
            let items: Vec<PickItem> = summaries
                .iter()
                .map(|s| {
                    let mut hint = format!("{}/{} done", s.done_nodes, s.total_nodes);
                    if s.working_nodes > 0 {
                        hint.push_str(&format!(" · {} working", s.working_nodes));
                    }
                    if s.waiting_nodes > 0 {
                        hint.push_str(&format!(" · {} WAITING", s.waiting_nodes));
                    }
                    if s.blocked_nodes > 0 {
                        hint.push_str(&format!(" · {} blocked", s.blocked_nodes));
                    }
                    if s.proposed_knowledge > 0 {
                        hint.push_str(&format!(" · {} proposed", s.proposed_knowledge));
                    }
                    PickItem { label: format!("{} ({})", s.title, s.slug), value: s.slug.clone(), hint }
                })
                .collect();
            let picker = Picker::new(
                PickKind::Project,
                "Mount projects · Space toggle · Enter apply",
                items,
                self.mounted_projects.first().map(String::as_str),
            )
            .multiple()
            .with_ticked(self.mounted_projects.clone());
            self.modal = Some(Modal::Picker(picker));
            return;
        };

        let (op, rest) = raw.split_once(char::is_whitespace).map_or((raw.as_str(), ""), |(a, b)| (a, b.trim()));
        match op {
            "off" | "clear" | "none" => {
                self.send(AgentCommand::MountProjects { slugs: Vec::new() });
            }
            "list" => {
                let summaries = store.list_summaries(true);
                if summaries.is_empty() {
                    self.notice(Level::Info, "no projects yet · `/project new <slug> [title]`");
                    return;
                }
                let lines: Vec<String> = summaries
                    .iter()
                    .map(|s| {
                        let mark = if self.mounted_projects.contains(&s.slug) { "●" } else { "○" };
                        let arch = if s.archived { " [archived]" } else { "" };
                        format!(
                            "{mark} {} ({}){} · {}/{} done · {} working · {} waiting · {} blocked · {} vault",
                            s.title,
                            s.slug,
                            arch,
                            s.done_nodes,
                            s.total_nodes,
                            s.working_nodes,
                            s.waiting_nodes,
                            s.blocked_nodes,
                            s.active_knowledge
                        )
                    })
                    .collect();
                self.notice(Level::Info, lines.join("\n"));
            }
            "new" | "create" => {
                let (slug, tail) = rest.split_once(char::is_whitespace).map_or((rest, ""), |(a, b)| (a, b.trim()));
                if slug.is_empty() {
                    self.notice(Level::Error, "usage: /project new <slug> [title] [:: goal]");
                    return;
                }
                let (title, goal) = match tail.split_once("::") {
                    Some((t, g)) => (t.trim(), g.trim()),
                    None => (tail, ""),
                };
                self.send(AgentCommand::ProjectCreate {
                    slug: slug.to_string(),
                    title: if title.is_empty() { slug.to_string() } else { title.to_string() },
                    goal: goal.to_string(),
                });
            }
            "archive" => {
                if rest.is_empty() {
                    self.notice(Level::Error, "usage: /project archive <slug>");
                } else {
                    self.send(AgentCommand::ProjectArchive { slug: rest.to_string(), archived: true });
                }
            }
            "unarchive" | "restore" => {
                if rest.is_empty() {
                    self.notice(Level::Error, "usage: /project unarchive <slug>");
                } else {
                    self.send(AgentCommand::ProjectArchive { slug: rest.to_string(), archived: false });
                }
            }
            "delete" | "rm" => {
                if rest.is_empty() {
                    self.notice(Level::Error, "usage: /project delete <slug>");
                } else {
                    self.send(AgentCommand::ProjectDelete { slug: rest.to_string() });
                }
            }
            _ => {
                let slugs: Vec<String> = raw.split_whitespace().map(str::to_string).collect();
                self.send(AgentCommand::MountProjects { slugs });
            }
        }
    }
}

/// How long `/doctor` waits for `nexo doctor --offline` before it gives up on it.
const DOCTOR_WAIT: Duration = Duration::from_secs(15);

/// Runs `exe doctor --offline` in `cwd` and returns whether it succeeded and what to show. A child that
/// outlives `wait` is killed: the only thing the offline checks can wait on is a key command or a
/// credential helper that is itself stuck, and a stuck one must not leave a process behind.
pub(super) fn doctor_probe(exe: &std::path::Path, cwd: &std::path::Path, wait: Duration) -> (bool, String) {
    use std::io::Read;
    use std::process::{Command, Stdio};
    let shell_hint = "/doctor: no answer, run `nexo doctor` in a shell".to_string();
    let mut cmd = Command::new(exe);
    cmd.args(["doctor", "--offline"])
        .current_dir(cwd)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    // its own process group, so ending the probe can end what the key command started too
    #[cfg(unix)]
    std::os::unix::process::CommandExt::process_group(&mut cmd, 0);
    let Ok(mut child) = cmd.spawn() else {
        return (false, shell_hint);
    };
    // read aside, so a child that fills the pipe cannot stall in write while this loop waits for its exit
    let Some(mut out) = child.stdout.take() else {
        kill_tree(&mut child);
        return (false, shell_hint);
    };
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let mut buf = Vec::new();
        let _ = out.read_to_end(&mut buf);
        let _ = tx.send(buf);
    });
    let deadline = Instant::now() + wait;
    let status = loop {
        match child.try_wait() {
            Ok(Some(s)) => break s,
            Ok(None) if Instant::now() < deadline => std::thread::sleep(Duration::from_millis(5)),
            _ => {
                kill_tree(&mut child);
                return (false, format!("/doctor: no answer in {} s; run `nexo doctor` in a shell", wait.as_secs()));
            }
        }
    };
    // the child has exited, so its end of the pipe is closed unless a grandchild kept it: do not wait on that
    let bytes = rx.recv_timeout(Duration::from_secs(1)).unwrap_or_default();
    let mut text = String::from_utf8_lossy(&bytes).trim_end().to_string();
    text.push_str("\n(`nexo doctor` in a shell also calls the provider)");
    (status.success(), text)
}

/// Ends the probe and everything it started. A key command is a grandchild of this process and keeps
/// the output pipe open, so killing only the probe would leave it running and the reader waiting on it.
/// Unix: the probe leads its own process group and the whole group is signalled. Windows has no groups,
/// so the tree under it goes (`taskkill /T`), called while the probe is still alive.
fn kill_tree(child: &mut std::process::Child) {
    #[cfg(unix)]
    // SAFETY: a plain signal to the process group the probe created for itself.
    unsafe {
        libc::kill(-(child.id() as i32), libc::SIGKILL);
    }
    #[cfg(windows)]
    {
        use std::process::{Command, Stdio};
        let _ = Command::new("taskkill")
            .args(["/T", "/F", "/PID", &child.id().to_string()])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status();
    }
    let _ = child.kill();
    let _ = child.wait();
}
