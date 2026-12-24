use super::*;

impl App {
    pub(super) fn on_preparing(&mut self, what: String) {
        // the agent took the request: the work line runs from now, not from its first model call
        if !self.busy {
            self.busy = true;
            self.turn_started = Some(self.now());
            self.streamed_chars = 0;
        }
        self.prep = Some(what);
    }

    /// The provider failed and the request waits to be sent again: the work line says so, so a failing
    /// provider is not mistaken for a slow model. The seconds are not in the label (nothing would update it
    /// when the wait ends); the first retry says them once in a toast, which takes no row.
    pub(super) fn on_retrying(&mut self, attempt: u8, retries: u8, wait_secs: u32, reason: String) {
        // a late word about a request nobody waits for any more (the turn ended or was stopped) is not shown
        if !self.busy {
            return;
        }
        let why = if reason.is_empty() { String::new() } else { format!(" ({reason})") };
        self.prep = Some(format!("waiting for the model: retry {attempt} of {retries}{why}"));
        if attempt == 1 {
            let said = if reason.is_empty() { "the provider failed" } else { reason.as_str() };
            self.toast(crate::toast::Kind::Info, &format!("{said}; trying again in {wait_secs} s"));
        }
    }

    /// A run of a `/loop` prompt: its hooks start (the work line says so), or it is admitted (the message that
    /// follows wears the loop's mark), or it is dropped (its own notice says why).
    pub(super) fn on_loop(&mut self, id: u64, phase: nexo_core::agent::LoopPhase) {
        use nexo_core::agent::LoopPhase;
        match phase {
            LoopPhase::Preparing => self.loop_prep = Some(id),
            LoopPhase::Running => {
                self.loop_prep = None;
                self.loop_next = Some(id);
            }
            LoopPhase::Dropped => {
                if self.loop_prep == Some(id) {
                    self.loop_prep = None;
                }
            }
        }
        self.dirty = true;
    }

    pub(super) fn on_turn_start(&mut self) {
        // announced by `Preparing`: the clock already runs, and the agent's own `Queued` counts hold
        let announced = self.busy && self.prep.is_some();
        self.todo_done_live = false;
        self.suggestion = None;
        self.busy = true;
        if !announced || self.turn_started.is_none() {
            self.turn_started = Some(self.now());
        }
        self.streamed_chars = 0;
        self.turn_tally = Default::default();
        self.turn_usage = Usage::default();
        self.turn_cost_start = self.cost;
        if !announced {
            self.queued = self.queued.saturating_sub(1);
            self.trim_queue();
        }
    }

    /// The block a reply or thinking delta goes on: the last one, past the notices that came while it
    /// streamed (a `/goal` set during the turn, a warning). Those sit under it, and the reply or the
    /// thinking stays one block.
    fn stream_tail(&self) -> Option<usize> {
        self.blocks.iter().rposition(|b| !matches!(b, Block::Notice { .. } | Block::Progress { .. }))
    }

    pub(super) fn on_assistant_start(&mut self) {
        // a compaction runs before the request goes: one still said to be running has ended untold
        self.stop_compacting();
        self.close_streaming();
        self.reply_started = Some(self.now());
    }

    pub(super) fn on_text_delta(&mut self, text: String) {
        self.prep = None;
        self.streamed_chars += text.len();
        if self.fx_on() {
            let now = self.now();
            use unicode_segmentation::UnicodeSegmentation;
            self.fx.ink.note(now, text.graphemes(true).rev().filter(|g| *g != "\n").take(6).count());
        }
        self.close_reasoning();
        let was_empty_reply = match self.stream_tail() {
            Some(i) if matches!(self.blocks[i], Block::Assistant { streaming: true, .. }) => {
                let empty_before = matches!(&self.blocks[i], Block::Assistant { text: t, .. } if t.trim().is_empty());
                if let Block::Assistant { text: t, .. } = &mut self.blocks[i] {
                    t.push_str(&text);
                }
                self.invalidate(i);
                empty_before && !text.trim().is_empty()
            }
            _ => {
                let non_empty = !text.trim().is_empty();
                let (at, started) = (Some(self.stamp_now()), Some(self.now()));
                self.push(Block::Assistant { text, streaming: true, at, started, took_ms: None });
                non_empty
            }
        };
        if was_empty_reply {
            self.invalidate_turn_tools();
        }
    }

    /// Re-render tool groups/cards from the current turn once an assistant reply begins so
    /// live in-place headlines switch immediately to the compact summary counts above `◆`.
    fn invalidate_turn_tools(&mut self) {
        let turn_start = self.blocks.iter().rposition(Block::starts_request).unwrap_or(0);
        for i in turn_start..self.blocks.len() {
            if matches!(self.blocks[i], Block::Group { .. } | Block::Tool { .. }) {
                self.clear_cache_at(i);
            }
        }
        self.dirty = true;
    }

    pub(super) fn on_reasoning_delta(&mut self, text: String) {
        self.prep = None;
        self.streamed_chars += text.len();
        match self.stream_tail() {
            Some(i) if matches!(self.blocks[i], Block::Reasoning { streaming: true, .. }) => {
                if let Block::Reasoning { text: t, .. } = &mut self.blocks[i] {
                    t.push_str(&text);
                }
                self.invalidate(i);
            }
            _ => {
                self.push(Block::Reasoning {
                    text,
                    streaming: true,
                    // the time the model spent is from the request to the first answer or call, not
                    // between reasoning events (some providers send those together, at the end)
                    started: self.reply_started.or(Some(self.now())),
                    elapsed_ms: None,
                    folded: true,
                });
            }
        }
    }

    pub(super) fn on_tool_call(&mut self, id: String, name: String, args: serde_json::Value, summary: String) {
        self.prep = None;
        self.close_streaming();
        // a replayed call already has its card from the message: give it the tool's summary
        if let Some(i) = self.tool_index(&id) {
            if let Block::Tool { summary: s, .. } = &mut self.blocks[i] {
                *s = summary;
            }
            self.invalidate(i);
            return;
        }
        self.turn_tally.count_call(&name);
        // a call about a shell job carries the job's whole command, so its card, opened, shows it as a
        // shell card does (the head only has room for its start)
        let mut args = args;
        if name == "jobs" && args.get("command").is_none() {
            let job = args.get("id").and_then(serde_json::Value::as_u64);
            let shell =
                self.jobs.iter().find(|j| Some(j.id as u64) == job && j.kind == nexo_core::jobs::JobKind::Shell);
            if let (Some(j), Some(map)) = (shell, args.as_object_mut()) {
                map.insert("command".into(), j.label.clone().into());
            }
        }
        // a plan stays open in the transcript: it is what was agreed
        let folded = name != "exit_plan";
        self.push(Block::Tool {
            id,
            name,
            summary,
            args,
            status: ToolStatus::Pending,
            progress: Vec::new(),
            output: None,
            started: None,
            elapsed_ms: None,
            folded,
        });
    }

    pub(super) fn on_tool_start(&mut self, id: String) {
        if let Some(i) = self.tool_index(&id) {
            let now = self.now();
            if let Block::Tool { status, started, .. } = &mut self.blocks[i] {
                *status = ToolStatus::Running;
                *started = Some(now);
            }
            self.invalidate(i);
        }
    }

    pub(super) fn on_tool_progress(&mut self, id: String, line: String) {
        if let Some(i) = self.tool_index(&id) {
            let mut pulse = false;
            if let Block::Tool { status, started, progress, .. } = &mut self.blocks[i] {
                pulse = matches!(status, ToolStatus::Running)
                    && started.is_some()
                    && !line.trim().is_empty()
                    && progress.last() != Some(&line);
                progress.push(line);
                if progress.len() >= MAX_PROGRESS + 64 {
                    let drop_n = progress.len() - MAX_PROGRESS;
                    progress.drain(..drop_n);
                }
            }
            self.invalidate(i);
            if pulse {
                self.pulse(crate::fx::pulse::Cue::ToolProgress);
            }
        }
    }

    pub(super) fn on_tool_done(&mut self, id: String, output: ToolOutput, elapsed_ms: u64) {
        if let ToolDisplay::Todo { items } = &output.display {
            // the card says what changed; the whole list stays in the window and the strip
            let said = crate::todo_strip::change_line(&self.todo, items);
            if let Some(i) = self.tool_index(&id) {
                if let Block::Tool { summary, .. } = &mut self.blocks[i] {
                    *summary = said;
                }
            }
            self.todo = items.clone();
            self.todo_done_live = !items.is_empty() && crate::todo_strip::done_count(items) == items.len();
            let at = self.now();
            if let Some(Modal::Todo(v)) = &mut self.modal {
                v.set_items(items.clone(), at);
                self.dirty = true;
            }
        }
        if let ToolDisplay::Remembered { scope, items, was, .. } = &output.display {
            let place = if scope == "project" { "this project" } else { "global" };
            let said = match items.as_slice() {
                [] => {
                    format!("✦ forgot ({place}): {}", crate::render::wrap::truncate(was.as_deref().unwrap_or(""), 40))
                }
                [one] => format!("✦ remembered ({place}): {}", crate::render::wrap::truncate(one, 48)),
                more => format!("✦ remembered ({place}): {}", nexo_core::count(more.len(), "rule")),
            };
            self.flash(&said);
        }
        // A replayed call never started: neither browser notice belongs in a replay.
        let tool = self.tool_index(&id);
        let started = tool.is_some_and(|i| matches!(&self.blocks[i], Block::Tool { started: Some(_), .. }));
        let no_browser = started && matches!(output.display, ToolDisplay::NoBrowser);
        let old_extension = match &output.display {
            ToolDisplay::OldExtension { running, carried }
                if started && self.old_extension_told.insert(self.session_id.clone()) =>
            {
                let running = if running.is_empty() { "old" } else { running };
                Some(format!("Extension {running} → {carried}: chrome://extensions → nexo → Reload"))
            }
            _ => None,
        };
        if let Some(i) = tool {
            if let Block::Tool { status, output: o, elapsed_ms: e, .. } = &mut self.blocks[i] {
                *status = status_of(&output);
                self.words.feed(&output.content, crate::complete::Src::Other);
                *o = Some(output);
                *e = (elapsed_ms > 0).then_some(elapsed_ms); // a replay has no timing
            }
            self.note_change(i);
            self.invalidate(i);
        }
        if no_browser {
            self.notice(Level::Info, "Your browser is not connected: /chrome sets it up");
        }
        if let Some(text) = old_extension {
            self.notice(Level::Warn, text);
        }
    }

    pub(super) fn on_assistant_done(&mut self, message: Message) {
        let streamed_text = matches!(self.blocks.last(), Some(Block::Assistant { .. }))
            || self
                .blocks
                .iter()
                .rev()
                .take_while(|b| !b.starts_request())
                .any(|b| matches!(b, Block::Assistant { .. }));
        self.close_streaming();
        if !streamed_text {
            let text = message.text();
            if !text.trim().is_empty() {
                let at = Some(self.stamp_now());
                self.push(Block::Assistant { text, streaming: false, at, started: None, took_ms: None });
                self.invalidate_turn_tools();
            }
        }
    }

    pub(super) fn on_turn_end(&mut self, reason: TurnEnd) {
        self.todo_done_live = false;
        self.stop_compacting();
        self.close_streaming();
        self.busy = false;
        self.prep = None;
        // a run that ended before its message was echoed leaves no mark for the person's next one
        self.loop_next = None;
        // the turn used some of the plan: read it again when the last read is older than a minute
        self.quota.want.get_or_insert(crate::quota_refresh::Why::TurnEnd);
        if matches!(reason, TurnEnd::Done) {
            self.turn_glow();
        }
        // a goal that waits out a failure met it again: no news until it pauses
        let again = std::mem::take(&mut self.goal_waited) && matches!(reason, TurnEnd::Error);
        // an error or the turn limit: the red burst (an interrupt is the person's own stop)
        if matches!(reason, TurnEnd::Error | TurnEnd::MaxTurns) && !again {
            self.burst(crate::fx_burst::Kind::Failed);
            if matches!(reason, TurnEnd::Error) {
                self.failed_at = Some(std::time::Instant::now());
            }
        }
        self.turns_ended += 1;
        // the agent writes files only during a turn: the next `@` walks the project again so they show up
        self.files = None;
        // an `@` list already open holds the old scan: build it again from the same draft
        if self.palette.as_ref().is_some_and(|p| p.kind == PaletteKind::Files) {
            self.palette = None;
            self.refresh_palette();
        }
        let elapsed_ms = self.turn_started.map(|t| t.elapsed().as_millis() as u64).unwrap_or(0);
        // a long turn tells the person when it ends, if they are elsewhere
        if !again {
            self.away_turn_ended();
        }
        let how = match reason {
            TurnEnd::Done => Some("done in"),
            TurnEnd::Error if again => None,
            TurnEnd::Error => Some("failed after"),
            TurnEnd::MaxTurns => Some("hit the limit after"),
            TurnEnd::Interrupted => None,
        };
        self.notify_turn_end(elapsed_ms, how);
        // the person's message got no word and no call back: without a line it looks lost (a `/loop` run or a request
        // nexo started has no stamp of a message sent from here)
        let silent = matches!(reason, TurnEnd::Done)
            && !self.turn_usage.is_empty()
            && matches!(
                self.blocks.iter().rev().find(|b| match b {
                    Block::Added { .. } | Block::Reasoning { .. } => false,
                    Block::Assistant { text, .. } => !text.trim().is_empty(),
                    _ => true,
                }),
                Some(Block::User { looped: None, at: Some(_), .. })
            );
        if silent {
            self.notice(Level::Warn, "the model sent an empty reply; send your message again");
        }
        if !self.turn_usage.is_empty() {
            let usage = self.turn_usage;
            let cost_usd = (self.cost - self.turn_cost_start).max(0.0);
            let tally = std::mem::take(&mut self.turn_tally);
            let plan = self.on_plan();
            self.push(Block::Usage { usage, cost_usd, elapsed_ms, tally, plan, folded: true });
        }
        match reason {
            TurnEnd::Done => {}
            TurnEnd::Interrupted => {
                // the stop is done: "interrupting…" would say it is still going on
                if self.status.as_ref().is_some_and(|(t, _)| t.starts_with("interrupting…")) {
                    self.status = None;
                }
                self.stop_rail();
                // a reply cut in the middle says so: nothing in its own text marks where it stopped
                let cut = self
                    .blocks
                    .iter()
                    .rev()
                    .find(|b| !matches!(b, Block::Usage { .. }))
                    .is_some_and(|b| matches!(b, Block::Assistant { text, .. } if !text.trim().is_empty()));
                let what = if cut {
                    "interrupted · the reply above stops here; send a message to go on"
                } else {
                    "interrupted"
                };
                self.notice(Level::Warn, what)
            }
            TurnEnd::Error => {}
            TurnEnd::MaxTurns => {
                self.notice(Level::Warn, "stopped: the turn limit was reached; send a message to go on")
            }
        }
        let mut flipped = Vec::new();
        for (i, b) in self.blocks.iter_mut().enumerate() {
            if let Block::Tool { status, .. } = b {
                if matches!(status, ToolStatus::Pending | ToolStatus::Running) {
                    *status = ToolStatus::Failed;
                    flipped.push(i);
                }
            }
        }
        for i in flipped {
            self.invalidate(i);
        }
        // Only the current turn's tools/groups change when `busy` ends; historical turns stay cached.
        self.invalidate_turn_tools();
        self.dirty = true;
        // a turn that ended normally asks for a guess at the next message (nothing waits in the queue)
        if matches!(reason, TurnEnd::Done) && self.opts.suggest && self.queued == 0 {
            self.send(AgentCommand::Suggest);
        }
    }

    pub(super) fn on_suggestion(&mut self, text: String) {
        // Keep it between turns even if the user is typing; it shows when the draft is empty.
        // Drop replies during a turn or while a sub-agent's view is open.
        let text = text.split_whitespace().collect::<Vec<_>>().join(" ");
        if self.opts.suggest && !self.busy && self.sub_view.is_none() && !text.is_empty() {
            self.suggestion = Some(text);
            self.dirty = true;
        }
    }

    pub(super) fn on_system_prompt(&mut self, text: String) {
        self.cache_watch.note(crate::app::cache_break::CacheCause::Prompt);
        self.system_prompt = Some(text.clone());
        self.push(Block::Shell { command: "system prompt".to_string(), output: text, exit_code: None });
    }
}
