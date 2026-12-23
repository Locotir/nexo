use super::*;

impl App {
    pub fn tick(&mut self) {
        self.tick_frame(true)
    }

    /// What the supervisor wants said to this session, once no turn is running: the person's own panel message goes
    /// in as their message; the rest becomes evidence for the session's own check-in.
    pub(in crate::app) fn deliver_supervisor_nudges(&mut self) {
        if self.busy || !self.nexo_src.has_nudges() {
            return;
        }
        for n in self.nexo_src.take_nudges() {
            if n.manual {
                self.send(AgentCommand::Submit { text: n.text, attachments: vec![] });
                self.flash("your message was sent to this session");
            } else {
                // the agent tells the person when the check-in runs: it may find nothing to ask
                self.send(AgentCommand::CheckIn { evidence: n.text });
            }
        }
    }

    /// One tick of the clock; `beat` steps the spinner (the loop ticks faster while things glide).
    /// About once a second: the mailbox beats, takes in what arrived, and hands the agent the mails
    /// to read (only when it said it is idle); what it saw is shown like any other agent event.
    pub(in crate::app) fn poll_mailbox(&mut self) {
        let Some(m) = crate::mailbox() else { return };
        let now = self.now();
        if self.mail_polled.is_some_and(|t| now.saturating_duration_since(t) < Duration::from_millis(900)) {
            return;
        }
        self.mail_polled = Some(now);
        m.set_jobs(&self.jobs);
        let t = m.tick();
        for ev in t.events {
            self.handle_agent(ev);
        }
        if !t.deliver.is_empty() {
            self.send(AgentCommand::Deliver { mails: t.deliver });
        }
    }

    pub fn tick_frame(&mut self, beat: bool) {
        if beat && matches!(&self.modal, Some(crate::modal::Modal::Question(a)) if a.q.auto_at_ms.is_some()) {
            self.dirty = true;
        }
        self.poll_work_runs();
        self.explore_tick();
        self.sub_tick();
        let t = crate::trace::span("index");
        let waiting = self.words.pending();
        let typing = self.last_key.is_some_and(|t| self.now().saturating_duration_since(t) < crate::complete::TYPING);
        let budget = if typing { crate::complete::BUSY_BUDGET } else { crate::complete::IDLE_BUDGET };
        // Finish replay before indexing completions: the idle budget exceeds a whole event slice.
        if self.replay_remaining == 0 {
            self.words.pump_for(budget);
        }
        if waiting > 0 && self.words.pending() == 0 {
            crate::trace::totals("index done");
        }
        drop(t);
        if beat {
            self.spinner = self.spinner.wrapping_add(1);
        }
        self.deliver_supervisor_nudges();
        self.check_unechoed();
        self.poll_status_cmd();
        self.poll_mailbox();
        self.poll_chrome();
        self.poll_team();
        self.poll_fleet();
        self.poll_diffview();
        self.poll_insights();
        self.poll_doctor();
        self.poll_worktree();
        self.voice_tick();
        if !self.branch_read.is_some_and(|t| t.elapsed().as_secs() < 5) {
            self.read_branch();
        }
        self.sync_theme_preview();
        let mut any = false;
        let now = self.now();
        let on = self.opts.animations;
        let card_settle = if on {
            crate::motion::RAIL_MS.max(crate::motion::POP_MS)
        } else if self.opts.reduced_motion && !self.theme.mono {
            crate::motion::REDUCED_MS
        } else {
            0
        };
        let start = self.live_scan_from.min(self.blocks.len());
        let mut live_ix: Vec<usize> = Vec::new();
        let mut next_scan_from = self.blocks.len();
        for i in start..self.blocks.len() {
            let is_live = self.blocks[i].is_live();
            if is_live {
                live_ix.push(i);
                next_scan_from = next_scan_from.min(i);
            }
            let l = &self.looks[i];
            let entry_ms = match self.blocks[i] {
                Block::Assistant { .. } => crate::render::markdown::SWEEP_MS.max(FADE_MS),
                // The rail lights in order; the last row still has to land.
                Block::Tool { .. } | Block::Group { .. } => crate::motion::IGNITION_END_MS.max(FADE_MS),
                _ => FADE_MS,
            };
            let look_moving = (self.fx_on() && crate::motion::within(l.born, now, entry_ms))
                || crate::motion::within(l.opened.map(|(at, _)| at), now, OPEN_MS);
            if look_moving {
                any = true;
                next_scan_from = next_scan_from.min(i);
            } else if l.was_live || l.done_at.is_some() {
                next_scan_from = next_scan_from.min(i);
            }
        }
        let live = !live_ix.is_empty();
        // What a live block shows changes on the beat (spinner, blink, caret) or, with animations off, at the
        // once-a-second tick (its clock). A tick between two beats keeps the wrapped lines it has. A reply that
        // streams repaints between beats only while ink is actively settling.
        let repaint = beat || !self.opts.animations;
        let ink_alive = self.fx.ink.alive(now);
        for &i in &live_ix {
            if let Block::Agent(run) = &self.blocks[i] {
                if !repaint {
                    continue;
                }
                // The live mark and blink change paint, not wrapping or height. Retain
                // the measured height so off-screen runs need not be rendered every beat.
                let card = self.task_card_at(i, &run.id);
                self.repaint_at(i);
                if let Some(card) = card {
                    self.repaint_at(card);
                }
            } else if matches!(self.blocks[i], Block::Tool { .. } | Block::Progress { .. }) {
                // paint only: a card's clock and a running line's spinner keep the rows they take
                if repaint {
                    self.repaint_at(i);
                }
            } else if repaint || (ink_alive && matches!(self.blocks[i], Block::Assistant { .. })) {
                self.clear_cache_at(i);
            }
        }
        let any_streaming_assistant =
            live_ix.iter().any(|&i| matches!(self.blocks[i], Block::Assistant { streaming: true, .. }));
        // the banner's mark lights up during the first moments
        if self.intro_running() {
            self.clear_cache_at(0);
            any = true;
        }
        // cells of the context map that changed blink a moment
        // (it decays on the beat: a frame per tick, not 60 a second)
        if self.map_flash_live() {
            self.dirty = true;
        }
        // the curator's label fades back to its own colour after a cut, on the beat too
        if self.cut_fading() {
            self.dirty = true;
        }
        // the cost rolls up to what was spent, like a meter
        // (and the tokens, the toasts and the turn-end glow)
        if self.tick_fx_with(false) {
            any = true;
        }
        // the welcome figure and the stars of an empty session move on the beat: a frame per tick, not 60 a second
        if self.stars_alive(self.now()) || self.home_alive(self.now()) {
            self.dirty = true;
        }
        // the thinking header settles when the reasoning closes, and the rail of an interrupted block warms
        any |= self.stream_tick(start, &mut next_scan_from, any_streaming_assistant);
        // tool cards: a finished one pops and eases its rail; running ones step on the beat (12 Hz), not 60 FPS
        {
            let mut live_groups: Vec<usize> = Vec::new();
            for &i in &live_ix {
                if let Some(m) = self.group_of(i) {
                    if live_groups.last() != Some(&m) {
                        live_groups.push(m);
                        next_scan_from = next_scan_from.min(m);
                    }
                    if repaint {
                        self.repaint_at(m);
                    }
                }
            }
            let tool_start = next_scan_from.min(start).min(self.blocks.len());
            for i in tool_start..self.blocks.len() {
                if !matches!(self.blocks[i], Block::Tool { .. } | Block::Group { .. } | Block::Agent(_)) {
                    continue;
                }
                let is_live = match self.blocks[i] {
                    Block::Group { .. } => live_groups.contains(&i),
                    _ => self.blocks[i].is_live(),
                };
                let look = &mut self.looks[i];
                if look.was_live && !is_live && card_settle > 0 {
                    look.done_at = Some(now);
                    self.clear_cache_at(i);
                }
                let look = &mut self.looks[i];
                look.was_live = is_live;
                if is_live {
                    next_scan_from = next_scan_from.min(i);
                    // Entry is a short glide; only the settled mark steps on the beat.
                    if self.fx_on() && crate::motion::within(self.looks[i].born, now, crate::motion::IGNITION_END_MS) {
                        self.repaint_at(i);
                    }
                } else if crate::motion::within(look.done_at, now, card_settle) {
                    self.repaint_at(i);
                    any = true;
                    next_scan_from = next_scan_from.min(i);
                } else if look.done_at.take().is_some() {
                    self.repaint_at(i);
                }
            }
        }
        self.live_scan_from = next_scan_from;
        // the panel: new rows from the poller, and breathing chips
        let at = self.now();
        if let Some(Modal::Agents(v)) = &mut self.modal {
            if v.refresh() || v.animating(at) {
                any = true;
                self.dirty = true;
            }
        }
        // the todo window: the bar fills, a task that changed glows, the one being worked on spins
        if let Some(Modal::Todo(v)) = &self.modal {
            any |= v.animating(at);
            self.dirty |= beat && self.opts.animations && v.has_running();
        }
        // the goal window's clock
        if let Some(Modal::Goal(v)) = &mut self.modal {
            if v.tick() {
                self.dirty = true;
            }
        }
        // a replay still arriving: the frame keeps moving until it ends
        if self.resume_load.is_some() {
            any = true;
        }
        // the panel knows which of its jobs are sub-agents it can write to, and reads the output of the one it shows
        if let Some(Modal::Agents(v)) = &mut self.modal {
            v.set_monitor_count(self.monitors.len());
            let runs = self
                .sub_runs
                .iter()
                .filter(|r| r.info.state.running())
                .filter_map(|r| Some((crate::app::sub::job_of_run(&r.info.id)?, r.info.id.clone())))
                .collect();
            v.set_runs(runs);
            #[cfg(any(unix, test))]
            v.set_deliveries(
                self.remote_left.iter().map(|(id, d)| (id.clone(), crate::app::sub::delivery_state(d))).collect(),
            );
            if v.wants_tails(at) {
                self.commands.send(AgentCommand::JobTails).ok();
            }
        }
        // the jobs window asks for fresh output now and then
        if let Some(Modal::Jobs(v)) = &mut self.modal {
            if let Some(cmd) = v.refresh() {
                self.commands.send(cmd).ok();
            }
        }
        // the usage window grows open and its figures fill in
        if matches!(&self.modal, Some(Modal::Info(i)) if i.animating()) {
            any = true;
        }
        if self.insights.running() && matches!(&self.modal, Some(Modal::Info(_))) {
            any = true;
        }
        // the transcript glides, the thumb beats, a palette or a dialog pops open
        let now = self.now();
        if self.scroll_fx.moving(now)
            || crate::motion::within(self.copy_glow.as_ref().map(|g| g.1), now, crate::ui::transcript::COPY_GLOW_MS)
            || crate::motion::within(self.pill_in, now, crate::ui::transcript::PILL_IN_MS)
            || self.unseen_at.is_some_and(|t| now.saturating_duration_since(t).as_millis() <= anim::PULSE_MS as u128)
            || [self.palette_at, self.modal_at]
                .iter()
                .any(|t| t.is_some_and(|t| now.saturating_duration_since(t).as_millis() <= anim::POP_MS as u128 + 50))
        {
            any = true;
        }
        // the frame where a motion ends is drawn too, so nothing rests half lit
        if self.moving && !any {
            self.dirty = true;
        }
        self.moving = any;
        if any
            || self.resume_load.is_some()
            || (repaint
                && (live || self.busy || self.loop_prep.is_some() || self.job_chips_live() || self.context_wait))
        {
            self.dirty = true;
        }
        if let Some(t) = self.status.as_ref().map(|(_, t)| *t) {
            if self.now().saturating_duration_since(t).as_millis() >= status_life(self.status_level) as u128 {
                self.status = None;
                self.dirty = true;
            }
            // a message fades out: every frame of it is drawn (with animations off, only its end). Before
            // the fade nothing about it changes, so it asks for no frame.
            if self.opts.animations && status_fading(self.now().saturating_duration_since(t), self.status_level) {
                self.dirty = true;
            }
        }
    }

    /// What the screen asks of the clock now.
    pub fn load(&self) -> crate::frame::Load {
        use crate::frame::Load;
        // words waiting for the index come a slice per tick: a slow tick would leave the completions half built
        // the banner's intro moves from the first frame, before any tick has set `moving`
        if self.words.pending() > 0 || self.resume_load.is_some() {
            // a replay still arriving asks for a tick every frame, animations or not
            Load::Work
        } else if self.moving || self.intro_running() {
            Load::Motion
        } else if self.beat_needed() {
            Load::Beat
        } else if self.busy || self.loop_prep.is_some() || self.job_chips_live() || self.voice.is_some() {
            // Only the waiting line is alive (a turn, or a loop's submit hooks before one) or the clock of a
            // dictation: its cells change on the displayed second.
            Load::Second
        } else {
            Load::Idle
        }
    }

    /// A job runs, or one ended a moment ago: the work line's chips count seconds.
    fn job_chips_live(&self) -> bool {
        crate::ui::jobs_chips_live(self)
    }

    /// Something other than the waiting line asks for the beat.
    fn beat_needed(&self) -> bool {
        self.map_flash_live()
            || self.cut_fading()
            // a toast waits for its time on the beat; it asks for frames only while it moves
            || self.toasts.alive(self.now())
            || self.status.is_some()
            // the welcome figure turns on the beat, and the stars of an empty session drift on it
            || self.stars_alive(self.now())
            || self.home_alive(self.now())
            // the memory figure waits on the curator: its spinner needs the beat
            || self.context_wait
            // a request sent that the agent has not echoed: the clock must wake to say so
            || self.unechoed.iter().any(|(_, _, said)| !said)
            // the answer of the /diff collection is taken on a tick: an idle clock would hold it for seconds
            || self.diffview.as_ref().is_some_and(|v| v.loading)
            || (self.opts.animations && matches!(&self.modal, Some(Modal::Todo(v)) if v.has_running()))
            || self.tail_is_live()
    }

    /// A cell of the context map that just changed is still lit: it decays on the beat.
    pub(in crate::app) fn map_flash_live(&self) -> bool {
        self.opts.animations && self.show_live && crate::motion::within(self.map_at, self.now(), MAP_FLASH_MS + 100)
    }

    /// Whether a block of the current turn still moves by itself (PF3: only the
    /// tail after the last user message is scanned, never the whole session).
    pub(in crate::app) fn tail_is_live(&self) -> bool {
        self.blocks.iter().rev().take_while(|b| !b.starts_request()).any(|b| b.is_live())
    }

    /// The turn has waited 15 s or more on a provider that runs on this machine.
    fn long_local_wait(&self) -> bool {
        let waited = self.turn_started.is_some_and(|t| self.now().saturating_duration_since(t).as_secs() >= 15);
        waited
            && self.opts.providers.iter().any(|(name, c)| {
                let url = c.base_url.to_ascii_lowercase();
                let host = url.split("://").last().unwrap_or("");
                *name == self.provider && ["localhost", "127.", "[::1]", "0.0.0.0"].iter().any(|h| host.starts_with(h))
            })
    }

    /// What the agent is doing now, as the activity line words it.
    pub fn activity(&self) -> Option<String> {
        if !self.busy {
            // a loop's submit hooks run before its turn: a passing state, gone once the turn starts
            return self.loop_prep.map(|id| format!("Loop #{id}: running submit hooks"));
        }
        if matches!(self.modal, Some(Modal::Permission(_))) {
            return Some(crate::render::phase::Phase::Waiting.label().into());
        }
        // a line that reports work of its own (a compaction) says it itself: it never hides a running call
        let live = self
            .blocks
            .iter()
            .rev()
            .take_while(|b| !b.starts_request())
            .find(|b| b.is_live() && !matches!(b, Block::Progress { .. }));
        use crate::render::phase::{phase_of_tool, Phase};
        Some(
            match live {
                // the model writes the goal again in its own words: the goal shown changes with it
                Some(Block::Tool { name, .. }) if name == "goal_brief" => return Some("Restating the goal".into()),
                Some(Block::Tool { name, .. }) => phase_of_tool(name),
                Some(Block::Assistant { .. }) => Phase::Writing,
                // before the reply's first word: what the agent said it is doing
                _ => match self.prep.as_deref() {
                    // a cold local server loads the model before it answers: say so once the wait is long
                    Some(what) if what == "waiting for the model" && self.long_local_wait() => {
                        return Some("Waiting for the model: the local server may be loading it".into())
                    }
                    Some(what) => return Some(capitalised(what)),
                    None => Phase::Thinking,
                },
            }
            .label()
            .into(),
        )
    }
}

/// `what` with its first letter in capitals, as the work line's verbs are.
fn capitalised(what: &str) -> String {
    let mut c = what.chars();
    match c.next() {
        Some(f) => f.to_uppercase().chain(c).collect(),
        None => String::new(),
    }
}
