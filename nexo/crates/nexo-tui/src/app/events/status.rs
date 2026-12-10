use super::*;

impl App {
    pub(in crate::app) fn set_skills(&mut self, skills: Vec<nexo_core::skills::Skill>) {
        for s in &skills {
            let mut name = s.name.to_ascii_lowercase();
            if crate::commands::lookup(&name).is_some() || self.pushed_name_taken(&name) {
                // Keep the native command (and existing pushed entries) first. Do not steal
                // another skill's actual name, even when it appears later in the list.
                loop {
                    name.push_str("-skill");
                    if crate::commands::lookup(&name).is_none()
                        && !self.custom_commands.iter().any(|c| c.name == name)
                        && !skills.iter().any(|other| other.name.eq_ignore_ascii_case(&name))
                    {
                        break;
                    }
                }
            }
            // the text is read when the command runs, so an edited skill is used as it is then
            self.custom_commands.push(crate::custom::CustomCommand {
                name,
                description: s.description.clone(),
                body: String::new(),
                path: s.file(),
                hint: String::new(),
                allowed_tools: String::new(),
                origin: "skill".into(),
            });
        }
        self.skills = skills;
    }

    /// `/skills`: what was found and where from.
    pub(in crate::app) fn show_skills(&mut self) {
        if self.skills.is_empty() {
            self.notice(
                Level::Info,
                "no skills found · put a folder with a SKILL.md in .nexo/skills, .agents/skills or .claude/skills (project or home)",
            );
            return;
        }
        let mut lines = vec![format!("{}:", nexo_core::count(self.skills.len(), "skill"))];
        for s in &self.skills {
            let name = self
                .custom_commands
                .iter()
                .find(|c| c.origin == "skill" && c.path == s.file())
                .map_or(s.name.as_str(), |c| c.name.as_str());
            lines.push(format!("  /{}  ({})  {}", name, s.source, s.description));
        }
        self.notice(Level::Info, lines.join("\n"));
    }

    pub fn flash(&mut self, text: &str) {
        self.flash_level(Level::Info, text);
    }

    /// A flash message that says how serious it is (warn and error are coloured; error stays longer).
    pub fn flash_level(&mut self, level: Level, text: &str) {
        self.status = Some((text.to_string(), self.now()));
        self.status_level = level;
        self.status_toasted = false;
        self.dirty = true;
    }

    /// Drops the flash if it is a progress text ("exporting…", "compacting…").
    pub fn clear_progress_flash(&mut self) {
        if self.status.as_ref().is_some_and(|(t, _)| t.ends_with('…')) {
            self.status = None;
        }
    }

    /// Drops a flash whose time is up, even when no tick came to do it.
    pub fn expire_status(&mut self) {
        if let Some((_, t)) = &self.status {
            if self.now().saturating_duration_since(*t).as_millis() >= status_life(self.status_level) as u128 {
                self.status = None;
            }
        }
    }

    /// A newer nexo is on `main`: a card in the conversation, a toast, and a badge that stays
    /// in the title bar until nexo restarts.
    /// nexo checks for a newer release at start and then every hour: the card is shown once, and a
    /// later check that finds still more commits only says so in a toast.
    pub fn update_ready(&mut self, behind: u32) {
        if behind == 0 || self.update_behind.is_some_and(|b| b >= behind) {
            return;
        }
        let first = self.update_behind.is_none();
        self.update_behind = Some(behind);
        if first {
            self.push(Block::Update { behind });
            self.toast(crate::toast::Kind::Info, "nexo update ready: run `nexo update`");
        } else {
            let s = if behind == 1 { "" } else { "s" };
            self.toast(crate::toast::Kind::Info, &format!("nexo update ready: {behind} new commit{s} · `nexo update`"));
        }
    }

    /// A failure as a card. The same one again in the same turn is counted on the card it repeats.
    pub(in crate::app) fn push_problem(&mut self, problem: Box<nexo_core::Problem>) {
        let turn = self.blocks.iter().rposition(Block::starts_request).map_or(0, |i| i + 1);
        let same = (turn..self.blocks.len())
            .rev()
            .find(|&i| matches!(&self.blocks[i], Block::Problem { problem: p, .. } if **p == *problem));
        match same {
            Some(i) => {
                if let Block::Problem { count, .. } = &mut self.blocks[i] {
                    *count += 1;
                }
                self.invalidate(i);
            }
            None => {
                self.push(Block::Problem { problem, count: 1, folded: true });
            }
        }
    }

    pub fn notice(&mut self, level: Level, text: impl Into<String>) {
        let text = text.into();
        // an error is a card; one with no cause of its own (an old session) has its text as the title
        if level == Level::Error {
            self.push_problem(Box::new(nexo_core::Problem::from_text(&text)));
        } else if level != Level::Info || !self.compaction_notice(&text) {
            self.push(Block::Notice { level, text });
        }
    }

    /// Reads the sessions for the usage window's insights when its tab is on show, and takes the result.
    pub fn poll_insights(&mut self) {
        if matches!(&self.modal, Some(Modal::Info(i)) if i.tab == 1) {
            let now = nexo_core::auth::now() as i64;
            let minute = now / 60;
            if self.quota.shown_minute.replace(minute) != Some(minute) {
                self.dirty = true;
                if self.insights.new_day(now) {
                    self.insights.invalidate();
                }
            }
            self.insights.ensure();
        }
        if self.insights.poll() {
            self.dirty = true;
        }
    }

    /// Shows the answer of `/doctor` when its thread has one, or says why there is none.
    pub fn poll_doctor(&mut self) {
        use std::sync::mpsc::TryRecvError;
        let Some(rx) = &self.doctor else { return };
        let (level, text) = match rx.try_recv() {
            Ok((ok, text)) => (if ok { Level::Info } else { Level::Warn }, text),
            Err(TryRecvError::Empty) => return,
            Err(TryRecvError::Disconnected) => {
                (Level::Warn, "/doctor: no answer, run `nexo doctor` in a shell".to_string())
            }
        };
        self.doctor = None;
        self.notice(level, text);
        self.dirty = true;
    }

    /// Runs the bar's script (`[ui] status_command`) when a turn ended or the model changed,
    /// at most once a second, and takes its line when it comes.
    pub fn poll_status_cmd(&mut self) {
        let Some(mut sc) = self.status_cmd.take() else { return };
        let key = format!(
            "{}/{}|{}|{}",
            self.provider,
            self.model,
            self.turns_ended,
            self.session_id.as_deref().unwrap_or("")
        );
        if sc.poll(&key, || self.status_json()) {
            self.dirty = true;
        }
        self.status_cmd = Some(sc);
    }

    /// What the bar's script gets on stdin: one JSON line with what nexo knows of the session.
    pub fn status_json(&self) -> String {
        let (used, window) = match self.gauge() {
            Some((n, d)) => (n, Some(d)),
            None => (self.ctx_tokens().unwrap_or(0), None),
        };
        let percent = window.map(|d| (used as f64 * 100.0 / d as f64).round() as u64);
        let u = &self.session_usage;
        let v = serde_json::json!({
            "session_id": self.session_id,
            "cwd": self.cwd,
            "branch": self.branch,
            "model": { "id": self.model, "provider": self.provider, "effort": self.effort },
            "permission_mode": self.permission_mode.as_str(),
            "context": { "used_tokens": used, "window": window, "percent": percent },
            "tokens": {
                "input": u.input,
                "output": u.output,
                "cache_read": u.cache_read,
                "cache_write": u.cache_write,
                "total": u.total_input() + u.output,
            },
            "cost": { "usd": self.cost, "limit_usd": self.budget.and_then(|(_, _, l, _)| l) },
            "busy": self.busy,
            "turns": self.turns_ended,
            "version": nexo_core::version::get(),
        });
        format!("{v}\n")
    }

    /// The poller behind `/panel`: the fleet watch of the status bar, completed with the other tool's sessions,
    /// the judge and the mail on first use.
    pub(in crate::app) fn panel_handle(&mut self) -> std::sync::Arc<nexo_supervise::Panel> {
        self.panel_with(true)
    }

    /// Starts the watching that feeds the status bar's fleet chip when this process has a mailbox and the mail
    /// root exists: the heartbeats and the lane files only, read once a second, never a model call.
    pub(in crate::app) fn start_fleet_watch(&mut self) {
        if self.panel.is_none() && crate::mailbox().is_some() && nexo_core::mailbox::mail_root().is_dir() {
            self.panel_with(false);
        }
    }

    /// The panel's poller. `full` adds what only `/panel` needs: the other tool's logs and list, the mail ledgers
    /// and the judge (a model), once; without it the sources are the fleet's own files.
    fn panel_with(&mut self, full: bool) -> std::sync::Arc<nexo_supervise::Panel> {
        use nexo_supervise::{run::Setup, Policy};
        let p = match &self.panel {
            Some(p) => p.clone(),
            None => {
                let user = nexo_core::paths::config_dir().join("supervisor.toml");
                let project = std::path::Path::new(".nexo/supervisor.toml");
                let loaded = Policy::load(Some(&user), Some(project));
                self.panel_notes = loaded.errors.iter().map(|e| e.to_string()).collect();
                let policy = loaded.policy;
                let setup = Setup::none();
                let started = nexo_supervise::Panel::start_with(
                    &setup,
                    policy.clone(),
                    self.nexo_src.clone(),
                    &crate::supervise_options(),
                )
                .unwrap_or_else(|_| nexo_supervise::Panel::start(&setup, policy.clone(), self.nexo_src.clone()));
                for src in Setup::fleet_sources() {
                    started.add_source(src);
                }
                started.set_notes(self.panel_notes.clone());
                self.panel_policy = Some(policy);
                let p = std::sync::Arc::new(started);
                self.panel = Some(p.clone());
                p
            }
        };
        if full && !self.panel_full {
            self.panel_full = true;
            let policy = self.panel_policy.clone().unwrap_or_default();
            for src in Setup::detect(&policy).other_tool_sources() {
                p.add_source(src);
            }
            if let Some(m) = policy.model.clone() {
                match tokio::runtime::Handle::try_current() {
                    Ok(rt) => {
                        let client = nexo_supervise::model::default_client();
                        match nexo_supervise::model::judge_for(&m, &self.opts.providers, client, rt) {
                            Ok(j) => p.set_judge(j),
                            Err(e) => self.panel_notes.push(e),
                        }
                    }
                    Err(_) => self.panel_notes.push("the model needs the async runtime, which is not running".into()),
                }
            }
            // the other sessions' mail (the ledgers and receipts on disk), only where this process has a mailbox
            if crate::mailbox().is_some() {
                p.add_source(Box::new(nexo_supervise::source_mail::MailSource::new(nexo_core::mailbox::mail_root())));
            }
            p.set_notes(self.panel_notes.clone());
        }
        p
    }
}
