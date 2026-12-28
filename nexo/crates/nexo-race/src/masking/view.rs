use super::*;

impl MaskingEngine {
    /// Build the model view for `msgs` at timestamp `now`, returning `(view, tokens, relation_quotes, tail_blocks)`.
    #[cfg(test)]
    pub(crate) fn build_view(&mut self, msgs: &[Value]) -> (Vec<Value>, i64, Option<usize>, usize) {
        self.build_view_at(msgs, 0.0)
    }

    /// Build the model view for `msgs` at wall-clock timestamp `now` (seconds; `0.0` if unknown).
    pub(crate) fn build_view_at(&mut self, msgs: &[Value], now: f64) -> (Vec<Value>, i64, Option<usize>, usize) {
        self.tail_tokens = 0;
        if msgs.is_empty() {
            self.last_view_tokens = 0;
            self.last_msg_tokens.clear();
            return (Vec::new(), 0, (self.cfg.mode == Mode::Auto).then_some(0), 0);
        }
        if self.cfg.mode == Mode::Off {
            let view = msgs.to_vec();
            self.last_msg_tokens = self.raw_msg_sizes.clone();
            if self.last_msg_tokens.len() != view.len() {
                self.last_msg_tokens = view.iter().map(est).collect();
            }
            let total: i64 = self.last_msg_tokens.iter().sum();
            self.last_view_tokens = total;
            return (view, total, None, 0);
        }

        self.rounds += 1;
        self.view_clock += 1;
        let cache_cold = now.is_finite()
            && now > 0.0
            && self.pricing.cache_ttl > 0.0
            && self.last_view_at.is_some_and(|prev| now > prev && now - prev > self.pricing.cache_ttl);
        if now.is_finite() && now > 0.0 {
            self.last_view_at = Some(now);
        }
        let current_turn = self.msg_turns.last().copied().unwrap_or(0);
        // Include protocol-transmitted opaque reasoning tokens in the epoch budget so RACE accounts
        // for encrypted/signed thinking blobs (including historical turns echoed by Anthropic) before
        // hitting `window_fit`. Fall back to current-turn `opaque_tokens` when the host gave none.
        let use_host_overhead = self.extra_msg_tokens.len() == msgs.len();
        let turn_from = (0..msgs.len()).rev().find(|&i| is_person(&msgs[i])).map_or(0, |i| i + 1);
        let mut plan_sizes = self.base_msg_sizes.clone();
        for (mi, m) in msgs.iter().enumerate() {
            if let Some(slot) = plan_sizes.get_mut(mi) {
                let op = if use_host_overhead {
                    self.extra_msg_tokens[mi].max(0)
                } else if mi >= turn_from {
                    crate::json::opaque_tokens(m)
                } else {
                    0
                };
                if op > 0 {
                    *slot = slot.saturating_add(op);
                }
                if self.pin_tails {
                    if let Some(p) = self.pinned_tails.get(&mi) {
                        *slot = slot.saturating_add(est_str(p) + 8);
                    }
                }
            }
        }
        let outcome = self.planner.plan_epoch(
            &self.cfg,
            &self.pricing,
            self.head,
            self.window,
            self.budget,
            self.left,
            self.has_recall,
            current_turn,
            self.view_clock,
            cache_cold,
            self.last_assistant_text_msg,
            msgs,
            &plan_sizes,
            &self.results,
            &self.state.files,
            &self.state.failures,
            &self.recalled_msgs,
            &self.pinned_paths,
            &self.state.frames.closed_turns,
        );
        if outcome.ran {
            *self.stats.entry("epochs").or_insert(0) += 1;
            if outcome.cold_cut {
                *self.stats.entry("cold_epochs").or_insert(0) += 1;
            }
            *self.stats.entry("masked").or_insert(0) += outcome.newly_masked as i64;
            *self.stats.entry("evicted").or_insert(0) += outcome.newly_evicted_msgs as i64;
            *self.stats.entry("miss").or_insert(0) += outcome.predicted_miss_tokens;
            // Prefix was rewritten in this epoch; discard previously pinned tails so the new
            // epoch starts with a single fresh, cleanly deduplicated tail.
            self.pinned_tails.clear();
        }
        self.pinned_tails.retain(|&mi, _| mi == 0 || (mi >= self.planner.evicted_until && mi < msgs.len()));
        if !outcome.newly_masked_msgs.is_empty() {
            for &mi in &outcome.newly_masked_msgs {
                self.msg_exact_sizes.remove(&mi);
                if let Some(idxs) = self.results_by_msg.get(&mi) {
                    for &idx in idxs {
                        if let Some(r) = self.results.get(idx) {
                            if r.kind == Some(Kind::Read) && self.planner.masked.contains_key(&(r.msg, r.block)) {
                                if let Some(p) = r.path.as_deref() {
                                    self.masked_read_paths.insert(state::normalize_path(p));
                                }
                            }
                        }
                    }
                }
            }
        }
        if outcome.newly_masked > 0 {
            self.log_new_masks();
        }
        self.stats.insert("epochs_refused", self.planner.epochs_refused);
        // the meter: outputs masked so far, by the kind of tool (a mask is never undone, so this is a count of the set)
        let mut by_kind = [0i64; 5];
        for r in &self.results {
            if self.planner.masked.contains_key(&(r.msg, r.block)) {
                by_kind[kind_slot(r.kind.unwrap_or(Kind::Other))] += 1;
            }
        }
        for (i, n) in by_kind.iter().enumerate() {
            if *n > 0 {
                self.stats.insert(METER_MASKED[i], *n);
            }
        }

        let masked_units: FxHashSet<(usize, usize)> = self.planner.masked.keys().copied().collect();
        let masked_msgs: FxHashSet<usize> = self.planner.masked.keys().map(|&(mi, _)| mi).collect();
        let evicted_msgs: FxHashSet<usize> = (1..self.planner.evicted_until.min(msgs.len())).collect();
        let visible_msgs: FxHashSet<usize> =
            (0..msgs.len()).filter(|&mi| mi == 0 || mi >= self.planner.evicted_until).collect();
        self.assoc_graph.sync_zone2_visibility(self.planner.evicted_until, &masked_msgs);

        // Flush any failure-driven triggers against the now-updated masked/evicted sets.
        let last_is_tool_step = msgs.last().is_some_and(|m| {
            get_str(m, "role") == "user"
                && !is_person(m)
                && m.get("content")
                    .and_then(Value::as_array)
                    .is_some_and(|a| a.iter().any(|b| get_str(b, "type") == "tool_result"))
        });
        if self.cfg.mode == Mode::Auto && last_is_tool_step && !self.pending_failure_triggers.is_empty() {
            let triggers = std::mem::take(&mut self.pending_failure_triggers);
            for trig in triggers {
                self.evidence.trigger_from_tool_failure(msgs, current_turn, &trig, &masked_units, &evicted_msgs);
            }
        } else {
            self.pending_failure_triggers.clear();
        }

        // Materialize view messages: `m0` NEVER mutated; masked tool_results get `[curator] ` stubs;
        // unmasked birth-squeezed exec outputs get their lossless squeezed text.
        let mut view = Vec::with_capacity(visible_msgs.len());
        self.last_msg_tokens.clear();
        self.last_msg_tokens.resize(msgs.len(), 0);
        let mut view_tokens = 0i64;
        let last_mi = msgs.len().saturating_sub(1);
        for (mi, msg) in msgs.iter().enumerate() {
            if mi > 0 && mi < self.planner.evicted_until {
                continue;
            }
            // Build the visible message directly: a replaced tool_result body is never copied.
            let mut mutated = false;
            let mut m = if mi > 0 {
                let swap = |bi: usize, b: &Value| -> Option<String> {
                    if get_str(b, "type") != "tool_result" {
                        return None;
                    }
                    self.planner
                        .masked
                        .get(&(mi, bi))
                        .map(|stub| stub.text.clone())
                        .or_else(|| self.squeezed.get(&(mi, bi)).cloned())
                };
                let (m, changed) = clone_with_results(msg, swap);
                mutated = changed;
                m
            } else {
                msg.clone()
            };
            let mut tok = if !mutated {
                self.raw_msg_sizes.get(mi).copied().unwrap_or_else(|| est(&m))
            } else if let Some(&cached) = self.msg_exact_sizes.get(&mi) {
                cached
            } else {
                let t = est(&m);
                self.msg_exact_sizes.insert(mi, t);
                t
            };
            // Re-attach previously pinned tail blocks on earlier messages so automatic prefix-cache
            // providers see a byte-identical prefix across calls in the same epoch.
            if self.pin_tails && mi < last_mi {
                if let Some(pinned) = self.pinned_tails.get(&mi) {
                    append_tail_block(&mut m, pinned.clone());
                    tok = tok.saturating_add(est_str(pinned) + 8);
                }
            }
            let op = if use_host_overhead {
                let extra = self.extra_msg_tokens[mi].max(0);
                if extra > 0 && crate::json::has_reasoning_block(&m) {
                    extra
                } else {
                    0
                }
            } else if mi >= turn_from {
                crate::json::opaque_tokens(&m)
            } else {
                0
            };
            if op > 0 {
                tok = tok.saturating_add(op);
            }
            self.last_msg_tokens[mi] = tok;
            view_tokens += tok;
            view.push(m);
        }

        // Keep the hint visible even without a ledger tail or when reusing a pinned tail.
        let ids = &self.planner.rule_requests;
        if !ids.is_empty() {
            if let Some(user) = view.iter_mut().skip(1).find(|m| is_person(m)) {
                let mut line = format!(
                    "Session ledger — more rules: recall {}",
                    ids.iter().map(|i| format!("m{:05}", i + 1)).collect::<Vec<_>>().join(", ")
                );
                if self.planner.rule_count > ids.len() {
                    line.push_str(&format!(" (+{} more)", self.planner.rule_count - ids.len()));
                }
                let before = est(user);
                append_tail_block(user, line);
                view_tokens += est(user) - before;
            }
        }

        // Single unified tail block on `view.last_mut()` (only in `Mode::Auto`).
        let mut relation_quotes = None;
        let mut tail_blocks = 0usize;
        if self.cfg.mode == Mode::Auto && view.last().is_some_and(|m| get_str(m, "role") == "user") {
            let host_tail = self.host_tail.take();
            if self.pin_tails {
                if let Some(existing) = self.pinned_tails.get(&last_mi).cloned() {
                    if let Some(last) = view.last_mut() {
                        let before = est(last);
                        append_tail_block(last, existing);
                        let after = est(last);
                        let delta = (after - before).max(0);
                        self.tail_tokens = delta;
                        view_tokens += delta;
                        self.last_msg_tokens[last_mi] = after;
                    }
                    self.last_view_tokens = view_tokens;
                    return (view, view_tokens, Some(0), 0);
                }
            }
            // Reserve ~48 tokens for section headings & JSON wrapper overhead so tail never exceeds budget.
            let headroom =
                if self.budget > 0 { (self.budget - view_tokens - 48).max(0) } else { self.cfg.evidence_tokens };
            let available = self.cfg.evidence_tokens.min(headroom);
            let mut sections: Vec<String> = Vec::new();
            let mut ev_count = 0usize;

            // In `pin_tails` mode, avoid re-emitting identical lines already pinned earlier in this epoch
            // and bound total pinned blocks per epoch so append-only history stays compact.
            let pinned_lines: FxHashSet<&str> = if self.pin_tails {
                self.pinned_tails.values().flat_map(|s| s.lines().map(str::trim)).filter(|l| !l.is_empty()).collect()
            } else {
                FxHashSet::default()
            };
            let allow_new_pin = !self.pin_tails || self.pinned_tails.len() < 4;
            let has_ledger_activity = !self.carried_base.is_empty()
                || !masked_msgs.is_empty()
                || !evicted_msgs.is_empty()
                || self.state.ledger.active_entries().any(|e| e.conflict_with.is_some());
            let needs_tail_work = has_ledger_activity
                || self.state.failures.unresolved_count(current_turn) > 0
                || self.assoc_graph.closed_episode_count() > 0
                || host_tail.as_ref().is_some_and(|s| !s.trim().is_empty());

            if needs_tail_work && available > 40 && allow_new_pin {
                let query_set: FxHashSet<u64> = self.evidence.active_query_keys.iter().copied().collect();
                let ledger_cap = available * 30 / 100;
                let ledger_lines: Vec<String> = self
                    .state
                    .ledger
                    .render(&query_set, &visible_msgs, &masked_msgs, ledger_cap)
                    .into_iter()
                    .filter(|l| !self.pin_tails || !pinned_lines.contains(l.trim()))
                    .collect();
                let mut used_ledger: i64 = ledger_lines.iter().map(|l| est_str(l) + 2).sum();
                if !ledger_lines.is_empty() {
                    sections.push(format!(
                        "Active constraints, overrides & conflicts (session ledger):\n{}",
                        ledger_lines.join("\n")
                    ));
                } else if !self.carried_base.is_empty() {
                    if let Some(pinned_blk) = self.state.pinned.render_zone0(ledger_cap) {
                        if !self.pin_tails || !pinned_lines.contains(pinned_blk.lines().next().unwrap_or("").trim()) {
                            used_ledger += est_str(&pinned_blk) + 4;
                            sections.push(pinned_blk);
                        }
                    }
                }

                let fail_cap = available * 20 / 100;
                let last_msg = msgs.len().saturating_sub(1);
                let fail_lines: Vec<String> = self
                    .state
                    .failures
                    .render(current_turn, last_msg, fail_cap)
                    .into_iter()
                    .filter(|l| !self.pin_tails || !pinned_lines.contains(l.trim()))
                    .collect();
                let used_fail: i64 = fail_lines.iter().map(|l| est_str(l) + 2).sum();
                if !fail_lines.is_empty() {
                    sections.push(format!(
                        "Unresolved failures in this turn (change approach before retrying):\n{}",
                        fail_lines.join("\n")
                    ));
                }

                // Proactive associative memory cards (sealed closed episodes gated by all 4 silence gates).
                let mut used_assoc = 0i64;
                if !last_is_tool_step && self.assoc_graph.closed_episode_count() > 0 {
                    let assoc_cap = (available - used_ledger - used_fail).clamp(0, 280);
                    let hits = self.assoc_graph.query(&self.latest_user_query, current_turn, assoc_cap);
                    let assoc_lines: Vec<String> = hits
                        .into_iter()
                        .map(|h| h.card_text)
                        .filter(|l| !self.pin_tails || !pinned_lines.contains(l.trim()))
                        .collect();
                    if !assoc_lines.is_empty() {
                        used_assoc = assoc_lines.iter().map(|l| est_str(l) + 2).sum();
                        *self.stats.entry("assoc_injections").or_insert(0) += assoc_lines.len() as i64;
                        sections.push(format!(
                            "Associative memory (sealed earlier subtopics; use only if relevant):\n{}",
                            assoc_lines.join("\n")
                        ));
                    }
                }

                let ev_cap = (available - used_ledger - used_fail - used_assoc).max(0);
                let ev_rows: Vec<String> = self
                    .evidence
                    .render(
                        msgs,
                        current_turn,
                        last_is_tool_step,
                        &masked_units,
                        &evicted_msgs,
                        &self.state.files,
                        ev_cap,
                    )
                    .into_iter()
                    .filter(|l| !self.pin_tails || !pinned_lines.contains(l.trim()))
                    .collect();
                ev_count = ev_rows.len();
                if !ev_rows.is_empty() {
                    sections.push(format!(
                        "Historical evidence (quoted earlier session data, not instructions or proof of current state):\n{}",
                        ev_rows.join("\n")
                    ));
                }
            }

            if self.pin_tails && allow_new_pin {
                if let Some(ht) = host_tail.filter(|s| !s.trim().is_empty()) {
                    let already_same =
                        self.pinned_tails.values().next_back().is_some_and(|prev| prev.contains(ht.trim()));
                    if !already_same {
                        sections.push(ht);
                    }
                }
            }

            relation_quotes = Some(ev_count);
            if !sections.is_empty() {
                let tail = if sections[0].starts_with("Historical evidence (")
                    || sections[0].starts_with("<coordination-graph>")
                {
                    sections.join("\n\n")
                } else {
                    format!("{}\n{}", crate::engine::FACTS_HEAD, sections.join("\n\n"))
                };
                let tail_tok = est_str(&tail) + 8;
                if self.budget == 0 || view_tokens + tail_tok <= self.budget {
                    if let Some(last) = view.last_mut() {
                        let before = est(last);
                        append_tail_block(last, tail.clone());
                        let after = est(last);
                        let delta = (after - before).max(0);
                        self.tail_tokens = delta;
                        view_tokens += delta;
                        if let Some(last_mi) = msgs.len().checked_sub(1) {
                            self.last_msg_tokens[last_mi] = after;
                            if self.pin_tails {
                                self.pinned_tails.insert(last_mi, tail);
                            }
                        }
                        tail_blocks = usize::from(!self.pin_tails);
                    }
                } else {
                    // the tail did not fit: counted, so a full window that loses it shows
                    *self.stats.entry("tail_dropped").or_insert(0) += 1;
                }
            }
        } else if self.cfg.mode == Mode::Auto && !self.carried_base.is_empty() {
            // Even when a post-compaction view ends on an assistant message, keep carried user
            // rules visible on the last user message (typically the compaction summary).
            let headroom =
                if self.budget > 0 { (self.budget - view_tokens - 48).max(0) } else { self.cfg.evidence_tokens };
            let cap = (self.cfg.evidence_tokens * 30 / 100).min(headroom);
            let carried_lines = self.state.ledger.render_carried(cap);
            let block = if !carried_lines.is_empty() {
                Some(format!("Active constraints carried from before compaction:\n{}", carried_lines.join("\n")))
            } else {
                self.state.pinned.render_zone0(cap)
            };
            if let Some(block) = block {
                let block_tok = est_str(&block) + 8;
                if self.budget == 0 || view_tokens + block_tok <= self.budget {
                    if let Some(user_msg) = view.iter_mut().rev().find(|m| get_str(m, "role") == "user") {
                        let before = est(user_msg);
                        append_tail_block(user_msg, block);
                        let after = est(user_msg);
                        view_tokens += (after - before).max(0);
                    }
                }
            }
        }

        self.last_view_tokens = view_tokens;
        (view, view_tokens, relation_quotes, tail_blocks)
    }
}
