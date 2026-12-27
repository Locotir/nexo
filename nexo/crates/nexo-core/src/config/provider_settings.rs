use super::*;

/// How long a reply may go quiet when the provider names no limit (see [`ProviderConfig::idle_timeout`]).
pub const IDLE_TIMEOUT_SECS: u64 = 300;

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct ProviderConfig {
    /// `openai-chat`, `openai-responses`, `anthropic`, `gemini`, ...
    pub protocol: String,
    /// Up to (not including) the protocol's path, e.g. `https://api.deepseek.com`
    /// or `https://api.deepseek.com/v1` (the adapter adds `/chat/completions`).
    pub base_url: String,
    /// The environment variable that holds the key.
    pub api_key_env: Option<String>,
    /// A command that prints the key (`pass show deepseek`), run in the system's shell.
    pub api_key_cmd: Option<String>,
    /// A file that holds the key (what `/model` writes a typed key to, readable only by you).
    pub api_key_file: Option<PathBuf>,
    /// The entry of the credential store (`nexo auth login`) read when no other
    /// source gives a key; none: the provider's own name.
    pub auth: Option<String>,
    /// The subscription login this provider is signed in with (`copilot`,
    /// `chatgpt`, `codex`, `xai`, `qwen`): `nexo auth login <provider>` runs it,
    /// and its tokens are refreshed before a request.
    pub login: Option<String>,
    /// Extra headers on every request.
    pub headers: BTreeMap<String, String>,
    /// Models offered in the picker (the vendor's list is added when it has one).
    pub models: Vec<String>,
    pub default_model: Option<String>,
    /// Prices per model, per million tokens.
    pub pricing: BTreeMap<String, Pricing>,
    /// How this provider charges (see [`Billing`]); none: worked out from the login and the address
    /// ([`ProviderConfig::billing`]).
    pub billing: Option<Billing>,
    /// Context windows per model, when known.
    pub context_window: BTreeMap<String, u32>,
    /// The most the provider's backend takes in one request whatever the model's own window (a subscription
    /// that serves less than the API: `codex` 272000). Applies to every model it serves; none: no cap.
    pub window_cap: Option<u32>,
    /// Largest reply per model, when known (the agent caps `max_tokens` by it).
    pub max_output: BTreeMap<String, u32>,
    /// The reasoning levels each model takes, as `/model` found them (`/effort` offers these).
    pub efforts: BTreeMap<String, Vec<String>>,
    /// Usable advertised defaults, hydrated alongside `efforts`, never written to user config.
    #[serde(skip)]
    pub advertised_effort: BTreeMap<String, String>,
    /// Inference target of the distinct, advertised Codex multi-agent preset. Not a wire level.
    #[serde(skip)]
    pub multi_agent_effort: BTreeMap<String, String>,
    /// Live /effort selection. A removal during this session must not silently change a request.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub requested_effort: BTreeMap<String, String>,
    /// The reasoning level chosen per model (`/effort`); it wins over `agent.reasoning`.
    pub effort: BTreeMap<String, String>,
    /// Per-model capability overrides (`[providers.<name>.model_overrides.<model>]`), taking highest precedence
    /// over live, cached, catalogue, and preset metadata.
    pub model_overrides: BTreeMap<String, ModelOverride>,
    /// Settings a protocol may read (`api_version`, `bearer`, `cache`, ...), the `[providers.name.extra]` table; the README lists them.
    pub extra: BTreeMap<String, toml::Value>,
}

impl ProviderConfig {
    /// Copy settings saved under old Codex fast aliases to the base when it has no setting.
    pub fn normalize_fast_settings(&mut self) {
        fn copy<T: Clone>(map: &mut BTreeMap<String, T>, aliases: &[(String, String)]) {
            for (old, base) in aliases {
                if let Some(value) = map.get(old).cloned() {
                    map.entry(base.clone()).or_insert(value);
                }
            }
        }
        let aliases: Vec<_> = self
            .effort
            .keys()
            .chain(self.efforts.keys())
            .chain(self.requested_effort.keys())
            .chain(self.pricing.keys())
            .chain(self.context_window.keys())
            .chain(self.max_output.keys())
            .chain(self.model_overrides.keys())
            .filter_map(|name| crate::fast::option_base(self, name).map(|base| (name.clone(), base.to_string())))
            .collect();
        copy(&mut self.effort, &aliases);
        copy(&mut self.efforts, &aliases);
        copy(&mut self.requested_effort, &aliases);
        copy(&mut self.pricing, &aliases);
        copy(&mut self.context_window, &aliases);
        copy(&mut self.max_output, &aliases);
        copy(&mut self.model_overrides, &aliases);
    }
}

/// Per-model capability overrides configured by the user under `[providers.<name>.model_overrides.<model>]`.
/// Any field set here takes highest precedence over live discovery, cache, models.dev, and presets.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct ModelOverride {
    pub context_window: Option<u32>,
    pub max_output: Option<u32>,
    pub vision: Option<bool>,
    pub efforts: Option<Vec<String>>,
    pub pricing: Option<Pricing>,
}

/// How a provider charges, which decides what the context curator saves.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Billing {
    /// Per token at the model's prices: a token read from the cache costs what its price says.
    Api,
    /// A subscription metered as a share of its 5-hour or weekly use: weighed at the model's prices.
    Plan,
    /// A plan that counts every token alike, read from the cache or not: the cache saves nothing, so the
    /// curator sends as few tokens as it safely can.
    Tokens,
    /// A model on this machine: nothing to pay.
    Local,
}

impl Billing {
    pub fn as_str(self) -> &'static str {
        match self {
            Billing::Api => "api",
            Billing::Plan => "plan",
            Billing::Tokens => "tokens",
            Billing::Local => "local",
        }
    }
}

/// How long `api_key_cmd` may run unless `extra.api_key_cmd_secs` says otherwise. The lookup happens on every
/// request, so a password manager waiting for an unlock or a tty must not hold it for good; the time is long
/// enough for a person to answer a biometric or master-password prompt.
const KEY_CMD_LIMIT: std::time::Duration = std::time::Duration::from_secs(20);

/// Ends `pid` and everything it started. The command runs as the leader of its own process group, so a
/// pipeline or a `;` list is stopped whole: killing the shell alone would leave its children running with
/// the stdout pipe open. Windows has no groups, so the tree under the shell goes (`taskkill /T`).
fn kill_tree(pid: u32) {
    #[cfg(unix)]
    // SAFETY: a plain signal to a process group this process created.
    unsafe {
        libc::kill(-(pid as i32), libc::SIGKILL);
    }
    #[cfg(windows)]
    {
        let _ = std::process::Command::new("taskkill")
            .args(["/T", "/F", "/PID", &pid.to_string()])
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .status();
    }
}

/// Extracts the first non-empty trimmed line from a secret source (such as `pass show` output,
/// which often appends metadata lines after the key). HTTP header values reject line breaks.
fn first_key_line(raw: &str) -> Option<String> {
    raw.lines().map(str::trim).find(|l| !l.is_empty()).map(str::to_string)
}

/// What `cmd` prints when it succeeds within `limit`; None when it fails, prints nothing, or is still running
/// at the limit (it and what it started are killed then). Stdin is null, so it cannot prompt on the tty. It is
/// not cached: a command that mints short-lived tokens, or that works once the person unlocks the manager,
/// must run again. It blocks the thread for up to `limit`: async code calls it through `spawn_blocking`.
pub(super) fn run_key_cmd(cmd: &str, limit: std::time::Duration) -> Option<String> {
    use std::io::Read;
    use std::process::Stdio;
    let mut command = crate::shell::shell().command(cmd);
    command.stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::null());
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        command.process_group(0);
    }
    let mut child = command.spawn().ok()?;
    // read on a thread of its own, so a command that prints a lot cannot fill the pipe and stall
    let mut out = child.stdout.take()?;
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let mut bytes = Vec::new();
        let _ = out.read_to_end(&mut bytes);
        let _ = tx.send(bytes);
    });
    let end = std::time::Instant::now() + limit;
    let status = loop {
        match child.try_wait() {
            Ok(Some(s)) => break s,
            Ok(None) if std::time::Instant::now() < end => std::thread::sleep(std::time::Duration::from_millis(10)),
            Ok(None) => {
                // the group first, while its leader still holds the id; the pipe closes with the last of them
                kill_tree(child.id());
                let _ = child.kill();
                let _ = child.wait();
                // once per process, and only the command's first word: its output may be the key
                static SAID: std::sync::Once = std::sync::Once::new();
                SAID.call_once(|| {
                    let word = cmd.split_whitespace().next().unwrap_or_default();
                    tracing::warn!("api_key_cmd `{word}` did not finish in {}s and was stopped", limit.as_secs_f32());
                });
                return None;
            }
            Err(_) => return None,
        }
    };
    // a child the command left running can hold the pipe open: wait for the output only a moment
    let bytes = rx.recv_timeout(std::time::Duration::from_secs(1)).ok()?;
    let raw = String::from_utf8_lossy(&bytes);
    status.success().then(|| first_key_line(&raw)).flatten()
}

impl ProviderConfig {
    /// How long `api_key_cmd` may run: `extra.api_key_cmd_secs` (1 to 600) when set, else 20 s.
    pub fn key_cmd_limit(&self) -> std::time::Duration {
        let secs = self.extra.get("api_key_cmd_secs").and_then(toml::Value::as_integer);
        secs.filter(|s| (1..=600).contains(s)).map_or(KEY_CMD_LIMIT, |s| std::time::Duration::from_secs(s as u64))
    }

    pub fn new(protocol: &str, base_url: &str, api_key_env: Option<&str>) -> ProviderConfig {
        ProviderConfig {
            protocol: protocol.into(),
            base_url: base_url.trim_end_matches('/').into(),
            api_key_env: api_key_env.map(String::from),
            ..Default::default()
        }
    }

    /// How long a reply may go without a byte before the request counts as failed: `extra.idle_timeout`, in
    /// seconds, 0 for never. A server that loads a large model before it answers needs more than a hosted
    /// one, so the limit is the provider's to set; unset (or not a whole number of seconds) it is 300 s.
    pub fn idle_timeout(&self) -> Option<std::time::Duration> {
        let secs = self.extra.get("idle_timeout").and_then(|v| v.as_integer()).and_then(|n| u64::try_from(n).ok());
        match secs.unwrap_or(IDLE_TIMEOUT_SECS) {
            0 => None,
            n => Some(std::time::Duration::from_secs(n)),
        }
    }

    /// True when requests need a key: a source is named or a login is expected.
    pub fn needs_key(&self) -> bool {
        self.api_key_env.is_some() || self.api_key_cmd.is_some() || self.api_key_file.is_some() || self.login.is_some()
    }

    /// True when the provider can be used: it needs no key, or one is found.
    pub fn ready(&self, name: &str) -> bool {
        !self.needs_key() || self.resolve_key_for(name).is_some()
    }

    /// The key: the variable, the file, the command, then the credential store
    /// under `auth` (or `name`); None when none gives one.
    pub fn resolve_key_for(&self, name: &str) -> Option<String> {
        self.resolve_key()
            .or_else(|| crate::auth::get(self.auth.as_deref().unwrap_or(name)).and_then(|c| first_key_line(c.secret())))
    }

    /// The key from the variable, the file, the command, then (when `auth`
    /// names an entry) the credential store; None when none gives one.
    pub fn resolve_key(&self) -> Option<String> {
        if let Some(v) = &self.api_key_env {
            if let Ok(k) = std::env::var(v) {
                if let Some(k) = first_key_line(&k) {
                    return Some(k);
                }
            }
        }
        if let Some(f) = &self.api_key_file {
            if let Ok(k) = std::fs::read_to_string(f) {
                if let Some(k) = first_key_line(&k) {
                    return Some(k);
                }
            }
        }
        if let Some(cmd) = &self.api_key_cmd {
            if let Some(k) = run_key_cmd(cmd, self.key_cmd_limit()) {
                return Some(k);
            }
        }
        let entry = self.auth.as_deref()?;
        crate::auth::get(entry).and_then(|c| first_key_line(c.secret()))
    }

    /// How this provider charges: `billing` when set, else `plan` for a subscription login, `local` for a
    /// server on this machine, `api` otherwise.
    pub fn billing(&self) -> Billing {
        if let Some(b) = self.billing {
            return b;
        }
        if self.login.is_some() {
            Billing::Plan
        } else if self.on_this_machine() {
            Billing::Local
        } else {
            Billing::Api
        }
    }

    /// Whether the base URL is an address of this machine.
    pub fn on_this_machine(&self) -> bool {
        let host = self.base_url.split("://").nth(1).unwrap_or(&self.base_url);
        let host = host.split('/').next().unwrap_or_default();
        let host = match host.strip_prefix('[') {
            Some(v6) => v6.split(']').next().unwrap_or_default(),
            None => host.rsplit_once(':').map_or(host, |(h, _)| h),
        };
        matches!(host, "localhost" | "127.0.0.1" | "::1" | "0.0.0.0")
    }

    pub fn pricing_for(&self, model: &str) -> Option<Pricing> {
        self.model_override(model).and_then(|o| o.pricing).or_else(|| {
            self.pricing.get(model).copied().or_else(|| {
                // `deepseek-chat*` matches `deepseek-chat`; the longest matching prefix wins
                self.pricing
                    .iter()
                    .filter(|(k, _)| k.ends_with('*') && model.starts_with(&k[..k.len() - 1]))
                    .max_by_key(|(k, _)| k.len())
                    .map(|(_, p)| *p)
            })
        })
    }

    /// Exact or longest `*`-prefix match in `model_overrides`.
    pub fn model_override(&self, model: &str) -> Option<&ModelOverride> {
        self.model_overrides.get(model).or_else(|| {
            self.model_overrides
                .iter()
                .filter(|(k, _)| k.ends_with('*') && model.starts_with(&k[..k.len() - 1]))
                .max_by_key(|(k, _)| k.len())
                .map(|(_, ov)| ov)
        })
    }
}

/// What a request does at `agent.max_turns` tool rounds.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum OnLimit {
    /// The model gets a progress report and decides to stop or to go on.
    #[default]
    Checkpoint,
    /// The request stops and the person is asked to continue.
    Ask,
}

impl<'de> Deserialize<'de> for OnLimit {
    /// An unknown word reads as the default.
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<OnLimit, D::Error> {
        let s = String::deserialize(d)?;
        Ok(if s.trim().eq_ignore_ascii_case("ask") { OnLimit::Ask } else { OnLimit::Checkpoint })
    }
}

#[cfg(test)]
mod fast_settings_tests {
    use super::*;
    #[test]
    fn old_fast_settings_fill_only_missing_base_settings() {
        let mut p: ProviderConfig = toml::from_str(
            r#"
            login = "codex"
            [effort]
            "m-fast" = "high"
            [efforts]
            "m-fast" = ["low", "high"]
            [requested_effort]
            "m-fast" = "low"
            [context_window]
            "m-fast" = 123
            [max_output]
            "m-fast" = 42
            "n-fast" = 43
            m = 99
            [pricing."m-fast"]
            input = 1.0
            output = 2.0
        "#,
        )
        .unwrap();
        let mut other = p.clone();
        other.login = None;
        other.normalize_fast_settings();
        assert!(!other.effort.contains_key("m"));
        p.normalize_fast_settings();
        assert_eq!(p.effort["m"], "high");
        assert_eq!(p.efforts["m"], ["low", "high"]);
        assert_eq!(p.requested_effort["m"], "low");
        assert_eq!(p.context_window["m"], 123);
        assert_eq!(p.max_output["m"], 99);
        assert_eq!(p.max_output["n"], 43);
        assert_eq!(p.pricing["m"], p.pricing["m-fast"]);
    }
}
