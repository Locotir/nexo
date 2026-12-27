use super::*;

/// Per-model runtime constraints learned from HTTP 400 rejections of optional request fields.
/// Cleared when the model changes; never written to config.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub(super) struct SessionConstraints {
    pub(super) omit_temperature: bool,
    pub(super) omit_reasoning: bool,
}

pub(super) struct State {
    pub(super) config: Config,
    pub(super) cwd: PathBuf,
    pub(super) tools: ToolSet,
    pub(super) client: Arc<dyn ModelClient>,
    pub(super) target: Target,
    pub(super) session: Session,
    /// What the session sends before its messages, fixed for its life (see `prefix.rs`).
    pub(super) prefix: crate::session::Prefix,
    pub(super) history: crate::history::History,
    /// The output lines of `history`, for the guards of a turn (see `guards.rs`).
    pub(super) lines: SessionLines,
    pub(super) policy: Box<dyn ContextPolicy>,
    /// The curator that builds a request the session's own policy left over the window (see `window_fit.rs`): made
    /// the first time one is, and kept so each later one converts only the messages that changed.
    pub(super) fit_view: Option<context::BuiltIn>,
    /// The tokens of the history and of the last view sent, for /status.
    pub(super) last_view: (u64, u64),
    /// The last view failed and the whole history went with that call (the usage line says `fallback`).
    pub(super) view_failed: bool,
    /// The tokens of the view the curator cut this request to in `window_fit.rs`, when it did (the usage line says
    /// `fitted`); cleared with each new view.
    pub(super) fit_tokens: Option<u64>,
    /// The messages of the last request, to tell which part of the next one repeats it (the cache).
    pub(super) last_sent: crate::history::Sent,
    /// The last request the conversation sent, which a prompt suggestion repeats (the provider's cache) with one message more.
    pub(super) last_request: Option<ModelRequest>,
    pub(super) startup_default: bool,
    pub(super) startup_list: Option<JoinHandle<()>>,
    /// The mends of a broken history already said (each is said once).
    pub(super) mended: HashSet<String>,
    pub(super) perm: Policy,
    pub(super) gate: Arc<dyn PermissionGate>,
    /// No person is there to answer (`nexo -p`, a script): what a person would be left to decide is decided here.
    pub(super) alone: bool,
    pub(super) events: EventTx,
    pub(super) usage: Usage,
    pub(super) cost: f64,
    pub(super) system: String,
    /// Delegation catalogue appended to the `task` tool, cached for the session target (never rebuilt on `/effort`).
    pub(super) task_context: String,
    /// What is known of the model in use (prices, window, largest reply).
    pub(super) limits: Limits,
    /// The window a server on this machine said it has loaded, and for which provider and model.
    pub(super) loaded_window: Option<((String, String), u32)>,
    /// `/fast` asked for the provider's fast request option (it counts only where the provider has one).
    pub(super) fast: bool,
    pub(super) vendor: nexo_providers::modellist::Snapshot,
    /// The models the provider listed when `/fast` last asked, with its name.
    pub(super) live: Option<(String, Vec<String>)>,
    /// When the person's last message was typed (a resumed session: when its file was last written).
    pub(super) last_person_at: Option<std::time::SystemTime>,
    /// Where the request in progress starts in `history`.
    pub(super) turn_start: usize,
    /// Number of messages paged out after the ask in the rolling view for this turn only.
    pub(super) page_rounds: Option<usize>,
    /// Only a turn opened by the person may discard its prefix to fit; a history rewrite invalidates that boundary.
    pub(super) person_turn_version: Option<u64>,
    /// Where the last message of the person that joined the request in progress ends in `history` (0: none did, or
    /// a compaction took it): what the model did after their words is what a check-in may look at.
    pub(super) person_at: usize,
    /// Estimated tokens of the person's unaltered words admitted during this turn. Measured before files and
    /// clock lines are attached: a policy that replaces their text by a pointer must not hide an impossible ask.
    pub(super) turn_words_tokens: u64,
    /// The request in progress is in `history`: a turn stopped before that has no request to say was stopped.
    pub(super) request_in: bool,
    /// The `/loop` prompt whose run the message being added comes from: the session records it with the message
    /// so a resume draws it as the loop's, not the person's. Set only around that one append.
    pub(super) loop_mark: Option<u64>,
    pub(super) turns: u32,
    /// The goal the agent keeps working towards, and the continuation round in progress.
    pub(super) goal: Option<String>,
    pub(super) goal_round: u32,
    /// Where the goal stands: only an active goal is continued when a turn ends.
    pub(super) goal_state: GoalState,
    /// What the person must answer or do while the goal waits for them (see `goal_waits`); None otherwise.
    pub(super) goal_wait: Option<String>,
    /// What the goal panel shows: both wordings of the goal, its stops, steps and spend (see `goal_log`).
    pub(super) goal_log: GoalLog,
    /// The session's cost when the goal was set, to tell what the goal spent.
    pub(super) goal_cost0: f64,
    /// Whether the goal's work changed nothing lately (see `goal_watch`): reset by a change, the person or a goal set.
    pub(super) goal_idle: GoalIdle,
    /// What the goal's work counted since it was set or resumed (see `GoalCounts`).
    pub(super) goal_counts: GoalCounts,
    /// What `[agent] time_report` reports from (only filled when it is on).
    pub(super) time: super::time_report::Tracker,
    /// What `[agent] goal_todo_note` tells from: the open todo items and whether the model was told of them.
    pub(super) todo_note: super::todo_note::TodoNote,
    /// What `[agent] script_nudge` tells from: the recent tool rounds of the turn and the patterns already told.
    pub(super) script_nudge: super::script_nudge::ScriptNudge,
    /// The goal was set or resumed while a turn ran: that turn's reply says nothing about it, so its end does not
    /// judge the goal (see `goal_settle`).
    pub(super) goal_unread: bool,
    /// The request in progress is one the person typed while an active goal's round ran, which that round's tool
    /// rounds did not take in and which ran by itself after it: their words came during the round (see `goal_settle`).
    pub(super) goal_typed: bool,
    /// A goal set while a turn ran, whose `[goal set]` request has not gone yet: the files the person attached to it,
    /// which go with that request (see `goal_request_now`).
    pub(super) goal_pending: Option<Vec<Attachment>>,
    /// The provider's error that ended the last turn, until the goal has decided by it (see `goal_failed`).
    pub(super) failure: Option<Failure>,
    /// The goal waits to ask again after a failure that passes: until then nothing starts by itself (see `quiet`).
    pub(super) goal_sleep: Option<GoalSleep>,
    /// The failures in a row the goal has waited out.
    pub(super) goal_tries: GoalTries,
    /// What files looked like before the agent wrote them: `(history length at the time, file,
    /// its bytes then or None when it did not exist)`, so a rewind can put them back.
    pub(super) checkpoints: Vec<(usize, PathBuf, Option<Vec<u8>>)>,
    /// The spend limit of this session (from `[agent] max_cost`, changed by `/budget`).
    pub(super) budget: Option<f64>,
    /// The 80% warning was given.
    pub(super) budget_warned: bool,
    /// The person was told that the login in use ends soon.
    pub(super) login_warned: bool,
    /// The notice that the model has no price, so a spend limit cannot count it, was given.
    pub(super) unpriced_warned: bool,
    /// Checkpoints taken since the person last wrote (`agent.on_limit`); a goal's rounds, a mail or a job's end do not reset it.
    pub(super) ck_used: u32,
    /// Why the last request ended at a checkpoint cap or for lack of progress, for a goal's pause.
    pub(super) ck_stop: Option<String>,
    /// Messages sent while a turn runs: they join it before its next model call.
    pub(super) inbox: VecDeque<InboxItem>,
    /// What other sessions know, waiting to go with the next request: `(id, title, block)`.
    pub(super) shared: Vec<(String, String, String)>,
    /// Detached project slugs mounted on this session (`/project`).
    pub(super) mounted_projects: Vec<String>,
    pub(crate) project_sync: Option<tokio::sync::mpsc::UnboundedSender<crate::project_sync::Request>>,
    /// Shared mirror of `mounted_projects` read by `project_board`, `project_knowledge`, and `task`.
    pub(super) mounted_mirror: crate::project_tool::MountedProjects,
    /// Files the model has seen, so an unchanged one is not sent again.
    pub(super) reads: Reads,
    /// Identical `bash`/`grep`/`glob` outputs already in view, so repeats return a compact note.
    pub(super) outputs: crate::dedup::OutputDedup,
    /// When the last requests ran (start, end): a file changed inside one was made by the model's own work.
    pub(super) worked: VecDeque<(SystemTime, SystemTime)>,
    /// The notes of the reader passes so far, by material and request.
    pub(super) digests: HashMap<u64, String>,
    /// Commands and sub-agents running in the background.
    pub(super) jobs: Jobs,
    /// The files running sub-agents are changing (the main agent's writes respect them).
    pub(super) claims: nexo_core::claims::Claims,
    /// Sends the sub-agents a round waits for to the background.
    pub(super) detach: nexo_core::jobs::Detach,
    /// The files the model has read or written, as they were then.
    pub(super) seen: nexo_core::seen::Seen,
    /// What the step-level check remembers: commands too slow to repeat, and the last check's report.
    pub(super) post: Arc<nexo_tools::postcheck::Guard>,
    /// Failures of the session kept by what they were on, to say when one comes back.
    pub(super) repeats: crate::repeat::Repeats,
    /// The files the lines about `nexo bin` named in this session and the rounds since the last (see
    /// `bin_hint/told.rs`): kept through a compaction, worked out again from the history when it is replaced,
    /// rewound or cleared.
    pub(super) bin_told: crate::bin_hint::Told,
    /// The same for the lines that name a `debug` call, one per kind (see `dbg_hint.rs`).
    pub(super) dbg_told: crate::dbg_hint::Told,
    /// The same for the line in a start note that names a compiled program's tools (see `ask_hint.rs`).
    pub(super) ask_told: bool,
    /// That line, when a compaction took it out of the history: the person's next message carries it again.
    pub(super) ask_again: Option<String>,
    /// The programs and config the person's words named, and what of them this session showed (see `machine_map.rs`).
    pub(super) machine: crate::machine_map::MachineMap,
    /// Bumped when the conversation is cleared, rewound or switched, so a reply asked for before is let go.
    pub(super) epoch: u64,
    /// The one-run slot of a workflow started by name: 0 when free, else the number of the start that holds it.
    /// It starts over with the conversation (see `flow`).
    pub(super) flow_slot: Arc<std::sync::atomic::AtomicU64>,
    /// Plan mode: the mode to go back to and the switch an approved plan asks for.
    pub(super) plan: crate::ask::PlanCell,
    /// The size of the last request as the provider counted it (its prompt and reply tokens) and the
    /// length of the history then: what the `compact` policy measures the next request from.
    pub(super) last_prompt: Option<(u64, usize)>,
    /// When the requests of this session started: whether it has shown a pause the short prompt cache does not outlast.
    pub(super) pauses: super::cache_ttl::Pauses,
    /// The estimate (4 characters a token) of the prompt of the last request, and the provider's
    /// tokens per estimated token learned so far: code, logs and other scripts hold more tokens than
    /// 4 characters each, so the view is fitted to the window in the provider's own count.
    pub(super) est_sent: u64,
    /// Captured before sending, never recalculated with the response's learned ratio.
    pub(super) estimated_input: Option<u64>,
    /// The fresh tokens the history held when an automatic compaction last failed (a summary cut short, say): the
    /// next automatic one waits until the history has grown past that by the same margin.
    pub(super) compact_failed_at: Option<u64>,
    pub(super) tok_ratio: Option<f64>,
    /// The counts of what requests take, measured on the bodies they go out as (`crate::meter`), per model.
    pub(crate) meters: crate::meter::Meters,
    /// The meter's count of the last request built, as its body goes out.
    pub(super) sent: crate::meter::Count,
    /// The estimate (4 characters a token, as `est_sent`) of the smallest request the provider refused as too long
    /// without a number (neither its window nor the request's size), under the curator: every view stays under three
    /// quarters of it (`refused_cap`) and a request not smaller than it is not sent (`known_too_long`). Kept for the
    /// model, not the conversation: `/clear`, resume, fork and rewind keep it, a model switch clears it; never saved.
    pub(super) refused: Option<u64>,
    /// The last call the provider billed in this session: a call cut before its usage event is estimated from it.
    pub(super) last_call: Option<Usage>,
    /// The mailbox other sessions write to, and the mails that reached the model: those waiting for the turn
    /// in progress to end, and those the turn in progress carries (told "read" when the model starts answering).
    pub(super) mail: Option<Arc<Mailbox>>,
    /// The MCP servers, and the hub count the tool set was last brought up to date with.
    pub(super) mcp: Option<Arc<nexo_tools::mcp_hub::McpHub>>,
    pub(super) mcp_gen: u64,
    pub(super) mail_wait: Vec<Mail>,
    pub(super) mail_turn: Vec<Mail>,
    /// Text hooks added for the model (SessionStart, UserPromptSubmit): it goes with the next request.
    pub(super) hook_context: Vec<String>,
    /// Notes the supervisor's watch wants on the NEXT model request only (never saved in the conversation), and
    /// the findings of this request already said, so each is said once.
    pub(super) hidden: Vec<String>,
    /// How many of `hidden` the interface was told of (they ride on the request, which `/sent` shows).
    pub(super) hidden_told: usize,
    pub(super) noticed: HashSet<String>,
    /// The MCP tools the last request offered by name and one line (a failed call to one answers with its whole
    /// schema), and what the person was last told of it.
    pub(super) mcp_short: Vec<String>,
    pub(super) mcp_told: String,
    /// The skills loaded in this session that bind MCP tools, in the order they were loaded; only grows.
    pub(super) unlocked: Vec<String>,
    /// A check-in was made for this request of the person (at most one; the person speaking opens it again).
    pub(super) checked_in: bool,
    /// The person stopped the session (Esc, Ctrl+C, a client's cancel) and has not written since: nothing starts by
    /// itself (a job's end, a check-in, mail) until they do, so a stop is final.
    pub(super) held: bool,
    /// How many times `agent.max_tokens` a reply may take in this request: doubled (up to 4) when a reply
    /// was cut at max_tokens while still thinking, as the reasoning had no room left for an answer or a call.
    pub(super) reply_boost: u32,
    /// The audit log writer, when `[audit] enabled`.
    pub(super) audit: Option<Audit>,
    /// Runtime optional-parameter constraints learned from HTTP 400 rejections for the active model.
    pub(super) constraints: SessionConstraints,
    /// Last silently rerouted actual model already warned about for the active requested model.
    pub(super) reroute_warned: Option<String>,
}

pub(super) type Shared = Arc<Mutex<State>>;

/// Which of the tools the hints name this session offers. A small window leaves `bin` and `debug` out of
/// the request (`prompt::left_out`) though they stay registered, and a hint naming a call the model was
/// not offered would send it to a tool it cannot call.
pub(super) fn offer_of(st: &State) -> crate::hint_cmd::Offer {
    let window = super::start::window_of(&st.limits);
    let has = |name: &str| st.tools.get(name).is_some() && !crate::prompt::left_out(window, name);
    crate::hint_cmd::Offer { bin: has("bin"), debug: has("debug") }
}

/// The names of the tools the model is offered, for the tools that name another tool in what they answer:
/// the registered tools less those a small window leaves out.
pub(super) fn offered_names(st: &State) -> Arc<Vec<String>> {
    let window = super::start::window_of(&st.limits);
    Arc::new(st.tools.names().filter(|n| !crate::prompt::left_out(window, n)).map(String::from).collect())
}

/// A directed item keeps its identity and receipt until it is consumed or removed.
pub(super) struct InboxItem {
    pub text: String,
    pub attachments: Vec<Attachment>,
    pub directed: Option<(nexo_core::agent::ObservationTarget, nexo_core::agent::DirectedReply)>,
    /// When the person sent it, and whether a turn ran then (`during`) that the person went on to stop
    /// (`stopped`): what the joined request says of each part (`queue::take_queued`).
    pub at: SystemTime,
    pub during: bool,
    pub stopped: bool,
}
impl InboxItem {
    /// A request the person sent now, while a turn ran (`during`) or not.
    pub(super) fn sent(text: String, attachments: Vec<Attachment>, during: bool) -> InboxItem {
        InboxItem { text, attachments, directed: None, at: SystemTime::now(), during, stopped: false }
    }
}
impl Drop for InboxItem {
    fn drop(&mut self) {
        if let Some((_, reply)) = &self.directed {
            reply.resolve(nexo_core::agent::DirectedResult::Rejected("removed before consumption"));
        }
    }
}
impl State {
    /// Nothing starts by itself (a job's end, mail, a loop, a review): the person stopped the session, or the goal
    /// waits after a failure that another request would only meet again. What comes meanwhile goes with the next one.
    pub(super) fn quiet(&self) -> bool {
        self.held || self.goal_sleep.is_some()
    }
    pub(super) fn target_matches(&self, target: &nexo_core::agent::ObservationTarget) -> bool {
        let snapshot = self.events.observation().snapshot();
        snapshot.instance_id == target.instance_id
            && snapshot.session_id.as_deref() == Some(&target.session_id)
            && self.session.id() == target.session_id
            && snapshot.generation == target.generation
    }
    pub(super) fn pop_inbox(&mut self) -> Option<InboxItem> {
        while let Some(item) = self.inbox.pop_front() {
            if let Some((target, reply)) = &item.directed {
                if !self.target_matches(target) {
                    reply.resolve(nexo_core::agent::DirectedResult::Rejected("observation changed"));
                    continue;
                }
            }
            return Some(item);
        }
        None
    }
    pub(super) fn invalidate_directed(&mut self) {
        self.inbox.retain(|item| item.directed.is_none());
    }
}
