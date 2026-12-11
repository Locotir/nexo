use super::*;

impl MaskingEngine {
    pub(super) fn ingest_message(&mut self, msgs: &[Value], mi: usize) {
        let m = &msgs[mi];
        let raw_tok = est(m).max(1);
        let role = get_str(m, "role");
        let person = role == "user" && is_person(m);

        let turn = if mi == 0 {
            let txt = text_of(m.get("content"));
            let pw = person_words(&txt);
            self.turn_labels.push(short_turn_label(pw, 0));
            0
        } else if person && get_str(&msgs[mi - 1], "role") != "user" {
            let t = self.turn_labels.len();
            let txt = text_of(m.get("content"));
            let pw = person_words(&txt);
            self.turn_labels.push(short_turn_label(pw, t));
            self.pending_failure_triggers.clear();
            t
        } else {
            self.turn_labels.len().saturating_sub(1)
        };

        self.msg_turns.push(turn);
        self.raw_msg_sizes.push(raw_tok);
        let mut base_size = raw_tok;

        if role == "assistant" {
            self.planner.note_assistant_tokens(raw_tok);
            self.state.frames.record_msg(mi, turn);
            if let Some(s) = m.get("content").and_then(Value::as_str) {
                if !s.trim().is_empty() {
                    self.last_assistant_text_msg = Some(mi);
                }
                self.state.ledger.ingest_text_at(mi, turn, Authority::Assistant, s);
            } else if let Some(arr) = m.get("content").and_then(Value::as_array) {
                for b in arr {
                    match get_str(b, "type") {
                        "text" => {
                            if let Some(t) = b.get("text").and_then(Value::as_str) {
                                if !t.trim().is_empty() {
                                    self.last_assistant_text_msg = Some(mi);
                                }
                                self.state.ledger.ingest_text_at(mi, turn, Authority::Assistant, t);
                            }
                        }
                        "tool_use" => {
                            let id = get_str(b, "id");
                            let name = get_str(b, "name");
                            if name == "note" {
                                self.last_assistant_text_msg = Some(mi);
                            }
                            let input = b.get("input");
                            if !id.is_empty() {
                                let (kind, path, command) = tools::classify(name, input);
                                let partial = tools::partial_read(name, input);
                                let recall_target = (name == "recall").then(|| parse_recall_target(input)).flatten();
                                let line_arg = |k: &str| input.and_then(|i| i.get(k)).and_then(Value::as_u64);
                                let recall_range = if recall_target.is_some() {
                                    (line_arg("from"), line_arg("to"))
                                } else {
                                    (None, None)
                                };
                                self.pending_calls.insert(
                                    id.to_string(),
                                    CallInfo {
                                        tool: name.to_string(),
                                        kind,
                                        path,
                                        command,
                                        partial,
                                        recall_target,
                                        recall_range,
                                    },
                                );
                            }
                        }
                        _ => {}
                    }
                }
            }
        } else if role == "user" {
            if person {
                let txt = text_of(m.get("content"));
                let pw = person_words(&txt);
                self.state.ledger.ingest_text_at(mi, turn, Authority::User, pw);
                self.state.pinned.ingest_user_text(mi, turn, pw);
                self.latest_user_query = pw.to_string();
                let boundary = self.state.frames.observe_user_turn(mi, turn, pw);
                if let frames::BoundaryAction::CloseAndOpen { closed_frame, .. } = boundary {
                    let _ = self.seal_frame_into_assoc(msgs, closed_frame, true);
                }
            } else {
                self.state.frames.record_msg(mi, turn);
            }
            if let Some(arr) = m.get("content").and_then(Value::as_array) {
                for (bi, b) in arr.iter().enumerate() {
                    if get_str(b, "type") != "tool_result" {
                        continue;
                    }
                    let id = get_str(b, "tool_use_id");
                    let call = self.pending_calls.get(id).cloned();
                    let is_error = b.get("is_error").and_then(Value::as_bool).unwrap_or(false);
                    let has_media = crate::race::has_media(b);
                    let single_text = tool_result_text(b).is_some();
                    let body_cow = tool_result_body(b);
                    let body = body_cow.as_ref();
                    let (tool, kind, path, command, partial) = match &call {
                        Some(c) => (c.tool.clone(), c.kind, c.path.clone(), c.command.clone(), c.partial),
                        None => ("tool".to_string(), Kind::Other, None, None, false),
                    };

                    // The recall meter: a recall of an output that was masked, and a read of a file whose earlier read was.
                    if let Some(target) = call.as_ref().and_then(|c| c.recall_target) {
                        if !is_error && self.recalled_targets.insert(target) {
                            if let Some(k) = self.result_of(target, false).and_then(|r| {
                                self.planner
                                    .masked
                                    .contains_key(&(r.msg, r.block))
                                    .then_some(r.kind.unwrap_or(Kind::Other))
                            }) {
                                *self.stats.entry(meter_key("recalled", k)).or_insert(0) += 1;
                            }
                        }
                    }
                    if let Some(c) = call.as_ref().filter(|c| c.recall_target.is_some() && !is_error) {
                        let target = c.recall_target.unwrap_or(0);
                        if let Some(r) = self.result_of(target, true) {
                            // the sync runs before the view that counts this round
                            let since =
                                self.logged.get(&(r.msg, r.block)).map(|at| (self.rounds + 1).saturating_sub(*at));
                            let ev = crate::events::MaskEvent {
                                ev: "recall".to_string(),
                                msg: target,
                                at: Some(mi),
                                tool: Some(kind_name(r.kind.unwrap_or(Kind::Other)).to_string()),
                                round: self.rounds + 1,
                                from: c.recall_range.0,
                                to: c.recall_range.1,
                                tokens: Some(est_str(body) + 8),
                                since,
                                ..Default::default()
                            };
                            self.push_event(ev);
                        }
                    }
                    if let Some(target) = call.as_ref().and_then(|c| c.recall_target) {
                        if !is_error {
                            // Protect BOTH the recall result message itself (which carries the restored text)
                            // and the original target message (if it had not been masked yet).
                            self.recalled_msgs.insert(mi, turn);
                            self.recalled_msgs.insert(target, turn);
                            // Re-read circuit breaker: if the model had to recall a masked source read,
                            // pin that file path for the rest of the session so RACE never masks it again.
                            if let Some(pin_p) = self
                                .result_of(target, false)
                                .filter(|r| r.kind == Some(Kind::Read))
                                .and_then(|r| r.path.as_deref())
                                .map(state::normalize_path)
                            {
                                if !pin_p.is_empty() && self.pinned_paths.insert(pin_p) {
                                    *self.stats.entry("circuit_breaker_pins").or_insert(0) += 1;
                                }
                            }
                        }
                    }
                    if kind == Kind::Read && !is_error {
                        if let Some(p) = path.as_deref() {
                            let norm = state::normalize_path(p);
                            if self.masked_read_paths.contains(&norm) {
                                if !partial {
                                    *self.stats.entry("reread_masked").or_insert(0) += 1;
                                }
                                // Re-read circuit breaker: a masked file was re-read -> pin it permanently.
                                if !norm.is_empty() && self.pinned_paths.insert(norm) {
                                    *self.stats.entry("circuit_breaker_pins").or_insert(0) += 1;
                                }
                            }
                        }
                    }
                    if let Some(p) = path.as_deref() {
                        self.state.frames.record_file(p, mi, turn);
                    }
                    let shell_fail = stub::shell_fail(kind, is_error, body);
                    let preview = stub::preview(body);
                    let symbolic = stub::symbolic_facts(body);

                    // Update deterministic FileVersionTable on reads/writes/exec side-effects.
                    // A failed full write conservatively marks the file as edited (an error is not a rollback
                    // receipt); a failed surgical edit changed nothing. Only clean reads become current copies.
                    if kind == Kind::Write {
                        if let Some(p) = path.as_deref() {
                            let low = tool.to_ascii_lowercase();
                            let is_patch = low.contains("edit") || low.contains("patch") || low.contains("replace");
                            if is_error && is_patch {
                                // a failed edit left the file as it was: earlier reads stay current
                            } else if is_error || is_patch {
                                self.state.files.record_edit(p, mi, turn);
                            } else {
                                self.state.files.record_write(p, mi, turn);
                            }
                        }
                    } else if !is_error {
                        match kind {
                            Kind::Read => {
                                if let Some(p) = path.as_deref() {
                                    self.state.files.record_read(p, mi, bi, partial);
                                }
                            }
                            Kind::Exec => {
                                if let Some(cmd) = command.as_deref() {
                                    for wp in tools::shell_writes(cmd) {
                                        self.state.files.record_write(&wp, mi, turn);
                                    }
                                    let printed = tools::printed_files(cmd);
                                    if printed.len() == 1 {
                                        // `head`, `sed -n`, `grep` or a filter after the print show only a part
                                        let part = tools::shell_part(cmd, &printed[0]).is_some();
                                        self.state.files.record_read(&printed[0], mi, bi, part);
                                    }
                                }
                            }
                            _ => {}
                        }
                    }

                    // Lossless birth squeeze for non-error Exec logs (zero cache invalidation because
                    // the squeezed form is sent on the very first call that includes this message).
                    // Measure multi-block and media tool results via `est(b)` so large array results
                    // are never miscounted as 8 tokens and skipped by observation masking.
                    let mut effective_tokens = if has_media || !single_text { est(b) } else { est_str(body) + 8 };
                    if self.cfg.mode != Mode::Off
                        && self.cfg.birth_squeeze
                        && kind == Kind::Exec
                        && !is_error
                        && !has_media
                        && single_text
                        && body.len() > 400
                    {
                        let sq_raw = mechanical::squeeze(body, false);
                        let sq: String = if body.contains("\r\n") && !sq_raw.contains("\r\n") {
                            sq_raw.replace('\n', "\r\n")
                        } else {
                            sq_raw.into_owned()
                        };
                        let sq_tok = est_str(&sq) + 8;
                        let saved = effective_tokens - sq_tok;
                        if saved >= 64 {
                            self.squeezed.insert((mi, bi), sq);
                            base_size = (base_size - saved).max(1);
                            effective_tokens = sq_tok;
                            *self.stats.entry("birth_saved").or_insert(0) += saved;
                            self.birth_events.push((self.view_clock + 1, saved));
                        }
                    }

                    // Active-turn FailureGuard + negative-memory dead ends + error-triggered historical retrieval.
                    let (failed, fail_sig, fail_attempts, fail_headline) = self.state.failures.observe(
                        turn,
                        mi,
                        &tool,
                        kind,
                        path.as_deref(),
                        command.as_deref(),
                        is_error,
                        body,
                    );
                    if failed && fail_attempts >= 2 {
                        self.state.pinned.record_dead_end(&fail_sig, &fail_headline, fail_attempts, mi, turn);
                    } else if !failed {
                        self.state.pinned.resolve_dead_end(&fail_sig);
                    }
                    if failed && self.cfg.mode == Mode::Auto {
                        let mut trig = fail_headline;
                        if let Some(p) = path.as_deref() {
                            trig.push(' ');
                            trig.push_str(p);
                        }
                        if let Some(cmd) = command.as_deref() {
                            trig.push(' ');
                            trig.push_str(cmd);
                        }
                        if !trig.trim().is_empty() {
                            self.pending_failure_triggers.push(trig);
                        }
                    }

                    if !is_error && !body.is_empty() {
                        self.state.ledger.ingest_text_at(mi, turn, Authority::Tool, body);
                    }

                    self.results_by_msg.entry(mi).or_default().push(self.results.len());
                    self.results.push(ToolResultMeta {
                        msg: mi,
                        block: bi,
                        turn,
                        tool,
                        path,
                        partial,
                        is_error,
                        failed,
                        raw_tokens: effective_tokens,
                        body_hash: if body.is_empty() { 0 } else { text_hash(body) },
                        has_media,
                        shell: shell_fail,
                        kind: Some(kind),
                        preview,
                        symbolic,
                    });
                }
            }
        }

        // Index the RAW original message (never squeezed/masked) so quotes are strictly verbatim.
        self.evidence.ingest_message(msgs, mi, turn);
        self.base_msg_sizes.push(base_size);
        self.covered_hashes.push(message_hash(m));
    }
}
