//! The `task` tool: a sub-agent the model hands a self-contained piece of work.
//! It runs its own loop with its own tools and answers with a report; only the
//! report enters the main conversation, so a wide search costs the main context
//! one message.
//!
//! Kinds of sub-agent:
//! - `explore`: reads and searches where the main agent may, changes nothing;
//! - `general` (the default): every tool but `task`, each call asked for like the main agent's;
//! - custom ones from `.nexo/agents/*.md` (the project) and `~/.nexo/agents/*.md`
//!   (the person), a front matter with `name`, `description`, `tools`, `model` and
//!   `rounds`, and a body that is the sub-agent's instructions.
//!
//! A request carries the short text of `task` ([`short_text`]): the kinds by name, the person's own with the
//! start of their description. The whole descriptions answer a call that names a kind there is not.
//!
//! Every sub-agent runs as its own task and job. With `background: true` the call returns at once and
//! the report comes in the note of the ended job. Without it the call waits for the report, unless the
//! person writes or presses the key: then the sub-agent goes to the background and the call returns.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, OnceLock};
use std::time::Duration;

use async_trait::async_trait;
use futures::StreamExt;
use nexo_core::compat::map_tool;
use nexo_core::config::ProviderConfig;
use nexo_core::error::{ErrorKind, ProviderError};
use nexo_core::jobs::JobKind;
use nexo_core::message::{Message, Part, Role};
use nexo_core::pricing::Pricing;
use nexo_core::provider::{ModelRequest, ToolSpec};
use nexo_core::stream::{FinishReason, StreamEvent, Usage};
use nexo_core::subs::{SubItem, SubRun, SubState};
use nexo_core::tool::{Compact, Tool, ToolContext, ToolKind, ToolOutput, ToolSet};
use serde_json::{json, Value};
use tokio_util::sync::CancellationToken;

use crate::audit::Why;
use crate::brief::{self, Brief, BriefConfig};
use crate::client::{ModelClient, Target};

#[cfg(test)]
mod context_tests;
mod guard;
#[cfg(test)]
mod lane_tests;
mod launch;
mod ledger;
#[cfg(test)]
mod ledger_tests;
mod profile;
mod provider;
#[cfg(test)]
mod provider_tests;
mod run;
mod skill;
#[cfg(test)]
mod tests;
mod tool;
mod types;

use guard::*;
pub use profile::*;
use provider::*;
pub use run::*;
pub(crate) use types::*;

/// What a sub-agent needs from the agent that runs it: leave to run a call
/// (the main agent's permissions and asks), and a place to put what it spent.
#[async_trait]
pub trait Host: Send + Sync {
    /// `Err` holds why the call may not run. `agent` is the name of the sub-agent asking.
    /// `hook`: what a PreToolUse hook decided (`allow` runs a call that would be asked about, `ask` asks).
    /// Both answers say who decided, for the audit log.
    async fn permit(
        &self,
        call_id: &str,
        agent: &str,
        tool: &dyn Tool,
        args: &Value,
        cancel: &CancellationToken,
        hook: Option<crate::hooks::Decision>,
    ) -> Result<Why, (String, Why)>;
    /// Fast lock-free check whether any hook is registered for `event`.
    fn has_hook(&self, _event: &str) -> bool {
        true
    }
    /// Runs the hooks of `event` the way the main turn does (they are told which sub-agent in `fields`).
    async fn hook(&self, _event: &str, _subject: &str, _fields: Value) -> crate::hooks::Outcome {
        Default::default()
    }
    /// Fast lock-free check whether tool audit logging is enabled.
    fn has_audit(&self) -> bool {
        true
    }
    /// A tool call of a sub-agent is over: its line in the audit log (when that is on).
    async fn audit(&self, _call: AuditCall<'_>) {}
    /// A sub-agent is about to ask the model: `Err` says a spend limit is reached (counting the calls in flight).
    /// `Ok` holds the output cap to send, lowered when the budget left could not pay a full reply, and a hold to
    /// keep until the call is billed. `pricing`: the sub-agent's prices for `model`, none: the main agent's.
    async fn reserve(
        &self,
        _model: &str,
        _pricing: Option<Pricing>,
        _input_tokens: u64,
        max_tokens: u32,
    ) -> Result<(u32, crate::budget::Flight), String> {
        Ok((max_tokens, crate::budget::Flight::default()))
    }
    /// Whether a spend limit is set, which `reserve` holds the calls in flight against.
    async fn spend_limited(&self) -> bool {
        false
    }
    /// Bills a sub-agent's model call to the session and says what it cost. `pricing`: the prices the call was
    /// reserved at; none: priced as the main agent prices `model`. `other`: it ran on another provider than the
    /// main agent's (the audit log says so).
    async fn spent(&self, model: &str, usage: Usage, pricing: Option<Pricing>, other: bool) -> f64;
    /// The conversation so far, to brief the sub-agent from. Shared so the caller copies it off the
    /// session lock and off the runtime.
    async fn history(&self) -> Arc<Vec<Message>> {
        Arc::new(Vec::new())
    }
    /// The conversation so far together with its append-only history version when known.
    async fn history_versioned(&self) -> (Arc<Vec<Message>>, Option<u64>) {
        (self.history().await, None)
    }
    /// The sub-agent is about to write `path`: what it holds now, for a rewind.
    async fn before_write(&self, _path: PathBuf) {}
    /// Where a sub-agent started now starts from. None: an agent with no session behind it, whose sub-agents keep
    /// no lane and read no conversation but their own.
    async fn origin(&self) -> Option<Origin> {
        None
    }
}

/// Where a sub-agent starts from, taken once as it starts: the session it is started in, and the conversation
/// as it stands at that moment.
pub struct Origin {
    /// The session's id and its file; none when it is saved nowhere, and the sub-agent then keeps no lane.
    pub session: Option<(String, PathBuf)>,
    /// The messages so far. The sub-agent may `recall` these (`p:m00042`), and none said after them.
    pub history: Arc<Vec<Message>>,
    /// Whether the agent that starts it is offered `recall`: only then is it told the lane's name with the report.
    pub recall: bool,
}

/// Set once the agent's state exists (the tool is made before it).
pub type HostCell = Arc<OnceLock<Arc<dyn Host>>>;

use nexo_core::claims::{plain_path, Claims};

/// Gives back the files a sub-agent held when it ends, also when it is stopped half way or dropped.
struct Release {
    claims: Claims,
    owner: String,
}

impl Drop for Release {
    fn drop(&mut self) {
        self.claims.release(&self.owner);
    }
}

/// The clause that names a sub-agent's lane to the agent that started it. The lane is read when that agent
/// asks, never sent to it.
fn lane_note(id: &str, messages: usize) -> String {
    match messages {
        0 => String::new(),
        1 => format!("\n\n[lane {id}: 1 message kept, recall {id}:m00001]"),
        n => format!("\n\n[lane {id}: {n} messages kept, recall {id}:m00001 to {id}:m{n:05}]"),
    }
}

/// The fact line for messages the main model sent that the sub-agent never read before it ended.
fn unread_note(n: usize) -> String {
    match n {
        0 => String::new(),
        1 => "\n\n1 message you sent it arrived after its last step and was not read.".into(),
        n => format!("\n\n{n} messages you sent it arrived after its last step and were not read."),
    }
}

/// What the parent is told when an isolated sub-agent ends: its branch and what it changed, or that its
/// worktree had no changes and is gone.
fn worktree_note(wt: &nexo_core::worktree::Worktree) -> String {
    match nexo_core::worktree::finish(wt) {
        nexo_core::worktree::Finished::Removed => {
            "\n\n[worktree] the sub-agent changed nothing; its worktree was removed".into()
        }
        nexo_core::worktree::Finished::Kept(c) => format!(
            "\n\n[worktree] the sub-agent worked in its own worktree.\nbranch: {}\npath: {}\n{} commit(s), {} uncommitted path(s). Changes:\n{}\nTo take them: git merge {}  (remove: nexo worktree remove {})",
            wt.branch,
            wt.path.display(),
            c.commits,
            c.dirty.len(),
            if c.stat.is_empty() { "(only commits; see git diff)".to_string() } else { c.stat },
            wt.branch,
            wt.name
        ),
    }
}

/// Runs the SubagentStop hooks with the report; returns the lines for hooks that failed.
async fn stop_hooks(
    hooks: &[nexo_core::config::HookConfig],
    cwd: &Path,
    session_id: &str,
    agent: &str,
    report: &str,
) -> Vec<String> {
    crate::hooks::run(
        hooks,
        "subagent_stop",
        Some(agent),
        &json!({"agent_type": agent, "report": report}),
        cwd,
        session_id,
    )
    .await
    .failures
}

#[derive(Clone)]
pub struct SubAgent {
    client: Arc<dyn ModelClient>,
    target: Target,
    /// Every tool but `task`.
    all: ToolSet,
    profiles: Vec<Profile>,
    /// The text of `task` in a request ([`short_text`] of the kinds).
    short: String,
    host: HostCell,
    brief: BriefConfig,
    /// The providers set up, by name: a sub-agent may be sent to another one.
    providers: std::collections::BTreeMap<String, ProviderConfig>,
    /// Sub-agents that can change files run beside each other too (see [`Claims`]; the session's are in the tool context).
    parallel: bool,
    /// SubagentStart and SubagentStop hooks.
    hooks: Vec<nexo_core::config::HookConfig>,
    /// Commands run in a new worktree (`[agent] worktree_setup`).
    worktree_setup: Vec<String>,
    /// The session's context policy (`[context]`), which each sub-agent runs over its own messages (none: plain).
    context: Option<nexo_core::config::ContextConfig>,
    /// The reply size a sub-agent asks for, as the main agent's (`[agent] max_tokens`), under its model's limits.
    max_tokens: u32,
    /// Optional dedicated model (`model` or `provider/model`) for read-only `explore` sub-agents (`[agent] explore_model`).
    explore_model: Option<String>,
    /// Token cap for sub-agent reports (`[agent] subagent_report`; 0 = uncapped).
    report_tokens: usize,
    mounted_projects: crate::project_tool::MountedProjects,
    launch_gate: Arc<tokio::sync::RwLock<()>>,
    /// This is the `task` tool of a `lead`: it refuses another lead and keeps at most [`LEAD_WORKERS`] workers running.
    lead: bool,
    /// The job ids of the workers this lead started. Held while a worker is counted and registered, so two calls
    /// at once cannot both take the last place.
    lead_workers: Arc<tokio::sync::Mutex<Vec<u32>>>,
    /// The lane of the sub-agent this `task` tool belongs to (a lead's), once it has one: the lanes of the workers
    /// it starts name it, and that lead alone among sub-agents reads them. Never set for the main agent's tool.
    own_lane: Arc<OnceLock<String>>,
}

impl SubAgent {
    /// The names of the kinds of sub-agent it starts.
    pub(crate) fn kinds(&self) -> Vec<String> {
        self.profiles.iter().map(|p| p.name.clone()).collect()
    }

    pub fn new(
        client: Arc<dyn ModelClient>,
        target: Target,
        all: &ToolSet,
        profiles: Vec<Profile>,
        host: HostCell,
    ) -> SubAgent {
        let mut tools = ToolSet::new();
        for spec in all.specs() {
            if let Some(t) = all.get(&spec.name) {
                if !matches!(spec.name.as_str(), "task" | "workflow" | "project_board" | "project_knowledge") {
                    tools.add(t.clone());
                }
            }
        }
        let profiles = if profiles.is_empty() { builtin() } else { profiles };
        SubAgent {
            client,
            target,
            all: tools,
            short: short_text(&profiles),
            profiles,
            host,
            brief: BriefConfig { tokens: 0, ..Default::default() },
            providers: Default::default(),
            parallel: false,
            hooks: Vec::new(),
            worktree_setup: Vec::new(),
            context: None,
            max_tokens: nexo_core::config::DEFAULT_MAX_TOKENS,
            explore_model: None,
            report_tokens: crate::brief::REPORT_TOKENS,
            mounted_projects: Arc::new(std::sync::Mutex::new(Vec::new())),
            launch_gate: Arc::new(tokio::sync::RwLock::new(())),
            lead: false,
            lead_workers: Default::default(),
            own_lane: Default::default(),
        }
    }

    pub fn with_mounted_projects(mut self, mounted: crate::project_tool::MountedProjects) -> SubAgent {
        self.mounted_projects = mounted;
        self
    }

    /// The session's context policy: each sub-agent sends what it keeps of its own messages, as the main turn
    /// does (without it, everything).
    pub fn with_context(mut self, cfg: nexo_core::config::ContextConfig) -> SubAgent {
        self.context = Some(cfg);
        self
    }

    /// The reply size each sub-agent asks for: the main agent's `[agent] max_tokens`.
    pub fn with_max_tokens(mut self, n: u32) -> SubAgent {
        self.max_tokens = n;
        self
    }

    /// Dedicated model (`model` or `provider/model`) for read-only `explore` sub-agents (`[agent] explore_model`).
    pub fn with_explore_model(mut self, model: Option<String>) -> SubAgent {
        self.explore_model = model.map(|s| s.trim().to_string()).filter(|s| !s.is_empty());
        self
    }

    /// Token cap for a sub-agent's final report (`[agent] subagent_report`; 0 = uncapped).
    pub fn with_report_tokens(mut self, tokens: u32) -> SubAgent {
        self.report_tokens = tokens as usize;
        self
    }

    /// The commands to run in the worktree of a sub-agent with `isolation: worktree`.
    pub fn with_worktree_setup(mut self, cmds: Vec<String>) -> SubAgent {
        self.worktree_setup = cmds;
        self
    }

    /// The hooks that hear when a sub-agent starts and stops.
    pub fn with_hooks(mut self, hooks: Vec<nexo_core::config::HookConfig>) -> SubAgent {
        self.hooks = hooks;
        self
    }

    /// Hands every sub-agent a briefing picked from the conversation (see [`crate::brief`]).
    pub fn with_brief(mut self, cfg: BriefConfig) -> SubAgent {
        self.brief = cfg;
        self
    }

    /// The providers a sub-agent may be sent to, besides the main agent's.
    pub fn with_providers(mut self, providers: std::collections::BTreeMap<String, ProviderConfig>) -> SubAgent {
        self.providers = providers;
        self
    }

    /// Lets the sub-agents of one message that can change files run at the same time.
    pub fn with_parallel(mut self, on: bool) -> SubAgent {
        self.parallel = on;
        self
    }

    pub fn profiles(&self) -> &[Profile] {
        &self.profiles
    }

    /// Whether a sub-agent of `p` has a tool that may change something (anything but reads and searches).
    fn can_write(&self, p: &Profile) -> bool {
        let set = self.tools_for(p);
        let writes = set
            .names()
            .filter_map(|n| set.get(n))
            .any(|t| !matches!(t.kind(), ToolKind::Read | ToolKind::Search | ToolKind::Network));
        writes
    }

    /// How a call for the sub-agent kind `name` is scheduled: a kind that can change files is a write (it runs
    /// on its own) unless `parallel` is on. The `task` tool and the workflow runner both ask this.
    pub(crate) fn kind_of(&self, name: &str) -> ToolKind {
        match self.profiles.iter().find(|p| p.name == name) {
            // with `parallel` they run beside each other too: the claims keep their files apart
            Some(p) if !self.can_write(p) || self.parallel => ToolKind::Search,
            // an unknown kind is refused at once: nothing to keep apart
            None => ToolKind::Search,
            Some(_) => ToolKind::Write,
        }
    }

    /// The tools a sub-agent of `p` gets.
    fn tools_for(&self, p: &Profile) -> ToolSet {
        let mut set = ToolSet::new();
        for spec in self.all.specs() {
            let Some(t) = self.all.get(&spec.name) else { continue };
            let listed = match &p.tools {
                // note, todo and recall are the parent's: a kind that does not list them does not get them.
                // So are the mail tools: they are bound to the parent session's mailbox and a sub-agent has no
                // session of its own, so what it sent would go out as the parent; its way back is its report
                None => !nexo_core::tool::catalog::PARENT_ONLY.contains(&spec.name.as_str()),
                Some(l) => l.iter().any(|n| n == &spec.name),
            };
            // `diagnostics` starts language servers, which may run the project's build scripts
            let readable = (matches!(t.kind(), ToolKind::Read | ToolKind::Search)
                || (spec.name == "web_fetch" && t.kind() == ToolKind::Network))
                && !matches!(spec.name.as_str(), "jobs" | "diagnostics");
            if listed && (!p.read_only || readable) {
                set.add(t.clone());
            } else if listed && spec.name == "debug" && p.name != "research" {
                // a read-only kind may look at and steer a session another agent started, nothing more
                set.add(std::sync::Arc::new(nexo_tools::debug::Debug::steer_only()));
            }
        }
        set
    }

    /// A clean start does not offer the shared-memory tools, even to custom profiles. `lane` is where the run
    /// these tools are for puts the name of its lane, for the `task` of a lead.
    fn tools_for_launch(&self, profile: &Profile, start_clean: bool, lane: &Arc<OnceLock<String>>) -> ToolSet {
        let mut all = self.tools_for(profile);
        // a lead is the one kind that delegates: its `task` starts workers, never another lead, and counts its own
        if profile.name == LEAD {
            let (lead_workers, own_lane) = (Default::default(), lane.clone());
            all.add(Arc::new(SubAgent { lead: true, lead_workers, own_lane, ..self.clone() }));
        }
        if !start_clean {
            return all;
        }
        let mut clean = ToolSet::new();
        for spec in all.specs() {
            if !matches!(spec.name.as_str(), "shared_memory_read" | "shared_memory_write") {
                if let Some(tool) = all.get(&spec.name) {
                    clean.add(tool.clone());
                }
            }
        }
        clean
    }
}
