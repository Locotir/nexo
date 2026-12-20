//! The transcript: blocks, layout, scrolling, folding and search.

use super::*;

mod layout;
mod navigation;
mod search;

impl App {
    // ------------------------------------------------------------ blocks

    pub fn push(&mut self, b: Block) -> usize {
        // a block that is final is indexed now; a streaming one when it closes
        match &b {
            Block::Assistant { text, streaming: false, .. } => self.words.feed(text, crate::complete::Src::Other),
            Block::Assistant { streaming: true, .. } => {
                self.live_reply_from = self.live_reply_from.min(self.blocks.len())
            }
            Block::Reasoning { streaming: true, .. } => self.live_reasoning = true,
            Block::Tool { args, .. } => self.words.feed_json(args, crate::complete::Src::Other),
            // a command the person ran with `!`: its words are theirs, its output like a tool's
            Block::Shell { command, output, .. } => {
                self.words.feed(command, crate::complete::Src::User);
                self.words.feed(output, crate::complete::Src::Other);
            }
            _ => {}
        }
        let is_call = self.opts.group_tools && matches!(&b, Block::Tool { name, .. } if name != "skill");
        let at = self.blocks.len();
        let task_back = self.tasks.add(&b, at).and_then(|card| u32::try_from(at - card).ok());
        self.blocks.push(b);
        self.cache.push(None);
        let born = self.opts.animations.then(|| self.now());
        let replayed = self.replay_remaining > 0;
        self.looks.push(Look { born, task_back, replayed, ..Look::default() });
        self.layout_ver = self.layout_ver.wrapping_add(1);
        self.dirty = true;
        if is_call {
            return self.join_group(at);
        }
        at
    }

    /// The call just pushed at `at` joins the run of calls before it (thinking in between is part of
    /// the run): the second call of a run puts a group block in front of the first. Returns where the
    /// call is now.
    pub(super) fn join_group(&mut self, at: usize) -> usize {
        let mut first = at;
        while first > 0 && matches!(self.blocks[first - 1], Block::Reasoning { .. }) {
            first -= 1;
        }
        let Some(prev) =
            first.checked_sub(1).filter(|p| matches!(&self.blocks[*p], Block::Tool { name, .. } if name != "skill"))
        else {
            return at;
        };
        if let Some(back) = self.looks[prev].group_back {
            let m = prev - back as usize;
            if let Block::Group { len, .. } = &mut self.blocks[m] {
                *len = at - m;
            }
            for (look, k) in self.looks[first..=at].iter_mut().zip(first..) {
                look.group_back = Some((k - m) as u32);
            }
            self.clear_cache_at(m);
            return at;
        }
        // what the inline mode already wrote cannot take a block in front of it
        if prev < self.inline_flushed {
            return at;
        }
        let born = self.looks[prev].born;
        // Only these two tools move; any intervening blocks are reasoning. Do not
        // scan every earlier call for every pair in a long replay.
        for i in [prev, at] {
            if let Block::Tool { id, .. } = &self.blocks[i] {
                if let Some(pos) = self.tasks.tools.get_mut(id).filter(|pos| **pos == i) {
                    *pos += 1;
                }
            }
        }
        self.tasks.shift(prev, true);
        self.blocks.insert(prev, Block::Group { folded: true, len: at + 1 - prev });
        self.cache.insert(prev, None);
        self.looks.insert(prev, Look { born, ..Look::default() });
        for (look, k) in self.looks[prev + 1..=at + 1].iter_mut().zip(prev + 1..) {
            look.group_back = Some((k - prev) as u32);
        }
        // the indices at and after the new block moved up by one
        let shift = |i: &mut usize| {
            if *i >= prev {
                *i += 1;
            }
        };
        self.selected.iter_mut().for_each(shift);
        self.reveal.iter_mut().for_each(shift);
        if !self.in_sub() {
            // The next group starts strictly after this one, so each bookmark
            // only needs checking once, including results pointing to older calls.
            for id in self.ungrouped_history.drain() {
                if let Some(block) = self.history_blocks.get_mut(&id) {
                    shift(block);
                }
            }
        }
        if matches!(self.hover, Hover::Head(_)) {
            self.hover = Hover::Nothing;
        }
        at + 1
    }

    /// Whether the tool card at `i` (a call, or a group of calls) ended with no failure: the colour of its band.
    fn card_ok(&self, i: usize) -> bool {
        let failed = |b: &Block| matches!(b, Block::Tool { status: ToolStatus::Failed | ToolStatus::Denied, .. });
        match &self.blocks[i] {
            Block::Group { len, .. } => !self.blocks[i + 1..].iter().take(*len).any(failed),
            b => !failed(b),
        }
    }

    /// Puts what a model call cost on the latest group of calls of this turn.
    #[cfg(test)]
    pub(super) fn charge_group(&mut self, usd: f64) {
        let Some(m) = (0..self.blocks.len())
            .rev()
            .take_while(|&j| !matches!(self.blocks[j], Block::User { .. }))
            .find(|&j| matches!(self.blocks[j], Block::Group { .. }))
        else {
            return;
        };
        let plan = self.opts.providers.iter().find(|(name, _)| *name == self.provider).map(|(_, c)| c.login.is_some());
        let look = &mut self.looks[m];
        if !usd.is_finite() || usd < 0.0 {
            look.spent = f64::NAN;
            look.spent_plan = None;
        } else {
            look.spent_plan = if look.spent == 0.0 { plan } else { look.spent_plan.filter(|p| Some(*p) == plan) };
            look.spent += usd;
        }
        self.clear_cache_at(m);
        self.dirty = true;
    }

    /// Known attributable subtotal only, never a group total. Earlier singleton requests, replay,
    /// unpriced calls and requests spanning groups/skill may have no attributable charge.
    /// Dollars on a paid API; on a plan, the API value.
    fn spend_text(&self, i: usize) -> String {
        let spent = self.looks[i].spent;
        let Some(plan) = self.looks[i].spent_plan else { return String::new() };
        if !spent.is_finite() || spent < 0.00005 {
            return String::new();
        }
        let usd = if spent >= 1.0 { format!("${spent:.2}") } else { format!("${spent:.4}") };
        if plan {
            format!(" · ≈{usd} API")
        } else {
            format!(" · {usd}")
        }
    }

    /// The group block that block `i` belongs to.
    pub(super) fn group_of(&self, i: usize) -> Option<usize> {
        let back = self.looks.get(i)?.group_back?;
        i.checked_sub(back as usize).filter(|m| matches!(self.blocks.get(*m), Some(Block::Group { .. })))
    }

    /// Runs use `<call id>#<job id>`; never guess by title or profile (parallel tasks may match).
    pub(super) fn task_card_for_run(&self, run_id: &str) -> Option<usize> {
        self.tasks.cards.get(TaskRows::call(run_id)?).copied()
    }

    /// Avoid parsing and hashing the run id on every layout and beat. A group can only be inserted
    /// among trailing calls, never between a card and its agent row. A late card still needs the index.
    pub(super) fn task_card_at(&self, i: usize, run_id: &str) -> Option<usize> {
        match self.looks[i].task_back {
            Some(back) => Some(i - back as usize),
            None => self.task_card_for_run(run_id),
        }
    }

    /// Whether block `i` is left out of the transcript: calls inside a folded group, which the
    /// group's single live line stands for (avoiding vertical expansion while working). Pending
    /// calls awaiting user approval stay in sight with their real command.
    pub fn hidden(&self, i: usize) -> bool {
        // the welcome card is the first screen only: once the conversation starts (a message sent, a session
        // resumed) its rows go to the transcript; model and folder stay in the status bar, the version in help
        if i == 0 && matches!(self.blocks.first(), Some(Block::Welcome { .. })) && !self.fresh() {
            return true;
        }
        // A task's card owns its run header. Keep the registry block for updates, but do not
        // announce the same launch twice. Workflow runs without a task card keep their own line.
        if let Some(Block::Agent(run)) = self.blocks.get(i) {
            if self.task_card_at(i, &run.id).is_some_and(|card| !self.hidden(card)) {
                return true;
            }
        }
        // a line that says only the routine start note tells nothing the person does not already know
        if let Some(Block::Added { parts, .. }) = self.blocks.get(i) {
            if parts.iter().all(|p| p.kind == nexo_core::agent::AddedKind::StartNote) {
                return true;
            }
        }
        match self.group_of(i) {
            Some(m) => {
                if !matches!(self.blocks[m], Block::Group { folded: true, .. }) {
                    return false;
                }
                let live_kept = match &self.blocks[i] {
                    Block::Tool { status: ToolStatus::Pending, .. } => true,
                    Block::Tool { .. } => false,
                    other => other.is_live(),
                };
                if live_kept {
                    return false;
                }
                let kept = match &self.blocks[i] {
                    // the agreed plan and thinking the user opened stay in sight
                    Block::Tool { name, output, .. } => {
                        // what nexo saved for later sessions is said in sight, not folded away
                        name == "exit_plan"
                            || (name == "task" && self.tasks.is_running_card(i))
                            || matches!(output, Some(o) if matches!(o.display, ToolDisplay::Remembered { .. }))
                    }
                    Block::Reasoning { folded, text, .. } => !*folded && !text.trim().is_empty(),
                    _ => false,
                };
                !kept
            }
            None => false,
        }
    }

    /// Drops only the rendered lines of block `i` while keeping its measured `(width, height)` so
    /// paint-only beats (spinners, shimmers) do not bump `layout_ver` unless height actually changes.
    #[inline]
    pub(crate) fn repaint_at(&mut self, i: usize) {
        if let Some(Some((_, _, lines, meta))) = self.cache.get_mut(i) {
            *lines = None;
            *meta = Default::default();
        }
    }

    /// Drops the cached lines for block `i` and advances `layout_ver` so `layout` and pointer hover re-run.
    #[inline]
    pub(crate) fn clear_cache_at(&mut self, i: usize) {
        if let Some(c) = self.cache.get_mut(i) {
            *c = None;
        }
        self.layout_ver = self.layout_ver.wrapping_add(1);
    }

    pub fn invalidate(&mut self, i: usize) {
        if let Some(c) = self.cache.get_mut(i) {
            *c = None;
        }
        // a group line is made from its calls
        if let Some(m) = self.group_of(i) {
            self.cache[m] = None;
            self.live_scan_from = self.live_scan_from.min(m);
        }
        self.live_scan_from = self.live_scan_from.min(i);
        self.layout_ver = self.layout_ver.wrapping_add(1);
        self.dirty = true;
    }

    /// Estimated base-input-rate cost of a whole tool output, not a billed amount or upper bound. A repeated message
    /// prefix (`Cached`, the legacy mark name) does not prove a provider cache hit, so it gets no
    /// inferred discount. Provider usage is aggregate and cannot attribute cache hits to a tool.
    /// None unless the input rate and this output's estimated token count are known.
    pub(super) fn call_cost(&self, id: &str, m: CallMark) -> Option<f64> {
        let p = self.limits.as_ref()?.pricing.filter(|p| p.input.is_finite() && p.input > 0.0)?;
        let tokens = *self.call_tokens.get(id)?;
        if !matches!(m, CallMark::Cached | CallMark::Sent) {
            return None;
        }
        Some(tokens as f64 * p.input / 1_000_000.0)
    }

    pub fn invalidate_all(&mut self) {
        self.cache.fill(None);
        self.live_scan_from = 0;
        self.layout_ver = self.layout_ver.wrapping_add(1);
        self.dirty = true;
    }

    pub fn render_opts(&self) -> RenderOpts {
        RenderOpts {
            show_reasoning: self.show_reasoning,
            fold_after: self.fold_after,
            spinner: self.spinner,
            intro_ms: self.intro_ms(),
            interpreted: self.interpreted,
            timestamps: self.timestamps,
            fx: self.fx_on(),
            detail: self.opts.detail,
            open_cap: 0,
            icons: crate::icons::mode(),
        }
    }

    /// Re-renders the opened tool cards, whose bounded view follows the screen's height.
    pub fn invalidate_opened_tools(&mut self) {
        for i in 0..self.blocks.len() {
            if matches!(self.blocks[i], Block::Tool { folded: false, .. }) {
                self.invalidate(i);
            }
        }
    }

    /// The options block `i` renders with: an opened tool card is bounded to the screen unless asked whole.
    pub(super) fn opts_for(&self, i: usize) -> RenderOpts {
        let whole = self.looks.get(i).is_some_and(|l| l.whole);
        let open_cap = if whole { 0 } else { (self.last_height * 3 / 4).max(8) };
        RenderOpts { open_cap, ..self.render_opts() }
    }

    /// Sends a git command's prompt as the next request, or says why there is none.
    pub(super) fn git_prompt(&mut self, name: &str, prompt: Result<String, String>) {
        match prompt {
            Ok(p) => {
                if self.session_title.is_empty() {
                    self.send(AgentCommand::Rename { title: name.into() });
                }
                self.submit_expanded(&p, false);
            }
            Err(e) => self.notice(Level::Warn, format!("{name}: {e}")),
        }
    }

    // ------------------------------------------------------------ status
}

impl App {
    /// Whether block `i` is an error the person should notice: a problem card or an error notice.
    pub(super) fn is_error_block(&self, i: usize) -> bool {
        matches!(
            self.blocks.get(i),
            Some(Block::Problem { .. }) | Some(Block::Notice { level: nexo_core::agent::Level::Error, .. })
        )
    }

    /// The motion of the streaming reply and of the blocks around it, applied to freshly rendered lines (see
    /// `fx_stream`): colour only, never a line more or less.
    fn stream_fx(&self, i: usize, lines: &mut [Line<'static>], stamped: bool) {
        use crate::fx_stream as fx;
        let now = self.now();
        let since = |t: Instant| now.saturating_duration_since(t).as_millis() as u64;
        let look = self.looks.get(i).copied().unwrap_or_default();
        match &self.blocks[i] {
            Block::Assistant { streaming: true, .. } => {
                let segs = self.fx.ink.segments(now);
                if segs.is_empty() {
                    return;
                }
                // the last line with letters on it, and only that one
                if let Some(at) =
                    lines.iter().rposition(|l| l.spans.iter().skip(1).any(|s| !s.content.trim().is_empty()))
                {
                    fx::ink_tail(&mut lines[at], &segs, &self.theme, 1, stamped && at == 0);
                }
            }
            Block::Assistant { .. } | Block::Reasoning { .. } => {
                if let Some(t) = look.stopped.filter(|t| since(*t) < fx::STOP_MS) {
                    let level = fx::hump(since(t), fx::STOP_MS);
                    for l in lines.iter_mut() {
                        if let Some(s) = l.spans.first_mut().filter(|s| s.content.starts_with(['◆', '│'])) {
                            fx::warm(s, &self.theme, level);
                        }
                    }
                }
                if let (Block::Reasoning { .. }, Some(t)) =
                    (&self.blocks[i], look.ended.filter(|t| since(*t) < fx::THINK_MS))
                {
                    if let Some(s) = lines.first_mut().and_then(|l| l.spans.first_mut()) {
                        s.style = s.style.fg(fx::think_colour(&self.theme, since(t)));
                    }
                }
            }
            Block::Tool { status, .. } => {
                let Some(t) = look.done_at else { return };
                match status {
                    ToolStatus::Failed => {
                        if since(t) < fx::FAIL_MS {
                            if let Some(s) = lines.first_mut().and_then(|l| l.spans.first_mut()) {
                                s.style = s.style.fg(fx::fail_colour(&self.theme, since(t)));
                            }
                        }
                    }
                    ToolStatus::Done => {
                        if let Some(head) = lines.first_mut() {
                            fx::light_note(head, &self.theme, since(t));
                        }
                    }
                    _ => {}
                }
            }
            _ => {}
        }
    }
}
