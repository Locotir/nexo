use super::*;

impl App {
    pub fn send(&self, cmd: AgentCommand) {
        crate::trace::command(&cmd);
        let _ = self.commands.send(cmd);
    }

    // ------------------------------------------------------------ agent events

    /// Handles `first` and the events queued behind it, for `budget` at most: a resumed history of
    /// thousands of events is shown as it arrives and a key typed meanwhile waits one slice, not the
    /// whole burst. What is left stays queued for the next pass. Returns how many it handled.
    pub fn drain_events(
        &mut self,
        first: AgentEvent,
        rx: &mut nexo_core::agent::EventRx,
        budget: std::time::Duration,
    ) -> usize {
        let until = std::time::Instant::now() + budget;
        self.handle_agent(first);
        let mut n = 1;
        while std::time::Instant::now() < until {
            let Ok(e) = rx.try_recv() else { break };
            self.handle_agent(e);
            n += 1;
        }
        n
    }

    pub fn handle_agent(&mut self, ev: AgentEvent) {
        crate::trace::agent_event(&ev);
        let _t = crate::trace::span("events");
        self.pulse_for(&ev);
        // the conversations of sub-agents draw nothing, and cause no redraw, unless one is open
        if ev.is_sub() {
            return self.handle_sub(ev);
        }
        // a cleared session has no runs; anything else is the main chat's, whichever view is open
        if matches!(ev, AgentEvent::HistoryCleared) {
            self.close_sub();
            self.sub_runs.clear();
        }
        if self.in_sub() {
            return self.on_main(|a| a.handle_main(ev));
        }
        self.handle_main(ev)
    }

    /// A message of the transcript moved on the receipt ladder (never back).
    pub(in crate::app) fn mail_stage(&mut self, id: &str, to: nexo_core::mail::Stage) {
        for i in 0..self.blocks.len() {
            if let Block::Mail { id: bid, stage, .. } = &mut self.blocks[i] {
                if bid == id && stage.advances_to(to) {
                    *stage = to;
                    self.invalidate(i);
                }
            }
        }
    }

    /// What nexo added to the message just shown: one folded line under it. Its mentions were put at the
    /// end of the person's text, so they leave it and are said in that line.
    pub(in crate::app) fn added(&mut self, index: usize, parts: Vec<nexo_core::agent::AddedPart>) {
        use nexo_core::agent::AddedKind;
        if parts.is_empty() {
            return;
        }
        // what a message told as it was built is exact: it takes the place of what was read back from its
        // text; what rides one request only is a line of its own where it came
        let (once, parts): (Vec<_>, Vec<_>) = parts.into_iter().partition(|p| p.request_only);
        // the line `history()` read back from this very message is the one the live parts take over: a message
        // nexo built itself (a goal) has no block of the person's to anchor on, and an earlier message's line stays
        let parts = if parts.is_empty() {
            parts
        } else {
            match self.replace_read_back(index, parts) {
                Ok(()) => {
                    if !once.is_empty() {
                        self.push(Block::Added { parts: once, folded: true });
                    }
                    return;
                }
                Err(parts) => parts,
            }
        };
        if !parts.is_empty() {
            // the parts belong to the request just begun: the person's message, or the one nexo started, never
            // the Added line of an earlier message of the person
            if let Some(i) = self.blocks.iter().rposition(Block::starts_request) {
                if let Block::User { text, .. } = &mut self.blocks[i] {
                    for p in parts.iter().filter(|p| matches!(p.kind, AddedKind::Mention)) {
                        let left = text.replacen(p.text.trim(), "", 1);
                        if !left.trim().is_empty() {
                            *text = left.trim_end().to_string();
                        }
                    }
                }
                if let Block::Started { parts: have, .. } = &mut self.blocks[i] {
                    // a request nexo started keeps its notes behind its own line: what was told as it was built
                    // replaces what was read back of the same kind
                    have.retain(|h| !parts.iter().any(|p| p.kind == h.kind));
                    have.extend(parts);
                    self.invalidate(i);
                    if !once.is_empty() {
                        self.push(Block::Added { parts: once, folded: true });
                    }
                    return;
                }
                let block = Block::Added { parts, folded: true };
                // the line read back from the message's text, when the history drew one: not always the
                // block next to the message (a message that waited has the warning and the agent's notices
                // under its dim line, which is where it was put back), so it is looked for up to the next message
                let read_back = self.blocks[i + 1..]
                    .iter()
                    .take_while(|b| !b.starts_request())
                    .position(|b| matches!(b, Block::Added { parts, .. } if !parts.iter().all(|p| p.request_only)));
                if let Some(at) = read_back.map(|k| i + 1 + k) {
                    self.blocks[at] = block;
                    self.invalidate(at);
                } else {
                    self.invalidate(i);
                    self.push(block);
                }
            } else {
                self.push(Block::Added { parts, folded: true });
            }
        }
        if !once.is_empty() {
            self.push(Block::Added { parts: once, folded: true });
        }
    }

    /// Puts `parts` where `history()` drew the line it read back for message `index`, once. Gives the parts back
    /// when that line is not there (a queued or joined message, a transcript that moved): the caller anchors them
    /// on the person's block as before.
    fn replace_read_back(
        &mut self,
        index: usize,
        parts: Vec<nexo_core::agent::AddedPart>,
    ) -> Result<(), Vec<nexo_core::agent::AddedPart>> {
        use nexo_core::agent::AddedKind;
        let Some((i, at)) = self.read_back else { return Err(parts) };
        let drawn = i == index
            && matches!(self.blocks.get(at), Some(Block::Added { parts: old, .. }) if !old.iter().all(|p| p.request_only));
        if !drawn {
            return Err(parts);
        }
        self.read_back = None;
        // the mentions were put at the end of the person's text: they leave the block of the person's right before
        // the line. A message nexo built (a goal) has no such block: the line stands after a notice, and an earlier
        // message's text stays as it is.
        if let Some(u) = at.checked_sub(1).filter(|&u| matches!(self.blocks[u], Block::User { .. })) {
            if let Block::User { text, .. } = &mut self.blocks[u] {
                for p in parts.iter().filter(|p| matches!(p.kind, AddedKind::Mention)) {
                    let left = text.replacen(p.text.trim(), "", 1);
                    if !left.trim().is_empty() {
                        *text = left.trim_end().to_string();
                    }
                }
            }
            self.invalidate(u);
        }
        self.blocks[at] = Block::Added { parts, folded: true };
        self.invalidate(at);
        Ok(())
    }

    pub(in crate::app) fn history(&mut self, index: usize, m: Message) {
        // the line read back belongs to the message just before it; the live parts follow their message at once
        self.read_back = None;
        match m.role {
            Role::User => {
                if m.is_tool_results() {
                    for p in &m.content {
                        if let Part::ToolResult { call_id, content, is_error, .. } = p {
                            if let Some(i) = self.tool_index(call_id) {
                                if let Block::Tool { output, status, .. } = &mut self.blocks[i] {
                                    if output.is_none() {
                                        let text = result_text(content);
                                        self.words.feed(&text, crate::complete::Src::Other);
                                        // A result without a recorded display cannot prove the engine skipped it.
                                        *status = if *is_error { ToolStatus::Failed } else { ToolStatus::Done };
                                        *output = Some(ToolOutput {
                                            content: text,
                                            is_error: *is_error,
                                            display: ToolDisplay::Plain,
                                            images: Vec::new(),
                                        });
                                    }
                                }
                                self.note_change(i);
                                self.invalidate(i);
                            }
                        }
                    }
                } else {
                    use crate::replay::Piece;
                    let text = m.text();
                    let pieces = crate::replay::split_user(&text);
                    // a message is the person's only when some of its words are: what nexo started by itself
                    // (a resume, a goal round, jobs ended, mail) has none, and is not theirs to rewind to or repeat
                    let person = pieces.iter().any(|p| matches!(p, Piece::Text(t) if !t.trim().is_empty()));
                    let started = pieces.iter().any(|p| matches!(p, Piece::Started(_) | Piece::Goal(None)));
                    for p in &pieces {
                        if let Piece::Text(t) = p {
                            self.words.feed(t, crate::complete::Src::User);
                        }
                    }
                    self.user_messages.retain(|(i, _)| *i != index);
                    if person {
                        // /undo puts back, and the pickers list, what the person wrote, not what nexo put with it:
                        // nor the times it wrote before each part of requests it joined into one
                        let typed = nexo_core::agent::as_typed(nexo_core::agent::person_words(&text)).into_owned();
                        self.user_messages.push((index, typed));
                    }
                    let words = nexo_core::agent::person_words(&text);
                    // a request nexo started echoes no send of ours: it takes no stamp and no dim line
                    let echo = !started && self.replay_remaining == 0;
                    let at = if echo && self.take_stamps(words) { Some(self.stamp_now()) } else { None };
                    let mut pending = if echo { self.take_pending(words) } else { None };
                    // the message a `/loop` run sends: its words wear the loop's mark, not the person's bar
                    let mut looped = if started { None } else { self.loop_next.take() };
                    if pieces.len() == 1 && matches!(&pieces[0], Piece::Text(t) if *t == text) {
                        self.put_user(text, at, looped, &mut pending);
                    } else if started {
                        // one dim line that says why nexo began this request, its notes folded behind it
                        let mut why = String::from("started by nexo");
                        let mut parts = Vec::new();
                        for p in pieces {
                            match p {
                                Piece::JobNote(n) => parts.push(nexo_core::agent::AddedPart::new(
                                    nexo_core::agent::AddedKind::Jobs,
                                    "background jobs",
                                    n,
                                )),
                                Piece::Added(part) => parts.push(part),
                                Piece::Started(w) => why = w,
                                Piece::Goal(None) => {
                                    why = match self.goal_round_said.take() {
                                        Some((round, max)) => format!("◎ goal · round {round}/{max} · continuing"),
                                        None => "◎ goal · continuing".to_string(),
                                    };
                                }
                                Piece::Summary(_) | Piece::Goal(Some(_)) | Piece::Text(_) => {}
                            }
                        }
                        self.push(Block::Started { why, parts, folded: true });
                    } else {
                        let mut at = at;
                        // what nexo put around the words stays behind one folded line, not in the message
                        let mut extra = Vec::new();
                        for p in pieces {
                            match p {
                                Piece::JobNote(n) => {
                                    let part = nexo_core::agent::AddedPart::new(
                                        nexo_core::agent::AddedKind::Jobs,
                                        "background jobs",
                                        n,
                                    );
                                    self.push(Block::Started {
                                        why: "background jobs ended".into(),
                                        parts: vec![part],
                                        folded: true,
                                    });
                                }
                                Piece::Added(part) => extra.push(part),
                                Piece::Summary(n) => {
                                    self.push(Block::Notice {
                                        level: Level::Info,
                                        text: format!("earlier conversation summarised · {n} lines"),
                                    });
                                }
                                Piece::Goal(words) => {
                                    let words = words.unwrap_or_default();
                                    // the goal window holds the words of the goal it has now, not an earlier one's
                                    let now = self.goal_log.original.as_deref().map(str::trim);
                                    let shown = nexo_core::agent::goal_shown(&words, now == Some(words.trim()));
                                    let text = format!("◎ goal set: {shown}");
                                    self.push(Block::Notice { level: Level::Info, text });
                                }
                                Piece::Started(_) => {}
                                Piece::Text(t) => self.put_user(t, at.take(), looped.take(), &mut pending),
                            }
                        }
                        // the words were sent but the echo has none of its own: the dim line becomes the message
                        if pending.is_some() {
                            self.put_user(words.to_string(), None, looped.take(), &mut pending);
                        }
                        if !extra.is_empty() {
                            self.read_back = Some((index, self.blocks.len()));
                            self.push(Block::Added { parts: extra, folded: true });
                        }
                    }
                }
            }
            Role::Assistant => {
                for p in m.content {
                    match p {
                        Part::Text { text } => {
                            if !text.trim().is_empty() {
                                self.push(Block::Assistant {
                                    text,
                                    streaming: false,
                                    at: None,
                                    started: None,
                                    took_ms: None,
                                });
                            }
                        }
                        Part::Reasoning { text, .. } => {
                            if !text.trim().is_empty() {
                                self.push(Block::Reasoning {
                                    text,
                                    streaming: false,
                                    started: None,
                                    elapsed_ms: None,
                                    folded: true,
                                });
                            }
                        }
                        Part::ToolCall { id, name, args } => {
                            // a resumed session has the list only in the call that last wrote it
                            if name == "todo" {
                                if let Some(items) = crate::todo_strip::items_from_args(&args) {
                                    self.todo = items;
                                }
                            }
                            let summary = summarise(&name, &args);
                            self.push(Block::Tool {
                                id,
                                name,
                                summary,
                                args,
                                status: ToolStatus::Pending,
                                progress: Vec::new(),
                                output: None,
                                started: None,
                                elapsed_ms: None,
                                folded: true,
                            });
                        }
                        _ => {}
                    }
                }
            }
        }
    }

    /// Index file changes and shell launches from either live or replayed results.
    pub(in crate::app) fn note_change(&mut self, i: usize) {
        let Some(Block::Tool { name, args, output: Some(out), .. }) = self.blocks.get(i) else { return };
        // a replayed call started its job in another run, where the numbers were others
        if name == "bash" && !self.looks.get(i).is_some_and(|l| l.replayed) {
            self.job_names.note(args, &out.content);
        }
        match &out.display {
            ToolDisplay::Diff { path, old, new, .. } => {
                let (a, d) = diff::stats(old, new);
                let path = path.clone();
                self.upsert_change(path, a, d);
            }
            _ if name == "bash" && !out.is_error && args.get("background").and_then(|v| v.as_bool()) == Some(true) => {
                // Only the launcher's receipt, never text a foreground command printed.
                if let Some(id) = crate::jobs_view::started_job(&out.content) {
                    let launches = self.tasks.launches.entry(id).or_default();
                    if launches.last() != Some(&i) {
                        launches.push(i);
                    }
                }
            }
            _ if !out.is_error && matches!(name.as_str(), "edit" | "write") => {
                let Some(path) =
                    args.get("path").or_else(|| args.get("file_path")).and_then(|v| v.as_str()).map(String::from)
                else {
                    return;
                };
                let (a, d) = parse_counts(&out.content).unwrap_or((0, 0));
                self.upsert_change(path, a, d);
            }
            _ => {}
        }
    }

    pub(in crate::app) fn upsert_change(&mut self, path: String, added: usize, removed: usize) {
        let (mut a, mut d) = (added, removed);
        if let Some(pos) = self.changed.iter().position(|c| c.path == path) {
            let c = self.changed.remove(pos);
            a += c.added;
            d += c.removed;
        }
        self.changed.insert(0, ChangedFile { path, added: a, removed: d });
        self.dirty = true;
    }
}

impl App {
    /// Notices a reasoning block that just closed and keeps the blocks that are still moving fresh
    /// (`fx_stream`); true while one is.
    pub(super) fn stream_tick(
        &mut self,
        start: usize,
        next_scan_from: &mut usize,
        any_streaming_assistant: bool,
    ) -> bool {
        use crate::fx_stream as fx;
        let (now, on) = (self.now(), self.fx_on());
        if !any_streaming_assistant {
            self.fx.ink.clear();
        }
        let mut any = false;
        let from = start.min(self.blocks.len());
        for i in from..self.blocks.len() {
            if let Block::Reasoning { streaming, .. } = &self.blocks[i] {
                let look = &mut self.looks[i];
                if look.was_live && !*streaming && on {
                    look.ended = Some(now);
                }
                look.was_live = *streaming;
                if *streaming {
                    *next_scan_from = (*next_scan_from).min(i);
                }
            }
            if on
                && self.is_error_block(i)
                && crate::motion::within(self.looks[i].born, now, crate::render::problem::ERR_MS + 30)
            {
                // the arrival of an error: a frame per tick until its red has settled
                self.clear_cache_at(i);
                *next_scan_from = (*next_scan_from).min(i);
                any = true;
            }
            let look = self.looks[i];
            let moving = on
                && (crate::motion::within(look.ended, now, fx::THINK_MS)
                    || crate::motion::within(look.stopped, now, fx::STOP_MS));
            if moving {
                self.clear_cache_at(i);
                *next_scan_from = (*next_scan_from).min(i);
                any = true;
            } else if look.ended.is_some() || look.stopped.is_some() {
                // the last frame is the settled one
                let look = &mut self.looks[i];
                look.ended = None;
                look.stopped = None;
                self.clear_cache_at(i);
            }
        }
        any
    }

    /// A turn was interrupted: the rail of the block it stopped in warms once.
    pub(in crate::app) fn stop_rail(&mut self) {
        if !self.fx_on() {
            return;
        }
        let now = self.now();
        let from = self.blocks.iter().rposition(Block::starts_request).unwrap_or(0);
        // a tool after the text means the turn stopped inside that tool, not in the text
        if let Some(i) = (from..self.blocks.len())
            .rev()
            .find(|i| matches!(self.blocks[*i], Block::Assistant { .. } | Block::Reasoning { .. }))
            .filter(|i| !self.blocks[*i + 1..].iter().any(|b| matches!(b, Block::Tool { .. })))
        {
            self.looks[i].stopped = Some(now);
            self.live_scan_from = self.live_scan_from.min(i);
            self.clear_cache_at(i);
        }
    }
}
