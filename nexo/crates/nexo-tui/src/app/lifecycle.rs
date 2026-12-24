use super::*;

impl App {
    pub fn new(opts: TuiOptions, commands: CommandTx) -> App {
        let mut app = Self::blank(opts, commands);
        app.custom_commands = crate::custom::load(&app.opts.cwd);
        app.initialize();
        app
    }

    pub(super) fn blank(opts: TuiOptions, commands: CommandTx) -> App {
        let theme = Theme::pick(&opts.theme);
        App {
            theme,
            commands,
            blocks: Vec::new(),
            cache: Vec::new(),
            tasks: TaskRows::default(),
            looks: Vec::new(),
            offsets: Vec::new(),
            total_lines: 0,
            seen_blocks: 0,
            live_reply_from: 0,
            live_reasoning: true,
            layout_ver: 0,
            last_pointer_key: None,
            last_layout_key: None,
            has_opening: false,
            live_scan_from: 0,
            scroll: 0,
            follow: true,
            selected: None,
            reveal: None,
            search: None,
            input: {
                let mut i = Input::new("");
                i.vim = opts.vim.then_some(crate::input::VimMode::Insert);
                i
            },
            words: crate::complete::WordIndex::new(opts.complete_words),
            suggestion: None,
            hint_state: Default::default(),
            palette: None,
            modal: None,
            explore_state: None,
            race_items: Vec::new(),
            race_request: 0,
            history_blocks: Default::default(),
            ungrouped_history: Default::default(),
            diffview: None,
            pending_permissions: VecDeque::new(),
            pending_questions: VecDeque::new(),
            busy: false,
            prep: None,
            loop_prep: None,
            loop_next: None,
            turn_started: None,
            reply_started: None,
            opened: Instant::now(),
            cost_shown: 0.0,
            tok_shown: 0,
            fx: Fx::default(),
            toasts: Default::default(),
            streamed_chars: 0,
            queued: 0,
            queued_msgs: Vec::new(),
            queued_at: None,
            enter_at: None,
            queue_rows: Vec::new(),
            hint_hits: Vec::new(),
            jobs: Vec::new(),
            job_names: Default::default(),
            monitor_ids: Vec::new(),
            monitor_states: Vec::new(),
            monitors: Vec::new(),
            monitor_tails: Vec::new(),
            mcp: Vec::new(),
            peers: Vec::new(),
            mail_polled: None,
            last_key: None,
            nexo_src: nexo_supervise::NexoSource::default(),
            panel: None,
            panel_filter: Default::default(),
            fleet: None,
            fleet_at: None,
            panel_full: false,
            panel_notes: Vec::new(),
            #[cfg(any(unix, test))]
            remote_left: Vec::new(),
            panel_policy: None,
            spinner: 0,
            context_wait: false,
            session_usage: Usage::default(),
            turn_usage: Usage::default(),
            cost: 0.0,
            call_inputs: Vec::new(),
            cache_baseline: None,
            cache_miss_fresh: None,
            cache_watch: Default::default(),
            context: None,
            replay_history_tokens: None,
            replay_remaining: 0,
            preview: None,
            preview_scroll: 0,
            locked: false,
            scan: None,
            provider: opts.provider.clone(),
            model: opts.model.clone(),
            permission_mode: PermissionMode::Ask,
            session_id: opts.session_id.clone(),
            cwd: opts.cwd.clone(),
            should_quit: false,
            trust_answer: None,
            dirty: true,
            force_clear: false,
            moving: false,
            last_ctrl_c: None,
            last_ctrl_d: None,
            last_esc: None,
            esc_interrupted: false,
            status: None,
            status_level: Level::Info,
            status_toasted: false,
            transcript_area: Rect::default(),
            show_reasoning: opts.show_reasoning,
            timestamps: opts.timestamps,
            interpreted: false,
            fold_after: opts.fold_after.max(1),
            keymap: crate::keymap::Keymap::from_config(&opts.keys).0,
            files: None,
            last_width: 80,
            last_height: 24,
            estimated: false,
            near: None,
            #[cfg(test)]
            near_runs: 0,
            wrapped: false,
            swept: None,
            held: None,
            inline_flushed: 0,
            picker_rows: Vec::new(),
            palette_rows: Vec::new(),
            session_title: String::new(),
            trashed: Vec::new(),
            sessions_asked: false,
            shared: Vec::new(),
            mounted_projects: Vec::new(),
            work_runs: Vec::new(),
            work_inbox: Default::default(),
            user_messages: Vec::new(),
            selection: None,
            press: None,
            drag_pos: None,
            changed: Vec::new(),
            show_files: false,
            show_live: false,
            map: Vec::new(),
            request_composition: None,
            map_zones: Vec::new(),
            topic_heads: std::collections::HashMap::new(),
            map_changed: Vec::new(),
            marks: std::collections::HashMap::new(),
            call_tokens: std::collections::HashMap::new(),
            map_at: None,
            curated: Vec::new(),
            live_rows: None,
            relation_quotes: None,
            quote_heat: None,
            curator_meter: None,
            files_area: Rect::default(),
            panel_hint_shown: false,
            editor_area: Rect::default(),
            editor_drag: false,
            editor_top: 0,
            editor_click: None,
            tclick: None,
            press_free: false,
            status_row: 0,
            term_width: 80,
            limits: None,
            effort: None,
            effort_levels: Vec::new(),
            fast: false,
            budget: None,
            last_call_input: 0,
            last_call_cached: 0,
            turn_tally: Default::default(),
            turn_cost_start: 0.0,
            branch: None,
            root: nexo_core::paths::is_root(),
            update_behind: None,
            plan_usage: None,
            quota: crate::quota_refresh::Quota::new(Instant::now()),
            branch_read: None,
            system_prompt: None,
            edit_request: None,
            draft_edit_request: false,
            paste_request: false,
            voice: None,
            voice_setup: crate::voice::Setup::new(crate::globals::voice()),
            custom_commands: Vec::new(),
            command_loader: Box::new(crate::custom::load),
            skills: Vec::new(),
            focus: Default::default(),
            notifier: Box::new(crate::notify::SystemNotifier),
            mouse_on: opts.mouse,
            mouse_request: None,
            theme_before_preview: None,
            pending_stamps: VecDeque::new(),
            unechoed: Vec::new(),
            read_back: None,
            todo: Vec::new(),
            todo_done_live: false,
            todo_area: Rect::default(),
            todo_shown: false,
            old_extension_told: HashSet::new(),
            goal: None,
            goal_round_said: None,
            goal_log: Default::default(),
            goal_waited: false,
            transcript_bar: None,
            modal_bar: None,
            modal_list_first: 0,
            bar_drag: None,
            hover: Hover::Nothing,
            pointer_pos: None,
            scroll_fx: Tween::new(0.0, anim::SCROLL_MS),
            unseen_at: None,
            copy_glow: None,
            pill_in: None,
            unseen_before: 0,
            wished: false,
            pill: Rect::default(),
            status_hits: Vec::new(),
            status_cmd: crate::status_cmd::StatusCommand::new(&opts.status_command, &opts.cwd),
            insights: crate::insights::Scanner::default(),
            doctor: None,
            worktree_job: None,
            turns_ended: 0,
            failed_at: None,
            palette_at: None,
            modal_at: None,
            back: Vec::new(),
            stepped_back_at: None,
            permission_at: None,
            card_keys: Default::default(),
            palette_was: false,
            dialog_size: Default::default(),
            kept_draft: None,
            modal_was: false,
            sub_runs: Vec::new(),
            sub_view: None,
            resume_load: None,
            lazy_history: false,
            resume_arm: resume_load::ResumeArm::default(),
            opts,
        }
    }

    fn initialize(&mut self) {
        let app = self;
        let found = std::mem::take(&mut app.opts.skills);
        app.set_skills(found);
        app.input.set_placeholder_style(app.theme.dim());
        app.read_branch();
        app.push_welcome();
        // a provider that cannot be used yet (no key, no login, no server found): the home asks for a setup
        // (no provider chosen at all is the same: the name stays empty until one is set up; so is one with no model)
        app.locked = app.opts.provider.is_empty()
            || app.opts.model.is_empty()
            || app
                .opts
                .providers
                .iter()
                .find(|(n, _)| *n == app.opts.provider)
                .is_some_and(|(n, c)| !crate::modal::setup::provider_ready(n, c, &[]));
        if app.locked {
            // a local server may answer: that unlocks it
            let own = crate::modal::setup::own_local_servers(&app.opts.providers);
            app.send(AgentCommand::ScanLocal { own });
        }
        for w in crate::keymap::Keymap::from_config(&app.opts.keys.clone()).1 {
            app.flash(&w);
            app.notice(Level::Warn, w);
        }
    }

    /// Forgets the transcript (a resume, a rewind, a new session).
    pub fn clear_transcript(&mut self) {
        self.race_items.clear();
        self.history_blocks.clear();
        self.ungrouped_history.clear();
        self.race_request = self.race_request.wrapping_add(1);
        self.suggestion = None;
        self.words.clear();
        self.blocks.clear();
        self.tasks = TaskRows::default();
        self.cache.clear();
        self.looks.clear();
        self.layout_ver = self.layout_ver.wrapping_add(1);
        self.last_layout_key = None;
        self.has_opening = false;
        self.live_scan_from = 0;
        self.last_call_cached = 0;
        self.last_call_input = 0;
        self.call_inputs.clear();
        self.cache_baseline = None;
        self.cache_miss_fresh = None;
        self.cache_watch.note(cache_break::CacheCause::Rewind);
        self.turn_cost_start = 0.0;
        self.pending_stamps.clear();
        self.unechoed.clear();
        self.read_back = None;
        self.offsets.clear();
        self.total_lines = 0;
        self.seen_blocks = 0;
        self.scroll = 0;
        self.follow = true;
        self.selected = None;
        self.search = None;
        self.selection = None;
        self.press = None;
        self.drag_pos = None;
        self.user_messages.clear();
        self.changed.clear();
        self.todo.clear();
        self.todo_done_live = false;
        self.session_usage = Usage::default();
        self.turn_usage = Usage::default();
        self.cost = 0.0;
        self.context = None;
        self.replay_history_tokens = None;
        self.replay_remaining = 0;
        self.preview = None;
        self.preview_scroll = 0;
        self.fx.curator_delta = Default::default();
        self.context_wait = false;
        self.map.clear();
        self.request_composition = None;
        self.map_zones.clear();
        self.topic_heads.clear();
        self.map_changed.clear();
        self.curated.clear();
        self.live_rows = None;
        self.relation_quotes = None;
        self.quote_heat = None;
        self.curator_meter = None;
        self.marks.clear();
        self.call_tokens.clear();
        self.queued = 0;
        self.queued_msgs.clear();
        self.queued_at = None;
        self.dirty = true;
        self.push_welcome();
    }
}
