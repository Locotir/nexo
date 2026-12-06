use super::super::*;

impl App {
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

    pub(in crate::app) fn nothing_chosen(&self) -> bool {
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
    pub(in crate::app) fn open_effort_picker(&mut self) {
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

    pub(in crate::app) fn apply_theme(&mut self, t: Theme) {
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
    pub(in crate::app) fn end_theme_preview(&mut self, keep: bool) {
        if let Some(t) = self.theme_before_preview.take() {
            if !keep {
                self.apply_theme(t);
            }
        }
    }

    /// `/project`: mount/unmount detached projects (checkbox picker), or `new`, `list`, `off`, `archive`, `delete`.
    pub(in crate::app) fn run_project_command(&mut self, arg: Option<String>) {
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
