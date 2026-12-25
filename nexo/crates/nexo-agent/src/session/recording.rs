use super::*;

impl Session {
    /// The file is no longer the one this session wrote, as far as it left it: longer, or (on Unix,
    /// where files are told apart by device and inode) replaced.
    pub(super) fn file_changed(&self) -> bool {
        let Ok(now) = std::fs::metadata(&self.path) else { return false };
        now.len() != self.size || now.modified().ok() != self.revision || self.replaced(&now)
    }

    /// Another file now stands at the path: on Unix, told apart by device and inode.
    #[cfg(unix)]
    fn replaced(&self, now: &std::fs::Metadata) -> bool {
        use std::os::unix::fs::MetadataExt;
        self.file
            .as_ref()
            .and_then(|f| f.metadata().ok())
            .is_some_and(|mine| (now.dev(), now.ino()) != (mine.dev(), mine.ino()))
    }

    /// Elsewhere a replaced file is not told apart from the one this session wrote.
    #[cfg(not(unix))]
    fn replaced(&self, _now: &std::fs::Metadata) -> bool {
        false
    }

    /// Remembers the length of the file as this session left it.
    pub(super) fn mark(&mut self) {
        if let Some(m) = self.file.as_ref().and_then(|f| f.metadata().ok()) {
            self.size = m.len();
            self.revision = m.modified().ok();
        }
    }

    /// Whether another nexo took this session over: it writes nothing more here, and /resume opens it again.
    pub fn is_lost(&self) -> bool {
        self.lost.is_some()
    }

    pub fn id(&self) -> &str {
        &self.meta.id
    }

    pub fn meta(&self) -> &SessionMeta {
        &self.meta
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    pub fn messages(&self) -> &[Message] {
        &self.messages
    }

    pub(crate) fn shared_messages(&self) -> Arc<Vec<Message>> {
        Arc::clone(&self.messages)
    }

    /// The `/loop` prompt that sent message `index`, when one did (not the person).
    pub fn looped(&self, index: usize) -> Option<u64> {
        self.marks.get(index).copied().flatten()
    }

    pub fn outputs(&self) -> &BTreeMap<String, ToolOutput> {
        &self.outputs
    }

    pub fn usage(&self) -> Usage {
        self.usage
    }

    pub fn last_main_usage(&self) -> Usage {
        self.last_main_usage
    }

    pub fn learned_tok_ratio(&self) -> Option<f64> {
        self.learned_tok_ratio
    }

    pub fn cost(&self) -> f64 {
        self.cost
    }

    /// The file of a session saved on disk, opened again when a rewrite could not reopen it: a
    /// write that cannot reach it fails instead of going unsaved without a word.
    pub(super) fn ensure_open(&mut self) -> anyhow::Result<()> {
        if self.file.is_none() && !self.path.as_os_str().is_empty() {
            self.file = Some(reopen(&self.path)?);
        }
        Ok(())
    }

    fn write(&mut self, line: &Line) -> anyhow::Result<()> {
        self.write_lines(std::slice::from_ref(line))
    }

    fn write_lines(&mut self, lines: &[Line]) -> anyhow::Result<()> {
        if lines.is_empty() {
            return Ok(());
        }
        let done = self.write_lines_now(lines);
        self.missed_append |= done.is_err();
        self.track(&done);
        done
    }

    fn write_lines_now(&mut self, lines: &[Line]) -> anyhow::Result<()> {
        let _transaction = transaction::acquire(&self.path)?;
        self.ensure_open()?;
        self.claim_locked()?;
        self.check_present()?;
        if let Some(f) = &mut self.file {
            if let Err(e) = write_lines_raw(f, lines) {
                // a full disk can take half a line: the next one starts on a line of its own
                self.open_tail = true;
                self.mark();
                return Err(e);
            }
        }
        self.mark();
        self.meta.updated = now();
        Ok(())
    }

    /// An open file keeps accepting writes after its name is gone or taken by a directory, and they
    /// reach nobody: that is a failure to save, not a success.
    fn check_present(&self) -> anyhow::Result<()> {
        if self.file.is_none() || self.path.as_os_str().is_empty() {
            return Ok(());
        }
        match std::fs::metadata(&self.path) {
            Ok(m) if m.is_file() => Ok(()),
            Ok(_) => anyhow::bail!("{} is not a file any more", self.path.display()),
            Err(e) => anyhow::bail!("the session file {} cannot be reached: {e}", self.path.display()),
        }
    }

    /// Records whether saving works, for the person to be told when that changes (see [`SaveNews`]).
    pub(super) fn track(&mut self, done: &anyhow::Result<()>) {
        match done {
            Err(e) if !self.unsaved => {
                self.unsaved = true;
                self.news = Some(SaveNews::Stopped(format!("{e:#}")));
            }
            Ok(()) if self.unsaved => {
                self.unsaved = false;
                // failed and fixed before anyone was told: nothing to say
                self.news = match self.news.take() {
                    Some(SaveNews::Stopped(_)) => None,
                    _ => Some(SaveNews::Resumed),
                };
            }
            _ => {}
        }
    }

    /// The change in saving not yet told to the person, once.
    pub fn take_save_news(&mut self) -> Option<SaveNews> {
        self.news.take()
    }

    /// How many lines of the file could not be read when the session was opened.
    pub fn skipped_lines(&self) -> usize {
        self.skipped
    }

    /// Whether the last line of the file, cut by a crash, was removed when the session was claimed (it is then
    /// not counted in [`Session::skipped_lines`]).
    pub fn cut_tail_removed(&self) -> bool {
        self.tail_removed
    }

    pub fn append(&mut self, m: &Message) -> anyhow::Result<()> {
        self.append_at(m, now())
    }

    /// [`Session::append`] for the message a run of `/loop` prompt `looped` sent (None: the person's, or none's).
    pub fn append_looped(&mut self, m: &Message, looped: Option<u64>) -> anyhow::Result<()> {
        self.append_marked(m, now(), looped)
    }

    /// [`Session::append`] for a message said at `ts`: a fork keeps the times of the messages it copies.
    pub(super) fn append_at(&mut self, m: &Message, ts: String) -> anyhow::Result<()> {
        self.append_marked(m, ts, None)
    }

    pub(super) fn append_marked(&mut self, m: &Message, ts: String, looped: Option<u64>) -> anyhow::Result<()> {
        let index = self.messages.len();
        Arc::make_mut(&mut self.messages).push(m.clone());
        self.stamps.push(ts.clone());
        self.marks.push(looped);
        self.meta.messages = self.messages.len();
        // a new call with the id of an older one (some servers use an id again) has no output yet: the older one's
        // must not be written behind it, nor taken for its answer
        for (id, _, _) in m.tool_calls() {
            self.outputs.remove(id);
        }
        // the request that carries the stop line takes it
        if self.stop.as_deref().is_some_and(|l| m.text().starts_with(l)) {
            self.stop = None;
        }
        // Write the message line before any held bare tool_output lines referencing its text,
        // and persist message + held outputs + initial title in one buffered write and sync.
        let mut batch = Vec::new();
        batch.push(Line::Message { index, ts, message: m.clone(), looped });
        self.collect_held_for(m, &mut batch);
        if self.meta.title.is_empty() && m.role == Role::User && !m.is_tool_results() {
            let t = title_of_message(&m.text());
            if !t.is_empty() {
                self.meta.title = t.clone();
                batch.push(Line::Title { title: t });
            }
        }
        self.write_lines(&batch)
    }

    pub fn record_output(&mut self, call_id: &str, output: &ToolOutput) -> anyhow::Result<()> {
        // the pictures are already in the tool-result message; the display copy keeps none
        let output = ToolOutput { images: Vec::new(), ..output.clone() };
        self.outputs.insert(call_id.to_string(), output.clone());
        self.write(&output_line(call_id, &output, false))
    }

    /// Keeps what a call printed in memory, to be saved with the tool-result message that answers the call (see
    /// [`Session::append`]). The file keeps the text once: in that message, when the output is that text, and in the
    /// output line otherwise (the model was sent a note, a digest or a line added to it, which leaves the line the
    /// only whole copy). Saved right away, it would be written before it is known which of the two it is.
    pub fn hold_output(&mut self, call_id: &str, output: &ToolOutput) {
        let output = ToolOutput { images: Vec::new(), ..output.clone() };
        self.outputs.insert(call_id.to_string(), output);
        self.held.insert(call_id.to_string());
        // nothing is written here, so a file that vanished is noticed now and not when the round ends
        if let Err(e) = self.check_present() {
            self.track(&Err(e));
        }
    }

    /// Collects held outputs answered by `m`'s tool results, omitting text when `m` holds it verbatim.
    fn collect_held_for(&mut self, m: &Message, out_lines: &mut Vec<Line>) {
        if self.held.is_empty() {
            return;
        }
        for part in &m.content {
            let Part::ToolResult { call_id, content, .. } = part else { continue };
            if !self.held.remove(call_id) {
                continue;
            }
            let Some(out) = self.outputs.get(call_id) else { continue };
            out_lines.push(output_line(call_id, out, first_text(content) == Some(out.content.as_str())));
        }
    }

    /// Writes every held output whole: the calls they belong to have no result in this history.
    pub(super) fn write_held_whole(&mut self) {
        let mut batch = Vec::new();
        for id in std::mem::take(&mut self.held) {
            if let Some(out) = self.outputs.get(&id) {
                batch.push(output_line(&id, out, false));
            }
        }
        let _ = self.write_lines(&batch);
    }

    pub fn record_usage(&mut self, usage: Usage, cost_usd: f64) -> anyhow::Result<()> {
        self.record_usage_meta(usage, cost_usd, UsageMeta::default())
    }

    /// [`Session::record_usage`] with the time, and what else is known of the call (the insights of
    /// the usage window read them; old readers ignore them).
    pub fn record_usage_meta(&mut self, usage: Usage, cost_usd: f64, meta: UsageMeta) -> anyhow::Result<()> {
        if matches!(meta.kind, None | Some(UsageKind::Main)) && usage.total_input() > 0 {
            self.last_main_usage = usage;
            if let Some(r) = meta.tok_ratio.filter(|r| r.is_finite() && *r >= 0.5 && *r <= 3.0) {
                self.learned_tok_ratio = Some(r);
            }
        }
        self.usage += usage;
        self.cost += cost_usd;
        self.write(&Line::Usage {
            estimated_input: meta.estimated_input,
            tok_ratio: meta.tok_ratio,
            usage,
            cost_usd,
            ts: Some(now()),
            model: meta.model,
            kind: meta.kind,
            held: meta.held,
            fallback: meta.fallback,
            fitted: meta.fitted,
        })
    }

    pub fn record_model(&mut self, provider: &str, model: &str) -> anyhow::Result<()> {
        if self.meta.provider != provider || self.meta.model != model {
            self.last_main_usage = Usage::default();
            self.learned_tok_ratio = None;
        }
        self.meta.provider = provider.into();
        self.meta.model = model.into();
        self.write(&Line::Model { provider: provider.into(), model: model.into() })
    }

    /// The goal in force, as last recorded.
    pub fn goal(&self) -> Option<&str> {
        self.goal.as_deref()
    }

    /// Where the goal stands, as last recorded.
    pub fn goal_state(&self) -> &GoalState {
        &self.goal_state
    }

    /// The person's own words of the goal, when `goal` is the agent's restatement of them; None for a file saved
    /// before they were kept.
    pub fn goal_original(&self) -> Option<&str> {
        self.goal_original.as_deref()
    }

    /// What the person must answer or do while the goal waits for them, as last recorded; None when it does not
    /// wait, or waits with no reason (a file saved before reasons were kept).
    pub fn goal_wait(&self) -> Option<&str> {
        self.goal_wait.as_deref()
    }

    /// What the goal has run so far, as last recorded.
    pub fn goal_progress(&self) -> &GoalProgress {
        &self.goal_progress
    }

    /// The person's own words of a goal saved before they were kept, found again in the history: held from here
    /// on, so the next write of the goal (a state change, a compaction, a rewind) saves them. Words already held stay.
    pub fn adopt_goal_original(&mut self, words: &str) {
        if self.goal.is_some() && self.goal_original.is_none() {
            self.goal_original = Some(words.to_string());
        }
    }

    /// A new goal (or none): it starts active, with these words as the person's own and no progress yet.
    pub fn record_goal(&mut self, text: Option<&str>) -> anyhow::Result<()> {
        let started_ms = if text.is_some() { nexo_core::mailbox::now_ms() } else { 0 };
        let progress = GoalProgress { started_ms, ..GoalProgress::default() };
        self.record_goal_all(text.map(String::from), GoalState::Active, text.map(String::from), progress)
    }

    /// The goal's words replaced (the agent restated it), its state and the person's own words as they were.
    pub fn record_goal_text(&mut self, text: &str, progress: GoalProgress) -> anyhow::Result<()> {
        self.record_goal_all(Some(text.to_string()), self.goal_state.clone(), self.goal_original.clone(), progress)
    }

    /// Everything about the goal at once, as it is kept: a fork copies it from the session it comes from.
    pub(crate) fn record_goal_all(
        &mut self,
        text: Option<String>,
        state: GoalState,
        original: Option<String>,
        progress: GoalProgress,
    ) -> anyhow::Result<()> {
        self.goal = text;
        // a reason belongs to a waiting goal only
        if state != GoalState::Waiting {
            self.goal_wait = None;
        }
        self.goal_state = state;
        self.goal_original = original;
        self.goal_progress = progress;
        self.write(&self.goal_line())
    }

    /// The line that holds the goal as it stands.
    pub(super) fn goal_line(&self) -> Line {
        Line::Goal {
            text: self.goal.clone(),
            state: self.goal_state.clone(),
            original: self.goal_original.clone(),
            progress: Some(self.goal_progress.clone()),
            wait: self.goal_wait.clone(),
        }
    }

    /// The context setup last recorded.
    pub fn context(&self) -> Option<&ContextRecord> {
        self.context.as_ref()
    }

    /// The context setup that runs from here on. Nothing is written when it is the one last recorded, so a
    /// resume with the same setup adds no line.
    pub fn record_context(&mut self, rec: &ContextRecord) -> anyhow::Result<()> {
        if self.context.as_ref() == Some(rec) {
            return Ok(());
        }
        self.context = Some(rec.clone());
        self.write(&Line::Context(rec.clone()))
    }

    /// The prefix this session sends before its messages, when one was saved.
    pub fn prefix(&self) -> Option<&Prefix> {
        self.prefix.as_ref()
    }

    /// Saves the prefix (the last one saved is the one in force).
    pub fn record_prefix(&mut self, prefix: &Prefix) -> anyhow::Result<()> {
        self.prefix = Some(prefix.clone());
        self.write(&Line::Prefix(prefix.clone()))
    }

    /// The project map the model was last shown changed: only that is written, not the prefix around it. Needs a
    /// prefix saved before (see [`Session::prefix`]); without one, nothing of it is kept.
    pub fn record_shown(&mut self, shown: &str) -> anyhow::Result<()> {
        if let Some(p) = &mut self.prefix {
            p.shown = shown.to_string();
        }
        self.write(&Line::PrefixShown { shown: shown.to_string() })
    }

    /// The line that says the person stopped the latest request, while no request has carried it yet.
    pub fn stop(&self) -> Option<&str> {
        self.stop.as_deref()
    }

    /// The person stopped the latest request: `line` says when and while what ran. It stays, on disk too, until a
    /// message that starts with it is appended (the next request carries it), so a resume or a compaction before
    /// that does not lose it.
    pub fn record_stop(&mut self, line: &str) -> anyhow::Result<()> {
        self.stop = Some(line.to_string());
        self.write(&Line::Stop { ts: now(), line: line.to_string() })
    }

    /// Saves the mask and recall events of a view in one write (no-op for none). A failure is dropped: the events
    /// only serve measurement, and a session that cannot be written says so through its other writes.
    pub fn record_race(&mut self, events: Vec<nexo_race::events::MaskEvent>) {
        if events.is_empty() {
            return;
        }
        let batch: Vec<Line> = events.into_iter().map(Line::Race).collect();
        let _ = self.write_lines(&batch);
    }

    /// Detached project slugs mounted on this session.
    pub fn mounted_projects(&self) -> &[String] {
        &self.mounted_projects
    }

    pub(crate) fn auto_mount_disabled(&self) -> bool {
        self.auto_mount_disabled
    }

    pub(crate) fn disable_auto_mount(&mut self) -> anyhow::Result<()> {
        self.auto_mount_disabled = true;
        self.write(&Line::Projects { slugs: self.mounted_projects.clone(), auto_mount_disabled: true })
    }

    pub(crate) fn project_goal(&self) -> Option<&crate::project_sync::Binding> {
        self.project_goal.as_ref()
    }

    pub(crate) fn record_project_goal(&mut self, binding: crate::project_sync::Binding) -> anyhow::Result<()> {
        self.project_goal = Some(binding.clone());
        self.write(&Line::ProjectGoal { binding })
    }

    /// The `/loop` tasks last recorded.
    pub fn loops(&self) -> &[LoopRecord] {
        &self.loops
    }

    /// Save the whole list of `/loop` tasks (no-op when unchanged; an empty list is written only to replace one).
    pub fn record_loops(&mut self, loops: Vec<LoopRecord>) -> anyhow::Result<()> {
        if self.loops == loops {
            return Ok(());
        }
        self.loops = loops.clone();
        self.write(&Line::Loops { loops })
    }

    /// Save the mounted project slugs (no-op when unchanged).
    pub fn record_projects(&mut self, slugs: Vec<String>) -> anyhow::Result<()> {
        if self.mounted_projects == slugs {
            return Ok(());
        }
        self.mounted_projects = slugs.clone();
        self.write(&Line::Projects { slugs, auto_mount_disabled: self.auto_mount_disabled })
    }

    /// The same goal, standing elsewhere (paused, waiting, met, active again), with what it has run by then.
    pub fn record_goal_state(&mut self, state: GoalState, progress: GoalProgress) -> anyhow::Result<()> {
        self.goal_wait = None;
        self.record_goal_all(self.goal.clone(), state, self.goal_original.clone(), progress)
    }

    /// The goal waiting for the person, with what they must answer or do (None: no reason to give).
    pub fn record_goal_wait(&mut self, why: Option<String>, progress: GoalProgress) -> anyhow::Result<()> {
        self.goal_wait = why;
        self.record_goal_all(self.goal.clone(), GoalState::Waiting, self.goal_original.clone(), progress)
    }

    pub fn set_title(&mut self, title: &str) -> anyhow::Result<()> {
        self.meta.title = title.into();
        self.write(&Line::Title { title: title.into() })
    }

    /// The history was rewritten (compaction): what follows replaces it.
    pub fn reset_with(&mut self, messages: &[Message]) -> anyhow::Result<()> {
        // one atomic rewrite: a crash leaves the old file or the new one, never a half history
        // compaction puts its summary at the front and keeps the tail of the old history, so a message that
        // survives sits at a different index but at the same distance from the end: those keep the time
        // they were said, the summary and anything else new is stamped now
        let kept = messages.iter().rev().zip(self.messages.iter().rev()).take_while(|(new, old)| new == old).count();
        let (len, old_len) = (messages.len(), self.messages.len());
        let stamps = (0..len)
            .map(|i| {
                if len - i <= kept {
                    self.stamps.get(old_len - (len - i)).cloned().unwrap_or_else(now)
                } else {
                    now()
                }
            })
            .collect();
        let marks = (0..len).map(|i| if len - i <= kept { self.looped(old_len - (len - i)) } else { None }).collect();
        let old = std::mem::replace(&mut self.messages, Arc::new(messages.to_vec()));
        let old_stamps = std::mem::replace(&mut self.stamps, stamps);
        let old_marks = std::mem::replace(&mut self.marks, marks);
        let done = self.rewrite();
        self.track(&done);
        // as in `rewind`: when the file was not replaced, memory keeps matching it. The tool outputs are not
        // touched by a rewrite (`rewind` is what prunes them), so only the messages go back: copying every
        // output on each compaction to restore what never changed was wasted memory.
        if done.as_ref().is_err_and(|e| !e.is::<NotReopened>()) {
            (self.messages, self.stamps, self.marks) = (old, old_stamps, old_marks);
            self.meta.messages = self.messages.len();
        }
        done
    }

    /// The text of a tool result, for the parts of a message.
    pub fn result_text(parts: &[Part]) -> String {
        nexo_core::message::result_text(parts)
    }
}

/// The line for one output. With `in_result` (and some text), the text is left out and its length said instead:
/// the call's tool-result message holds it.
pub(super) fn output_line(call_id: &str, output: &ToolOutput, in_result: bool) -> Line {
    let (output, display_deflate) = deflate_display(output);
    if in_result && !output.content.is_empty() {
        let result_chars = Some(output.content.chars().count());
        let output = ToolOutput {
            content: String::new(),
            is_error: output.is_error,
            display: output.display.clone(),
            images: Vec::new(),
        };
        return Line::ToolOutput { call_id: call_id.into(), output, result_chars, display_deflate };
    }
    Line::ToolOutput { call_id: call_id.into(), output, result_chars: None, display_deflate }
}

/// The text of each tool result among `messages` (the first text part of a result, which is what the output
/// of the call became), by call id.
pub(super) fn result_texts(messages: &[Message]) -> std::collections::HashMap<&str, &str> {
    let mut texts = std::collections::HashMap::new();
    for part in messages.iter().flat_map(|m| &m.content) {
        if let Part::ToolResult { call_id, content, .. } = part {
            if let Some(text) = first_text(content) {
                texts.insert(call_id.as_str(), text);
            }
        }
    }
    texts
}

/// Whether the message that answers `call_id` (one of those `results` came from) holds `output`'s text as it
/// is. Only then may a file written with that message leave the text out of the output line: a result that a
/// compaction shortened, or one that is not in the file, leaves the line the only whole copy.
pub(super) fn held_by_result(
    results: &std::collections::HashMap<&str, &str>,
    call_id: &str,
    output: &ToolOutput,
) -> bool {
    !output.content.is_empty() && results.get(call_id).is_some_and(|t| *t == output.content)
}

/// The text of a tool result: its first text part, which is what the output of the call became.
pub(super) fn first_text(content: &[Part]) -> Option<&str> {
    content.iter().find_map(|p| match p {
        Part::Text { text } => Some(text.as_str()),
        _ => None,
    })
}

/// Compression is local to the display field: messages and their search index stay plain JSON.
fn deflate_display(output: &ToolOutput) -> (ToolOutput, Option<String>) {
    use base64::Engine;
    let mut out = output.clone();
    let Ok(bytes) = serde_json::to_vec(&out.display) else { return (out, None) };
    if bytes.len() < 1024 {
        return (out, None);
    }
    let packed = miniz_oxide::deflate::compress_to_vec(&bytes, 6);
    let encoded = base64::engine::general_purpose::STANDARD.encode(packed);
    if encoded.len() + 64 >= bytes.len() {
        return (out, None);
    }
    out.display = nexo_core::tool::ToolDisplay::Plain;
    (out, Some(encoded))
}

pub(super) fn inflate_display(data: &str) -> anyhow::Result<nexo_core::tool::ToolDisplay> {
    use base64::Engine;
    let bytes = base64::engine::general_purpose::STANDARD.decode(data)?;
    let bytes = miniz_oxide::inflate::decompress_to_vec(&bytes)
        .map_err(|e| anyhow::anyhow!("cannot decompress session tool display: {e:?}"))?;
    Ok(serde_json::from_slice(&bytes)?)
}
