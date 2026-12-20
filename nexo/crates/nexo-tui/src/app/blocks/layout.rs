use super::*;

impl App {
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
    /// screens of the view. `anchor` is the block and the line in it at the top of the view, none
    /// when it follows the end.
    fn near_view(&mut self, width: usize, anchor: Option<(usize, usize)>) -> (usize, usize) {
        #[cfg(test)]
        {
            self.near_runs += 1;
        }
        let h = match self.transcript_area.height {
            0 => 40,
            h => h as usize,
        };
        let reach = 3 * h;
        // a resumed history above the view holds blocks never wrapped, counted as one line each: three
        // screens of those would wrap a long stretch at once. Walk out from the view by real heights instead,
        // so a scroll up wraps only the few blocks it brings within reach, and no pass covers the whole history.
        if let (Some((bi, line)), true) = (anchor, self.lazy_history) {
            let row = |a: &mut Self, i: usize| match i < a.inline_flushed || a.hidden(i) {
                true => 0,
                false => {
                    let n = a.height(i, width);
                    n + a.gap_after(i, n)
                }
            };
            let (mut lo, mut rows) = (bi, 0);
            while lo > self.inline_flushed && rows < reach {
                lo -= 1;
                rows += row(self, lo);
            }
            let (mut hi, mut rows) = (bi, 0);
            while hi < self.blocks.len() && rows <= h + reach {
                // A tall block can start many screens above the view. Count only its remaining rows.
                let n = row(self, hi);
                rows += if hi == bi { n.saturating_sub(line) } else { n };
                hi += 1;
            }
            return (lo, hi);
        }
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
            Some((bi, _)) => starts[bi],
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
                Block::Started { why, parts, folded: true } if self.quiet() && why == "background jobs ended" => {
                    // Keep the original block for copying, opening and identifying the turn boundary.
                    let w = (width - indent).max(8);
                    let heads = crate::render::blocks::job_heads(parts, w, &self.theme, |id, cmd| {
                        self.job_description(id, cmd, i)
                    });
                    self.looks[i].job_rows = heads.is_some();
                    heads.unwrap_or_else(|| crate::render::added::started_lines(why, parts, true, w, &self.theme))
                }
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
                    let (head, swaps) = crate::render::group::header_swaps(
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
                            icons: self.opts_for(i).icons,
                        },
                    );
                    let mut head = head;
                    meta.swaps = swaps;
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
                        && !matches!(
                            status,
                            ToolStatus::Pending | ToolStatus::Failed | ToolStatus::Denied | ToolStatus::Skipped
                        )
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
                            let (l, m) = self.blocks[i].render_meta(width - indent, &self.theme, self.opts_for(i));
                            meta = m;
                            l
                        }
                    } else {
                        let (l, m) = self.blocks[i].render_meta(width - indent, &self.theme, self.opts_for(i));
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
                    let (l, m) = b.render_meta(width - indent, &self.theme, self.opts_for(i));
                    meta = m;
                    l
                }
            };
            if let Block::Tool { id, name, folded, .. } = &self.blocks[i] {
                if name == "task" {
                    if let Some(Block::Agent(run)) =
                        self.tasks.by_call.get(id).and_then(|v| v.first()).and_then(|&j| self.blocks.get(j))
                    {
                        // Replace only the launch header: output, failures and progress remain on the card.
                        let suffix = if *folded { " ▸" } else { " ▾" };
                        let mut header = Block::Agent(run.clone()).render(
                            (width - indent).saturating_sub(crate::render::wrap::width(suffix)).max(1),
                            &self.theme,
                            self.render_opts(),
                        );
                        if let Some(new) = header.first_mut() {
                            if crate::render::wrap::width(&crate::render::markdown::text_of(new))
                                + crate::render::wrap::width(suffix)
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
                    let tagged = !matches!(status, ToolStatus::Failed | ToolStatus::Denied | ToolStatus::Skipped);
                    if let (true, Some(m), Some(head)) = (tagged, self.marks.get(id), lines.first_mut()) {
                        let cost = self.call_cost(id, *m);
                        // one cell stays free at the right: the scrollbar sits there and the price must not touch it
                        mark_head(head, *m, cost, (width - indent).saturating_sub(1), &self.theme);
                    }
                }
            }
            if (self.opts.animations || self.opts.reduced_motion)
                && matches!(self.blocks[i], Block::Tool { .. } | Block::Group { .. })
            {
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
                    self.opts.animations.then_some(crate::motion::Card::Running { since_ms: born })
                } else {
                    let ok = self.card_ok(i);
                    self.looks.get(i).and_then(|l| l.done_at).map(|t| crate::motion::Card::Done {
                        since_ms: now.saturating_duration_since(t).as_millis() as u64,
                        ok,
                    })
                };
                if let Some(card) = card {
                    if self.opts.animations {
                        crate::motion::card_fx(&mut lines, card, &self.theme);
                    } else if let crate::motion::Card::Done { since_ms, ok } = card {
                        crate::motion::reduced_landing(&mut lines, &self.theme, ok, since_ms);
                    }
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
            let same_size = matches!(self.cache[i], Some((w, h, _, _)) if w == width && h == lines.len());
            if !same_size {
                self.layout_ver = self.layout_ver.wrapping_add(1);
            }
            self.cache[i] = Some((width, lines.len(), Some(lines), meta));
        }
        self.cache[i].as_ref().and_then(|(_, _, l, _)| l.as_deref()).unwrap_or(&[])
    }

    /// A replay or a fallback layout (header, wrapped rows) isn't a row-for-row live receipt.
    pub(crate) fn show_receipt(&mut self, i: usize, visible: std::ops::Range<usize>) {
        if self.looks[i].job_rows && !self.looks[i].replayed {
            crate::render::blocks::show_receipt(&self.blocks[i], visible, &mut self.toasts);
        }
    }

    /// Recomputes offsets at `width`. A blank line follows every non-empty block, two come
    /// before a message of the person (a new turn), and none sits between the one-line steps
    /// of a turn, which read as a list.
    pub fn layout(&mut self, width: usize) {
        let layout_key = (
            width,
            self.layout_ver,
            self.blocks.len(),
            self.scroll,
            self.selected,
            self.follow,
            self.busy,
            self.inline_flushed,
            self.transcript_area.height,
            self.opts.group_tools,
            self.opts.detail as u8,
        );
        if (!self.estimated || self.near.is_some())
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
        let rewrapped = width != self.last_width;
        self.last_width = width;
        // a call that finished inside a folded group leaves the view: its group takes the selection
        if let Some(m) = self.selected.filter(|s| self.hidden(*s)).and_then(|s| self.group_of(s)) {
            self.selected = Some(m);
        }
        // a first pass costs nothing: a block last wrapped at another width is given the height that
        // width implies. Only the blocks near the view are then wrapped for real, so dragging the edge of
        // the window does not render a long history at every width it passes through.
        let (lo, hi) = match (stale, self.estimated, self.near) {
            (true, _, _) => self.near_view(width, anchor),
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
            // Blocks measured above the view at the same width only move the text under it: the glide
            // moves with it and runs on, so a scroll up over a resumed history does not stop at each one.
            let was = std::mem::replace(&mut self.scroll, landed);
            if landed != was && rewrapped {
                self.scroll_fx.snap(landed as f64);
            } else if landed != was {
                self.scroll_fx.shift(landed as f64 - was as f64);
            }
        }
        self.near = Some(((width, self.scroll, self.blocks.len()), range));
        self.last_layout_key = Some((
            width,
            self.layout_ver,
            self.blocks.len(),
            self.scroll,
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
        if self.preview_scroll > 0 && self.replay_remaining == 0 && !self.in_sub() {
            self.scroll = self.max_scroll(height).saturating_sub(std::mem::take(&mut self.preview_scroll));
            self.follow = false;
            self.wished = true;
        }
        if self.follow {
            self.scroll = self.max_scroll(height);
            self.mark_seen();
        } else {
            self.scroll = self.scroll.min(self.max_scroll(height));
        }
    }

    /// Notes that the end of the transcript is in view: what comes after counts as new.
    pub(in crate::app) fn mark_seen(&mut self) {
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
}
