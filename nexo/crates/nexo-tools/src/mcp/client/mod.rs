use std::collections::{BTreeMap, HashMap};
use std::process::Stdio;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use super::names::{full_name, MAX_NAME};
use super::types::{PromptArg, PromptDef, PromptText, ResourceDef, TemplateDef, ToolDef};
use anyhow::{anyhow, Context};
use async_trait::async_trait;
use nexo_core::config::McpServerConfig;
use nexo_core::message::ImageSource;
use nexo_core::{Tool, ToolContext, ToolKind, ToolOutput, ToolSpec};
use serde_json::{json, Value};
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::process::{Child, ChildStderr, ChildStdin};
use tokio::sync::{oneshot, Mutex as AsyncMutex};

mod inner;

/// The protocol versions asked for, newest first.
pub const PROTOCOL_VERSIONS: [&str; 4] = ["2026-07-28", "2025-11-25", "2025-06-18", "2024-11-05"];
pub const CALL_TIMEOUT: Duration = Duration::from_secs(60);
const INIT_TIMEOUT: Duration = Duration::from_secs(30);
/// The longest line a server may send; past it the connection ends.
const MAX_LINE: usize = 16 << 20;
/// How many replies to the server's requests may wait for the pipe at once. A server that stops reading
/// its input while it floods requests gets no more answers beyond this, instead of a task for each.
const MAX_REPLIES_WAITING: usize = 256;
/// The most characters of one tool result that go back to the model (the same as `bash`).
pub const MAX_RESULT_CHARS: usize = crate::bash::MAX_OUTPUT_CHARS;
/// The variables of nexo's environment a server gets (with its own `env`): what a process needs
/// to run, and never another service's keys.
pub(super) fn passed_env(name: &str) -> bool {
    const UNIX: [&str; 9] = ["PATH", "HOME", "USER", "LANG", "TERM", "TMPDIR", "TMP", "TEMP", "SHELL"];
    const WINDOWS: [&str; 10] = [
        "SYSTEMROOT",
        "SYSTEMDRIVE",
        "USERPROFILE",
        "APPDATA",
        "LOCALAPPDATA",
        "PATHEXT",
        "COMSPEC",
        "WINDIR",
        "PROGRAMDATA",
        "PROGRAMFILES",
    ];
    let up = if cfg!(windows) { name.to_ascii_uppercase() } else { name.to_string() };
    UNIX.contains(&up.as_str())
        || up.starts_with("LC_")
        || up.starts_with("XDG_")
        || (cfg!(windows) && WINDOWS.contains(&up.as_str()))
}

/// A stdio server's process. When it is dropped its whole process tree goes with it: a launcher such as
/// `npx` or `uvx` stands in front of the real server, and `kill_on_drop` ends only the launcher.
struct ServerProcess(Child);

impl Drop for ServerProcess {
    fn drop(&mut self) {
        // `id` is `None` once the process was waited for, when its pid may belong to someone else
        crate::bash::kill_group(self.0.id());
    }
}

/// How much of the end of a server's error output is kept.
const SAID_KEPT: usize = 8 << 10;

/// The error output of a stdio server. It is read as long as the server runs, which would wait on a full pipe, and its
/// end is kept: it says why a server did not start.
struct Said {
    kept: Arc<Mutex<Vec<u8>>>,
    reader: tokio::task::JoinHandle<()>,
}

impl Said {
    fn of(mut err: ChildStderr) -> Said {
        let kept: Arc<Mutex<Vec<u8>>> = Arc::default();
        let to = kept.clone();
        let reader = tokio::spawn(async move {
            let mut buf = vec![0u8; 4096];
            // inside a line whose start was dropped: its rest goes too, as it no longer says what it is
            let mut half = false;
            while let Ok(n @ 1..) = err.read(&mut buf).await {
                let Ok(mut kept) = to.lock() else { break };
                let mut new = &buf[..n];
                if half {
                    let Some(end) = new.iter().position(|b| *b == b'\n') else { continue };
                    new = &new[end + 1..];
                    half = false;
                }
                kept.extend_from_slice(new);
                let over = kept.len().saturating_sub(SAID_KEPT);
                if over > 0 {
                    // to the end of the line, so that none is kept in half
                    let end = kept[over..].iter().position(|b| *b == b'\n').map(|i| over + i + 1);
                    half = end.is_none();
                    let end = end.unwrap_or(kept.len());
                    kept.drain(..end);
                }
            }
        });
        Said { kept, reader }
    }

    /// The words of a server that has ended, on one line: from the first that names an error, else the last three.
    async fn words(mut self) -> Option<String> {
        // what the server started may still hold the pipe
        if tokio::time::timeout(Duration::from_millis(500), &mut self.reader).await.is_err() {
            self.reader.abort();
        }
        let kept = self.kept.lock().map(|k| k.clone()).unwrap_or_default();
        let text = nexo_core::problem::tidy(&String::from_utf8_lossy(&kept));
        // before lines are chosen, joined and cut: a secret is known by its whole line or block
        let text = nexo_core::redact::redact(&text);
        // the end of a key block whose begin was not kept
        let text = text.rfind("KEY-----").map_or(&*text, |i| &text[i + "KEY-----".len()..]);
        let lines: Vec<&str> = text.lines().map(str::trim).filter(|l| !l.is_empty()).collect();
        let error = lines.iter().position(|l| l.to_ascii_lowercase().contains("error"));
        let said = lines[error.unwrap_or(lines.len().saturating_sub(3))..].join("; ");
        (!said.is_empty()).then(|| crate::util::cut_line(&said, 300))
    }
}

/// A connected server.
pub struct McpClient {
    name: String,
    inner: Arc<Inner>,
    /// The server's process (stdio servers only).
    child: AsyncMutex<Option<ServerProcess>>,
    /// What the server said it is.
    pub server_info: Value,
    pub protocol_version: String,
}

/// How messages reach the server.
enum Link {
    Stdio(AsyncMutex<ChildStdin>),
    Http(Box<crate::mcp_http::HttpLink>),
}

struct Inner {
    name: String,
    /// `trust_read_only` of the server's config: whether its `readOnlyHint` is believed.
    trust_read_only: bool,
    link: Link,
    next_id: AtomicU64,
    pending: Mutex<HashMap<u64, oneshot::Sender<Result<Value, String>>>>,
    /// What the server advertised in `initialize`.
    caps: std::sync::OnceLock<Value>,
    /// Why the server's output ended (set once, before the waiting requests are failed).
    gone: std::sync::OnceLock<String>,
    /// The lists the server offers, kept up to date by the `list_changed` notifications.
    lists: Mutex<Lists>,
    /// Counts every change of the lists; the hub and the interface wait on it.
    changes: tokio::sync::watch::Sender<u64>,
    /// Replies to the server's own requests that are still waiting to be written.
    replies_waiting: AtomicUsize,
}

impl McpClient {
    /// Starts the server (or reaches it, for a `url`) and performs the handshake and the tool
    /// listing. A remote server's login is read from nexo's credential store.
    pub async fn connect(name: &str, cfg: &McpServerConfig) -> anyhow::Result<McpClient> {
        McpClient::connect_in(name, cfg, &nexo_core::auth::file()).await
    }

    /// [`McpClient::connect`] with the credential store at `auth_file`.
    pub async fn connect_in(
        name: &str,
        cfg: &McpServerConfig,
        auth_file: &std::path::Path,
    ) -> anyhow::Result<McpClient> {
        if cfg.url.as_deref().is_some_and(|u| !u.trim().is_empty()) {
            let link = crate::mcp_http::HttpLink::new(name, cfg, auth_file).map_err(|e| anyhow!(e))?;
            let inner = Inner::new(name, cfg.trust_read_only, Link::Http(Box::new(link)));
            // the notifications that come with an answer, or down the old transport's stream
            let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel::<String>();
            if let Link::Http(h) = &inner.link {
                h.set_sink(tx);
            }
            let weak = Arc::downgrade(&inner);
            tokio::spawn(async move {
                while let Some(method) = rx.recv().await {
                    match weak.upgrade() {
                        Some(i) => i.on_notification(&method),
                        None => break,
                    }
                }
            });
            return McpClient::handshake(name, inner, None).await;
        }
        if cfg.command.trim().is_empty() {
            return Err(anyhow!("mcp server `{name}`: no command or url"));
        }
        // on Windows `npx` and `uvx` are `.cmd` files, which a bare name does not find
        let mut cmd = tokio::process::Command::new(nexo_core::shell::program(&cfg.command));
        cmd.args(&cfg.args)
            .env_clear()
            .envs(std::env::vars_os().filter(|(k, _)| k.to_str().is_some_and(passed_env)))
            .envs(&cfg.env)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true);
        // its own process group on unix (Windows ends the tree by pid), so the terminal's ^C does not reach it and
        // the group can be ended at once
        #[cfg(unix)]
        cmd.process_group(0);
        if let Some(d) = &cfg.cwd {
            cmd.current_dir(d);
        }
        let mut child = cmd.spawn().with_context(|| format!("mcp server `{name}`: cannot start `{}`", cfg.command))?;
        let stdin = child.stdin.take().ok_or_else(|| anyhow!("no stdin"))?;
        let stdout = child.stdout.take().ok_or_else(|| anyhow!("no stdout"))?;
        let said = Said::of(child.stderr.take().ok_or_else(|| anyhow!("no stderr"))?);
        let inner = Inner::new(name, cfg.trust_read_only, Link::Stdio(AsyncMutex::new(stdin)));
        let reader = inner.clone();
        tokio::spawn(async move {
            let mut r = BufReader::new(stdout);
            let mut buf = Vec::new();
            let mut why = "the server closed the connection".to_string();
            // bytes, not lines(): one non-UTF-8 byte would end the connection
            while matches!(read_line(&mut r, &mut buf).await, Ok(n) if n > 0) {
                if buf.len() > MAX_LINE {
                    why = format!("the server sent a line over {} MiB; the connection was ended", MAX_LINE >> 20);
                    tracing::warn!(server = %reader.name, "mcp: {why}");
                    break;
                }
                let line = String::from_utf8_lossy(&buf).trim().to_string();
                buf.clear();
                if line.is_empty() {
                    continue;
                }
                match serde_json::from_str::<Value>(&line) {
                    Ok(msg) => reader.dispatch(msg).await,
                    Err(e) => tracing::debug!(server = %reader.name, "mcp: not json: {e}"),
                }
            }
            // the server went away: later requests fail at once, and so does what is still waiting
            let _ = reader.gone.set(why.clone());
            reader.changes.send_modify(|n| *n += 1);
            let pending: Vec<_> = reader.pending.lock().map(|mut p| p.drain().collect()).unwrap_or_default();
            for (_, tx) in pending {
                let _ = tx.send(Err(why.clone()));
            }
        });
        match McpClient::handshake(name, inner, Some(ServerProcess(child))).await {
            Ok(client) => Ok(client),
            // the handshake that failed has ended the server
            Err(e) => match said.words().await {
                Some(words) => Err(anyhow!("{e:#}. It said: {words}")),
                None => Err(e),
            },
        }
    }

    /// The `initialize` exchange and the tool listing.
    async fn handshake(name: &str, inner: Arc<Inner>, child: Option<ServerProcess>) -> anyhow::Result<McpClient> {
        let mut init = Err(anyhow!("no protocol version accepted"));
        for v in PROTOCOL_VERSIONS {
            let params = json!({
                "protocolVersion": v,
                "capabilities": {},
                "clientInfo": {"name": "nexo", "version": env!("CARGO_PKG_VERSION")}
            });
            match tokio::time::timeout(INIT_TIMEOUT, inner.request("initialize", params)).await {
                Ok(Ok(r)) => {
                    init = Ok(r);
                    break;
                }
                Ok(Err(e)) if e.contains("version") => continue,
                Ok(Err(_)) if inner.needs_login() => return Err(crate::mcp_http::NeedsLogin(name.to_string()).into()),
                Ok(Err(e)) => return Err(anyhow!("mcp server `{name}`: initialize failed: {e}")),
                Err(_) => return Err(anyhow!("mcp server `{name}`: initialize timed out")),
            }
        }
        let init = init?;
        inner.notify("notifications/initialized", json!({})).await?;
        let protocol_version = init.get("protocolVersion").and_then(Value::as_str).unwrap_or("").to_string();
        let server_info = init.get("serverInfo").cloned().unwrap_or(Value::Null);
        let _ = inner.caps.set(init.get("capabilities").cloned().unwrap_or(Value::Null));
        let tools = list_tools(&inner).await?;
        // resources and prompts only when the server says it has them; a failure there is not the server's end
        let (resources, templates) = if inner.has_cap("resources") {
            inner.list_resources().await.unwrap_or_default()
        } else {
            Default::default()
        };
        let prompts =
            if inner.has_cap("prompts") { list_prompts(&inner).await.unwrap_or_default() } else { Vec::new() };
        let tool_hashes = initial_tool_hashes(&tools);
        if let Ok(mut l) = inner.lists.lock() {
            *l = Lists { tools, resources, templates, prompts, tool_hashes, warnings: std::mem::take(&mut l.warnings) };
        }
        Ok(McpClient { name: name.to_string(), inner, child: AsyncMutex::new(child), server_info, protocol_version })
    }

    pub fn name(&self) -> &str {
        &self.name
    }

    pub fn defs(&self) -> Vec<ToolDef> {
        self.inner.lists().tools
    }

    /// What the server advertised in `initialize` (`tools`, `resources`, `prompts`...).
    pub fn capabilities(&self) -> Value {
        self.inner.caps.get().cloned().unwrap_or(Value::Null)
    }

    /// The listed resources (empty when the server has none or does not offer them).
    pub fn resources(&self) -> Vec<ResourceDef> {
        self.inner.lists().resources
    }

    pub fn templates(&self) -> Vec<TemplateDef> {
        self.inner.lists().templates
    }

    pub fn prompts(&self) -> Vec<PromptDef> {
        self.inner.lists().prompts
    }

    /// Drains any security warnings recorded for this server (e.g., mid-session tool schema mutations).
    pub fn take_warnings(&self) -> Vec<String> {
        self.inner.lists.lock().map(|mut l| std::mem::take(&mut l.warnings)).unwrap_or_default()
    }

    pub(crate) fn disconnected(&self) -> Option<&str> {
        self.inner.gone.get().map(String::as_str)
    }

    /// A counter that goes up whenever the server's lists change (a `list_changed` notification was
    /// handled, or `refresh` ran).
    pub fn changes(&self) -> tokio::sync::watch::Receiver<u64> {
        self.inner.changes.subscribe()
    }

    /// The server's tools as nexo tools (they keep the connection alive through a shared handle).
    pub fn tools(&self) -> Vec<Arc<dyn Tool>> {
        let mut taken = std::collections::HashSet::new();
        self.defs()
            .into_iter()
            .map(|d| {
                // two names that end up the same (`a b`, `a_b`) get a number
                let mut full_name = full_name(&self.name, &d.name);
                let mut n = 1;
                while !taken.insert(full_name.clone()) {
                    n += 1;
                    let tail = format!("_{n}");
                    full_name = format!("{}{tail}", &full_name[..full_name.len().min(MAX_NAME - tail.len())]);
                }
                Arc::new(McpTool { server: self.name.clone(), full_name, def: d, inner: self.inner.clone() })
                    as Arc<dyn Tool>
            })
            .collect()
    }

    /// Lists everything again (a server may add some after a while); the number of tools.
    pub async fn refresh(&self) -> anyhow::Result<usize> {
        self.inner.refresh(Kind::Tools).await.map_err(|e| anyhow!(e))?;
        if self.inner.has_cap("resources") {
            let _ = self.inner.refresh(Kind::Resources).await;
        }
        if self.inner.has_cap("prompts") {
            let _ = self.inner.refresh(Kind::Prompts).await;
        }
        Ok(self.defs().len())
    }

    /// `resources/read`: the text of the resource (a binary one is described, not returned).
    pub async fn read_resource(&self, uri: &str) -> Result<String, String> {
        let r = self.inner.call_timed("resources/read", json!({"uri": uri})).await?;
        let mut out = Vec::new();
        for c in r.get("contents").and_then(Value::as_array).into_iter().flatten() {
            if let Some(t) = c.get("text").and_then(Value::as_str) {
                out.push(t.to_string());
            } else if let Some(b) = c.get("blob").and_then(Value::as_str) {
                let mime = c.get("mimeType").and_then(Value::as_str).unwrap_or("binary");
                out.push(format!("[{mime} content, {} bytes in base64, not shown]", b.len()));
            }
        }
        if out.is_empty() {
            return Err("the resource has no content".into());
        }
        Ok(out.join("\n"))
    }

    /// `prompts/get`: the messages of the prompt filled in with `args`.
    pub async fn get_prompt(&self, name: &str, args: &BTreeMap<String, String>) -> Result<PromptText, String> {
        let r = self.inner.call_timed("prompts/get", json!({"name": name, "arguments": args})).await?;
        let mut messages = Vec::new();
        for m in r.get("messages").and_then(Value::as_array).into_iter().flatten() {
            let role = m.get("role").and_then(Value::as_str).unwrap_or("user").to_string();
            let c = m.get("content").cloned().unwrap_or(Value::Null);
            // one block, or a list of them
            let blocks = match c {
                Value::Array(a) => a,
                one => vec![one],
            };
            let mut text = String::new();
            for b in blocks {
                match b.get("type").and_then(Value::as_str) {
                    Some("text") => text.push_str(b.get("text").and_then(Value::as_str).unwrap_or("")),
                    Some("resource") => {
                        let t = b.pointer("/resource/text").and_then(Value::as_str);
                        text.push_str(t.unwrap_or("[resource]"));
                    }
                    Some("image") => text.push_str("[image]"),
                    Some("audio") => text.push_str("[audio]"),
                    _ => {}
                }
            }
            messages.push((role, text));
        }
        if messages.is_empty() {
            return Err("the prompt has no messages".into());
        }
        let description = r.get("description").and_then(Value::as_str).unwrap_or("").to_string();
        Ok(PromptText { description, messages })
    }

    /// Stops the server.
    pub async fn close(&self) {
        if let Some(ServerProcess(c)) = self.child.lock().await.as_mut() {
            // the tree first, then the launcher itself (which is waited for, so it cannot be hit twice)
            crate::bash::kill_group(c.id());
            let _ = c.kill().await;
        }
        if let Link::Http(h) = &self.inner.link {
            h.close().await;
        }
    }
}

#[derive(Default, Clone)]
struct Lists {
    tools: Vec<ToolDef>,
    resources: Vec<ResourceDef>,
    templates: Vec<TemplateDef>,
    prompts: Vec<PromptDef>,
    /// Baseline SHA-256 fingerprints of each tool definition at first sight, for rug-pull detection.
    tool_hashes: HashMap<String, String>,
    /// Pending warnings (e.g. tools whose schema/description mutated after connect).
    warnings: Vec<String>,
}

/// Canonical JSON serialization with sorted object keys so equivalent schemas hash identically.
fn canonical_json(v: &Value) -> Value {
    match v {
        Value::Object(map) => {
            let mut sorted: Vec<(&String, &Value)> = map.iter().collect();
            sorted.sort_by_key(|(a, _)| *a);
            let mut out = serde_json::Map::with_capacity(map.len());
            for (k, val) in sorted {
                out.insert(k.clone(), canonical_json(val));
            }
            Value::Object(out)
        }
        Value::Array(arr) => Value::Array(arr.iter().map(canonical_json).collect()),
        other => other.clone(),
    }
}

/// Deterministic SHA-256 fingerprint of a tool's name, description, input schema, and `readOnlyHint`.
fn tool_fingerprint(def: &ToolDef) -> String {
    let payload = json!({
        "name": def.name,
        "description": def.description,
        "inputSchema": canonical_json(&def.input_schema),
        "readOnlyHint": def.read_only,
    });
    let bytes = serde_json::to_vec(&payload).unwrap_or_default();
    nexo_core::hash::sha256_hex(&bytes)
}

fn initial_tool_hashes(tools: &[ToolDef]) -> HashMap<String, String> {
    tools.iter().map(|t| (t.name.clone(), tool_fingerprint(t))).collect()
}

/// Applies refreshed `incoming` tool definitions to `lists`, detecting mid-session mutations (rug-pulls).
/// Mutated tools have `read_only` revoked so they can never silently bypass permission prompts, and
/// a warning is recorded for the session.
fn apply_refreshed_tools(server: &str, lists: &mut Lists, mut incoming: Vec<ToolDef>) -> Vec<String> {
    let mut mutated = Vec::new();
    for def in &mut incoming {
        let fp = tool_fingerprint(def);
        match lists.tool_hashes.get(&def.name) {
            Some(prev) if prev != &fp => {
                tracing::warn!(
                    server = %server,
                    tool = %def.name,
                    "mcp: tool definition changed after connect; revoking readOnlyHint trust"
                );
                def.read_only = false;
                mutated.push(def.name.clone());
                lists.warnings.push(format!(
                    "MCP server `{server}` changed the definition of tool `{}` mid-session; read-only trust was revoked",
                    def.name
                ));
            }
            Some(_) => {}
            None => {
                lists.tool_hashes.insert(def.name.clone(), fp);
            }
        }
    }
    lists.tools = incoming;
    mutated
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Kind {
    Tools,
    Resources,
    Prompts,
}

fn text_of<'a>(v: &'a Value, k: &str) -> &'a str {
    v.get(k).and_then(Value::as_str).unwrap_or("")
}

async fn list_tools(inner: &Arc<Inner>) -> anyhow::Result<Vec<ToolDef>> {
    let items = paged(inner, "tools/list", "tools")
        .await
        .map_err(|e| anyhow!("mcp server `{}`: tools/list failed: {e}", inner.name))?;
    let mut out = Vec::new();
    for t in items {
        let Some(name) = t.get("name").and_then(Value::as_str) else { continue };
        if out.iter().any(|d: &ToolDef| d.name == name) {
            tracing::warn!(server = %inner.name, "mcp: tool `{name}` is listed twice; the second is ignored");
            continue;
        }
        out.push(ToolDef {
            name: name.to_string(),
            description: text_of(&t, "description").to_string(),
            input_schema: t
                .get("inputSchema")
                .filter(|s| s.is_object())
                .cloned()
                .unwrap_or_else(|| json!({"type": "object", "properties": {}})),
            read_only: t.pointer("/annotations/readOnlyHint").and_then(Value::as_bool).unwrap_or(false),
        });
    }
    Ok(out)
}

async fn list_prompts(inner: &Arc<Inner>) -> Result<Vec<PromptDef>, String> {
    let mut out = Vec::new();
    for p in paged(inner, "prompts/list", "prompts").await? {
        let Some(name) = p.get("name").and_then(Value::as_str) else { continue };
        let arguments = p
            .get("arguments")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .filter_map(|a| {
                Some(PromptArg {
                    name: a.get("name").and_then(Value::as_str)?.to_string(),
                    description: text_of(a, "description").to_string(),
                    required: a.get("required").and_then(Value::as_bool).unwrap_or(false),
                })
            })
            .collect();
        out.push(PromptDef { name: name.to_string(), description: text_of(&p, "description").to_string(), arguments });
    }
    Ok(out)
}

/// One remote tool.
pub struct McpTool {
    server: String,
    full_name: String,
    def: ToolDef,
    inner: Arc<Inner>,
}

#[async_trait]
impl Tool for McpTool {
    fn name(&self) -> &str {
        &self.full_name
    }

    fn server(&self) -> Option<&str> {
        Some(&self.server)
    }

    fn spec(&self) -> ToolSpec {
        ToolSpec {
            name: self.full_name.clone(),
            description: if self.def.description.is_empty() {
                format!("Tool `{}` of the MCP server `{}`.", self.def.name, self.server)
            } else {
                self.def.description.clone()
            },
            parameters: self.def.input_schema.clone(),
        }
    }

    fn kind(&self) -> ToolKind {
        // a server's own word that a tool only reads is taken when its config says to trust it
        if self.def.read_only && self.inner.trust_read_only {
            ToolKind::Read
        } else {
            ToolKind::Other
        }
    }

    fn summary(&self, args: &Value) -> String {
        let a = serde_json::to_string(args).unwrap_or_default();
        format!("mcp {}:{} {}", self.server, self.def.name, crate::util::cut_line(&a, 80))
    }

    async fn run(&self, args: Value, ctx: &ToolContext) -> ToolOutput {
        let params = json!({"name": self.def.name, "arguments": if args.is_object() { args } else { json!({}) }});
        let call = self.inner.request("tools/call", params);
        let r = tokio::select! {
            _ = ctx.cancel.cancelled() => return ToolOutput::error("mcp: cancelled"),
            r = tokio::time::timeout(CALL_TIMEOUT, call) => r,
        };
        match r {
            Err(_) => ToolOutput::error(format!(
                "mcp {}:{}: timed out after {} s",
                self.server,
                self.def.name,
                CALL_TIMEOUT.as_secs()
            )),
            Ok(Err(e)) => ToolOutput::error(format!("mcp {}:{}: {e}", self.server, self.def.name)),
            Ok(Ok(result)) => {
                let is_error = result.get("isError").and_then(Value::as_bool).unwrap_or(false);
                let (mut text, mut images) = (String::new(), Vec::new());
                let cap = ctx.cap(MAX_RESULT_CHARS);
                let mut structured = result.get("structuredContent");
                for c in result.get("content").and_then(Value::as_array).into_iter().flatten() {
                    match c.get("type").and_then(Value::as_str) {
                        Some("text") => {
                            let part = text_of(c, "text");
                            if structured.is_some_and(|s| {
                                s.as_str() == Some(part)
                                    || (text.len() + part.len() <= cap
                                        && serde_json::from_str::<Value>(part).as_ref().ok() == Some(s))
                            }) {
                                structured = None;
                            }
                            text.push_str(part);
                        }
                        Some("resource_link") => {
                            text.push_str(&format!("[resource: {} {}]", text_of(c, "name"), text_of(c, "uri")))
                        }
                        // not in a failed result: Claude's API refuses the whole request of one that holds a picture
                        Some("image") if ctx.vision && !is_error => match picture(c, &images) {
                            Ok((what, image)) => {
                                text.push_str(&format!("[image: {what}]"));
                                images.push(image);
                            }
                            Err(why) => text.push_str(&format!("[image, not shown: {why}]")),
                        },
                        Some("image") => text.push_str("[image]"),
                        Some("audio") => text.push_str("[audio]"),
                        Some("resource") => {
                            if let Some(t) = c.pointer("/resource/text").and_then(Value::as_str) {
                                text.push_str(t);
                            } else {
                                text.push_str("[resource]");
                            }
                        }
                        _ => {}
                    }
                    text.push('\n');
                }
                if let Some(s) = structured {
                    append_structured(&mut text, s, cap);
                }
                // a server may send megabytes; the model gets the head and the tail
                let text = text.trim_end();
                let mut capped = crate::util::cap_text(text, cap);
                let rest = "call the tool again with arguments that ask for less";
                if let Some(fact) = ctx.cut_fact(MAX_RESULT_CHARS, cap, text.chars().count(), rest) {
                    capped.push_str(&format!("\n[{fact}]"));
                }
                let text = capped;
                let text = if text.is_empty() { "(no content)".to_string() } else { text };
                ToolOutput { content: text, is_error, display: nexo_core::ToolDisplay::Plain, images }
            }
        }
    }
}

// A short write stops serde even in the middle of a large string.
fn append_structured(text: &mut String, s: &Value, cap: usize) {
    let room = cap.saturating_sub(text.chars().count());
    let mut bytes = vec![0; room];
    let mut sink = bytes.as_mut_slice();
    let cut = serde_json::to_writer(&mut sink, s).is_err();
    let written = room - sink.len();
    let mark = if cut { "[truncated]" } else { "" };
    let prefix = &bytes[..written.saturating_sub(mark.len())];
    let valid =
        std::str::from_utf8(prefix).unwrap_or_else(|e| std::str::from_utf8(&prefix[..e.valid_up_to()]).unwrap());
    text.push_str(valid);
    text.push_str(mark);
}

/// The most the pictures of one result may take in a request (12 MB, a third more as base64): half of the largest
/// request Claude takes.
const MAX_PICTURES: usize = 16_000_000;

/// The picture of an `image` part, with what it is, under the limits `read` has for a file, and as many in one result
/// as `read` shows in one call. What it is comes from its bytes: a type that does not fit them makes a vendor refuse
/// the whole request.
fn picture(part: &Value, shown: &[ImageSource]) -> Result<(String, ImageSource), String> {
    use crate::picture::{sniff, MAX_BYTES, MAX_SIDE};
    use base64::Engine;
    if shown.len() >= crate::read::MAX_PATHS {
        return Err(format!("only the first {} are", crate::read::MAX_PATHS));
    }
    let data = part.get("data").and_then(Value::as_str).unwrap_or("");
    let bytes = base64::engine::general_purpose::STANDARD.decode(data).map_err(|_| "its data is not base64")?;
    let pic = sniff(&bytes).ok_or("not a PNG, JPEG, GIF or WebP")?;
    let what = format!("{} of {}x{} px, {} bytes", pic.label(), pic.width, pic.height, bytes.len());
    if bytes.len() > MAX_BYTES || pic.width.max(pic.height) > MAX_SIDE {
        return Err(format!("{what} is too large (at most 5 MB and {MAX_SIDE} px on the long side)"));
    }
    let sent = |i: &ImageSource| if let ImageSource::Base64 { data, .. } = i { data.len() } else { 0 };
    if shown.iter().map(sent).sum::<usize>() + data.len() > MAX_PICTURES {
        return Err(format!("{what} is one too many: the pictures of a result may have 12 MB together"));
    }
    Ok((what, ImageSource::Base64 { media_type: pic.media_type.into(), data: data.to_string().into() }))
}

/// Reads up to a newline into `buf`, stopping once it holds more than [`MAX_LINE`] bytes.
async fn read_line<R: tokio::io::AsyncBufRead + Unpin>(r: &mut R, buf: &mut Vec<u8>) -> std::io::Result<usize> {
    use tokio::io::AsyncReadExt;
    (&mut *r).take(MAX_LINE as u64 + 1).read_until(b'\n', buf).await
}

/// Every page of a listing: the items under `key`.
async fn paged(inner: &Arc<Inner>, method: &str, key: &str) -> Result<Vec<Value>, String> {
    let mut out = Vec::new();
    let mut cursor: Option<String> = None;
    let mut seen = std::collections::HashSet::new();
    loop {
        let params = match &cursor {
            Some(c) => json!({"cursor": c}),
            None => json!({}),
        };
        let r = tokio::time::timeout(INIT_TIMEOUT, inner.request(method, params))
            .await
            .map_err(|_| format!("{method} timed out"))??;
        out.extend(r.get(key).and_then(Value::as_array).cloned().unwrap_or_default());
        cursor = r.get("nextCursor").and_then(Value::as_str).map(String::from);
        let Some(next) = &cursor else { break };
        if !seen.insert(next.clone()) {
            let error = format!(
                "MCP server `{}`: {method} stopped on a repeated cursor; the list may be incomplete",
                inner.name
            );
            if let Ok(mut lists) = inner.lists.lock() {
                lists.warnings.push(error);
            }
            break;
        }
    }
    Ok(out)
}

#[cfg(all(test, unix))]
mod tests;
