use super::*;

impl App {
    pub fn scroll_by(&mut self, delta: i32) {
        if self.showing_preview() {
            // The replay prefix has no layout yet. Scroll the tail now, and carry the
            // distance from the end over to the first complete layout.
            self.preview_scroll = self.preview_scroll.saturating_add_signed(-(delta as isize));
            if let Some(tail) = &mut self.preview {
                tail.scroll_by(delta);
            }
            self.dirty = true;
            return;
        }
        let h = self.transcript_area.height as usize;
        let max = self.max_scroll(h);
        let next = (self.scroll as i64 + delta as i64).clamp(0, max as i64) as usize;
        self.scroll = next;
        self.follow = next >= max;
        if self.follow {
            self.mark_seen();
        }
        self.wished = true;
        self.dirty = true;
    }

    pub fn scroll_to_top(&mut self) {
        self.scroll = 0;
        if !self.in_sub() {
            self.preview = None;
            self.preview_scroll = 0;
        }
        self.follow =
            (self.in_sub() || self.replay_remaining == 0) && self.total_lines <= self.transcript_area.height as usize;
        self.wished = true;
        self.dirty = true;
    }

    pub fn scroll_to_end(&mut self) {
        if !self.in_sub() {
            self.preview_scroll = 0;
            if let Some(tail) = &mut self.preview {
                tail.follow = true;
            }
        }
        self.follow = true;
        self.mark_seen();
        self.wished = true;
        self.dirty = true;
    }

    /// The block that holds absolute line `line`.
    pub fn block_at_line(&self, line: usize) -> Option<usize> {
        if self.offsets.is_empty() || line >= self.total_lines {
            return None;
        }
        // blocks that show nothing share their offset with the next one: the last of them is the one
        // that holds the line
        let i = self.offsets.partition_point(|o| *o <= line).checked_sub(1)?;
        if self.hidden(i) {
            return None;
        }
        // the blank separator after a block belongs to nobody
        let n = self.cache.get(i).and_then(|c| c.as_ref()).map(|(_, h, _, _)| *h).unwrap_or(0);
        if line < self.offsets[i] + n {
            Some(i)
        } else {
            None
        }
    }

    /// How many of block `i`'s lines are in sight: all, except while it is opening.
    pub fn shown(&mut self, i: usize, width: usize) -> usize {
        if self.hidden(i) {
            return 0;
        }
        let n = self.height(i, width);
        self.opening(i, n)
    }

    /// How brightly the visible edge of this row lights while folding.
    pub(crate) fn fold_light(&self, i: usize, row: usize, rows: usize, now: Instant) -> Option<f32> {
        let (at, before) = self.looks.get(i)?.opened?;
        let ms = now.saturating_duration_since(at).as_secs_f32() * 1000.0;
        let closing = before > rows;
        let t = ms / if closing { 100.0 } else { 167.0 };
        if t >= 1.0 {
            return None;
        }
        let step = row as f32 / rows.saturating_sub(1).max(1) as f32;
        let pos = if closing { 0.0 } else { 1.0 - (1.0 - t).powi(3) };
        Some((1.0 - (pos - step).abs() * 3.0).max(0.0) * (1.0 - t * t))
    }

    /// The height of block `i` of `n` lines while it opens or closes.
    pub(super) fn opening(&self, i: usize, n: usize) -> usize {
        match self.looks.get(i).and_then(|l| l.opened) {
            Some((at, from)) if from < n => {
                let t = (self.now().saturating_duration_since(at).as_millis() as f32 / OPEN_MS as f32).min(1.0);
                let eased = 1.0 - (1.0 - t).powi(3);
                from + ((n - from) as f32 * eased).ceil() as usize
            }
            _ => n,
        }
    }

    /// Milliseconds since block `i` arrived while a heading's light may still cross it; None when it
    /// is settled, arrived as history, or the motion is off (the heading is then gold at once).
    pub fn sweep_ms(&self, i: usize) -> Option<u64> {
        if !self.fx_on() {
            return None;
        }
        let at = self.looks.get(i)?.born?;
        let ms = self.now().saturating_duration_since(at).as_millis() as u64;
        (ms < crate::render::markdown::SWEEP_MS).then_some(ms)
    }

    /// The task header shows its first run, even when the registry row is hidden.
    pub(crate) fn handoff(&self, i: usize, now: Instant) -> Option<(f32, ratatui::style::Color)> {
        use nexo_core::subs::SubState;
        let i = match &self.blocks[i] {
            Block::Agent(_) => i,
            Block::Tool { id, name, .. } if name == "task" => *self.tasks.by_call.get(id)?.first()?,
            _ => return None,
        };
        let Block::Agent(run) = &self.blocks[i] else { return None };
        let look = &self.looks[i];
        let (at, colour) = match run.state {
            SubState::Ok => (look.done_at?, self.theme.success),
            SubState::Failed => (look.done_at?, self.theme.error),
            SubState::Killed => return None,
            _ => (look.born?, self.theme.accent2),
        };
        let duration = if run.running { FADE_MS } else { crate::motion::RAIL_MS };
        let t = crate::anim::progress(Some(at), now, duration);
        if t >= 1.0 {
            return None;
        }
        // The launch travels out; a result settles on the status mark without crossing the title.
        if run.running {
            Some((t as f32, colour))
        } else {
            Some((0.0, crate::motion::fade(&self.theme, colour, self.theme.dim, crate::motion::ease_in_out(t) as f32)))
        }
    }

    /// Output arrives later than its header. A replay has no live-to-done transition.
    pub(crate) fn output_fade(&self, i: usize, now: Instant) -> f32 {
        match (&self.blocks[i], self.looks[i].done_at) {
            (Block::Tool { output: Some(_), .. }, Some(at)) => {
                now.saturating_duration_since(at).as_millis() as f32 / crate::fx_stream::INK_MS as f32
            }
            _ => 1.0,
        }
    }

    /// How far block `i` has faded in (1 once it is settled).
    pub fn fade(&self, i: usize) -> f32 {
        match self.looks.get(i).and_then(|l| l.born) {
            Some(at) => (self.now().saturating_duration_since(at).as_millis() as f32 / FADE_MS as f32).min(1.0),
            None => 1.0,
        }
    }

    /// Whether block `i` folds: cards and thinking always, anything else of more than one line.
    pub fn foldable(&mut self, i: usize) -> bool {
        if self.companion(i).is_some() {
            return true;
        }
        let Some(b) = self.blocks.get(i) else { return false };
        // the turn's line opens to the whole figures in quiet; in full it is whole already
        if matches!(b, Block::Usage { .. }) {
            return self.quiet();
        }
        if b.is_foldable() {
            return true;
        }
        if !folds_alone(b) {
            return false;
        }
        self.looks[i].folded || self.lines(i, self.last_width).len() > 1
    }

    /// The `+ nexo added` line that follows the message of the person at `i`: what opens and folds with it.
    pub fn companion(&self, i: usize) -> Option<usize> {
        (matches!(self.blocks.get(i), Some(Block::User { .. }))
            && matches!(self.blocks.get(i + 1), Some(Block::Added { .. })))
        .then_some(i + 1)
    }

    pub fn toggle_block(&mut self, i: usize) {
        // a message opens to what nexo added to it, and folds back; a long one with it
        if let Some(c) = self.companion(i) {
            let open = self.is_folded(c);
            self.toggle_block(c);
            if self.looks[i].folded == open && self.lines(i, self.last_width).len() > 1 {
                self.looks[i].folded = !open;
                self.invalidate(i);
            }
            self.selected = Some(i);
            return;
        }
        if !self.foldable(i) {
            self.selected = Some(i);
            return;
        }
        if matches!(self.blocks[i], Block::Group { .. }) {
            return self.toggle_group(i);
        }
        let before = self.lines(i, self.last_width).len();
        if !self.blocks[i].toggle_fold() {
            self.looks[i].folded = !self.looks[i].folded;
        }
        if self.is_folded(i) {
            self.looks[i].whole = false;
        }
        self.looks[i].opened = self.opts.animations.then(|| (self.now(), before));
        if self.looks[i].opened.is_some() {
            self.has_opening = true;
        }
        // a fold or an opening of the person's own takes effect at once: no space is kept for what it gave back
        self.held = None;
        self.invalidate(i);
        self.selected = Some(i);
    }

    /// A group of calls opens, or folds back to its line. Opening shows the calls it had left out,
    /// growing in; folding keeps the view inside the transcript and the selection on the group.
    pub(in crate::app) fn toggle_group(&mut self, m: usize) {
        let Block::Group { folded, len } = self.blocks[m] else { return };
        let end = (m + len + 1).min(self.blocks.len());
        let top = self.offsets.get(m).copied();
        let old_end = self.offsets.get(end).copied().unwrap_or(self.total_lines);
        let was_hidden: Vec<usize> = (m + 1..end).filter(|k| self.hidden(*k)).collect();
        self.blocks[m].toggle_fold();
        self.held = None;
        self.invalidate(m);
        if folded {
            if self.opts.animations {
                let now = self.now();
                for k in was_hidden {
                    self.looks[k].opened = Some((now, 0));
                    self.has_opening = true;
                }
            }
        } else if !self.follow {
            // the lines under the view may be gone: the view lands on the group instead of past it
            if let Some(top) = top.filter(|t| self.scroll > *t && self.scroll < old_end) {
                self.scroll = top;
                self.scroll_fx.snap(top as f64);
            }
        }
        self.selected = Some(m);
        self.dirty = true;
    }

    pub fn fold_all(&mut self) {
        // groups, tool cards and thinking fold together: one key for every body
        let any_open = self.blocks.iter().any(|b| {
            matches!(
                b,
                Block::Tool { folded: false, .. }
                    | Block::Reasoning { folded: false, .. }
                    | Block::Group { folded: false, .. }
            )
        });
        for (i, b) in self.blocks.iter_mut().enumerate() {
            if matches!(b, Block::Tool { .. } | Block::Reasoning { .. } | Block::Group { .. }) {
                b.set_fold(any_open);
                self.looks[i].whole &= !any_open;
                self.cache[i] = None;
            }
        }
        self.layout_ver = self.layout_ver.wrapping_add(1);
        self.held = None;
        self.dirty = true;
        self.flash(if any_open {
            "tool groups, tool and thinking bodies folded"
        } else {
            "tool groups, tool and thinking bodies unfolded"
        });
    }

    pub fn toggle_reasoning(&mut self) {
        self.show_reasoning = !self.show_reasoning;
        self.invalidate_all();
        self.flash(if self.show_reasoning { "reasoning shown" } else { "reasoning hidden" });
    }

    pub fn toggle_interpreted(&mut self) {
        self.interpreted = !self.interpreted;
        self.invalidate_all();
        self.flash(if self.interpreted {
            "code shown for what it means: markdown rendered, json indented, tables aligned"
        } else {
            "code shown as source"
        });
    }

    /// Shift+Tab with no card selected: ask → accept-edits → plan → ask.
    pub fn cycle_mode(&mut self) {
        let next = match self.permission_mode {
            PermissionMode::Ask => PermissionMode::AcceptEdits,
            PermissionMode::AcceptEdits => PermissionMode::Plan,
            _ => PermissionMode::Ask,
        };
        self.send(AgentCommand::SetPermissionMode(next));
    }

    /// Tab / Shift+Tab: the next or previous block that folds, round the transcript; with
    /// none selected, the last one.
    pub fn select_next(&mut self, forward: bool) {
        let n = self.blocks.len();
        if n == 0 {
            return;
        }
        let Some(mut i) = self.selected else {
            self.select_last();
            return;
        };
        for _ in 0..n {
            i = if forward { (i + 1) % n } else { (i + n - 1) % n };
            if self.navigable(i) {
                self.select(i);
                return;
            }
        }
    }

    /// A block the keys stop at: one that folds and shows something.
    /// The turn's time line opens by a click, but is no stop: it would cost one more press per turn.
    pub fn navigable(&mut self, i: usize) -> bool {
        if matches!(self.blocks.get(i), Some(Block::Usage { .. })) {
            return false;
        }
        !self.hidden(i) && self.foldable(i) && !self.lines(i, self.last_width).is_empty()
    }

    pub(in crate::app) fn select(&mut self, i: usize) {
        self.selected = Some(i);
        self.scroll_into_view(i);
        self.dirty = true;
    }

    /// Whether there is a block the keys can step into (what the `Shift+↑ blocks` hint promises).
    /// Once anything was said the answer is yes without looking at every block (a long session keeps the
    /// lines of the blocks in view only); before that it is exact, the few notices under the banner asked.
    pub fn has_navigable(&mut self) -> bool {
        !self.fresh() || (0..self.blocks.len()).rev().any(|i| self.navigable(i))
    }

    /// Shift+↑ (or Tab) on an empty draft: the last block, where the eye already is.
    pub fn select_last(&mut self) {
        match (0..self.blocks.len()).rev().find(|&i| self.navigable(i)) {
            Some(i) => self.select(i),
            None => self.flash_level(Level::Warn, "nothing to select yet"),
        }
    }

    /// ↑ / ↓ with a block selected: the previous or next one. ↑ stops at the first; ↓ past
    /// the last leaves the blocks for the draft and follows the end again.
    pub fn select_step(&mut self, down: bool) {
        let Some(mut i) = self.selected else {
            if !down {
                self.select_last();
            }
            return;
        };
        loop {
            if down {
                if i + 1 >= self.blocks.len() {
                    self.selected = None;
                    self.scroll_to_end();
                    return;
                }
                i += 1;
            } else if i == 0 {
                self.dirty = true;
                return;
            } else {
                i -= 1;
            }
            if self.navigable(i) {
                return self.select(i);
            }
        }
    }

    /// → / ← with a block selected: open it or fold it (nothing when it already is).
    pub fn open_selected(&mut self, open: bool) {
        let Some(i) = self.selected else { return };
        let shown = self.companion(i).unwrap_or(i);
        if i < self.blocks.len() && self.foldable(i) && self.is_folded(shown) == open {
            self.toggle_block(i);
        } else if open && matches!(self.blocks.get(i), Some(Block::Tool { folded: false, .. })) && !self.looks[i].whole
        {
            // a second → shows an opened card's whole body
            self.looks[i].whole = true;
            self.invalidate(i);
        }
        self.scroll_into_view(i);
    }

    /// Whether block `i` shows only its head.
    pub fn is_folded(&self, i: usize) -> bool {
        match self.blocks.get(i) {
            Some(
                Block::Tool { folded, .. }
                | Block::Reasoning { folded, .. }
                | Block::Group { folded, .. }
                | Block::Added { folded, .. }
                | Block::Started { folded, .. }
                | Block::Usage { folded, .. }
                | Block::Problem { folded, .. },
            ) => *folded,
            Some(_) => self.looks.get(i).is_some_and(|l| l.folded),
            None => false,
        }
    }

    /// Keeps block `i` in sight: its whole height when it fits, its head first when not.
    /// The draw keeps at it while the block grows open.
    pub(in crate::app) fn scroll_into_view(&mut self, i: usize) {
        self.reveal = Some(i);
        let w = self.last_width;
        self.layout(w);
        self.reveal_step();
    }

    /// One step of [`scroll_into_view`]: done once the block stopped growing.
    pub fn reveal_step(&mut self) {
        let Some(i) = self.reveal else { return };
        let h = self.transcript_area.height as usize;
        let w = self.last_width;
        let (Some(&off), true) = (self.offsets.get(i), i < self.blocks.len()) else {
            self.reveal = None;
            return;
        };
        let shown = self.shown(i, w);
        let full = self.lines(i, w).len();
        if h > 0 {
            let max = self.max_scroll(h);
            let mut s = self.scroll;
            if off + shown.max(1) > s + h {
                s = off + shown.max(1) - h;
            }
            s = s.min(off).min(max);
            if s != self.scroll || (self.follow && s < max) {
                self.scroll = s;
                self.follow = s >= max;
                self.dirty = true;
            }
        }
        if shown >= full {
            self.reveal = None;
        }
    }

    // ------------------------------------------------------------ search
}
