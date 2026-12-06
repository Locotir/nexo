use super::paging::page_with;
use super::*;

impl Race {
    /// The view for the model call that follows ``messages`` (the whole conversation so far).
    pub fn view(&mut self, system_tokens: u64, messages: &[Value], now: f64) -> Result<Reply, String> {
        self.view_with_prefix(system_tokens, messages, 0, now)
    }

    /// Like [`Self::view`], trusting that `messages[..verified_prefix]` is unchanged from the
    /// prefix already ingested by this curator (enabling `O(1)` prefix sync on append-only hosts).
    pub fn view_with_prefix(
        &mut self,
        system_tokens: u64,
        messages: &[Value],
        verified_prefix: usize,
        now: f64,
    ) -> Result<Reply, String> {
        self.head_tokens = system_tokens;
        let budget = match self.window {
            0 => 0,
            w => w.saturating_sub(system_tokens).max(1) as i64,
        };
        if self.masking.is_some() {
            let (mut view, mut tokens, relation_quotes, tail_blocks, missed, memory, curated) = {
                let masking = self.masking.as_mut().expect("checked");
                masking.head = system_tokens as i64;
                masking.set_window(self.window);
                masking.set_budget(budget);
                masking.set_left(self.left);
                let missed = masking.stats.get("miss").copied().unwrap_or(0);
                let fresh = masking.sync_with_prefix(messages, verified_prefix);
                masking.set_msg_overhead(&self.msg_overhead);
                let (view, tokens, relation_quotes, tail_blocks) = masking.build_view_at(messages, now);
                let memory = masking.memory();
                let curated = masking.added();
                self.cal_fresh |= fresh;
                (view, tokens, relation_quotes, tail_blocks, missed, memory, curated)
            };
            self.cal_seen = messages.len();
            let mut paged = Vec::new();
            if budget > 0 && tokens > budget {
                let before: i64 = view.iter().map(json::est).sum();
                paged = page_with(&mut view, tokens - budget, !self.preserve_media);
                if !paged.is_empty() {
                    let after: i64 = view.iter().map(json::est).sum();
                    tokens = (tokens - (before - after).max(0)).max(after);
                }
            }
            let now: Vec<Option<u64>> = (0..view.len())
                .map(|i| paged.contains(&i).then(|| crate::snapshot::text_hash(&view[i].to_string())))
                .collect();
            let differs = |p: usize| now.get(p).copied().flatten() != self.paged.get(p).copied().flatten();
            let masking = self.masking.as_mut().expect("checked");
            if let Some(p) = (0..now.len().max(self.paged.len())).find(|&p| differs(p)).filter(|&p| p < view.len()) {
                let behind: i64 = view[p..].iter().map(json::est).sum();
                let total = masking.stats.get("miss").copied().unwrap_or(0);
                let counted = if total < missed { total } else { total - missed };
                *masking.stats.entry("miss_page").or_insert(0) += behind;
                *masking.stats.entry("miss").or_insert(0) += (behind - counted).max(0);
            }
            let stats = masking.stats.clone();
            self.paged = now;
            let (added, back, removed) = self.activity(&memory);
            return Ok(Reply {
                view,
                tokens,
                stats,
                memory,
                added,
                back,
                removed,
                curated,
                relation_quotes,
                tail_blocks,
            });
        }
        self.eng.head = system_tokens as i64;
        self.eng.now = now;
        // the view takes what the window leaves after the system prompt and tools: a floor above that would
        // only move the overflow to the provider (a small local window under many tools); 0 means no limit,
        // so the least is one token
        self.eng.set_budget(budget);
        self.eng.set_left(self.left);
        self.eng.set_msg_overhead(&self.msg_overhead);
        let missed = self.eng.stats.get("miss").copied().unwrap_or(0);
        self.cal_fresh |= self.eng.sync_with_prefix(messages, verified_prefix);
        self.cal_seen = messages.len();
        let (mut view, evidence) = self.eng.view_with_history(messages);
        let mut tokens = self.eng.tokens();
        let mut paged = Vec::new();
        if budget > 0 && tokens > budget {
            let before: i64 = view.iter().map(json::est).sum();
            paged = page_with(&mut view, tokens - budget, !self.preserve_media);
            if !paged.is_empty() {
                let after: i64 = view.iter().map(json::est).sum();
                tokens = (tokens - (before - after).max(0)).max(after);
            }
        }
        // a text paged otherwise than in the last request (or no longer paged) is sent otherwise: the
        // provider's cache misses from there, past what the engine counted for its own changes
        let now: Vec<Option<u64>> = (0..view.len())
            .map(|i| paged.contains(&i).then(|| crate::snapshot::text_hash(&view[i].to_string())))
            .collect();
        let differs = |p: usize| now.get(p).copied().flatten() != self.paged.get(p).copied().flatten();
        if let Some(p) = (0..now.len().max(self.paged.len())).find(|&p| differs(p)).filter(|&p| p < view.len()) {
            let behind: i64 = view[p..].iter().map(json::est).sum();
            // a history the host rewrote starts the engine's stats over
            let total = self.eng.stats.get("miss").copied().unwrap_or(0);
            let counted = if total < missed { total } else { total - missed };
            *self.eng.stats.entry("miss_page").or_insert(0) += behind;
            *self.eng.stats.entry("miss").or_insert(0) += (behind - counted).max(0);
        }
        // Only the block we appended can carry these quotes. Paging may have cut its middle.
        let relation_quotes = evidence.map(|rows| {
            if rows.is_empty() || !paged.contains(&view.len().saturating_sub(1)) {
                return rows.len();
            }
            let tail = view.last().and_then(|m| m["content"].as_array()?.last()?["text"].as_str()).unwrap_or("");
            rows.iter().filter(|row| tail.lines().any(|line| line == row.as_str())).count()
        });
        self.paged = now;
        let memory = self.eng.memory();
        let (added, back, removed) = self.activity(&memory);
        let curated = self.eng.added();
        Ok(Reply {
            view,
            tokens,
            stats: self.eng.stats.clone(),
            memory,
            added,
            back,
            removed,
            curated,
            relation_quotes,
            tail_blocks: usize::from(self.eng.tail_tokens > 0),
        })
    }

    /// How many messages this view put in (new or back), how many of those were back (they were in the
    /// last view's history and it left them out), and how many it took out (left out or cut).
    fn activity(&mut self, memory: &Memory) -> (usize, usize, usize) {
        let (mut added, mut back, mut removed) = (0, 0, 0);
        let known = self.last.len();
        let mut count = |i: usize, s: State, was: State| {
            if s != State::Out && was == State::Out {
                added += 1;
                back += usize::from(i < known);
            } else if s == State::Out && was != State::Out || s == State::Cut && was == State::Whole {
                removed += 1;
            }
        };
        let diff = if self.masking.is_none() { self.eng.memory_changed() } else { None };
        match diff {
            // the map went on from the one this last read: only the cells it changed can count
            Some((before, changed)) if before == known => {
                self.last.resize(memory.cells.len(), State::Out);
                for &(i, s) in changed {
                    count(i, s, self.last[i]);
                    self.last[i] = s;
                }
            }
            _ => {
                for (i, c) in memory.cells.iter().enumerate() {
                    count(i, c.state, self.last.get(i).copied().unwrap_or_default());
                }
                self.last = memory.cells.iter().map(|c| c.state).collect();
            }
        }
        (added, back, removed)
    }

    /// One request of the JSON-lines protocol the golden fixtures record (`{"op": "view" | "reset", ...}`)
    /// and its reply.
    pub fn answer(&mut self, req: &Value, now: f64) -> Value {
        let op = req.get("op");
        if op.and_then(Value::as_str) == Some("reset") {
            let spec = req.get("spec").and_then(Value::as_str).unwrap_or("");
            let model = req.get("model").and_then(Value::as_str).unwrap_or("");
            if !model.is_empty() {
                return json!({"ok": false, "error": "model is not supported by the built-in curator"});
            }
            return match Race::new(spec) {
                Ok(c) => {
                    *self = c;
                    json!({"ok": true})
                }
                Err(e) => json!({"ok": false, "error": e}),
            };
        }
        if op.and_then(Value::as_str) != Some("view") {
            let shown = op.map_or("None".to_string(), msg::py_repr);
            return json!({"ok": false, "error": format!("unknown op {shown}")});
        }
        let Some(Value::Array(msgs)) = req.get("messages") else {
            return json!({"ok": false, "error": "messages must be a list"});
        };
        if let Some(Value::Array(ts)) = req.get("tools") {
            let names: Vec<String> = ts.iter().filter_map(Value::as_str).map(str::to_string).collect();
            self.tools(&names);
        }
        let st = match req.get("system_tokens") {
            None | Some(Value::Null) => 0,
            Some(v) => match v.as_f64() {
                Some(x) if x >= 0.0 => x as u64,
                Some(_) => 0,
                None => match v.as_str().map(str::trim).map(str::parse::<u64>) {
                    Some(Ok(x)) => x,
                    _ => {
                        return json!({"ok": false, "error": format!(
                            "system_tokens takes a whole number, not {}", msg::py_repr(v))})
                    }
                },
            },
        };
        match self.view(st, msgs, now) {
            Ok(r) => {
                let stats: Map<String, Value> = r.stats.iter().map(|(k, v)| (k.to_string(), json!(v))).collect();
                json!({"ok": true, "view": r.view, "tokens": r.tokens, "stats": stats, "memory": r.memory.to_value()})
            }
            Err(e) => json!({"ok": false, "error": e}),
        }
    }
}
