use super::*;

impl App {
    pub(super) fn on_ready(
        &mut self,
        session_id: String,
        provider: String,
        model: String,
        cwd: PathBuf,
        permission_mode: PermissionMode,
    ) {
        self.session_id = Some(session_id);
        // nothing chosen yet: the agent runs on a placeholder that the person is never shown
        if !self.nothing_chosen() {
            self.provider = provider;
            self.model = model;
        }
        // a resume can land in another project: `@` must list that project's files, not the old one's
        if self.cwd != cwd {
            self.files = None;
        }
        self.cwd = cwd;
        self.permission_mode = permission_mode;
        self.read_branch();
        self.refresh_welcome();
    }

    pub(super) fn on_history(&mut self, index: usize, message: Message) {
        // the curator answers with a `Context` once the loaded history is counted
        self.context_wait = self.context.is_none();
        // a conversation being loaded: its words are indexed on the frames that follow, not in this burst
        self.words.defer(self.context_wait);
        // Replay blocks use estimated heights until they enter the viewport.
        let t = crate::trace::span("history");
        let before = self.blocks.len();
        let tool = message.content.iter().find_map(|p| match p {
            Part::ToolResult { call_id, .. } => self.tool_index(call_id),
            _ => None,
        });
        self.history(index, message);
        self.replay_remaining = self.replay_remaining.saturating_sub(1);
        if self.replay_remaining == 0 {
            self.preview = None;
        }
        if let Some(block) = tool.or_else(|| (self.blocks.len() > before).then_some(before)) {
            self.history_blocks.insert(index, block);
            if self.opts.group_tools {
                self.ungrouped_history.insert(index);
            }
        }
        drop(t);
        self.note_resume_load();
        if index % 2000 == 1999 || index == 372 {
            crate::trace::totals(&format!("history {}", index + 1));
        }
    }

    pub(super) fn on_history_cleared(&mut self) {
        self.prep = None;
        (self.loop_prep, self.loop_next) = (None, None);
        // a resume that was still loading is over: the history that follows this clear is a replay
        self.resume_load = None;
        self.clear_transcript();
        self.arm_resume_load();
    }

    pub(super) fn on_session_changed(&mut self, session_id: String, title: String) {
        if self.session_id.as_deref() != Some(session_id.as_str()) {
            self.flash(&format!("session: {}", if title.is_empty() { session_id.clone() } else { title.clone() }));
            // the goal of the session left is not the new one's: its log, words and round must not be what the
            // new session's goal is compared with (the agent sends the new one next). A rewind keeps the id.
            self.goal = None;
            self.goal_log = Default::default();
            self.goal_round_said = None;
        }
        self.session_id = Some(session_id);
        self.session_title = title;
    }

    pub(super) fn on_session_deleted(&mut self, id: String, title: String) {
        self.opts.sessions.retain(|r| r.id != id);
        // a list read before the delete may have put the row back into an open picker
        if let Some(Modal::Picker(p)) = &mut self.modal {
            if p.kind == PickKind::Session {
                p.remove(&id);
            }
        }
        let name = if title.is_empty() { id.clone() } else { title };
        self.flash(&format!("deleted {name} · /resume undelete brings it back"));
        self.trashed.push(id);
    }

    pub(super) fn on_session_restored(&mut self, id: String, title: String) {
        self.trashed.retain(|i| *i != id);
        let name = if title.is_empty() { id.clone() } else { title.clone() };
        if !self.opts.sessions.iter().any(|r| r.id == id) {
            // where it ran and how long it is come with the next list read from disk
            self.opts.sessions.insert(0, SessionRow { id, title, ..SessionRow::default() });
        }
        self.flash(&format!("restored {name}"));
    }

    /// The rows of the sessions list. The title leads; the id stays the value, so a filter can still find it.
    pub(in crate::app) fn session_items(&self) -> Vec<PickItem> {
        let open = self.session_id.as_deref();
        self.opts
            .sessions
            .iter()
            .map(|r| PickItem {
                label: crate::palette::session_label(r, open == Some(r.id.as_str())),
                value: r.id.clone(),
                hint: crate::palette::session_row_hint(r),
            })
            .collect()
    }

    /// Opens the sessions picker, or says there is nothing to resume.
    pub(in crate::app) fn open_sessions(&mut self) {
        if self.opts.sessions.is_empty() {
            self.notice(Level::Info, "no earlier sessions");
        } else {
            let items = self.session_items();
            self.modal = Some(Modal::Picker(Picker::new(PickKind::Session, "Sessions", items, None)));
        }
    }

    /// The list read again from disk (`/resume` asked): it replaces what the interface knew, and an open sessions
    /// picker takes the new rows with its filter and its cursor where they were. A session deleted from here a
    /// moment ago may still be in a list read before the delete: it stays out.
    pub(super) fn on_session_list(&mut self, mut sessions: Vec<SessionRow>) {
        sessions.retain(|r| !self.trashed.contains(&r.id));
        self.opts.sessions = sessions;
        let asked = std::mem::take(&mut self.sessions_asked);
        let items = self.session_items();
        if let Some(Modal::Picker(p)) = &mut self.modal {
            if p.kind == PickKind::Session {
                p.replace_items(items);
            }
            return;
        }
        // the picker opens only where nothing else is on show: the read takes a while, and a window the person
        // opened since (a model switch, a permission prompt) keeps the screen
        if asked && self.modal.is_none() {
            self.open_sessions();
        }
    }

    pub(super) fn on_session_tree(&mut self, entries: Vec<(usize, String, String)>) {
        if entries.len() < 2 {
            self.notice(Level::Info, "no forks yet: /fork starts one");
        // a list that comes late never takes the place of a card the agent waits on
        } else if !self.card_open() {
            let here = self.session_id.clone().unwrap_or_default();
            let n = entries.len();
            let items = entries
                .into_iter()
                .map(|(depth, id, title)| {
                    let mark = if id == here { " ◀ here" } else { "" };
                    let branch = if depth == 0 { String::new() } else { format!("{}└ ", "  ".repeat(depth - 1)) };
                    PickItem { label: format!("{branch}{id}{mark}"), value: id, hint: title }
                })
                .collect();
            self.modal =
                Some(Modal::Picker(Picker::new(PickKind::Tree, &format!("Sessions · {n} · Enter jump"), items, None)));
        }
    }

    pub(super) fn on_trash(&mut self, sessions: Vec<(String, String)>) {
        if sessions.is_empty() {
            self.notice(Level::Info, "the trash is empty");
        } else if !self.card_open() {
            let n = sessions.len();
            let items = sessions
                .into_iter()
                .map(|(id, title)| PickItem { label: id.clone(), value: id, hint: title })
                .collect();
            self.modal =
                Some(Modal::Picker(Picker::new(PickKind::Trash, &format!("Trash · {n} · Enter restore"), items, None)));
        }
    }

    pub(super) fn on_memory_shared(&mut self, pending: Vec<(String, String, usize)>) {
        if let Some((_, title, tok)) = pending.iter().find(|p| !self.shared.iter().any(|s| s.0 == p.0)) {
            self.flash(&format!(
                "⊕ {} · {} tok join your next message",
                if title.is_empty() { "memory" } else { title },
                crate::render::blocks::fmt_k(*tok as u64)
            ));
        }
        self.shared = pending;
    }

    pub(super) fn on_queued(&mut self, pending: usize) {
        self.queued = pending;
        self.trim_queue();
    }

    pub(super) fn on_idle(&mut self) {
        if self.prep.take().is_some() {
            self.busy = false;
        }
    }
}
