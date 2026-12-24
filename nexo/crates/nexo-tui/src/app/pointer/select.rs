//! Presses, drags and releases over the transcript: positions, selection and block clicks.

use super::super::*;

impl App {
    /// The transcript position under screen `(x, y)`; rows above or below the
    /// transcript map to the lines just outside the view.
    pub fn pos_at(&self, x: u16, y: u16) -> Pos {
        let a = self.transcript_area;
        let top = self.view_top();
        let line = if y < a.y {
            top.saturating_sub(1)
        } else if y as u32 >= a.y as u32 + a.height as u32 {
            top + a.height as usize
        } else {
            top + (y - a.y) as usize
        };
        let line = line.min(self.total_lines.saturating_sub(1));
        let col = x.saturating_sub(a.x) as usize;
        Pos { line, col }
    }

    /// The left button went down at `(x, y)`. A second and a third click in the same place
    /// select a word and a whole box or line.
    pub fn press_at(&mut self, x: u16, y: u16) {
        self.press = Some((x, y));
        if self.selection.as_ref().is_some_and(|s| !s.dragging) {
            self.selection = None;
            self.dirty = true;
        }
        if !crate::modal::contains(self.transcript_area, x, y) {
            self.tclick = None;
            return;
        }
        let pos = self.pos_at(x, y);
        let now = self.now();
        let n = match self.tclick {
            Some((t, p, n))
                if now.duration_since(t) < Duration::from_millis(400)
                    && p.line == pos.line
                    && p.col.abs_diff(pos.col) <= 1 =>
            {
                n % 3 + 1
            }
            _ => 1,
        };
        self.tclick = Some((now, pos, n));
        // a double click on a message of the person, or on the line under it, opens what nexo added
        if n == 2 {
            if let Some(i) = self.block_at_line(pos.line) {
                let added = matches!(self.blocks.get(i), Some(Block::Added { .. } | Block::Started { .. }));
                if added || self.companion(i).is_some() {
                    self.toggle_block(i);
                    self.selected = Some(i);
                    self.dirty = true;
                    return;
                }
            }
        }
        if n >= 2 {
            self.multi_select(pos, n);
        }
    }

    /// The box that holds absolute line `line`, if it sits in one.
    pub fn region_at(&mut self, line: usize) -> Option<RegionRef> {
        let i = self.block_at_line(line)?;
        let w = self.last_width;
        self.lines(i, w);
        let meta = &self.cache[i].as_ref()?.3;
        let idx = meta.region_of(line - self.offsets[i])?;
        let r = &meta.regions[idx];
        Some(RegionRef {
            block: i,
            idx,
            start: r.start as usize,
            end: r.end as usize,
            deco: r.deco as usize,
            kind: r.kind,
        })
    }

    /// The first and last absolute lines of a box (read again from the layout, which may have
    /// moved it since the press).
    pub(in crate::app) fn region_bounds(&self, r: &RegionRef) -> (usize, usize) {
        let off = self.offsets.get(r.block).copied().unwrap_or(0);
        let (s, e) = match self.cache.get(r.block).and_then(|c| c.as_ref()).and_then(|c| c.3.regions.get(r.idx)) {
            Some(g) if g.kind == r.kind => (g.start as usize, g.end as usize),
            _ => (r.start, r.end),
        };
        (off + s, off + e)
    }

    /// `p` held inside the box `r`: past its ends it goes to the start or the end of it.
    pub(in crate::app) fn clamp_to(&self, r: &RegionRef, p: Pos) -> Pos {
        let (first, last) = self.region_bounds(r);
        if p.line < first {
            Pos { line: first, col: r.deco }
        } else if p.line > last {
            Pos { line: last, col: usize::MAX - 1 }
        } else {
            Pos { line: p.line, col: p.col.max(r.deco) }
        }
    }

    /// What the layout knows of absolute line `line`, for a clean copy.
    pub(in crate::app) fn line_info(&mut self, line: usize) -> LineInfo {
        let Some(i) = self.block_at_line(line) else { return LineInfo::default() };
        let w = self.last_width;
        self.lines(i, w);
        let j = line - self.offsets[i];
        let Some((_, _, Some(lines), meta)) = self.cache[i].as_ref() else { return LineInfo::default() };
        let Some(l) = lines.get(j) else { return LineInfo::default() };
        // the clock at the right of a message's first row is the screen's: a copy leaves it and its gap out
        let first = usize::from(self.topic_heads.contains_key(&i));
        let own = if meta.stamped && j == first { l.spans.len().saturating_sub(2) } else { l.spans.len() };
        let mut info = LineInfo {
            text: l.spans[..own].iter().map(|s| s.content.as_ref()).collect(),
            cont: meta.cont_of(j),
            margin: meta.margin as usize,
            swaps: meta.swaps_of(j).map(|s| (s.col as usize, s.cols as usize, s.text.clone())).collect(),
            ..Default::default()
        };
        if let Some(idx) = meta.region_of(j) {
            let r = &meta.regions[idx];
            info.region = Some((i, idx));
            info.deco = r.deco as usize;
            info.skip = r.skip.contains(&(j as u32));
            info.whole = r.kind == crate::regions::Kind::Table;
            info.src = r.src.as_ref().and_then(|s| s.get(j - r.start as usize).cloned());
        }
        info
    }

    /// The text the selection copies.
    pub fn selection_text(&mut self) -> Option<String> {
        let sel = self.selection.clone()?;
        let (s, e) = sel.range();
        let infos: Vec<LineInfo> = (s.line..=e.line).map(|l| self.line_info(l)).collect();
        Some(sel.extract_clean(&infos))
    }

    /// A double click (a word) or a triple click (the box, or the logical line) on `pos`.
    /// Rows that are neither prose nor in a box (heads, summaries) are left to the click.
    pub(in crate::app) fn multi_select(&mut self, pos: Pos, n: u8) {
        let free = self.press_free;
        let region = if free { None } else { self.region_at(pos.line) };
        let Some(block) = self.block_at_line(pos.line) else { return };
        let prose = matches!(
            self.blocks[block],
            Block::User { .. }
                | Block::Assistant { .. }
                | Block::Notice { .. }
                | Block::Progress { .. }
                | Block::Problem { .. }
        );
        if region.is_none() && !prose {
            return;
        }
        let info = self.line_info(pos.line);
        let mut sel = Selection::new(pos);
        sel.free = free;
        sel.fixed = true;
        if n == 2 {
            let lo = match (&region, info.cont) {
                (Some(r), _) => r.deco,
                (None, Some(c)) => c.deco as usize,
                (None, None) => {
                    crate::select::width_of(&info.text)
                        - crate::select::width_of(&crate::select::strip_rail(&info.text))
                }
            };
            let Some((a, b)) = crate::select::word_bounds(&info.text, pos.col, lo) else { return };
            sel.anchor = Pos { line: pos.line, col: a };
            sel.head = Pos { line: pos.line, col: b - 1 };
        } else if let Some(r) = region {
            let (first, last) = self.region_bounds(&r);
            sel.anchor = Pos { line: first, col: r.deco };
            sel.head = Pos { line: last, col: usize::MAX - 1 };
        } else {
            let (mut a, mut b) = (pos.line, pos.line);
            while a > 0 && self.line_info(a).cont.is_some() {
                a -= 1;
            }
            while b + 1 < self.total_lines && self.line_info(b + 1).cont.is_some() {
                b += 1;
            }
            sel.anchor = Pos { line: a, col: 0 };
            sel.head = Pos { line: b, col: usize::MAX - 1 };
        }
        if let (Some(r), false) = (region, free) {
            sel.deco = r.deco;
            sel.region = Some(r);
        }
        self.selection = Some(sel);
        self.dirty = true;
    }

    /// The pointer moved with the button down.
    pub fn drag_to(&mut self, x: u16, y: u16) {
        let Some((px, py)) = self.press else { return };
        if self.selection.as_ref().is_some_and(|s| s.fixed) {
            // a quick click then a drag: once the pointer leaves the cell, the drag is a plain one
            if (x, y) == (px, py) {
                return;
            }
            self.selection = None;
        }
        if self.selection.is_none() {
            if !crate::modal::contains(self.transcript_area, px, py) {
                return;
            }
            let anchor = self.pos_at(px, py);
            let mut sel = Selection::new(anchor);
            if self.press_free {
                sel.free = true;
            } else if let Some(r) = self.region_at(anchor.line) {
                sel.anchor = self.clamp_to(&r, anchor);
                sel.head = sel.anchor;
                sel.deco = r.deco;
                sel.region = Some(r);
            }
            self.selection = Some(sel);
        }
        let a = self.transcript_area;
        if y < a.y {
            self.scroll_by(-1);
        } else if y >= a.y + a.height {
            self.scroll_by(1);
        }
        self.drag_pos = Some((x, y));
        let mut head = self.pos_at(x, y);
        if let Some(r) = self.selection.as_ref().and_then(|s| s.region) {
            head = self.clamp_to(&r, head);
        }
        if let Some(s) = &mut self.selection {
            s.head = head;
            s.dragging = true;
        }
        self.dirty = true;
    }

    /// After a wheel scroll while dragging, the head follows the pointer.
    pub fn extend_after_scroll(&mut self) {
        if let (Some((x, y)), true) = (self.drag_pos, self.selection.as_ref().is_some_and(|s| s.dragging && !s.fixed)) {
            let mut head = self.pos_at(x, y);
            if let Some(r) = self.selection.as_ref().and_then(|s| s.region) {
                head = self.clamp_to(&r, head);
            }
            if let Some(s) = &mut self.selection {
                s.head = head;
            }
        }
    }

    /// A click on line `j` of block `i`: the first click selects it; a click on the head
    /// (or the `▸ more lines` under a folded one) of the selected block folds or opens it.
    pub fn click_block(&mut self, i: usize, j: usize) {
        // the line of what nexo added opens with → or a double click, not with a single one
        if self.companion(i).is_some()
            || matches!(self.blocks.get(i), Some(Block::Added { .. } | Block::Started { .. }))
        {
            self.selected = Some(i);
            self.dirty = true;
            return;
        }
        let n = self.lines(i, self.last_width).len();
        let on_head = j == 0 || (self.is_folded(i) && j + 1 == n);
        if self.selected == Some(i) && on_head {
            self.toggle_block(i);
        } else {
            self.selected = Some(i);
        }
        self.dirty = true;
    }

    /// The button came up: a drag copies its selection, a click selects or toggles a block.
    pub fn release_at(&mut self, x: u16, y: u16) {
        let press = self.press.take();
        self.drag_pos = None;
        let dragged = self.selection.as_ref().is_some_and(|s| s.dragging && !s.is_empty());
        if let Some(s) = &mut self.selection {
            s.dragging = false;
        }
        if dragged {
            self.copy_selection();
            return;
        }
        self.selection = None;
        let Some((px, py)) = press else { return };
        // a click (the button came up where it went down) on a link opens it
        if (px, py) == (x, y) {
            if let Some(url) = self.link_at(px, py) {
                self.open_link(&url);
                return;
            }
        }
        let area = self.transcript_area;
        if crate::modal::contains(area, px, py) && crate::modal::contains(area, x, y) {
            let line = self.view_top() + (py - area.y) as usize;
            if let Some(i) = self.block_at_line(line) {
                self.click_block(i, line - self.offsets[i]);
            }
        }
        self.dirty = true;
    }
}
