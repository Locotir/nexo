use super::*;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct AgentConfig {
    /// Tool rounds per request before the agent reaches a limit: what happens then is `on_limit`. Sub-agents
    /// have their own round limit and always stop there.
    pub max_turns: u32,
    /// At `max_turns`: `checkpoint` (default) sends the model one short message with the progress so far, and
    /// it decides to stop or to go on, so a long job needs nobody to type "continue"; `ask` stops and waits
    /// for the person. A checkpoint appends to the end of the conversation, so the prompt cache stays. Code
    /// stops the request by itself after two checkpoints in a row with no file written, no new output line and
    /// no change in the todo list; the spend limits (`max_cost`, `max_cost_day`) keep stopping as always.
    pub on_limit: OnLimit,
    /// The most checkpoints one request of the person may take. Unset: 5 when no spend limit is in force
    /// (`max_cost`, `max_cost_day` or `/budget`), so a default install cannot run forever, and no cap when one
    /// is. 0: never checkpoint (as `on_limit = "ask"`).
    pub max_checkpoints: Option<u32>,
    /// Seconds before an untouched ask_user chooses its first option (0: wait forever).
    pub ask_timeout_secs: u64,
    pub max_tokens: u32,
    /// Reasoning tokens a reply may stream before any text or call; past it the reply is cut and asked again (0: off, and skipped when a reasoning level is set).
    pub reasoning_budget: u32,
    pub temperature: Option<f32>,
    /// `off`, `low`, `medium`, `high`, or a token budget as a number.
    pub reasoning: Option<String>,
    /// An explicit CLI request (not a saved default); validated against the actual, possibly resumed target.
    #[serde(skip)]
    pub requested_effort: Option<String>,
    /// A file whose text replaces the built-in system prompt.
    pub system_prompt_file: Option<PathBuf>,
    /// System prompt profile: `standard` (default auto by context window), `compact`, or `minimal`.
    pub prompt_profile: Option<String>,
    /// Text appended to the system prompt.
    pub system_prompt_extra: Option<String>,
    /// Leave out what lives on this machine: the project instructions (`NEXO.md`, `AGENTS.md`)
    /// and `~/.nexo/prompt.md`. Benchmarks set it, so a run sends the same prompt everywhere.
    pub hermetic: bool,
    /// Title for the session this run opens or resumes (`--name`); never read from a file.
    #[serde(skip)]
    pub session_title: Option<String>,
    /// What a request names comes with it: a path or file name (a word with a `/` or an extension), a folder, an
    /// identifier the project defines. A text file of at most 24 KB that the message points at alone is included in
    /// full (up to three), under nexo's own header (`path (project file, included in full by nexo, as it is
    /// now):`), never under the `@path` header of a file the person attached. A larger or ambiguous file comes as
    /// its path, size and first 20 lines, a folder as its listing, an identifier as the line that defines it, within
    /// `attach_budget`. Files and folders outside the project (the home folder, a path the message writes) count too,
    /// except keys, credentials and other programs' account folders, which are never read or listed.
    pub attach_named_files: bool,
    /// Tokens of the first call that nexo fills by itself, under that same header: the files the request names,
    /// their heads, listings and definitions, then the project's small text files, smallest first, only when all of
    /// them fit (nothing in `target/`, `node_modules/`, `.git/`, binaries, files over 2000 lines). 0: no heads,
    /// listings or definitions, and only the project files a message writes a path or bare name for.
    pub attach_budget: u32,
    /// Runs the project's check (its tests) once at the start of a request that is about code (it names a source file
    /// or folder, an identifier the project defines, or the check's own command), the project has at most 200
    /// source files and the policy lets commands run, when the files changed since the last result, for at most 20
    /// seconds; a check that was slower than that at a start is not run at a start again until a run of it finishes
    /// faster. The failing tests go in the request.
    pub check_at_start: bool,
    /// Whenever a goal is set, one short request asks the model whether the person's words are clear and ordered enough
    /// to work from as written (`CLEAR`: they stay as they are) or need restructuring (`REWRITE`: a brief with the sub-tasks
    /// in order and when it is done rides beside their words). A failed request changes nothing.
    pub goal_check: bool,
    /// On by default. An active goal goes on by itself after a failure that passes: a network cut, a busy or failing
    /// provider (growing waits, 12 tries), or a limit of a subscription login, when it renews. `false`: every failure
    /// pauses it. A key billed per token never waits for a limit, and `nexo -p` never waits here.
    pub goal_retry: bool,
    /// On by default (`false` turns it off, and then nothing changes). The result of the `goal` call that marks the
    /// goal met, and of the `todo` call that completes the whole list, ends with a short analytics note measured by
    /// nexo: the task, the work done (calls, edits, files, failures, repeats, sub-agents, model turns), the slowest
    /// steps and where the time went. It is not the person's words; the model judges whether the time was unusual
    /// for the task. It adds no request and nothing at other times.
    pub time_report: bool,
    /// On by default (`false` turns it off, and then nothing changes). When the model marks the goal met while the
    /// todo list has items not done, the result lists them and says to resume the goal, set a new one, or tell the
    /// person they wait on them; when a `todo` call leaves items open while no goal runs, its result gets one line
    /// saying so, once per change. Text nexo adds to a result already sent: no request.
    pub goal_todo_note: bool,
    /// On by default (`false` turns it off, and then nothing changes). When the same block of one to three tool
    /// rounds (shell commands by their first words, file tools by file name; waits and polls do not count) has run
    /// three times in a row in a turn with different outputs, the last result gets one line, once per pattern per
    /// turn, saying to put it in one script that prints only what is needed. Text nexo adds to a result: no request.
    pub script_nudge: bool,
    /// Retries on retryable provider errors.
    pub retries: u32,
    /// Tokens of context over which a conversation that has already paused more than 5 minutes between two
    /// requests writes its prompt cache for an hour, where the provider sells that and its prices make it pay
    /// (the short cache would be re-written in full after each pause). 0: never.
    pub long_cache_over: u32,
    /// Gives the model the `task` tool: a read-only sub-agent for wide searches.
    pub subagents: bool,
    /// Several `task` calls of one message run at the same time, also sub-agents that change files; a
    /// file one of them is changing is closed to the others until it ends. Off: those that can change
    /// files run one after another.
    pub parallel_tasks: bool,
    /// A message sent while a sub-agent runs sends it to the background and is answered at once. Off: the
    /// message waits for the round to end (the key that sends sub-agents to the background still works).
    pub detach_on_message: bool,
    /// The most a session may spend, in dollars (none: no limit).
    pub max_cost: Option<f64>,
    /// The most every session together may spend in a day, in dollars (none: no limit).
    pub max_cost_day: Option<f64>,
    /// Tokens of the briefing a sub-agent gets with its task: what the conversation
    /// already holds that bears on it (0: none).
    pub subagent_brief: u32,
    /// Who picks the briefing's excerpts: `auto` or `curator` (the curator's
    /// selection, built into nexo) or `lexical` (plain word overlap).
    pub subagent_brief_engine: String,
    /// Dedicated model (`model` or `provider/model`) for read-only `explore` sub-agents when no
    /// explicit model is passed to `task`. None uses the session's current model.
    pub explore_model: Option<String>,
    /// Token cap for a sub-agent's final report back to the main agent (default 2000; 0: uncapped).
    pub subagent_report: u32,
    /// Step-aware reasoning effort: lowers reasoning effort to the model's lowest non-off rung on
    /// follow-up rounds whose previous round was purely read-only/search, keeping full configured
    /// effort on the first round, after edits/commands/errors, and on final answers.
    pub step_effort: bool,
    /// Stops a request whose latest tool rounds are one block of rounds that ran this many times in a row
    /// with the same calls and the same outputs: nothing new came in, so the next round would not bring
    /// anything either. The request ends as at `max_turns` with `on_limit = "ask"` (0: never).
    pub loop_guard: u32,
    /// Stops a request after this many tool rounds in a row that wrote nothing and brought no output line
    /// the session had not seen already: the agent goes back over what it has, by other paths, with
    /// nothing new coming in. The request ends as at `max_turns` with `on_limit = "ask"` (0: never).
    pub stale_guard: u32,
    /// When a guard (`loop_guard`, `stale_guard`) stops the tool rounds, one last call asks the model in words
    /// to answer with what it has gathered, so the request does not end empty. That call keeps the tools and
    /// the tool choice, so it finds the prompt cache; only if the model calls a tool all the same does one
    /// more call tell the protocol that none may be called.
    pub guard_answer: bool,
    /// A reply that has text and tool calls ends the turn when the answer is not a lead-in, this turn has changed
    /// something (an edit, a write, a command that is not read-only) and the calls of that reply hold a check that
    /// succeeded after the last change (a build, test or lint run, a write carrying `check`). Reads and listings
    /// never count: one request less per turn. Off by default.
    pub close_on_verified: bool,
    /// Notes the supervisor adds to the NEXT model request when plain counting sees the session go wrong: the
    /// same call again and again, a failing command re-run unchanged, edits that undo each other, a long run
    /// of reads, a turn that ends with open todo items or a failed test. They ride on that request only (not
    /// saved in the conversation) and cost no model call.
    pub watch: bool,
    /// When a turn ended with work that looks unfinished by those signals and nothing will wake the session
    /// (no active goal, nothing queued), one background request asks the session's own model whether the
    /// task is finished: DONE changes nothing, CONTINUE resumes the session with the reply as hidden context.
    /// At most one per request of the person; it is never shown as a message and has no tools.
    pub check_in: bool,
    /// A background shell command still running after this many seconds is weighed by one request of its
    /// own, apart from the conversation and with no tools: the command, how long it has run, how much it
    /// printed since the last look, the end of its output and the request it was started for. The answer is one
    /// word: STOP ends the job and the model is told why; CONTINUE, or no clear answer, leaves it running
    /// and the next look comes twice as late (0: never). A command that printed nothing since the last look is
    /// not asked about: silence alone ends no job.
    pub job_review: u32,
    /// Shell commands run in a new git worktree (`nexo --worktree`, or a sub-agent with `isolation: worktree`),
    /// for example `npm ci`. Files named in `.worktreeinclude` are copied there too. A project that is not
    /// trusted cannot set it, as it runs commands.
    pub worktree_setup: Vec<String>,
    /// Dual-graph coordination digest (linked entity/coverage graph + execution/frontier graph) injected as
    /// a bounded request-only ephemeral tail during multi-step work so the agent never loses the thread or
    /// retries ruled-out dead ends without breaking the prompt cache. On by default.
    pub coordination_graph: bool,
}

/// The reasoning tokens `agent.reasoning_budget` allows a reply before it says anything.
pub const DEFAULT_REASONING_BUDGET: u32 = 8_000;

/// The reply size `agent.max_tokens` asks for when the configuration does not say.
pub const DEFAULT_MAX_TOKENS: u32 = 16_384;

impl Default for AgentConfig {
    fn default() -> AgentConfig {
        AgentConfig {
            max_turns: 200,
            on_limit: OnLimit::Checkpoint,
            max_checkpoints: None,
            ask_timeout_secs: 300,
            max_tokens: DEFAULT_MAX_TOKENS,
            reasoning_budget: DEFAULT_REASONING_BUDGET,
            temperature: None,
            reasoning: None,
            requested_effort: None,
            system_prompt_file: None,
            prompt_profile: None,
            system_prompt_extra: None,
            hermetic: false,
            session_title: None,
            attach_named_files: true,
            attach_budget: 6000,
            check_at_start: true,
            goal_check: true,
            goal_retry: true,
            time_report: true,
            goal_todo_note: true,
            script_nudge: true,
            retries: 4,
            long_cache_over: 50_000,
            subagents: true,
            parallel_tasks: true,
            detach_on_message: true,
            max_cost: None,
            max_cost_day: None,
            subagent_brief: 3000,
            subagent_brief_engine: "auto".into(),
            explore_model: None,
            subagent_report: 2000,
            step_effort: true,
            loop_guard: 3,
            stale_guard: 6,
            guard_answer: true,
            close_on_verified: false,
            watch: true,
            check_in: true,
            job_review: 600,
            worktree_setup: Vec::new(),
            coordination_graph: true,
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct PermissionsConfig {
    pub mode: PermissionMode,
    /// Rules: `bash(git *)`, `write(src/**)`, `read`, `mcp:server:tool`.
    pub allow: Vec<String>,
    pub deny: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct ContextConfig {
    /// `auto`, `race` or `curator` (the RACE context engine built into nexo; `curator` is the old name), `plain` (send
    /// everything), `compact` (summarise when over the window). Keys this struct
    /// no longer has (`curator_command`, `curator_model`) are ignored.
    pub policy: String,
    /// `compact`: summarise once a request reaches this many input tokens (as the
    /// provider counts them: system, tools and messages), capped at the window
    /// minus the reply budget.
    pub compact_at: u64,
    /// Settings passed to the curator (`threshold=0.02;head=turn;...`); empty: its default D.
    pub curator_spec: String,
    /// The curator's working window as `target/cap/hard` in tokens of the view, e.g. `"10000/40000/80000"`
    /// (empty: its default). The view aims at `target`, is cut at `cap` whatever the cache costs, and
    /// never passes `hard`; what the agent is working from is never cut before `hard`. It overrides the
    /// same settings in `curator_spec`; `compact_at` is not changed by it.
    pub working_set: String,
    /// A tool output of more than this many tokens is read by a separate request, and the session gets
    /// its notes in place of the output (0: off).
    pub reader_at: u64,
}

impl Default for ContextConfig {
    fn default() -> ContextConfig {
        ContextConfig {
            policy: "auto".into(),
            compact_at: 100_000,
            curator_spec: String::new(),
            working_set: String::new(),
            reader_at: 0,
        }
    }
}
