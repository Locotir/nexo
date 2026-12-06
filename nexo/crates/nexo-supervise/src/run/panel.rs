use super::*;

/// Where the sources look.
#[derive(Clone, Debug)]
pub struct Setup {
    pub logs_root: Option<PathBuf>,
    pub scan_hours: u64,
    /// The program that lists the other tool's running sessions, and its arguments.
    pub list_cmd: Option<(String, Vec<String>)>,
    pub list_every: Secs,
    pub poll_every_ms: u64,
}

impl Setup {
    /// The usual places on this machine. Nothing is created; a place that does not exist is skipped.
    pub fn detect(policy: &Policy) -> Setup {
        let home = nexo_core::paths::user_home();
        Setup {
            logs_root: home.map(|h| h.join(".claude").join("projects")),
            scan_hours: policy.scan_hours,
            list_cmd: Some(("claude".to_string(), vec!["agents".to_string(), "--json".to_string()])),
            list_every: 10,
            poll_every_ms: 1000,
        }
    }

    /// No external sources at all (tests, or a person who turned them off).
    pub fn none() -> Setup {
        Setup { logs_root: None, scan_hours: 12, list_cmd: None, list_every: 10, poll_every_ms: 1000 }
    }

    pub fn supervisor(&self, policy: Policy, nexo: NexoSource) -> Supervisor {
        let mut s = Supervisor::new(policy);
        s.nexo = Some(nexo.clone());
        s.add(Box::new(nexo));
        for src in self.other_tool_sources() {
            s.add(src);
        }
        // the other nexo sessions and the team lanes: from their heartbeats and state files under the person's own
        // folders, so only the setup that lists the other tool's sessions too (`detect`, this machine's) reads them; a
        // test setup with fake places never touches the real ones.
        if self.list_cmd.is_some() {
            for src in Self::fleet_sources() {
                s.add(src);
            }
        }
        s
    }

    /// What reads the other tool's sessions: its logs, and the program that lists the running ones.
    pub fn other_tool_sources(&self) -> Vec<Box<dyn crate::source::Source>> {
        let mut out: Vec<Box<dyn crate::source::Source>> = Vec::new();
        if let Some(root) = &self.logs_root {
            out.push(Box::new(JsonlSource::new(root.clone(), self.scan_hours)));
        }
        if let Some((prog, args)) = &self.list_cmd {
            out.push(Box::new(ListSource::new(prog.clone(), args.clone(), self.list_every)));
        }
        out
    }

    /// The cheap sources of the status bar's fleet chip: the other nexo sessions' heartbeats and the team's
    /// lane files, files only (the mail root is read when it exists).
    pub fn fleet_sources() -> Vec<Box<dyn crate::source::Source>> {
        let mut out: Vec<Box<dyn crate::source::Source>> = Vec::new();
        let root = nexo_core::mailbox::mail_root();
        if root.is_dir() {
            out.push(Box::new(LiveSource::new(root)));
        }
        out.push(Box::new(crate::source_team::TeamSource::new()));
        out
    }
}

/// The wall clock in seconds.
pub fn now_secs() -> Secs {
    nexo_core::auth::now() as Secs
}

/// Where a [`Panel`] keeps its files and listens. The default has neither: nothing is written.
#[derive(Clone, Debug, Default)]
pub struct Options {
    /// The hook socket. If another supervisor already answers there, the panel forwards the person's
    /// actions to it instead of listening itself.
    pub socket: Option<PathBuf>,
    /// The folder of `audit.jsonl` and `state.json`.
    pub dir: Option<PathBuf>,
    /// Fail rather than forward when the socket is taken (the daemon).
    pub must_listen: bool,
}

impl Options {
    /// The usual places under the nexo data folder.
    pub fn detect() -> Options {
        Options {
            socket: Some(crate::socket::default_path()),
            dir: Some(crate::socket::default_dir()),
            must_listen: false,
        }
    }
}

/// What the polling thread, the socket thread and the panel share.
pub(super) struct Core {
    pub(super) sup: Mutex<Supervisor>,
    /// Held while the sources are being read, so a hook can wait for the round in flight.
    pub(super) polling: Mutex<()>,
    pub(super) version: AtomicU64,
    pub(super) state_file: Option<PathBuf>,
}

impl Core {
    /// Poll every source and fold the result in. The sources run outside the lock a drawing frame wants.
    pub(super) fn round(&self, now: Secs) {
        let _turn = self.polling.lock();
        let mut taken = self.sup.lock().map(|mut g| std::mem::take(&mut g.sources)).unwrap_or_default();
        let polled: Vec<Polled> = taken.iter_mut().map(|s| poll_source(s.as_mut(), now)).collect();
        if let Ok(mut g) = self.sup.lock() {
            // a source added while the round ran stays
            taken.append(&mut g.sources);
            g.sources = taken;
            g.fold(polled, now);
            self.after(&g, now);
        }
    }

    pub(super) fn after(&self, g: &Supervisor, now: Secs) {
        if self.version.swap(g.version, Ordering::Relaxed) != g.version {
            if let Some(p) = &self.state_file {
                let _ = write_state(p, &g.rows(now), now);
            }
        }
    }

    pub(super) fn handle(&self, req: crate::socket::Request) -> crate::socket::Reply {
        let now = now_secs();
        if matches!(&req, crate::socket::Request::Hook { kind: crate::socket::HookKind::Stop, .. }) {
            // the turn that just ended may not have been read yet
            self.round(now);
        }
        match self.sup.lock() {
            Ok(mut g) => {
                let r = g.handle(req, now);
                self.after(&g, now);
                r
            }
            Err(_) => crate::socket::Reply::ok(serde_json::json!({})),
        }
    }
}

/// A supervisor polling in the background for as long as this handle lives.
pub struct Panel {
    pub(super) core: Arc<Core>,
    /// Dropped with the panel: the polling thread sees the channel close and ends.
    pub(super) _stop: std::sync::mpsc::Sender<()>,
    pub(super) remote: Option<PathBuf>,
    pub(super) _server: Option<crate::socket::Server>,
}

impl Panel {
    /// Reads only: no socket, no files.
    pub fn start(setup: &Setup, policy: Policy, nexo: NexoSource) -> Panel {
        Panel::start_with(setup, policy, nexo, &Options::default()).expect("no socket to take")
    }

    pub fn start_with(setup: &Setup, policy: Policy, nexo: NexoSource, opts: &Options) -> std::io::Result<Panel> {
        let mut sup = setup.supervisor(policy, nexo);
        if let Some(d) = &opts.dir {
            sup.audit = Some(Audit::new(d.join("audit.jsonl")));
        }
        let core = Arc::new(Core {
            sup: Mutex::new(sup),
            polling: Mutex::new(()),
            version: AtomicU64::new(0),
            state_file: opts.dir.as_ref().map(|d| d.join("state.json")),
        });
        let (mut server, mut remote) = (None, None);
        if let Some(path) = &opts.socket {
            let c = core.clone();
            match crate::socket::serve(path, Arc::new(move |r| c.handle(r))) {
                Ok(s) => server = Some(s),
                Err(e) if e.kind() == std::io::ErrorKind::AddrInUse && !opts.must_listen => remote = Some(path.clone()),
                Err(e) => return Err(e),
            }
        }
        // The thread sleeps once per period inside `recv_timeout`, not in short steps that check a flag, so an
        // idle panel wakes once a period instead of twenty times a second; dropping the panel closes the
        // channel and wakes the thread at once.
        let (stop, gone) = std::sync::mpsc::channel::<()>();
        let (c, every) = (core.clone(), std::time::Duration::from_millis(setup.poll_every_ms.max(100)));
        std::thread::spawn(move || {
            c.round(now_secs());
            while let Err(std::sync::mpsc::RecvTimeoutError::Timeout) = gone.recv_timeout(every) {
                c.round(now_secs());
            }
        });
        Ok(Panel { core, _stop: stop, remote, _server: server })
    }

    pub fn version(&self) -> u64 {
        self.core.version.load(Ordering::Relaxed)
    }

    /// The mails between sessions from `since` on, newest last (at most 40), one row per mail.
    pub fn mail_feed(&self, since: Secs) -> Vec<MailRow> {
        self.core.sup.lock().map(|g| g.mail_feed(since)).unwrap_or_default()
    }

    /// Add a source to a panel that is already polling.
    pub fn add_source(&self, source: Box<dyn Source>) {
        if let Ok(mut g) = self.core.sup.lock() {
            g.add(source);
        }
    }

    pub fn rows(&self, now: Secs) -> Vec<AgentRow> {
        self.core.sup.lock().map(|g| g.rows(now)).unwrap_or_default()
    }

    /// Let the supervisor ask a model (only used if the policy has a `[model]` section).
    pub fn set_judge(&self, judge: std::sync::Arc<dyn crate::model::Judge>) {
        if let Ok(mut g) = self.core.sup.lock() {
            g.set_judge(judge);
        }
    }

    /// News for the policy tab: the errors of loading the policy, why a model is not in use.
    pub fn set_notes(&self, notes: Vec<String>) {
        if let Ok(mut g) = self.core.sup.lock() {
            g.notes = notes;
            g.version += 1;
            self.core.version.store(g.version, Ordering::Relaxed);
        }
    }

    /// The effective policy as lines of text, then the notes, then the model's spend of this hour.
    pub fn policy_lines(&self) -> Vec<String> {
        let now = now_secs();
        let Ok(mut g) = self.core.sup.lock() else { return Vec::new() };
        let mut out: Vec<String> = Vec::new();
        for n in &g.notes {
            out.push(format!("! {n}"));
        }
        match g.model_usage(now) {
            Some((usd, calls, cap_usd, cap_calls)) => {
                out.push(format!("model this hour: ${usd:.3} of ${cap_usd:.2} · {calls} of {cap_calls} calls"));
            }
            None if g.policy.model.is_some() => out.push("model: named in the policy but not in use".into()),
            None => out.push("model: none (rules only, no network)".into()),
        }
        out.push(String::new());
        match toml::to_string_pretty(&g.policy) {
            Ok(t) => out.extend(t.lines().map(String::from)),
            Err(e) => out.push(format!("! cannot show the policy: {e}")),
        }
        out
    }

    /// Whether every session is paused.
    pub fn paused_all(&self) -> bool {
        self.core.sup.lock().map(|g| g.paused_all).unwrap_or(false)
    }

    /// The text a nudge to this session starts from.
    pub fn template(&self, key: &str) -> String {
        self.core.sup.lock().map(|g| g.template(key, now_secs())).unwrap_or_default()
    }

    /// Queue the person's nudge for the session's next stop.
    pub fn nudge(&self, key: &str, text: &str) -> Result<(), String> {
        let owns = self
            .core
            .sup
            .lock()
            .map_err(|_| "supervisor unavailable".to_string())?
            .nexo
            .as_ref()
            .is_some_and(|n| n.owns(key));
        if owns || self.remote.is_none() {
            let mut g = self.core.sup.lock().map_err(|_| "supervisor unavailable".to_string())?;
            let res = g.queue_manual(key, text, now_secs());
            self.core.version.store(g.version, Ordering::Relaxed);
            return res;
        }
        let p = self.remote.as_ref().unwrap();
        let req = crate::socket::Request::Nudge { key: key.into(), text: text.into() };
        let reply = crate::socket::ask(p, &req, crate::socket::HOOK_TIMEOUT)
            .ok_or_else(|| "supervisor did not answer; delivery is unknown".to_string())?;
        if reply.ok {
            Ok(())
        } else {
            Err(reply.out.as_str().unwrap_or("supervisor rejected message").to_string())
        }
    }

    /// Pause (or resume) one session, or all of them.
    pub fn pause(&self, key: Option<&str>, on: bool) {
        if let Ok(mut g) = self.core.sup.lock() {
            g.set_pause(key, on, now_secs());
            self.core.version.store(g.version, Ordering::Relaxed);
        }
        if let Some(p) = &self.remote {
            let req = crate::socket::Request::Pause { key: key.map(String::from), on };
            let _ = crate::socket::ask(p, &req, crate::socket::HOOK_TIMEOUT);
        }
    }

    /// True when another process owns the hook socket and this panel forwards to it.
    pub fn is_remote(&self) -> bool {
        self.remote.is_some()
    }
}

/// Write the rows to `path` as JSON, atomically (a reader sees the old file or the new one, never half).
pub fn write_state(path: &Path, rows: &[AgentRow], now: Secs) -> std::io::Result<()> {
    let items: Vec<serde_json::Value> = rows
        .iter()
        .map(|r| {
            serde_json::json!({
                "key": r.key, "name": r.name, "source": r.source.label(), "program": r.program, "state": r.state.label(),
                "since": r.since, "idle_secs": r.idle_secs, "last_step": r.last_step,
                "cost_usd": r.cost_usd, "model": r.model, "cwd": r.cwd, "parent": r.parent, "paused": r.paused,
                "last_action": r.last_action.as_ref().map(|(t, at)| serde_json::json!({"text": t, "at": at})),
            })
        })
        .collect();
    let doc = serde_json::json!({ "at": now, "agents": items });
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let tmp = path.with_extension(format!("json.{}.tmp", std::process::id()));
    std::fs::write(&tmp, serde_json::to_vec_pretty(&doc)?)?;
    std::fs::rename(&tmp, path)
}

impl std::fmt::Debug for Panel {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Panel").field("version", &self.version()).finish()
    }
}
