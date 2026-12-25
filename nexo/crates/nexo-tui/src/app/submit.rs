//! Sending a request: pickers, the queue, MCP mentions and attachments.

use super::*;

/// How long a sent request may go unechoed before the screen says so.
const UNECHOED_AFTER: Duration = Duration::from_secs(3);

/// An empty-draft Enter this soon after the Enter that queued a request does not stop the turn: a double press only
/// queues. The wait is measured from the queueing Enter, not from an ignored one, so pressing again and again stops
/// the turn once it has passed. It is longer than the system's key-repeat delay (660 ms on X11), so a held Enter's
/// first repeat is ignored; the repeats after it (see `HELD_GAP`) renew the wait.
pub(super) const ENTER_AGAIN_WAIT: Duration = Duration::from_millis(700);

/// Two Enters closer than this are a held key's repeats (25 to 40 a second), not presses a person makes: a terminal
/// that does not report repeats sends them as presses, and they renew the wait instead of stopping the turn.
const HELD_GAP: Duration = Duration::from_millis(120);

#[cfg(test)]
thread_local! {
    /// The blocks `close_streaming` and `close_reasoning` went over on this thread, for the tests that bound the work.
    pub(super) static BLOCKS_SCANNED: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// Whether a draft, as the box draws it (leading blanks off), is a '/' command: the '/' is followed by the end of
/// the text, a blank, an ASCII letter or digit, '-' or '_' (so `/**`, `/*` and `/=` are text), and its first word
/// is not a path (`/home/u/a.rs has a bug`).
fn is_command(drawn: &str) -> bool {
    let Some(rest) = drawn.strip_prefix('/') else { return false };
    let named =
        rest.chars().next().is_none_or(|c| c.is_whitespace() || c.is_ascii_alphanumeric() || c == '-' || c == '_');
    named && !starts_with_path(drawn)
}

/// The text of a request as it is sent: leading blank lines out (the first line keeps its indentation), trailing
/// space out.
fn request_body(text: &str) -> &str {
    let mut rest = text;
    while let Some(nl) = rest.find('\n') {
        if !rest[..nl].trim().is_empty() {
            break;
        }
        rest = &rest[nl + 1..];
    }
    rest.trim_end()
}

impl App {
    /// Esc Esc or `/rewind`: pick an earlier message to go back to.
    pub fn open_rewind_picker(&mut self) {
        if self.busy {
            self.notice(Level::Info, "rewind when the turn has ended");
            return;
        }
        if self.user_messages.is_empty() {
            self.notice(Level::Info, "nothing to rewind to yet");
            return;
        }
        let items = self
            .user_messages
            .iter()
            .enumerate()
            .rev()
            // the hint is the request's number as the person counts them, not its place among all messages
            .map(|(n, (i, text))| PickItem {
                label: text.lines().next().unwrap_or("").to_string(),
                value: i.to_string(),
                hint: format!("#{}", n + 1),
            })
            .collect();
        self.modal = Some(Modal::Picker(Picker::new(PickKind::Rewind, "Rewind to before…", items, None)));
        self.dirty = true;
    }

    /// `/fork`: pick where the new session starts (an earlier message, or the whole conversation).
    pub fn open_fork_picker(&mut self) {
        if self.busy {
            self.notice(Level::Info, "fork when the turn has ended");
            return;
        }
        let mut items =
            vec![PickItem { label: "the whole conversation".into(), value: "all".into(), hint: String::new() }];
        items.extend(self.user_messages.iter().rev().map(|(i, text)| PickItem {
            label: text.lines().next().unwrap_or("").to_string(),
            value: i.to_string(),
            hint: format!("before #{i}"),
        }));
        self.modal = Some(Modal::Picker(Picker::new(PickKind::Fork, "Fork from…", items, None)));
        self.dirty = true;
    }

    pub(super) fn tool_index(&self, id: &str) -> Option<usize> {
        if let Some(&idx) = self.tasks.tools.get(id) {
            if matches!(self.blocks.get(idx), Some(Block::Tool { id: i, .. }) if i == id) {
                return Some(idx);
            }
        }
        self.blocks.iter().rposition(|b| matches!(b, Block::Tool { id: i, .. } if i == id))
    }

    pub(super) fn close_reasoning(&mut self) {
        // the latest reasoning block was closed by the last call and none was added since: there is nothing to close
        if !self.live_reasoning {
            return;
        }
        self.live_reasoning = false;
        let now = self.now();
        for i in (0..self.blocks.len()).rev() {
            #[cfg(test)]
            BLOCKS_SCANNED.with(|n| n.set(n.get() + 1));
            if let Block::Reasoning { streaming, started, elapsed_ms, .. } = &mut self.blocks[i] {
                if *streaming {
                    *streaming = false;
                    *elapsed_ms = started.map(|s| now.saturating_duration_since(s).as_millis() as u64);
                    self.clear_cache_at(i);
                }
                break;
            }
        }
    }

    pub(super) fn close_streaming(&mut self) {
        self.close_reasoning();
        // the reply blocks before `live_reply_from` were closed by an earlier call
        let from = self.live_reply_from.min(self.blocks.len());
        self.live_reply_from = self.blocks.len();
        let now = self.now();
        for i in from..self.blocks.len() {
            #[cfg(test)]
            BLOCKS_SCANNED.with(|n| n.set(n.get() + 1));
            if let Block::Assistant { streaming, started, took_ms, text, .. } = &mut self.blocks[i] {
                if *streaming {
                    *streaming = false;
                    *took_ms = started.map(|s| now.saturating_duration_since(s).as_millis() as u64);
                    self.words.feed(text, crate::complete::Src::Other);
                    self.clear_cache_at(i);
                }
            }
        }
    }

    /// A permission or a question opened: a text being written keeps the keys, unless the person was `answering`
    /// the card before this one.
    pub(super) fn card_opened(&mut self, answering: bool) {
        self.card_keys.answering = answering;
        self.card_keys.writing = !answering && !self.input.is_empty();
        self.card_keys.held.clear();
    }

    /// Whether a permission or a question is on show: the agent waits for its answer, so nothing may replace it.
    pub(crate) fn card_open(&self) -> bool {
        matches!(self.modal, Some(Modal::Permission(_) | Modal::Question(_)))
    }

    /// Whether what is typed goes to the draft although a permission or a question is open.
    pub(crate) fn draft_has_the_keys(&self) -> bool {
        self.card_keys.writing && self.card_open()
    }

    /// The person is there, writing: a question with a time limit does not answer itself meanwhile.
    pub(crate) fn stop_countdown(&mut self) {
        let Some(Modal::Question(a)) = &mut self.modal else { return };
        if a.q.auto_at_ms.take().is_some() {
            let id = a.q.id.clone();
            self.send(AgentCommand::QuestionInteracted { id });
        }
    }

    pub(super) fn next_permission(&mut self) {
        let answering = std::mem::take(&mut self.card_keys.answering);
        if self.modal.is_none() {
            if let Some(r) = self.pending_permissions.pop_front() {
                self.modal = Some(Modal::permission(r));
                self.permission_at = Some(self.now());
                self.card_opened(answering);
            } else if let Some(q) = self.pending_questions.pop_front() {
                self.modal = Some(Modal::question(q));
                self.card_opened(answering);
            }
        }
    }

    // ------------------------------------------------------------ the person's actions

    /// Whether a paste goes somewhere now: the draft, or the model setup's field.
    pub fn takes_paste(&self) -> bool {
        match &self.modal {
            None => !self.search.as_ref().is_some_and(|s| s.focused),
            Some(m) => matches!(m, Modal::Setup(_)),
        }
    }

    /// The grey ghost of the draft: what finishes the word before the cursor from the words of the
    /// session. A pure function of the draft and the index, so it cannot go stale. None while a block
    /// is picked (the arrows are the block's). The painter cuts it to the row; → takes it whole.
    pub fn complete_suffix(&self) -> Option<String> {
        if !self.opts.complete_words
            || self.palette.is_some()
            || self.modal.is_some()
            || self.selected.is_some()
            || self.words.is_empty()
        {
            return None;
        }
        let typed = self.input.word_before_cursor()?;
        self.words.suggest(&typed)
    }

    /// The suggested next message as it shows now: only in an empty draft, with no window, palette
    /// or picked block holding the keys.
    pub fn suggestion_shown(&self) -> Option<&str> {
        if self.in_sub()
            || self.palette.is_some()
            || self.modal.is_some()
            || self.selected.is_some()
            || !self.input.is_empty()
        {
            return None;
        }
        self.suggestion.as_deref()
    }

    /// Tab or → on an empty draft that shows a suggestion: the whole suggestion becomes the draft.
    /// False (and nothing changes) when none shows, so the key keeps its other use.
    pub fn accept_suggestion(&mut self) -> bool {
        let Some(text) = self.suggestion_shown().map(str::to_string) else { return false };
        self.suggestion = None;
        self.input.set_text(&text);
        self.refresh_palette();
        self.dirty = true;
        true
    }

    /// Enter on the draft.
    pub fn submit(&mut self) {
        self.submit_inner(false, true);
    }

    /// Sends text that a command expanded from what was typed (a diff prompt, a skill, a custom
    /// command). The typed command is already in the history, so the expansion is not recorded: Up and
    /// Ctrl+R would otherwise bring back up to 48 KB of diff instead of `/review`.
    pub(super) fn submit_expanded(&mut self, text: &str, ultracode: bool) {
        self.input.set_text(text);
        self.submit_inner(ultracode, false);
    }

    fn submit_inner(&mut self, ultracode: bool, record: bool) {
        if self.in_sub() {
            return self.submit_sub();
        }
        // read before the draft is cleared: whether its leading `!` was typed, and the draft as the box draws it
        let typed = self.input.typed_bang();
        let drawn = self.input.text();
        let text = self.input.full_text();
        let trimmed = text.trim();
        if trimmed.is_empty() {
            // Enter again with a request waiting: stop the turn and run the queued request now
            if self.busy && self.queued > 0 {
                let now = self.now();
                let last = self.enter_at.replace(now);
                if last.is_some_and(|t| now.saturating_duration_since(t) < HELD_GAP) {
                    // a held key: its repeats renew the wait
                    self.queued_at = Some(now);
                    return;
                }
                if self.queued_at.is_some_and(|t| now.saturating_duration_since(t) < ENTER_AGAIN_WAIT) {
                    // too soon after the queueing Enter to be a decision; the wait is not renewed by this press
                    return;
                }
                self.queued_at = None;
                self.send(AgentCommand::InterruptRun);
                self.flash("sending your queued request now");
                return;
            }
            if let Some(i) = self.selected {
                self.toggle_block(i);
            }
            return;
        }
        self.suggestion = None;
        self.palette = None;
        // a '/' draft is a command only as the person sees it: a long paste is drawn as a chip, so what starts
        // with `/clear` inside one is text, and so is a pasted `/** license */`. A submission that is not typed
        // (`record` false: a skill or custom command's expansion) is never a command.
        let cmd = record && is_command(drawn.trim_start());
        // a command of one's own sends its text as the request
        if let Some(rest) = trimmed.strip_prefix('/').filter(|_| cmd) {
            let (name, args) = rest.split_once(char::is_whitespace).unwrap_or((rest, ""));
            let name = name.to_ascii_lowercase();
            // a file written or edited since the palette last opened is what runs, and it comes before a skill or
            // a prompt of the same name
            self.reload_file_commands();
            // a skill: its folder and instructions are the request (read now, so edits count)
            if let Some(s) = self
                .command_entry(&name)
                .filter(|c| c.origin == "skill")
                .and_then(|c| self.skills.iter().find(|s| c.path == s.file()))
                .cloned()
            {
                match s.instructions(args) {
                    Ok(text) => {
                        self.input.push_history(trimmed);
                        return self.submit_expanded(&text, false);
                    }
                    Err(e) => {
                        self.notice(Level::Warn, format!("cannot read skill {}: {e}", s.name));
                        return;
                    }
                }
            }
            // a prompt of an MCP server: the agent asks the server and sends the result as the request
            let mcp = self.mcp_prompt_of(&name).filter(|_| self.command_entry(&name).is_none_or(|c| c.origin == "mcp"));
            if let Some((server, prompt)) = mcp {
                self.input.push_history(trimmed);
                self.input.clear();
                self.send(AgentCommand::McpPrompt { server, prompt, args: args.trim().to_string() });
                self.scroll_to_end();
                return;
            }
            if let Some(c) = self.custom_commands.iter().find(|c| c.name == name).cloned() {
                self.input.push_history(trimmed);
                return self.submit_expanded(&c.expand(args), false);
            }
        }
        if cmd {
            if let Some(cmd) = commands::parse(trimmed) {
                if let Command::Unknown(_) = cmd {
                    // warn, but the draft stays to be fixed
                    self.fx.reject_at = self.fx_on().then(|| self.now());
                    self.run_command(cmd);
                    return;
                }
                self.input.push_history(trimmed);
                self.input.clear();
                self.run_command(cmd);
                return;
            }
        }
        // a shell command runs only from a `!` the person typed at the prompt (or recalled from one that ran): a
        // paste, a chip or an expansion that starts with `!` is text for the model
        let bang_text = trimmed.starts_with('!');
        if let Some(cmd) = trimmed.strip_prefix('!').filter(|_| record && typed) {
            let cmd = cmd.trim();
            if !cmd.is_empty() {
                self.input.push_shell_history(trimmed);
                self.input.clear();
                self.send(AgentCommand::Shell { command: cmd.to_string() });
            }
            return;
        }
        // what is sent keeps the first line's indentation: leading blank lines out, trailing space out. The same
        // body goes in every field below, because the agent's echo is matched against it with ==.
        let body = request_body(&text);
        if record {
            self.input.push_history(body);
        }
        // the agent is gone (its end of the channel is closed): nothing would take the request, so the draft stays
        if !self.locked && self.commands.is_closed() {
            self.notice(
                Level::Error,
                "the agent has stopped, so nothing was sent. Your text is still in the box: restart nexo to go on",
            );
            return;
        }
        self.input.clear();
        // no model yet: a request has nowhere to go, the setup opens
        if self.locked {
            crate::trace::note("submit: locked, setup opens");
            return self.open_setup();
        }
        let attachments = self.attachments_in(body);
        // an /ultracode during a turn is queued by the agent, which says so itself: it is not a joined message
        if self.busy && !ultracode {
            self.queued += 1;
            self.queued_msgs.push(body.to_string());
            self.queued_at = Some(self.now());
            self.enter_at = self.queued_at;
            self.flash("queued: joins the turn at its next step · Enter again to stop the turn");
        }
        self.pulse(if self.busy { crate::fx_pulse::Cue::UserQueued } else { crate::fx_pulse::Cue::UserSent });
        self.pending_stamps.push_back(body.to_string());
        if self.pending_stamps.len() > 20 {
            self.pending_stamps.pop_front();
        }
        // shown at once, dim, until the agent echoes it back: a sent message never vanishes (a queued one has its own line)
        if !self.busy {
            // A replay still has older messages to append. Its live echo must come after them.
            self.unechoed.push((body.to_string(), self.now(), false));
            if self.replay_remaining == 0 {
                self.push(Block::Pending { text: body.to_string() });
            }
        }
        let text = body.to_string();
        self.send(if ultracode {
            AgentCommand::Ultracode { text, attachments }
        } else {
            AgentCommand::Submit { text, attachments }
        });
        if bang_text {
            self.notice(
                Level::Info,
                "sent to the model as text: its first ! was not typed at the prompt (a paste, a recall or an expansion) · type ! yourself to run a shell command",
            );
        }
        self.scroll_to_end();
    }

    /// The agent's echo of a request sent from here: the dim line it was shown as becomes the message
    /// (its place in the transcript, if still there). Requests the agent joined into one (typed while it worked,
    /// then one more) come back as one echo with a time before each: every sent text in it is taken, so none is
    /// left said to be not taken yet, and the place is that of the first one shown dim.
    pub(super) fn take_pending(&mut self, words: &str) -> Option<usize> {
        let mut place = None;
        for w in sent_texts(words) {
            let Some(at) = self.unechoed.iter().position(|(t, _, _)| t == w) else { continue };
            self.unechoed.remove(at);
            if place.is_none() {
                place = self.blocks.iter().rposition(|b| matches!(b, Block::Pending { text } if text == w));
            }
        }
        place
    }

    /// The echo of requests sent from here: their send times are taken; whether any was.
    pub(super) fn take_stamps(&mut self, words: &str) -> bool {
        let mut taken = false;
        for w in sent_texts(words) {
            if let Some(i) = self.pending_stamps.iter().position(|t| t == w) {
                self.pending_stamps.remove(i);
                taken = true;
            }
        }
        taken
    }

    /// The person's message as the agent echoed it: in the place of its dim line when there is one.
    /// `looped`: the `/loop` prompt that sent it, when not the person.
    pub(super) fn put_user(
        &mut self,
        text: String,
        at: Option<String>,
        looped: Option<u64>,
        pending: &mut Option<usize>,
    ) {
        match pending.take() {
            Some(i) => {
                self.blocks[i] = Block::User { text, at, looped };
                self.invalidate(i);
            }
            None => {
                self.push(Block::User { text, at, looped });
            }
        }
    }

    /// A request the agent has not echoed after a few seconds: say so once, and what it may be waiting for.
    /// While the agent works (it said it took a request, or holds some in its queue) the work line says what
    /// it does: that is no silence, and the message joins when the agent gets to it.
    pub(super) fn check_unechoed(&mut self) {
        let open = self.card_open();
        if !open && (self.busy || self.queued > 0 || self.replay_remaining > 0) {
            return;
        }
        let now = self.now();
        let mut late = false;
        for (_, at, said) in self.unechoed.iter_mut() {
            if !*said && now.saturating_duration_since(*at) >= UNECHOED_AFTER {
                *said = true;
                late = true;
            }
        }
        if !late {
            return;
        }
        let waits = if open {
            "waiting for your answer in the open window"
        } else {
            "the agent has not acknowledged it and is not working"
        };
        self.notice(
            Level::Warn,
            format!("your message is not taken yet ({waits}); it is kept: ↑ brings it back to the box"),
        );
    }

    /// The texts kept for the queue never outnumber the requests the agent says wait: what started
    /// (the oldest) leaves.
    pub(super) fn trim_queue(&mut self) {
        let extra = self.queued_msgs.len().saturating_sub(self.queued);
        if extra > 0 {
            let now = self.now();
            let taken: Vec<String> = self.queued_msgs.drain(..extra).collect();
            // the row stays a moment longer, saying it was taken (drawn only with the motion on)
            if self.fx_on() {
                self.fx.queue_gone.extend(taken.into_iter().map(|t| (t, now)));
            }
        }
    }

    /// Take queued request `index` back out of the queue and into the draft, to edit it and send it
    /// again (the agent drops it from its own queue). Only into an empty draft.
    pub fn unqueue(&mut self, index: usize) {
        if index >= self.queued_msgs.len() {
            return;
        }
        if !self.input.is_empty() {
            self.flash("send or clear the draft first, then take the queued message back");
            return;
        }
        let text = self.queued_msgs.remove(index);
        self.queued = self.queued.saturating_sub(1);
        if let Some(i) = self.pending_stamps.iter().position(|t| *t == text) {
            self.pending_stamps.remove(i);
        }
        self.send(AgentCommand::Unqueue { index, text: text.clone() });
        self.input.set_text(&text);
        self.refresh_palette();
        self.dirty = true;
        self.flash("queued message back in the draft: edit it, Enter send again");
    }

    /// A list to show: one that is not finished, or one that just finished in this turn.
    pub fn todo_strip_on(&self) -> bool {
        let all = crate::todo_strip::done_count(&self.todo) == self.todo.len();
        !self.todo.is_empty() && (!all || self.todo_done_live)
    }

    /// The list as rows above the draft (`[ui] todo_strip = true`).
    pub fn todo_rows_on(&self) -> bool {
        self.opts.todo_strip && self.todo_strip_on()
    }

    /// `[ui] detail = "quiet"` (the default): the screen leaves out the key hints and the doubled figures.
    pub fn quiet(&self) -> bool {
        self.opts.detail == nexo_core::config::Detail::Quiet
    }

    /// The list as a count in the status bar (the default): one place only, never beside the rows.
    pub fn todo_chip_on(&self) -> bool {
        !self.opts.todo_strip && self.todo_strip_on()
    }

    /// `/todo`: the task list in its own window, grouped by state.
    pub fn open_todo(&mut self) {
        self.modal = Some(Modal::Todo(Box::new(crate::todo_view::TodoView::new(self.todo.clone()))));
    }

    /// A click on `◎ goal`: the goal's window.
    pub fn open_goal(&mut self) {
        match &self.goal {
            Some(g) => {
                self.modal =
                    Some(Modal::Goal(Box::new(crate::goal_view::GoalView::new(g.clone(), self.goal_log.clone()))));
            }
            None => self.notice(Level::Info, "no goal set: /goal <text> keeps the agent on it across turns"),
        }
    }

    /// The agent told the goal again: an open window follows it, and closes when the goal is cleared.
    pub(super) fn sync_goal_view(&mut self) {
        let Some(Modal::Goal(v)) = &mut self.modal else { return };
        match &self.goal {
            Some(g) => v.set(g.clone(), self.goal_log.clone()),
            None => self.modal = None,
        }
    }

    /// `/mcp`: the window with the MCP servers (asks the agent for a fresh listing).
    pub fn open_mcp(&mut self) {
        self.modal = Some(Modal::Mcp(Box::new(crate::mcp_view::McpView::new(self.mcp.clone()))));
        self.send(AgentCommand::ShowMcp);
    }

    /// `/chrome`: the window that connects the person's own browser (asks the agent how things stand).
    pub fn open_chrome(&mut self) {
        self.modal = Some(Modal::Chrome(Box::new(crate::chrome_view::ChromeView::new(std::time::Instant::now()))));
        self.send(AgentCommand::ChromeCheck);
    }

    /// While `/chrome` is open and no browser answers, looks again every two seconds.
    pub(super) fn poll_chrome(&mut self) {
        let due = match &mut self.modal {
            Some(Modal::Chrome(v)) => v.due(std::time::Instant::now()),
            _ => false,
        };
        if due {
            self.send(AgentCommand::ChromeCheck);
        }
    }

    /// Counts the fleet chip once a second: the panel's rows once its poller runs, and before that this session's
    /// running sub-agents.
    pub(super) fn poll_fleet(&mut self) {
        let now = std::time::Instant::now();
        if self.fleet_at.is_some_and(|t| now.duration_since(t).as_millis() < 1000) {
            return;
        }
        self.fleet_at = Some(now);
        self.start_fleet_watch();
        let rows = self.panel.as_ref().map(|p| p.rows(nexo_supervise::run::now_secs())).unwrap_or_default();
        let mut count = crate::agents_view::FleetCount::of(&rows);
        count.subs = count.subs.max(self.sub_runs.iter().filter(|r| r.info.state.running()).count());
        let chip = (!count.is_empty()).then_some(count);
        if chip != self.fleet {
            self.fleet = chip;
            self.dirty = true;
        }
    }

    /// `/team`: the panel with the cursor on its lanes, where their actions live.
    pub fn open_team(&mut self) {
        let panel = self.panel_handle();
        let mut view = crate::agents_view::AgentsView::new(Some(panel), !self.fx_on())
            .remembering(self.panel_filter.clone())
            .on_lanes();
        view.set_monitor_count(self.monitors.len());
        self.modal = Some(Modal::Agents(Box::new(view)));
        self.dirty = true;
    }

    /// While the panel is open: when a lane asked to stop with `o` has stopped, switches this session to the
    /// lane's own, as `/resume` does.
    pub(super) fn poll_team(&mut self) {
        let id = match &mut self.modal {
            Some(Modal::Agents(v)) => v.take_resume(),
            _ => None,
        };
        if let Some(id) = id {
            self.modal = None;
            self.flash(&format!("resuming {id}…"));
            self.send(AgentCommand::Resume { id });
        }
    }

    /// The servers changed: the prompts become the commands `/mcp__server__prompt` (the old ones go).
    pub(super) fn set_mcp(&mut self, servers: Vec<nexo_core::agent::McpServerInfo>) {
        self.custom_commands.retain(|c| c.origin != "mcp");
        for s in &servers {
            for p in &s.prompts {
                let name = format!("mcp__{}__{}", s.name, p.name).to_ascii_lowercase();
                if crate::commands::lookup(&name).is_some() || self.pushed_name_taken(&name) {
                    continue;
                }
                let hint = p
                    .args
                    .iter()
                    .map(|a| if a.required { format!("<{}>", a.name) } else { format!("[{}]", a.name) })
                    .collect::<Vec<_>>()
                    .join(" ");
                let description = if p.description.is_empty() {
                    format!("prompt of {}", s.name)
                } else {
                    format!("{} ({})", p.description, s.name)
                };
                self.custom_commands.push(crate::custom::CustomCommand {
                    name,
                    description,
                    body: String::new(),
                    path: std::path::PathBuf::new(),
                    hint,
                    allowed_tools: String::new(),
                    origin: "mcp".into(),
                });
            }
        }
        self.mcp = servers;
    }

    /// `server:uri` for each resource and template the connected servers list.
    pub(super) fn mcp_mentions(&self) -> Vec<String> {
        let mut out = Vec::new();
        for s in self.mcp.iter().filter(|s| s.status == nexo_core::agent::McpStatus::Connected) {
            for u in s.resources.iter().chain(&s.templates) {
                out.push(format!("{}:{u}", s.name));
            }
        }
        out
    }

    /// The server and prompt a command name stands for (`mcp__server__prompt`).
    pub(super) fn mcp_prompt_of(&self, name: &str) -> Option<(String, String)> {
        for s in &self.mcp {
            for p in &s.prompts {
                if format!("mcp__{}__{}", s.name, p.name).eq_ignore_ascii_case(name) {
                    return Some((s.name.clone(), p.name.clone()));
                }
            }
        }
        None
    }

    /// `/jobs`, a click on `⚙ N jobs`: the window with every background job and its output.
    pub fn open_jobs(&mut self) {
        let mut view = crate::jobs_view::JobsView::new(self.jobs.clone());
        view.set_runs(self.sub_job_runs());
        self.modal = Some(Modal::Jobs(Box::new(view)));
        self.send(AgentCommand::JobTails);
    }

    /// `/queue`: the requests waiting for the turn to end; Enter takes one back into the draft.
    pub fn open_queue(&mut self) {
        if self.queued_msgs.is_empty() {
            return self.notice(Level::Info, "nothing is queued");
        }
        let items = self
            .queued_msgs
            .iter()
            .enumerate()
            .map(|(i, t)| PickItem {
                label: t.lines().next().unwrap_or("").to_string(),
                value: i.to_string(),
                hint: String::new(),
            })
            .collect();
        self.modal = Some(Modal::Picker(Picker::new(PickKind::Queue, "Queued · Enter edit", items, None)));
    }

    /// `/mem list`: the memory of other sessions that goes with the next message.
    pub fn open_shared(&mut self) {
        if self.shared.is_empty() {
            return self.notice(Level::Info, "no shared memory waits for the next message");
        }
        let items = self
            .shared
            .iter()
            .map(|(id, title, tok)| PickItem {
                label: if title.is_empty() { id.clone() } else { title.clone() },
                value: id.clone(),
                hint: format!("{id} · {} tok", crate::render::blocks::fmt_k(*tok as u64)),
            })
            .collect();
        self.modal =
            Some(Modal::Picker(Picker::new(PickKind::Shared, "Shared memory · joins your next message", items, None)));
    }

    /// A click on a piece of the keys row.
    pub fn open_hint(&mut self, hit: HintHit) {
        match hit {
            HintHit::Todo => self.open_todo(),
            HintHit::Jobs => match self.sub_chip_target() {
                // the one job running is a sub-agent: its conversation, not a list of one
                Some(id) => self.open_sub(&id),
                None => self.run_command(Command::Jobs(None)),
            },
            HintHit::Monitors => {
                let mut view = crate::jobs_view::JobsView::monitors(self.monitors.clone(), self.monitor_tails.clone());
                view.set_monitor_states(self.monitor_states.clone());
                self.modal = Some(Modal::Jobs(Box::new(view)));
                self.send(AgentCommand::JobTails);
            }
            HintHit::Mem => self.open_shared(),
            HintHit::Queued => self.open_queue(),
            HintHit::Session => self.run_command(Command::Sessions),
            // the chip counts sessions, sub-agents and lanes: their list, not the projects
            HintHit::Fleet => self.open_team(),
        }
    }

    pub(super) fn attachments_in(&self, text: &str) -> Vec<Attachment> {
        let mut out = Vec::new();
        for tok in text.split_whitespace() {
            if let Some(p) = tok.strip_prefix('@') {
                let p = p.trim_end_matches([',', '.', ';', ':', ')', '"', '\'']);
                if p.is_empty() {
                    continue;
                }
                let path = self.cwd.join(p);
                if path.is_file() && !out.iter().any(|a: &Attachment| a.path == path) {
                    out.push(Attachment { path });
                }
            }
        }
        // an image dropped onto the terminal comes as its path: attached as `@path` would be
        for path in crate::dropped::image_paths(text, &nexo_core::paths::home_dir()) {
            if !out.iter().any(|a: &Attachment| a.path == path) {
                out.push(Attachment { path });
            }
        }
        out
    }

    /// The provider and model a `/model` argument names: `provider/model` as said, else a bare
    /// name stays on the provider in use unless only another provider lists it. A name the list lacks
    /// (the catalogue's part of it comes after the first frame) is looked up in the catalogue, among
    /// the providers the list has.
    pub(super) fn model_target(&self, name: String) -> (Option<String>, String) {
        if let Some((p, m)) = name.split_once('/') {
            return (Some(p.to_string()), m.to_string());
        }
        let has = |p: &str| self.opts.models.iter().any(|(q, m)| q == p && *m == name);
        if has(&self.provider) {
            return (None, name);
        }
        let mut owners: Vec<&String> = self.opts.models.iter().filter(|(_, m)| *m == name).map(|(p, _)| p).collect();
        if owners.is_empty() {
            if let Some(c) = nexo_providers::catalogue::cached() {
                let mut known: Vec<&String> = self.opts.models.iter().map(|(p, _)| p).collect();
                known.sort();
                known.dedup();
                owners = known.into_iter().filter(|p| c.chat_models_of(p).contains(&name)).collect();
                if owners.contains(&&self.provider) {
                    return (None, name);
                }
            }
        }
        match owners[..] {
            [p] => (Some(p.clone()), name),
            _ => (None, name),
        }
    }
}

/// The texts sent from here that an echo's words hold: each part of requests joined into one, or the words.
fn sent_texts(words: &str) -> Vec<&str> {
    nexo_core::agent::joined_parts(words).unwrap_or_else(|| vec![words])
}
