//! The transcript: blocks, layout, scrolling, folding and search.

use super::*;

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
        self.tasks.add(&b, self.blocks.len());
        self.blocks.push(b);
        self.cache.push(None);
        let born = self.opts.animations.then(|| self.now());
        self.looks.push(Look { born, ..Look::default() });
        self.layout_ver = self.layout_ver.wrapping_add(1);
        self.dirty = true;
        let at = self.blocks.len() - 1;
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
            self.history_blocks.values_mut().for_each(shift);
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

    /// Whether block `i` is left out of the transcript: calls inside a folded group, which the
    /// group's single live line stands for (avoiding vertical expansion while working). Pending
    /// calls awaiting user approval stay in sight with their real command.
    pub fn hidden(&self, i: usize) -> bool {
        // A task's card owns its run header. Keep the registry block for updates, but do not
        // announce the same launch twice. Workflow runs without a task card keep their own line.
        if let Some(Block::Agent(run)) = self.blocks.get(i) {
            if self.task_card_for_run(&run.id).is_some_and(|card| !self.hidden(card)) {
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
                let kept = match &self.blocks[i] {
                    // the agreed plan and thinking the user opened stay in sight
                    Block::Tool { id, name, output, .. } => {
                        // what nexo saved for later sessions is said in sight, not folded away
                        name == "exit_plan"
                            || (name == "task"
                                && self.tasks.cards.get(id) == Some(&i)
                                && self.tasks.by_call.get(id).is_some_and(|rows| {
                                    rows.iter().any(|&j| matches!(&self.blocks[j], Block::Agent(run) if run.running))
                                }))
                            || matches!(output, Some(o) if matches!(o.display, ToolDisplay::Remembered { .. }))
                    }
                    Block::Reasoning { folded, text, .. } => !*folded && !text.trim().is_empty(),
                    _ => false,
                };
                let live_kept = match &self.blocks[i] {
                    Block::Tool { status: ToolStatus::Pending, .. } => true,
                    Block::Tool { .. } => false,
                    other => other.is_live(),
                };
                matches!(self.blocks[m], Block::Group { folded: true, .. }) && !live_kept && !kept
            }
            None => false,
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
        }
    }

    /// How many lines block `i` has at `width`; kept when its lines are evicted.
    pub fn height(&mut self, i: usize, width: usize) -> usize {
        match &self.cache[i] {
            Some((w, h, _, _)) if *w == width => *h,
            _ => self.lines(i, width).len(),
        }
    }

    /// The height block `i` will have at `width` when it has been wrapped at another one: its old height
    /// scaled by the ratio of the widths. Anything never wrapped, or changed since, is wrapped now.
    fn height_est(&mut self, i: usize, width: usize) -> usize {
        match &self.cache[i] {
            Some((w, h, _, _)) if *w != width && *w > 0 => {
                self.estimated = true;
                (*h * *w).div_ceil(width).max(usize::from(*h > 0))
            }
            None if self.lazy_history => {
                // A conservative placeholder needs no rendering or text scan. The visible
                // range is measured exactly before offsets are used for drawing.
                self.estimated = true;
                1
            }
            _ => self.height(i, width),
        }
    }

    /// The blocks `lo..hi` to wrap for real after the width changed to `width`: those within three
    /// screens of the view, found from the estimated heights of all. `anchor` is the block at the top of
    /// the view, none when it follows the end.
    fn near_view(&mut self, width: usize, anchor: Option<usize>) -> (usize, usize) {
        #[cfg(test)]
        {
            self.near_runs += 1;
        }
        let h = match self.transcript_area.height {
            0 => 40,
            h => h as usize,
        };
        let reach = 3 * h;
        if anchor.is_none() && self.follow && self.lazy_history {
            let mut rows = 0;
            let mut lo = self.blocks.len();
            while lo > self.inline_flushed && rows < h + reach {
                lo -= 1;
                let n = if self.hidden(lo) { 0 } else { self.height(lo, width) };
                rows += n + self.gap_after(lo, n);
            }
            return (lo, self.blocks.len());
        }
        let mut starts = Vec::with_capacity(self.blocks.len() + 1);
        let mut off = 0;
        for i in 0..self.blocks.len() {
            starts.push(off);
            if i >= self.inline_flushed {
                let n = if self.hidden(i) { 0 } else { self.height_est(i, width) };
                off += n + self.gap_after(i, n);
            }
        }
        let top = match anchor {
            Some(bi) => starts[bi],
            None => off.saturating_sub(h),
        };
        let lo = starts.partition_point(|o| *o < top.saturating_sub(reach)).saturating_sub(1);
        let hi = starts.partition_point(|o| *o <= top + h + reach);
        (lo, hi)
    }

    /// Like `shown`, but a block wrapped at another width keeps its estimated height.
    fn shown_est(&mut self, i: usize, width: usize) -> usize {
        if self.hidden(i) {
            return 0;
        }
        let n = self.height_est(i, width);
        self.opening(i, n)
    }

    /// Drops the lines of blocks more than three screens from the view, so a long session keeps
    /// only what it can show soon; the heights stay, and a block comes back when scrolled to.
    pub fn evict_far(&mut self, top: usize, height: usize) {
        let reach = 3 * height.max(1);
        let lo = top.min(self.scroll).saturating_sub(reach);
        let hi = top.max(self.scroll) + height + reach;
        // nothing was wrapped since the last sweep and the view has not moved: there is nothing new to drop
        let key = (lo, hi, self.blocks.len());
        if !self.wrapped && self.swept == Some(key) {
            return;
        }
        self.wrapped = false;
        self.swept = Some(key);
        let now = self.now();
        for i in 0..self.cache.len().min(self.offsets.len()) {
            let Some((_, h, lines @ Some(_), meta)) = self.cache[i].as_mut() else { continue };
            let (start, end) = (self.offsets[i], self.offsets[i] + *h);
            let busy = self.blocks[i].is_live()
                || self.looks.get(i).is_some_and(|l| {
                    // the heading's light is laid on at draw time, so a far block may drop its lines meanwhile
                    l.born.is_some_and(|t| now.saturating_duration_since(t).as_millis() <= FADE_MS as u128 + 100)
                        || l.opened
                            .is_some_and(|(t, _)| now.saturating_duration_since(t).as_millis() <= OPEN_MS as u128 + 100)
                });
            if (end < lo || start > hi) && !busy {
                *lines = None;
                // Search rows are small and follow the render cache's invalidation; only
                // ordinary viewport eviction preserves them.
                let search_rows = meta.search_rows.take();
                *meta = Default::default();
                meta.search_rows = search_rows;
            }
        }
    }

    /// The lines of block `i` at `width`, rendered once per width.
    pub fn lines(&mut self, i: usize, width: usize) -> &[Line<'static>] {
        let fresh = match &self.cache[i] {
            Some((w, _, l, _)) => *w != width || l.is_none(),
            None => true,
        };
        if fresh {
            let indent = indent_of(&self.blocks[i], width);
            let mut meta = crate::regions::Meta::default();
            let mut compact_live_tool = false;
            let mut lines = match &self.blocks[i] {
                // a group's line is made from the calls it stands for
                Block::Group { folded, len } => {
                    let end = (i + 1 + len).min(self.blocks.len());
                    // the running call says itself in its own row when that row is drawn; the head
                    // and its tail speak for it only when the row is left out
                    let own_row = (i + 1..end).any(|j| {
                        matches!(self.blocks[j], Block::Tool { .. }) && self.blocks[j].is_live() && !self.hidden(j)
                    });
                    let turn_start = self.blocks.iter().rposition(Block::starts_request).unwrap_or(0);
                    let has_reply = self.blocks[i + 1..]
                        .iter()
                        .any(|b| matches!(b, Block::Assistant { text, .. } if !text.trim().is_empty()));
                    let live_headline = *folded && self.busy && i >= turn_start && !has_reply && !own_row;
                    let head = crate::render::group::header_with(
                        &self.blocks[i + 1..end],
                        *folded,
                        self.spinner,
                        (width - indent).max(8),
                        &self.theme,
                        self.opts.detail,
                        crate::render::group::HeadTail {
                            show_call: !own_row,
                            live_headline,
                            spend: &self.spend_text(i),
                        },
                    );
                    let mut head = head;
                    if self.fx_on() && self.blocks[i + 1..end].iter().any(Block::is_live) {
                        crate::render::group::breathe(&mut head, self.spinner, &self.theme);
                    }
                    let mut v = vec![head];
                    if !own_row {
                        v.extend(crate::render::group::live_tail(
                            &self.blocks[i + 1..end],
                            (width - indent).max(8),
                            &self.theme,
                        ));
                    }
                    v
                }
                Block::Tool { name, args, status, output, folded: true, .. }
                    if self.busy
                        && self.group_of(i).is_none()
                        && !matches!(status, ToolStatus::Pending | ToolStatus::Failed | ToolStatus::Denied)
                        && !matches!(name.as_str(), "task" | "exit_plan" | "ask_user" | "skill")
                        && !matches!(
                            output,
                            Some(o) if matches!(o.display, ToolDisplay::Remembered { .. } | ToolDisplay::Diff { .. })
                        ) =>
                {
                    let turn_start = self.blocks.iter().rposition(Block::starts_request).unwrap_or(0);
                    let has_reply = self.blocks[i + 1..]
                        .iter()
                        .any(|b| matches!(b, Block::Assistant { text, .. } if !text.trim().is_empty()));
                    if i >= turn_start && !has_reply {
                        if let Some(desc) = crate::render::blocks::what_of(args) {
                            compact_live_tool = true;
                            let mut one = crate::render::group::live_single_call(
                                &desc,
                                *status,
                                self.spinner,
                                (width - indent).max(8),
                                &self.theme,
                            );
                            if self.fx_on() && self.blocks[i].is_live() {
                                crate::render::group::breathe(&mut one, self.spinner, &self.theme);
                            }
                            let mut v = vec![one];
                            v.extend(crate::render::group::live_tail(
                                std::slice::from_ref(&self.blocks[i]),
                                (width - indent).max(8),
                                &self.theme,
                            ));
                            v
                        } else {
                            let (l, m) = self.blocks[i].render_meta(width - indent, &self.theme, self.render_opts());
                            meta = m;
                            l
                        }
                    } else {
                        let (l, m) = self.blocks[i].render_meta(width - indent, &self.theme, self.render_opts());
                        meta = m;
                        l
                    }
                }
                b => {
                    // A task's description is its launch title, not a command to repeat below it.
                    let mut card;
                    let b = if matches!(
                        b,
                        Block::Tool { name, args, .. }
                            if name == "task" && args.as_object().is_some_and(|o| o.contains_key("description"))
                    ) {
                        card = b.clone();
                        if let Block::Tool { args, .. } = &mut card {
                            if let Some(args) = args.as_object_mut() {
                                args.remove("description");
                            }
                        }
                        &card
                    } else {
                        b
                    };
                    let (l, m) = b.render_meta(width - indent, &self.theme, self.render_opts());
                    meta = m;
                    l
                }
            };
            if let Block::Tool { id, name, elapsed_ms, folded, .. } = &self.blocks[i] {
                if name == "task" {
                    if let Some(Block::Agent(run)) =
                        self.tasks.by_call.get(id).and_then(|v| v.first()).and_then(|&j| self.blocks.get(j))
                    {
                        // Replace only the launch header: output, failures and progress remain on the card.
                        let elapsed = elapsed_ms
                            .map(|ms| format!(" · {}", crate::render::blocks::fmt_ms(ms)))
                            .unwrap_or_default();
                        let suffix = format!("{elapsed} {}", if *folded { "▸" } else { "▾" });
                        let mut header = Block::Agent(run.clone()).render(
                            (width - indent).saturating_sub(crate::render::wrap::width(&suffix) + 2).max(1),
                            &self.theme,
                            self.render_opts(),
                        );
                        if let (Some(old), Some(new)) = (lines.first(), header.first_mut()) {
                            if let Some(status) = old.spans.first() {
                                new.spans.insert(0, status.clone());
                            }
                            if crate::render::wrap::width(&crate::render::markdown::text_of(new))
                                + crate::render::wrap::width(&suffix)
                                <= width - indent
                            {
                                new.spans.push(Span::styled(suffix, self.theme.dim()));
                            }
                        }
                        if !lines.is_empty() {
                            lines.remove(0);
                        }
                        meta.shift(header.len().saturating_sub(1));
                        header.extend(lines);
                        lines = header;
                    }
                }
            }
            crate::render::wrap::clean_lines(&mut lines);
            if !compact_live_tool {
                if let Block::Tool { id, output: Some(_), status, .. } = &self.blocks[i] {
                    // a failed or refused call has no price to tag
                    let tagged = !matches!(status, ToolStatus::Failed | ToolStatus::Denied);
                    if let (true, Some(m), Some(head)) = (tagged, self.marks.get(id), lines.first_mut()) {
                        let cost = self.call_cost(id, *m);
                        // one cell stays free at the right: the scrollbar sits there and the price must not touch it
                        mark_head(head, *m, cost, (width - indent).saturating_sub(1), &self.theme);
                    }
                }
            }
            if self.opts.animations && matches!(self.blocks[i], Block::Tool { .. } | Block::Group { .. }) {
                let now = self.now();
                let card = if self.blocks[i].is_live()
                    || matches!(&self.blocks[i], Block::Group { len, .. } if self.blocks.iter().skip(i + 1).take(*len).any(|b| matches!(b, Block::Tool { .. }) && b.is_live()))
                {
                    // a card with no recorded birth (an old one) has long since lit
                    let born = self
                        .looks
                        .get(i)
                        .and_then(|l| l.born)
                        .map_or(u64::MAX, |t| now.saturating_duration_since(t).as_millis() as u64);
                    Some(crate::motion::Card::Running {
                        now_ms: now.saturating_duration_since(self.opened).as_millis() as u64,
                        since_ms: born,
                    })
                } else {
                    let ok = self.card_ok(i);
                    self.looks.get(i).and_then(|l| l.done_at).map(|t| crate::motion::Card::Done {
                        since_ms: now.saturating_duration_since(t).as_millis() as u64,
                        ok,
                    })
                };
                if let Some(card) = card {
                    crate::motion::card_fx(&mut lines, card, &self.theme);
                    let elapsed = match &self.blocks[i] {
                        Block::Tool { elapsed_ms, .. } => *elapsed_ms,
                        _ => None,
                    };
                    crate::render::blocks::tool_title_fx(&mut lines, card, elapsed, &self.theme);
                }
            }
            if self.fx_on() && self.is_error_block(i) {
                if let Some(t) = self.looks.get(i).and_then(|l| l.born) {
                    let since = self.now().saturating_duration_since(t).as_millis() as u64;
                    crate::render::problem::arrival_fx(&mut lines, since, width - indent, &self.theme);
                }
            }
            if self.fx_on() {
                self.stream_fx(i, &mut lines, meta.stamped);
            }
            if self.looks.get(i).is_some_and(|l| l.folded) && folds_alone(&self.blocks[i]) && lines.len() > 1 {
                let hidden = lines.len() - 1;
                lines.truncate(1);
                meta.truncate(1);
                lines.push(Line::from(Span::styled(
                    format!("  ▸ {hidden} more {}", if hidden == 1 { "line" } else { "lines" }),
                    self.theme.dim(),
                )));
            }
            if let Some(label) = self.topic_heads.get(&i) {
                use crate::render::wrap::{truncate, width as cols};
                let w = width - indent;
                let text = truncate(label, w.saturating_sub(5));
                let rule = "─".repeat(w.saturating_sub(cols(&text) + 4));
                let head = Line::from(vec![
                    Span::styled("── ", self.theme.dim2()),
                    Span::styled(text, self.theme.dim()),
                    Span::styled(format!(" {rule}"), self.theme.dim2()),
                ]);
                lines.insert(0, head);
                meta.shift(1);
            }
            debug_assert!(meta.conts.iter().all(|c| (c.line as usize) < lines.len()));
            if indent > 0 {
                meta.add_deco(indent);
                meta.margin = indent as u16;
                let margin = " ".repeat(indent);
                for l in &mut lines {
                    l.spans.insert(0, Span::raw(margin.clone()));
                }
            }
            self.looks[i].no_link_rows = None;
            self.wrapped = true;
            self.layout_ver = self.layout_ver.wrapping_add(1);
            self.cache[i] = Some((width, lines.len(), Some(lines), meta));
        }
        self.cache[i].as_ref().and_then(|(_, _, l, _)| l.as_deref()).unwrap_or(&[])
    }

    /// Recomputes offsets at `width`. A blank line follows every non-empty block, two come
    /// before a message of the person (a new turn), and none sits between the one-line steps
    /// of a turn, which read as a list.
    pub fn layout(&mut self, width: usize) {
        let layout_key = (
            width,
            self.layout_ver,
            self.blocks.len(),
            self.selected,
            self.follow,
            self.busy,
            self.inline_flushed,
            self.transcript_area.height,
            self.opts.group_tools,
            self.opts.detail as u8,
        );
        if !self.estimated
            && !self.has_opening
            && self.offsets.len() == self.blocks.len()
            && self.last_layout_key == Some(layout_key)
        {
            return;
        }
        // a new width re-wraps every line: keep the block and the line inside it at the top of the
        // view, so the text the person was reading stays under their eyes
        // Far blocks keep an estimated height until the view comes near them, so the estimate can stand for many
        // frames: it only asks for a new pass (and a new anchor) when the width, the view or the history moved
        let key = (width, self.scroll, self.blocks.len());
        let moved = self.near.map(|(k, _)| k) != Some(key);
        let stale = width != self.last_width
            || (self.estimated && moved)
            || (self.lazy_history && self.cache.iter().any(Option::is_none) && self.near.is_none());
        let anchor = (stale && !self.follow && !self.offsets.is_empty()).then(|| {
            let bi = match self.offsets.binary_search(&self.scroll) {
                Ok(i) => i,
                Err(i) => i.saturating_sub(1),
            };
            (bi, self.scroll.saturating_sub(self.offsets[bi]))
        });
        self.last_width = width;
        // a call that finished inside a folded group leaves the view: its group takes the selection
        if let Some(m) = self.selected.filter(|s| self.hidden(*s)).and_then(|s| self.group_of(s)) {
            self.selected = Some(m);
        }
        // a first pass costs nothing: a block last wrapped at another width is given the height that
        // width implies. Only the blocks near the view are then wrapped for real, so dragging the edge of
        // the window does not render a long history at every width it passes through.
        let (lo, hi) = match (stale, self.estimated, self.near) {
            (true, _, _) => self.near_view(width, anchor.map(|(bi, _)| bi)),
            (false, true, Some((_, range))) => range,
            _ => (0, self.blocks.len()),
        };
        let range = (lo, hi);
        self.estimated = false;
        let now = self.now();
        let mut any_opening = false;
        let mut off = 0;
        self.offsets.clear();
        for i in 0..self.blocks.len() {
            self.offsets.push(off);
            if i < self.inline_flushed {
                continue;
            }
            if let Some((at, _)) = self.looks[i].opened {
                if now.saturating_duration_since(at).as_millis() <= OPEN_MS as u128 {
                    any_opening = true;
                }
            }
            let n = match (lo..hi).contains(&i) {
                true => self.shown(i, width),
                false => self.shown_est(i, width),
            };
            off += n + self.gap_after(i, n);
        }
        self.has_opening = any_opening;
        // following a reply as it streams, the end of the text only moves up: what a live block gives back
        // (a wrapped line that got shorter, thinking that closed to its head) stays as blank space until
        // the reply grows into it, so the lines above never slide down under the reader's eyes. The space is
        // kept only while the start of the turn is where it was: a fold above it is the person's own
        // doing and takes effect at once.
        // the turn starts at the last message of the person: calls and thinking come and go after it,
        // so nothing before it is running and only the tail needs a look
        let turn = self.blocks.iter().rposition(Block::starts_request).unwrap_or(0);
        let live = self.blocks[turn..].iter().any(|b| b.is_live());
        // a run of calls that finishes folds into its group's line: that is a drop of many lines, not a
        // wrapped line that got shorter, and the space it leaves must not be kept (the view would point past
        // the text, a blank screen until the next scroll)
        let hidden = (turn..self.blocks.len()).filter(|&i| self.hidden(i)).count();
        let height = match self.transcript_area.height {
            0 => 40,
            h => h as usize,
        };
        let held = (self.follow && self.busy)
            .then_some(self.held)
            .flatten()
            .filter(|h| h.width == width)
            .filter(|h| self.offsets.get(h.anchor).is_some_and(|o| *o == h.anchor_off))
            // a fold that hid calls gives its lines back at once, so the old end is void; but a small drop is
            // kept as a few lines of space, so the text above stays put whether or not the glide of the view
            // had caught up with the end (wall-clock luck must not decide whether it jumps). A long drop
            // would leave the view past the text, a blank screen until the next scroll.
            .filter(|h| h.hidden == hidden || h.total <= off + height / 4);
        let pin = (live || held.is_some()).then_some(turn);
        self.total_lines = off.max(held.map_or(0, |h| h.total));
        self.held = (self.follow && self.busy).then_some(()).and(pin).map(|anchor| HeldEnd {
            width,
            total: self.total_lines,
            anchor,
            anchor_off: self.offsets[anchor],
            hidden,
        });
        if let Some((bi, j)) = anchor.filter(|(bi, _)| *bi < self.offsets.len()) {
            let end = self.offsets.get(bi + 1).copied().unwrap_or(self.total_lines);
            let top = self.offsets[bi];
            let landed = (top + j).min(end.saturating_sub(1).max(top));
            // the view lands at once: no glide across a re-wrapped text. A text that kept its place has
            // nothing to land, and the glide of a scroll the person just made runs on.
            if landed != std::mem::replace(&mut self.scroll, landed) {
                self.scroll_fx.snap(landed as f64);
            }
        }
        self.near = Some(((width, self.scroll, self.blocks.len()), range));
        self.last_layout_key = (!self.estimated).then_some((
            width,
            self.layout_ver,
            self.blocks.len(),
            self.selected,
            self.follow,
            self.busy,
            self.inline_flushed,
            self.transcript_area.height,
            self.opts.group_tools,
            self.opts.detail as u8,
        ));
    }

    /// Blank lines after block `i`, which shows `n` lines.
    pub(crate) fn gap_after(&self, i: usize, n: usize) -> usize {
        if n == 0 {
            return 0;
        }
        // the banner is its own frame: one blank line under it is enough
        if matches!(self.blocks[i], Block::Welcome { .. }) {
            return 1;
        }
        // the calls a folded group leaves out are not there to be next to
        let mut at = i + 1;
        while self.hidden(at) {
            at += 1;
        }
        match self.blocks.get(at) {
            Some(Block::User { .. }) => 2,
            Some(next) if n == 1 && is_step(&self.blocks[i]) && is_step(next) => 0,
            _ => 1,
        }
    }

    pub fn max_scroll(&self, height: usize) -> usize {
        self.total_lines.saturating_sub(height)
    }

    /// Settles the scroll after a layout: follows the end, or counts what arrived.
    pub fn settle(&mut self, height: usize) {
        if self.follow {
            self.scroll = self.max_scroll(height);
            self.mark_seen();
        } else {
            self.scroll = self.scroll.min(self.max_scroll(height));
        }
    }

    /// Notes that the end of the transcript is in view: what comes after counts as new.
    pub(super) fn mark_seen(&mut self) {
        self.seen_blocks = self.blocks.len();
    }

    /// Messages that arrived since the end was last in view: every block after the last one seen
    /// is one, however many lines it grows to. Opening or folding a block above never counts.
    pub fn unseen(&self) -> usize {
        if self.follow {
            return 0;
        }
        self.blocks.len().saturating_sub(self.seen_blocks)
    }

    pub fn scroll_by(&mut self, delta: i32) {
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
        self.follow = self.total_lines <= self.transcript_area.height as usize;
        self.wished = true;
        self.dirty = true;
    }

    pub fn scroll_to_end(&mut self) {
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

    /// The height of block `i` of `n` lines while it opens or closes.
    fn opening(&self, i: usize, n: usize) -> usize {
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
    pub(super) fn toggle_group(&mut self, m: usize) {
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

    pub(super) fn select(&mut self, i: usize) {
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
    pub(super) fn scroll_into_view(&mut self, i: usize) {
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

    pub fn open_search(&mut self) {
        let q = self.search.as_ref().map(|s| s.query.clone()).unwrap_or_default();
        self.search = Some(Search {
            query: q,
            focused: true,
            matches: Vec::new(),
            race_matches: Vec::new(),
            current: 0,
            groups: Vec::new(),
        });
        self.request_race();
        self.rematch();
        self.dirty = true;
    }

    pub fn close_search(&mut self) {
        self.search = None;
        for (_, _, _, meta) in self.cache.iter_mut().flatten() {
            meta.search_rows = None;
        }
        self.dirty = true;
    }

    pub fn rematch(&mut self) {
        let width = self.last_width;
        let Some(q) = self.search.as_ref().map(|s| s.query.to_lowercase()) else { return };
        // Search uses rendered rows (including folded content). Resolve heights before
        // computing absolute hit positions, otherwise earlier estimates shift old hits.
        if !q.is_empty() && self.lazy_history {
            for i in 0..self.blocks.len() {
                self.height(i, width);
            }
            self.layout(width);
        }
        let mut matches = Vec::new();
        let mut groups = Vec::new();
        if !q.is_empty() {
            for i in 0..self.blocks.len() {
                let off = self.offsets.get(i).copied().unwrap_or(0);
                let hidden = self.hidden(i);
                // Bound the auxiliary index independently of transcript size. Larger blocks
                // and histories fall back to the original scan; correctness is unchanged.
                const MAX_INDEXED_BLOCKS: usize = 8192;
                const MAX_ROW_BYTES: usize = 512;
                let indexed = self
                    .cache
                    .get(i)
                    .and_then(Option::as_ref)
                    .is_some_and(|(w, _, _, meta)| *w == width && meta.search_rows.is_some());
                if !indexed && i < MAX_INDEXED_BLOCKS {
                    // Stop retaining rows as soon as the budget is exceeded. Only one
                    // normalized row can be temporarily larger than the budget.
                    let mut rows = Vec::new();
                    let mut strings_bytes = 0usize;
                    let mut fits = true;
                    for line in self.lines(i, width) {
                        let row = crate::render::markdown::text_of(line).to_lowercase();
                        strings_bytes = strings_bytes.saturating_add(row.capacity());
                        rows.push(row);
                        let size =
                            rows.capacity().saturating_mul(std::mem::size_of::<String>()).saturating_add(strings_bytes);
                        if size > MAX_ROW_BYTES {
                            fits = false;
                            break;
                        }
                    }
                    if fits {
                        self.cache[i].as_mut().unwrap().3.search_rows = Some(rows);
                    }
                }
                let mut hit_lines = Vec::new();
                if let Some(rows) = self
                    .cache
                    .get(i)
                    .and_then(Option::as_ref)
                    .and_then(|(w, _, _, meta)| (*w == width).then_some(meta.search_rows.as_ref()).flatten())
                {
                    hit_lines.extend(rows.iter().enumerate().filter_map(|(j, row)| row.contains(&q).then_some(j)));
                } else {
                    // No index for this block: scan one row at a time without retaining
                    // a normalized copy of the whole rendered block.
                    hit_lines.extend(self.lines(i, width).iter().enumerate().filter_map(|(j, line)| {
                        crate::render::markdown::text_of(line).to_lowercase().contains(&q).then_some(j)
                    }));
                }
                if hidden {
                    // a call the fold leaves out is found at its group's line, once per group
                    if let (false, Some(m)) = (hit_lines.is_empty(), self.group_of(i)) {
                        if !groups.contains(&m) {
                            groups.push(m);
                            matches.push(self.offsets.get(m).copied().unwrap_or(0));
                        }
                    }
                } else {
                    matches.extend(hit_lines.into_iter().map(|j| off + j));
                }
            }
            matches.sort_unstable();
            matches.dedup();
        }
        if let Some(s) = &mut self.search {
            s.matches = matches;
            s.groups = groups;
            s.race_matches = super::explore::race_hits(&self.race_items, &q);
            s.current = s.current.min((s.matches.len() + s.race_matches.len()).saturating_sub(1));
        }
        self.dirty = true;
    }

    pub fn search_jump(&mut self, forward: bool) {
        let h = self.transcript_area.height as usize;
        let Some(s) = &mut self.search else { return };
        let n = s.matches.len() + s.race_matches.len();
        if n == 0 {
            return;
        }
        s.current = if forward { (s.current + 1) % n } else { (s.current + n - 1) % n };
        let Some(&line) = s.matches.get(s.current) else {
            self.dirty = true;
            return;
        };
        let line = self.open_hit(line);
        self.scroll = line.saturating_sub(h / 3).min(self.max_scroll(h));
        self.follow = false;
        self.dirty = true;
    }

    /// A hit that stands for the calls of a folded group opens the group; the line to go to is the
    /// first one of those calls that matches.
    pub(super) fn open_hit(&mut self, line: usize) -> usize {
        let Some(m) = self
            .search
            .as_ref()
            .and_then(|s| s.groups.iter().copied().find(|m| self.offsets.get(*m) == Some(&line)))
            .filter(|m| matches!(self.blocks[*m], Block::Group { folded: true, .. }))
        else {
            return line;
        };
        self.toggle_group(m);
        self.layout(self.last_width);
        self.rematch();
        let Some(s) = &mut self.search else { return line };
        // the first hit at or after the old line (the header itself may match too)
        s.current = s.matches.iter().position(|l| *l >= line).unwrap_or(s.matches.len().saturating_sub(1));
        s.matches.get(s.current).copied().unwrap_or(line)
    }

    /// Jumps to the first match without moving the counter (on typing).
    pub fn search_first(&mut self) {
        let h = self.transcript_area.height as usize;
        if let Some(line) = self.search.as_ref().and_then(|s| s.matches.get(s.current).copied()) {
            let line = self.open_hit(line);
            {
                self.scroll = line.saturating_sub(h / 3).min(self.max_scroll(h));
                self.follow = false;
            }
        }
        self.dirty = true;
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
