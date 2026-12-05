use super::*;

impl App {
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
    pub(in crate::app) fn open_hit(&mut self, line: usize) -> usize {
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
}
