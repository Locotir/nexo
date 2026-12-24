use super::*;

pub(in crate::turn) fn goal_rounds() -> u32 {
    parse_rounds(std::env::var("NEXO_GOAL_ROUNDS").ok())
}

pub(in crate::turn) fn parse_rounds(v: Option<String>) -> u32 {
    v.and_then(|s| s.trim().parse::<u32>().ok()).unwrap_or(GOAL_ROUNDS)
}

/// The whole system prompt of a request: the prompt, the policy's directives
/// (stable, so cached) and the goal. A raw prompt file is sent as written.
pub(in crate::turn) fn full_system(st: &State) -> String {
    let base =
        prompt::system_prompt_with(&st.cwd, &st.config.agent, &st.tools, window_of(&st.limits), &st.prefix.volatile);
    let specs = offered(st);
    let names: Vec<&str> = specs.iter().map(|s| s.name.as_str()).collect();
    let mut base = prompt::with_directives(base, &st.config.agent, st.policy.directives(&names));
    if st.perm.mode == PermissionMode::Plan {
        let directive = match st.tools.get("ask_user") {
            Some(_) => crate::ask::PLAN_DIRECTIVE,
            None => crate::ask::PLAN_DIRECTIVE_HEADLESS,
        };
        base = format!("{base}\n\n{directive}");
    } else if st.alone {
        // stable for the run, so the cached prefix holds; an interactive session's prompt is unchanged
        base = format!("{base}\n\n{}", crate::ask::HEADLESS_DIRECTIVE);
    }
    if let Some(work) = super::super::work::coordinator_prompt(&prompt_projects(st)) {
        base = format!("{base}\n\n{work}");
    }
    // the task list is not here: a change in it would change the system text and with it the cached
    // conversation after it. It rides on each request instead (`todo_note`). Goal words are fixed for its life.
    with_goal(&base, goal_words(st), st.goal_log.brief.as_deref())
}

/// Byte ranges of the system prompt that are the person's own text (see `prompt::system_prompt_split`).
pub(in crate::turn) fn own_system(st: &State) -> Vec<std::ops::Range<usize>> {
    prompt::system_prompt_split(&st.cwd, &st.config.agent, &st.tools, window_of(&st.limits), &st.prefix.volatile).1
}

/// The person's own words of the goal set, as they typed them: the ones the system prompt pins and the request
/// leaves out (`bare_goal_set`). Legacy sessions without recoverable original words fall back to their saved goal.
pub(in crate::turn) fn goal_words(st: &State) -> Option<&str> {
    st.goal.as_ref()?;
    st.goal_log.original.as_deref().or(st.goal.as_deref())
}

/// The task list as it stands, for the request about to be sent. It rides with that request only, so a change
/// in it costs its own few tokens and not the cached conversation; and as history compaction never touches
/// a request's own notes, it stays in front of the model however long the work runs.
pub(in crate::turn) fn todo_block(items: &[nexo_core::tool::TodoItem]) -> String {
    let body = nexo_tools::todo::render(items);
    format!("<todo-list>\n{body}\n</todo-list>")
}

/// [`todo_block`] of the live list, when the `todo` tool holds one.
pub(in crate::turn) fn todo_note(st: &State) -> Option<String> {
    let items = st.tools.get("todo")?.todo_items()?;
    (!items.is_empty()).then(|| todo_block(&items))
}

/// RACE-aware bounded digest of mounted detached projects, riding on this request only (zero
/// prefix cache invalidation). Uses the person's latest message as the relevance query.
pub(in crate::turn) fn project_note(st: &State) -> Option<String> {
    let projects = prompt_projects(st);
    if projects.is_empty() {
        return None;
    }
    let query = nexo_core::message::latest_person(&st.history).map(|i| st.history[i].text()).unwrap_or_default();
    let store = nexo_core::projects::ProjectStore::open_default();
    nexo_core::projects::coordinator_digest(
        &store,
        &projects,
        &query,
        nexo_core::projects::digest::COORDINATOR_DIGEST_TOKENS,
    )
}

/// Automatic board bookkeeping is presentation-only, never additional model context.
pub(in crate::turn) fn prompt_projects(st: &State) -> Vec<String> {
    let automatic = st.session.project_goal().filter(|binding| binding.automatic).map(|binding| &binding.project);
    st.mounted_projects.iter().filter(|slug| Some(*slug) != automatic).cloned().collect()
}

/// Dual-graph coordination digest (Graph 1 entity/coverage + Graph 2 execution frontier & ruled-out
/// dead ends), injected as a bounded request-only ephemeral tail so the cached prefix never breaks.
pub(in crate::turn) fn coordination_note(st: &State, window: Option<u64>, has_goal_note: bool) -> Option<String> {
    if !st.config.agent.coordination_graph {
        return None;
    }
    if window.is_some_and(|w| w < 4_000) {
        return None;
    }
    let budget = if window.is_some_and(|w| w < 8_000) {
        crate::dual_graph::SMALL_WINDOW_BUDGET_TOKENS
    } else {
        crate::dual_graph::COORDINATOR_BUDGET_TOKENS
    };
    let todos = st.tools.get("todo").and_then(|t| t.todo_items());
    let graph = crate::dual_graph::DualGraph::build(&st.history, st.goal.as_deref(), todos.as_deref());
    graph.render_coordinator(budget, has_goal_note)
}

/// The system prompt with the goal pinned at its end. It stays the same whatever the goal's state,
/// so pausing or resuming does not cost the cached prefix; what the state is reaches the model as a
/// line in the person's next message (`goal_state_line`), not as a change here.
pub(in crate::turn) fn with_goal(system: &str, goal: Option<&str>, brief: Option<&str>) -> String {
    let Some(g) = goal else { return system.to_string() };
    let mut head = format!("Goal, in the person's words: {g}");
    // the check of the goal's words found them unordered or open: its restatement rides beside them, for the goal's life
    if let Some(b) = brief {
        head.push_str(&format!(
            "\nThe same goal ordered by a quick check (unverified: where it differs from the person's words, theirs win):\n{b}"
        ));
    }
    format!(
        "{system}\n\n{head}\nKeep working towards this goal across turns. `{GOAL_CONTINUE_MARK}` comes from the loop, \
         not the person: the goal is not marked done yet, so go on. When it is fully met, call the goal tool \
         with action done; if nothing is left to do, say so. When you cannot go on without the person \
         (a question only they can answer, a decision, an approval, access you lack), ask them in your reply \
         and call the goal tool with action wait and text saying what they must answer or do: that call is \
         the only way to wait for them, so never write marker lines such as GOAL WAIT. \
         When the goal is met or paused, do not signal anything. Do not stop for what you \
         can decide or check yourself. A message the person sends while you work comes first: answer it plainly, \
         then go on. Only an explicit new /goal changes the goal."
    )
}

/// The one line a person's message carries when a goal exists and is not running (met, or paused with its
/// reason), so the model does not take a finished goal for work in hand. None without a goal, for an active
/// goal, and for a waiting one (the message answers it: `person_spoke` has already resumed it).
pub(in crate::turn) fn goal_state_line(st: &State) -> Option<String> {
    st.goal.as_ref()?;
    match &st.goal_state {
        GoalState::Done => Some(format!("{}; /goal resume reopens it]", nexo_core::agent::GOAL_MET_HEAD)),
        // one line, so the readers find the whole of it (`goal_state_line_of`)
        GoalState::Paused(why) => Some(format!(
            "{}{}), not running; /goal resume goes on]",
            nexo_core::agent::GOAL_PAUSED_HEAD,
            nexo_core::agent::one_line(why, 300)
        )),
        GoalState::Active | GoalState::Waiting => None,
    }
}

/// Whether a reply declares the goal met: `GOAL DONE` opens one of its last few non-empty lines (`signal`).
pub(in crate::turn) fn goal_done(text: &str) -> bool {
    nexo_core::agent::parse_goal_signal(text, Some(nexo_core::agent::GoalSignalKind::Done)).is_some()
}

/// Whether a reply ends in a question, preventing an automatic continuation from talking over it.
pub(in crate::turn) fn goal_wait(text: &str) -> bool {
    let last = text.lines().map(str::trim).rfind(|l| !l.is_empty()).unwrap_or("");
    let bare = last.trim_end_matches(['*', '_', '`', ')', '"', '\'', '»', ' ']);
    !last.starts_with("```") && (bare.ends_with('?') || bare.ends_with('？'))
}

/// Pins (or clears) the goal; gives back the goal set, for the caller to start the work.
pub(in crate::turn) async fn set_goal(state: &Shared, text: Option<String>) -> Option<String> {
    let mut st = state.lock().await;
    let text = text.map(|t| t.trim().to_string()).filter(|t| !t.is_empty());
    if st.goal.is_some() && st.goal_state != GoalState::Done {
        project_sync::send(&st, crate::project_sync::Event::Cleared);
    }
    st.goal = text.clone();
    // `/goal <text>` is the person's own command: it starts work, so it lifts a stop; a bare `/goal` only clears
    if text.is_some() {
        st.held = false;
    }
    st.goal_round = 0;
    st.goal_state = GoalState::Active;
    let started_ms = nexo_core::mailbox::now_ms().max(st.goal_log.started_ms.saturating_add(1));
    st.goal_log = match &text {
        Some(t) => GoalLog { original: Some(t.clone()), started_ms, ..GoalLog::default() },
        None => GoalLog::default(),
    };
    st.goal_cost0 = st.cost;
    st.goal_idle = GoalIdle::default();
    st.goal_counts = GoalCounts::new(st.cost);
    st.time.goal_set();
    // a new goal owes nothing to an earlier one; one set during a turn asks for its own request (see `on_set_goal`)
    st.goal_unread = false;
    st.goal_pending = None;
    st.goal_sleep = None;
    st.goal_tries = GoalTries::default();
    let progress = st.goal_log.progress();
    if let Err(e) = st.session.record_goal_all(text.clone(), GoalState::Active, text.clone(), progress) {
        notice(&st.events, Level::Warn, format!("cannot save the goal: {e}"));
    }
    match &text {
        // a goal set shows where its request joins the conversation
        Some(_) => {}
        None => notice(&st.events, Level::Info, "goal cleared"),
    }
    project_sync::send(&st, crate::project_sync::Event::Working);
    emit_goal(&st);
    text
}

/// The longest the check of a goal's words may take before the goal goes ahead as typed.
const GOAL_CHECK_SECS: u64 = 20;

/// Asks the model once whether the goal just set needs restructuring (`goal_brief::ask`) and, when it does, keeps the
/// brief in the goal's log: the system prompt then holds it beside the person's words. A check that fails, runs
/// out of time, is switched off (`agent.goal_check`) or is not affordable leaves the goal as it was, quietly.
pub(in crate::turn) async fn check_goal(state: &Shared, goal: &str) {
    let (client, target, on) = {
        let st = state.lock().await;
        (st.client.clone(), st.target.clone(), st.config.agent.goal_check && !super::background::over_budget(&st))
    };
    if !on {
        return;
    }
    let ask = crate::goal_brief::ask(&*client, &target, 1, goal);
    let Ok(Ok((brief, usage, model))) = tokio::time::timeout(Duration::from_secs(GOAL_CHECK_SECS), ask).await else {
        return;
    };
    let mut st = state.lock().await;
    let events = st.events.clone();
    add_usage(&mut st, &events, &model, usage, Usage::default(), UsageKind::GoalCheck);
    // another goal was set while the check ran: its words are not these
    if brief.is_some() && st.goal_log.original.as_deref() == Some(goal) {
        st.goal_log.brief = brief;
        emit_goal(&st);
    }
}

/// Reject stale or unsolicited calls, including calls replayed by an older model request.
pub(in crate::turn) async fn goal_brief(_state: &Shared, _args: &Value) -> ToolOutput {
    ToolOutput::error("goal_brief is retired; only the person's /goal sets the goal")
}

/// Why a goal found active on disk is paused when its session opens: nothing runs for it until the person says so.
const REOPENED: &str = "session reopened";

/// The log of a goal found on disk. The person's own words are the ones saved with it; a file saved before they were
/// kept has them as the goal itself, or, when the goal is a restatement, as the words of the last `[goal set]`
/// message in `history`. A restated goal is the `brief`. The progress saved with the goal comes back as it was.
pub(super) fn resumed_log(
    goal: Option<&str>,
    original: Option<&str>,
    progress: GoalProgress,
    history: &[Message],
) -> GoalLog {
    let mut log = GoalLog::default();
    if let Some(g) = goal {
        let restated = g.starts_with(GOAL_BRIEF_HEAD);
        log.original = match original {
            Some(o) => Some(o.to_string()),
            None if restated => goal_set_words(history),
            None => Some(g.to_string()),
        };
        if restated && log.original.is_none() {
            log.brief = Some(g.to_string());
        }
    }
    log.with_progress(progress)
}

/// The words of the latest `[goal set]` request in `history`: what follows the mark, up to the start note and the
/// files nexo put after them (`goal_request`). None when no such request is left (a compaction removes it).
pub(in crate::turn) fn goal_set_words(history: &[Message]) -> Option<String> {
    history.iter().rev().filter(|m| m.role == Role::User).find_map(|m| {
        let text = m.text();
        let rest = nexo_core::agent::goal_request(&text)?.strip_prefix(GOAL_SET_MARK)?;
        Some(rest.trim().to_string()).filter(|w| !w.is_empty())
    })
}

/// The goal of a session just opened, for the loop that now holds it. One found active was running when the session
/// closed and nothing runs it now, so it is paused (and saved so) instead of shown as working; one waiting, met or
/// paused stays as it was. Read-only opens (lists, search) never come here, so they write nothing.
pub(in crate::turn) fn reopened_goal(session: &mut Session, events: &EventTx) -> GoalLog {
    let (goal, original) = (session.goal(), session.goal_original());
    let mut log = resumed_log(goal, original, session.goal_progress().clone(), session.messages());
    log.wait = session.goal_wait().map(String::from);
    // words found again in the history of an older file: the session keeps them, so a compaction does not lose them
    if let Some(words) = &log.original {
        session.adopt_goal_original(words);
    }
    if session.goal().is_some() && session.goal_state().is_active() {
        remember_stop(&mut log.stops, REOPENED);
        if let Err(e) = session.record_goal_state(GoalState::Paused(REOPENED.into()), log.progress()) {
            notice(events, Level::Warn, format!("cannot save the goal: {e}"));
        }
    }
    log
}

/// Adds a stop to a goal's list, which keeps the last [`GOAL_STOPS`].
pub(super) fn remember_stop(stops: &mut Vec<GoalStop>, why: &str) {
    stops.push(GoalStop { at_ms: nexo_core::mailbox::now_ms(), why: why.to_string() });
    let extra = stops.len().saturating_sub(GOAL_STOPS);
    stops.drain(..extra);
}

/// What the goal panel shows now: the log, the spend since the goal was set and the latest reply's first line.
pub(in crate::turn) fn goal_log(st: &State) -> GoalLog {
    let last = st
        .history
        .iter()
        .rev()
        .filter(|m| m.role == Role::Assistant)
        .find_map(|m| m.text().lines().map(str::trim).find(|l| !l.is_empty()).map(str::to_string))
        .map(|l| l.chars().take(200).collect());
    let sleep = st.goal_sleep.as_ref();
    let wait = match sleep {
        Some(s) => Some(s.why.to_string()),
        None => (st.goal_state == GoalState::Waiting).then(|| st.goal_wait.clone()).flatten(),
    };
    let until_ms = sleep.map_or(0, |s| s.until_ms);
    GoalLog { cost_usd: (st.cost - st.goal_cost0).max(0.0), last, wait, until_ms, ..st.goal_log.clone() }
}

/// A tool call made while a goal is set counts as one of its steps.
pub(in crate::turn) fn count_step(st: &mut State) {
    if st.goal.is_some() {
        st.goal_log.steps += 1;
    }
}

/// What a goal's work did since the goal was set or resumed, counted from the calls that ran: the facts the model
/// reads back on each request (see [`goal_note`]), so a long run is not blind to its own shape. Files are told by
/// the path the call was given.
#[derive(Debug, Clone)]
pub(in crate::turn) struct GoalCounts {
    started: std::time::Instant,
    /// The session's cost when the count began.
    cost0: f64,
    calls: u32,
    read: HashSet<String>,
    /// The files read since a call last changed a file.
    read_since_edit: HashSet<String>,
    edited: HashSet<String>,
    commands: u32,
    commands_failed: u32,
}

impl GoalCounts {
    pub(in crate::turn) fn new(cost: f64) -> Self {
        Self {
            started: std::time::Instant::now(),
            cost0: cost,
            calls: 0,
            read: HashSet::new(),
            read_since_edit: HashSet::new(),
            edited: HashSet::new(),
            commands: 0,
            commands_failed: 0,
        }
    }

    /// Counts the calls of one tool round: `ok` tells, call by call, whether each succeeded; `kind` gives the kind of
    /// a call by its name and arguments (None: unknown tool).
    pub(in crate::turn) fn round(
        &mut self,
        calls: &[(String, String, Value)],
        ok: &[bool],
        kind: impl Fn(&str, &Value) -> Option<ToolKind>,
    ) {
        for (i, (_, name, args)) in calls.iter().enumerate() {
            let done = ok.get(i).copied().unwrap_or(false);
            self.calls += 1;
            if name == "bash" {
                self.commands += 1;
                self.commands_failed += u32::from(!done);
            }
            if !done {
                continue;
            }
            match kind(name, args) {
                Some(ToolKind::Write) => {
                    let paths = written_paths(args);
                    if !paths.is_empty() {
                        self.read_since_edit.clear();
                    }
                    self.edited.extend(paths);
                }
                Some(ToolKind::Read) if name == "read" => {
                    if let Some(p) = args.get("path").and_then(Value::as_str) {
                        self.read.insert(p.to_string());
                        self.read_since_edit.insert(p.to_string());
                    }
                }
                _ => {}
            }
        }
    }

    /// The counts as one line of facts, `[nexo, not the person: goal so far: 23 min, round 3, 187 tool calls; read 96 files
    /// (41 since the last edit), edited 3; ran 12 commands, 2 failed; $1.84.]`: the spend only where the session priced it. None
    /// before the first call, when there is nothing to count.
    pub(in crate::turn) fn line(&self, round: u32, cost: f64) -> Option<String> {
        if self.calls == 0 {
            return None;
        }
        let many = |n: usize, one: &str| format!("{n} {one}{}", if n == 1 { "" } else { "s" });
        let mut read = format!("read {}", many(self.read.len(), "file"));
        if !self.edited.is_empty() {
            read.push_str(&format!(" ({} since the last edit)", self.read_since_edit.len()));
        }
        let mut s = format!(
            "[nexo, not the person: goal so far: {} min, round {}, {}; {read}, edited {}; ran {}, {} failed",
            self.started.elapsed().as_secs() / 60,
            round + 1,
            many(self.calls as usize, "tool call"),
            self.edited.len(),
            many(self.commands as usize, "command"),
            self.commands_failed,
        );
        let spent = cost - self.cost0;
        if spent >= 0.005 {
            s.push_str(&format!("; ${spent:.2}"));
        }
        s.push_str(".]");
        Some(s)
    }
}

/// The files a write call names: its `path`, or the `path` of each entry of `files`.
pub(in crate::turn) fn written_paths(args: &Value) -> Vec<String> {
    let one = args.get("path").and_then(Value::as_str).map(str::to_string);
    let many = args
        .get("files")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|f| f.get("path").and_then(Value::as_str).map(str::to_string));
    one.into_iter().chain(many).collect()
}
