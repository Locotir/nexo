use super::*;

impl MaskingEngine {
    pub(crate) fn memory(&self) -> Memory {
        let current_turn = self.msg_turns.last().copied().unwrap_or(0);
        let mut cells = Vec::with_capacity(self.covered_hashes.len());
        let mut turn_has_whole = vec![false; self.turn_labels.len()];
        let masked_msgs: FxHashSet<usize> = self.planner.masked.keys().map(|&(mi, _)| mi).collect();

        for mi in 0..self.covered_hashes.len() {
            let turn = self.msg_turns.get(mi).copied().unwrap_or(0);
            let zone = if mi == 0 { 0 } else { turn + 1 };
            let tokens = self.raw_msg_sizes.get(mi).copied().unwrap_or(1).max(1);
            let state = if mi > 0 && mi < self.planner.evicted_until {
                State::Out
            } else if masked_msgs.contains(&mi) {
                State::Cut
            } else {
                if let Some(slot) = turn_has_whole.get_mut(turn) {
                    *slot = true;
                }
                State::Whole
            };
            cells.push(Cell { zone, tokens, state });
        }

        let mut zones: Vec<Zone> = Vec::with_capacity(self.turn_labels.len() + 1);
        zones.push(Zone { label: Arc::from("anchor"), active: true, card: false });
        for (ti, label) in self.turn_labels.iter().enumerate() {
            zones.push(Zone {
                label: Arc::from(label.as_str()),
                active: ti == current_turn || turn_has_whole.get(ti).copied().unwrap_or(false),
                card: false,
            });
        }

        Memory { zones: Arc::new(zones), cells: Arc::new(cells) }
    }

    pub(crate) fn added(&self) -> Vec<Added> {
        let mut rules: Vec<Added> = self
            .state
            .ledger
            .active_entries()
            .filter(|e| e.authority == Authority::User || e.conflict_with.is_some())
            .map(|e| Added {
                kind: AddedKind::Rule,
                label: e.entity.clone(),
                tokens: est_str(&e.value),
                state: AddedState::In,
            })
            .collect();
        rules.sort_by(|a, b| a.label.cmp(&b.label).then(a.tokens.cmp(&b.tokens)));
        let mut out = rules;
        let current_turn = self.msg_turns.last().copied().unwrap_or(0);
        let unresolved = self.state.failures.unresolved_count(current_turn);
        if unresolved > 0 {
            out.push(Added {
                kind: AddedKind::Memory,
                label: format!("failure guard ({unresolved})"),
                tokens: (unresolved as i64) * 24,
                state: AddedState::In,
            });
        }
        if self.tail_tokens > 0 {
            out.push(Added {
                kind: AddedKind::Memory,
                label: "turn evidence".to_string(),
                tokens: self.tail_tokens,
                state: AddedState::In,
            });
        }
        out
    }

    /// Measurement (G0): rule and round that removed content from message `mi`, if any.
    pub(crate) fn fate(&self, mi: usize, _word: &str) -> Option<(u64, &'static str)> {
        if mi >= self.covered_hashes.len() {
            return None;
        }
        if mi > 0 && mi < self.planner.evicted_until {
            let round = self.planner.evicted_records.get(&mi).map_or(self.view_clock, |&(r, _)| r);
            return Some((round, "evict"));
        }
        let mut best: Option<(u64, &'static str)> = None;
        if let Some(idxs) = self.results_by_msg.get(&mi) {
            for &idx in idxs {
                if let Some(r) = self.results.get(idx) {
                    if let Some(stub) = self.planner.masked.get(&(r.msg, r.block)) {
                        let f = (stub.round, stub.rule.as_str());
                        best = Some(best.map_or(f, |b| b.max(f)));
                    }
                }
            }
        }
        best
    }

    /// Measurement: tokens protected from voluntary masking at the last view.
    pub(crate) fn sticky_tokens(&self) -> i64 {
        self.planner.last_sticky_tokens
    }

    /// Measurement: sorted `(msg, block)` coordinates of every masked tool result.
    pub(crate) fn cut_blocks(&self) -> Vec<(usize, usize)> {
        let mut out: Vec<(usize, usize)> = self.planner.masked.keys().copied().collect();
        out.sort_unstable();
        out
    }

    /// Measurement (G0): token-requests saved by each masking/eviction/birth-squeeze rule so far.
    pub(crate) fn savings(&self) -> Vec<(&'static str, i64)> {
        let end = self.view_clock;
        let mut by: FxHashMap<&'static str, i64> = FxHashMap::default();
        for stub in self.planner.masked.values() {
            let reqs = end.saturating_sub(stub.round).saturating_add(1) as i64;
            *by.entry(stub.rule.as_str()).or_insert(0) += stub.saved_tokens.max(0) * reqs;
        }
        for &(round, tokens) in self.planner.evicted_records.values() {
            let reqs = end.saturating_sub(round).saturating_add(1) as i64;
            *by.entry("evict").or_insert(0) += tokens.max(0) * reqs;
        }
        for &(round, tokens) in &self.birth_events {
            let reqs = end.saturating_sub(round).saturating_add(1) as i64;
            *by.entry("birth_squeeze").or_insert(0) += tokens.max(0) * reqs;
        }
        let mut out: Vec<_> = by.into_iter().collect();
        out.sort();
        out
    }
}
