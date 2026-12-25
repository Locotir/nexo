use super::*;

impl Session {
    pub fn create(cwd: &Path, provider: &str, model: &str) -> anyhow::Result<Session> {
        Session::create_in(&dir(), cwd, provider, model)
    }

    pub fn create_in(dir: &Path, cwd: &Path, provider: &str, model: &str) -> anyhow::Result<Session> {
        Session::create_linked(dir, cwd, provider, model, None, None)
    }

    pub(super) fn create_linked(
        dir: &Path,
        cwd: &Path,
        provider: &str,
        model: &str,
        parent: Option<String>,
        fork_at: Option<usize>,
    ) -> anyhow::Result<Session> {
        create_private_dir(dir)?;
        // an id is the second it was made in and 4 random hex digits: two sessions born in the same
        // second can draw the same one, and the later takes another instead of going unsaved
        let mut tries = 0;
        let (id, path, mut file) = loop {
            let id = new_id();
            let path = dir.join(format!("{id}.jsonl"));
            match private_file().create_new(true).append(true).open(&path) {
                Ok(f) => break (id, path, f),
                Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists && tries < 32 => tries += 1,
                Err(e) => return Err(e.into()),
            }
        };
        let meta = SessionMeta {
            schema_version: SESSION_SCHEMA_VERSION,
            id: id.clone(),
            cwd: cwd.to_path_buf(),
            created: now(),
            updated: now(),
            provider: provider.into(),
            model: model.into(),
            title: String::new(),
            messages: 0,
            parent,
            fork_at,
            headless: HEADLESS.load(std::sync::atomic::Ordering::Relaxed),
        };
        take_lock(&lock_path(&path))?;
        write_line(&mut file, &Line::Meta(meta.clone()))?;
        let size = file.metadata().map(|m| m.len()).unwrap_or(0);
        let revision = file.metadata().and_then(|m| m.modified()).ok();
        Ok(Session {
            meta,
            path,
            messages: Arc::default(),
            stamps: Vec::new(),
            marks: Vec::new(),
            outputs: BTreeMap::new(),
            usage: Usage::default(),
            last_main_usage: Usage::default(),
            learned_tok_ratio: None,
            cost: 0.0,
            file: Some(file),
            goal: None,
            goal_state: GoalState::Active,
            goal_original: None,
            goal_progress: GoalProgress::default(),
            goal_wait: None,
            prefix: None,
            context: None,
            stop: None,
            mounted_projects: Vec::new(),
            auto_mount_disabled: false,
            project_goal: None,
            loops: Vec::new(),
            locked: true,
            touched: std::time::Instant::now(),
            open_tail: false,
            cut_tail: None,
            tail_removed: false,
            lost: None,
            closed: false,
            revision,
            size,
            skipped: 0,
            unread: Vec::new(),
            missed_append: false,
            unsaved: false,
            news: None,
            held: std::collections::BTreeSet::new(),
        })
    }

    /// A session that is not written anywhere (tests, one-off runs).
    pub fn ephemeral(cwd: &Path, provider: &str, model: &str) -> Session {
        let meta = SessionMeta {
            schema_version: SESSION_SCHEMA_VERSION,
            id: new_id(),
            cwd: cwd.to_path_buf(),
            created: now(),
            updated: now(),
            provider: provider.into(),
            model: model.into(),
            title: String::new(),
            messages: 0,
            parent: None,
            fork_at: None,
            headless: false,
        };
        Session {
            meta,
            path: PathBuf::new(),
            messages: Arc::default(),
            stamps: Vec::new(),
            marks: Vec::new(),
            outputs: BTreeMap::new(),
            usage: Usage::default(),
            last_main_usage: Usage::default(),
            learned_tok_ratio: None,
            cost: 0.0,
            file: None,
            goal: None,
            goal_state: GoalState::Active,
            goal_original: None,
            goal_progress: GoalProgress::default(),
            goal_wait: None,
            prefix: None,
            context: None,
            stop: None,
            mounted_projects: Vec::new(),
            auto_mount_disabled: false,
            project_goal: None,
            loops: Vec::new(),
            locked: false,
            touched: std::time::Instant::now(),
            open_tail: false,
            cut_tail: None,
            tail_removed: false,
            lost: None,
            closed: false,
            size: 0,
            revision: None,
            skipped: 0,
            unread: Vec::new(),
            missed_append: false,
            unsaved: false,
            news: None,
            held: std::collections::BTreeSet::new(),
        }
    }

    pub fn open(id: &str) -> anyhow::Result<Session> {
        Session::open_path(&dir().join(format!("{}.jsonl", checked_id(id)?)))
    }

    /// Reads a session file; a truncated last line is ignored. Each line is read on its own, so a
    /// UTF-8 sequence cut by a crash spoils only the line it is in.
    pub fn open_path(path: &Path) -> anyhow::Result<Session> {
        // The cause goes into the text itself: callers print the outer error with `{e}`, which would hide a
        // chained io or serde error, and a bare "No such file or directory" does not say which file.
        let _transaction = transaction::acquire(path).map_err(|e| {
            if e.downcast_ref::<std::io::Error>().is_some_and(|e| e.kind() == std::io::ErrorKind::NotFound) {
                read_error(path, &std::io::Error::from(std::io::ErrorKind::NotFound))
            } else {
                anyhow::anyhow!("session file {} cannot be locked: {e}", path.display())
            }
        })?;
        let bytes = std::fs::read(path).map_err(|e| read_error(path, &e))?;
        // Scan for newlines with BufRead, but borrow the lines through the parallel parse.
        // Only a damaged line needs a UTF-8 repair. Accept a final line without a newline.
        let mut rest = bytes.as_slice();
        let mut lines = std::iter::from_fn(|| {
            let before = rest;
            let n = rest.skip_until(b'\n').expect("reading a slice cannot fail");
            (n != 0).then(|| &before[..n])
        })
        .map(|line| line.strip_suffix(b"\n").unwrap_or(line))
        .map(|line| line.strip_suffix(b"\r").unwrap_or(line))
        .filter(|l| !l.is_empty());
        let first = lines.next().ok_or_else(|| anyhow::anyhow!("empty session file {}", path.display()))?;
        // No advice here: `/new` means nothing to `/shared-memory` or a headless `--resume`, so the step to take belongs to the caller.
        let meta_line = serde_json::from_str(&String::from_utf8_lossy(first))
            .map_err(|e| anyhow::anyhow!("session file {} is damaged at line 1: {e}", path.display()))?;
        let Line::Meta(mut meta) = meta_line else {
            anyhow::bail!("{} does not start with a meta line", path.display());
        };
        let mut messages = Vec::new();
        let mut stamps: Vec<String> = Vec::new();
        let mut marks: Vec<Option<u64>> = Vec::new();
        let mut outputs = BTreeMap::new();
        let mut usage = Usage::default();
        let mut last_main_usage = Usage::default();
        let mut learned_tok_ratio: Option<f64> = None;
        let mut cost = 0.0;
        let mut goal = None;
        let mut goal_state = GoalState::Active;
        let mut goal_original = None;
        let mut goal_progress = GoalProgress::default();
        let mut goal_wait = None;
        let mut prefix = None;
        let mut context = None;
        let mut stop = None;
        let mut mounted_projects = Vec::new();
        let mut auto_mount_disabled = false;
        let mut project_goal = None;
        let mut loops = Vec::new();
        let mut skipped = 0;
        // outputs whose line left the text to the tool-result message: filled in from it once the messages are read
        let mut bare = std::collections::BTreeSet::new();
        // the calls whose output was saved after the last message
        let mut since = std::collections::BTreeSet::new();
        // `race` lines are measurement events dropped below (`Line::Race`); a long session holds
        // tens of thousands of them. Skipping them by prefix before serde avoids deserializing a
        // `MaskEvent` (and the whole `Line` enum with preserve_order) only to throw it away.
        const RACE: &[u8] = br#"{"type":"race""#;
        // `usage` lines only feed the running cost/usage totals (see the `Line::Usage` arm below);
        // a long session holds tens of thousands. Deserializing a small struct instead of the whole
        // `Line` enum (with its `preserve_order` map and every other variant) is much cheaper.
        const USAGE: &[u8] = br#"{"type":"usage""#;
        #[derive(serde::Deserialize)]
        struct UsageLine {
            #[serde(default)]
            tok_ratio: Option<f64>,
            usage: Usage,
            cost_usd: f64,
            #[serde(default)]
            kind: Option<UsageKind>,
            #[serde(default)]
            model: Option<String>,
        }
        // The slow part of resuming a long session is deserializing tens of thousands of lines.
        // Parsing a line is independent of the others, so parse them across the CPU in order, then
        // fold the parsed lines into the running state on this thread (the fold must stay in order:
        // resets, usage totals and the stop line all depend on sequence). `race` and `usage` lines
        // keep their cheap parse (above) inside the parse step; everything else becomes a `Line`.
        enum Parsed {
            Skip,
            Usage(Box<UsageLine>),
            /// A line, and whether its display copy was damaged and left out.
            Line(Box<Line>, bool),
            Bad,
        }
        fn parse_one(b: &[u8]) -> Parsed {
            if b.starts_with(RACE) {
                return Parsed::Skip;
            }
            let text = String::from_utf8_lossy(b);
            let l = text.as_ref();
            if b.starts_with(USAGE) {
                return match serde_json::from_str::<UsageLine>(l) {
                    Ok(u) => Parsed::Usage(Box::new(u)),
                    Err(_) => Parsed::Bad,
                };
            }
            match serde_json::from_str::<Line>(l) {
                Ok(mut line) => {
                    // Inflate on the parsing workers too. The display is a copy for the screen: a damaged one costs
                    // that copy, never the output nor the session.
                    let mut damaged = false;
                    if let Line::ToolOutput { output, display_deflate, .. } = &mut line {
                        if let Some(data) = display_deflate.take() {
                            match recording::inflate_display(&data) {
                                Ok(display) => output.display = display,
                                Err(_) => damaged = true,
                            }
                        }
                    }
                    Parsed::Line(Box::new(line), damaged)
                }
                Err(_) => Parsed::Bad,
            }
        }
        let rest: Vec<_> = lines.collect();
        let threads = std::thread::available_parallelism().map(|n| n.get()).unwrap_or(1);
        let mut parsed = Vec::with_capacity(rest.len());
        if threads <= 1 || rest.len() < 4096 {
            parsed.extend(rest.iter().map(|l| parse_one(l)));
        } else {
            // Display inflation costs vary widely. Distribute small batches dynamically,
            // writing directly into disjoint slots so the fold still sees file order.
            parsed.resize_with(rest.len(), || Parsed::Skip);
            let batches = std::sync::Mutex::new(rest.chunks(256).zip(parsed.chunks_mut(256)));
            std::thread::scope(|scope| {
                for _ in 0..threads.min(rest.len().div_ceil(256)) {
                    scope.spawn(|| loop {
                        let batch = batches.lock().unwrap().next();
                        let Some((lines, slots)) = batch else { break };
                        for (line, slot) in lines.iter().zip(slots) {
                            *slot = parse_one(line);
                        }
                    });
                }
            });
        }
        let open_tail = bytes.last().is_some_and(|b| *b != b'\n');
        let cut_tail = cut_tail_start(&bytes);
        let bad = rest.iter().zip(&parsed).filter(|(line, p)| matches!(p, Parsed::Bad) && kept_unread(line));
        let unread: Vec<Vec<u8>> = bad.map(|(line, _)| line.to_vec()).collect();
        drop(rest);
        let size = bytes.len() as u64;
        drop(bytes);
        skipped += parsed.iter().filter(|p| matches!(p, Parsed::Line(_, true))).count();
        for p in parsed {
            match p {
                Parsed::Skip => {}
                Parsed::Bad => skipped += 1,
                Parsed::Usage(u) => {
                    let UsageLine { tok_ratio, usage: u, cost_usd, kind, model } = *u;
                    if matches!(kind, None | Some(UsageKind::Main))
                        && model.as_ref().is_none_or(|m| *m == meta.model)
                        && u.total_input() > 0
                    {
                        last_main_usage = u;
                        if let Some(r) = tok_ratio.filter(|r| r.is_finite() && *r >= 0.5 && *r <= 3.0) {
                            learned_tok_ratio = Some(r);
                        }
                    }
                    usage += u;
                    cost += cost_usd;
                }
                Parsed::Line(line, _) => match *line {
                    Line::Message { message, ts, looped, .. } => {
                        // the request that carried the stop line took it
                        if stop.as_deref().is_some_and(|l| message.text().starts_with(l)) {
                            stop = None;
                        }
                        since.clear();
                        stamps.push(ts);
                        marks.push(looped);
                        messages.push(message)
                    }
                    Line::Stop { line, .. } => stop = Some(line),
                    Line::ToolOutput { call_id, output, result_chars, .. } => {
                        since.insert(call_id.clone());
                        if result_chars.is_some() {
                            bare.insert(call_id.clone());
                        } else {
                            bare.remove(&call_id);
                        }
                        outputs.insert(call_id, output);
                    }
                    Line::Usage { usage: u, cost_usd, kind, model, tok_ratio, .. } => {
                        if matches!(kind, None | Some(UsageKind::Main))
                            && model.as_ref().is_none_or(|m| *m == meta.model)
                            && u.total_input() > 0
                        {
                            last_main_usage = u;
                            if let Some(r) = tok_ratio.filter(|r| r.is_finite() && *r >= 0.5 && *r <= 3.0) {
                                learned_tok_ratio = Some(r);
                            }
                        }
                        usage += u;
                        cost += cost_usd;
                    }
                    Line::Title { title } => meta.title = title,
                    Line::Model { provider, model } => {
                        meta.provider = provider;
                        meta.model = model;
                        last_main_usage = Usage::default();
                        learned_tok_ratio = None;
                    }
                    Line::Goal { text, state, original, progress, wait } => {
                        goal = text;
                        goal_state = state;
                        goal_original = original;
                        goal_progress = progress.unwrap_or_default();
                        goal_wait = wait;
                    }
                    Line::Prefix(p) => prefix = Some(p),
                    Line::Context(c) => context = Some(c),
                    Line::Projects { slugs, auto_mount_disabled: disabled } => {
                        mounted_projects = slugs;
                        auto_mount_disabled = disabled;
                    }
                    Line::ProjectGoal { binding } => project_goal = Some(binding),
                    Line::Loops { loops: l } => loops = l,
                    // the map belongs to the prefix before it (one written after a rewrite already has the last)
                    Line::PrefixShown { shown } => {
                        if let Some(p) = &mut prefix {
                            p.shown = shown;
                        }
                    }
                    Line::Reset => {
                        // the results this reset drops are the only place the text of those outputs was
                        fill_bare(&mut outputs, std::mem::take(&mut bare), &messages);
                        messages.clear();
                        stamps.clear();
                        marks.clear();
                        stop = None;
                    }
                    Line::Headless => meta.headless = true,
                    // measurement events: not part of the history
                    Line::Race(_) => {}
                    Line::Meta(_) => {} // usage/race are handled before the parse; they never reach here as a `Line`
                },
            }
        }
        fill_bare(&mut outputs, bare, &messages);
        // a call that ends the file has no result yet: an output saved before it is of an older call (some servers
        // use an id again), and must not be taken for its answer
        if let Some(m) = messages.last() {
            for (id, _, _) in m.tool_calls().filter(|(id, _, _)| !since.contains(*id)) {
                outputs.remove(id);
            }
        }
        if is_note_title(&meta.title) {
            meta.title = first_words_title(&messages);
        }
        meta.messages = messages.len();
        let file = OpenOptions::new()
            .append(true)
            .open(path)
            .map_err(|e| anyhow::anyhow!("session file {} cannot be written: {e}", path.display()))?;
        Ok(Session {
            meta,
            path: path.to_path_buf(),
            messages: Arc::new(messages),
            stamps,
            marks,
            outputs,
            usage,
            last_main_usage,
            learned_tok_ratio,
            cost,
            file: Some(file),
            goal,
            goal_state,
            goal_original,
            goal_progress,
            goal_wait,
            prefix,
            context,
            stop,
            mounted_projects,
            auto_mount_disabled,
            project_goal,
            loops,
            locked: false,
            touched: std::time::Instant::now(),
            // a process killed mid-write leaves a last line without its end
            open_tail,
            cut_tail,
            tail_removed: false,
            lost: None,
            closed: false,
            size,
            revision: std::fs::metadata(path).and_then(|m| m.modified()).ok(),
            skipped,
            unread,
            missed_append: false,
            unsaved: false,
            news: None,
            held: std::collections::BTreeSet::new(),
        })
    }

    /// Takes the session for writing now, as a resume does before anything is spent: fails when
    /// another nexo holds it. Reading a session never takes it; its first write does.
    pub fn claim(&mut self) -> anyhow::Result<()> {
        let _transaction = transaction::acquire(&self.path)?;
        self.claim_locked()
    }

    pub(super) fn claim_locked(&mut self) -> anyhow::Result<()> {
        if self.file.is_none() {
            return Ok(());
        }
        if self.closed {
            anyhow::bail!("session {} was closed when the agent stopped: nothing more is saved", self.meta.id);
        }
        if let Some(pid) = &self.lost {
            anyhow::bail!(
                "session {} was taken over by another nexo (pid {pid}): nothing more is saved here; open it again",
                self.meta.id
            );
        }
        // A second handle (including one in this process) must not write an old snapshot,
        // truncate a tail observed during an append, or keep appending to a replaced inode.
        if self.file_changed() {
            self.lost = Some("unknown".into());
            self.locked = false;
            return self.claim_locked();
        }
        let lock = lock_path(&self.path);
        if !self.locked {
            take_lock(&lock)?;
            (self.locked, self.touched) = (true, std::time::Instant::now());
        } else {
            // the lock is still this process's: one that judged it stale may have taken it over
            match std::fs::read_to_string(&lock) {
                Ok(t) if t == stamp() => {
                    if self.touched.elapsed() > LOCK_TOUCH {
                        // a lock in use stays young: only an idle one can be taken over by its age
                        self.touched = std::time::Instant::now();
                        if let Ok(l) = File::options().write(true).open(&lock) {
                            let _ = l.set_modified(std::time::SystemTime::now());
                        }
                    }
                }
                // gone: deleted by hand (taken again), or let go by a nexo that took it over, wrote and
                // ended (lost for good: its lines are in the file, and this memory lacks them)
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                    if self.file_changed() {
                        self.lost = Some("unknown".into());
                        self.locked = false;
                        return self.claim_locked();
                    }
                    take_lock(&lock)?
                }
                Ok(t) => {
                    // lost for good: the lock is not this one's to take again, even once let go
                    self.lost = Some(t.split_whitespace().next().unwrap_or("unknown").to_string());
                    self.locked = false;
                    return self.claim_locked();
                }
                Err(e) => return Err(e.into()),
            }
        }
        if self.open_tail {
            // a cut line is removed only while the file is as it was read: if anybody wrote since, what follows
            // the cut is theirs and the line stays, closed
            let cut = self.cut_tail.take().filter(|_| !self.file_changed());
            if let Some(f) = &mut self.file {
                if cut.is_some_and(|at| f.set_len(at).is_ok()) {
                    // the crash's leftover would be skipped and warned about at every later open
                    self.skipped = self.skipped.saturating_sub(1);
                    self.tail_removed = true;
                } else {
                    // so that the next line starts on a line of its own
                    f.write_all(b"\n")?;
                }
            }
            self.open_tail = false;
            self.mark();
        }
        Ok(())
    }
}

/// Words for a session file that could not be read: a missing one names the session, any other
/// cause is shown as it came. A missing one also says where the ids are listed, the `nexo --resume` case.
pub(super) fn read_error(path: &Path, e: &std::io::Error) -> anyhow::Error {
    if e.kind() == std::io::ErrorKind::NotFound {
        let id = path.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default();
        anyhow::anyhow!("no session {id} at {}; `nexo sessions` lists them", path.display())
    } else {
        anyhow::anyhow!("session file {} cannot be read: {e}", path.display())
    }
}

/// The text of the outputs whose line left it out (see `Line::ToolOutput`), taken from the tool results among
/// `messages`. One whose result is not there (the file ended before it was appended) stays without text: the
/// display is all of it that was saved.
fn fill_bare(
    outputs: &mut BTreeMap<String, ToolOutput>,
    bare: std::collections::BTreeSet<String>,
    messages: &[Message],
) {
    if bare.is_empty() {
        return;
    }
    let texts = result_texts(messages);
    for id in bare {
        if let (Some(out), Some(text)) = (outputs.get_mut(&id), texts.get(id.as_str())) {
            out.content = (*text).to_string();
        }
    }
}

/// Whether a line that could not be read stays when the file is written again: it is whole, and either says what was
/// spent or is of a type this nexo does not know. One of a type it knows goes: the messages, the outputs and the goal
/// are written again from memory, and an old line of them would bring back what was taken out.
fn kept_unread(line: &[u8]) -> bool {
    #[derive(serde::Deserialize)]
    struct Typed {
        r#type: String,
    }
    let typed = std::str::from_utf8(line).ok().and_then(|l| serde_json::from_str::<Typed>(l).ok());
    typed.is_some_and(|Typed { r#type }| {
        // the type alone is asked about: a known one lacks its fields, which is another error
        r#type == "usage"
            || serde_json::from_value::<Line>(serde_json::json!({ "type": r#type }))
                .is_err_and(|e| e.to_string().starts_with("unknown variant"))
    })
}

/// Where the last line of `bytes` starts when it is a line cut by a crash: it has no end and is not even a whole
/// JSON value. A last line that only lacks its end, or that is whole but of a type this nexo does not know (a
/// newer one wrote it), is not cut and is never removed.
fn cut_tail_start(bytes: &[u8]) -> Option<u64> {
    if bytes.last().is_none_or(|b| *b == b'\n') {
        return None;
    }
    let start = bytes.iter().rposition(|b| *b == b'\n').map_or(0, |i| i + 1);
    let tail = String::from_utf8_lossy(&bytes[start..]);
    let tail = tail.trim();
    (!tail.is_empty() && serde_json::from_str::<serde_json::Value>(tail).is_err()).then_some(start as u64)
}
