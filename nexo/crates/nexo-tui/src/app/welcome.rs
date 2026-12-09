//! The banner of an empty transcript and the branch it shows.

use super::*;

impl App {
    fn welcome_block(&self) -> Block {
        Block::Welcome {
            provider: self.provider.clone(),
            model: self.model.clone(),
            cwd: crate::ui::short_path(&self.cwd.to_string_lossy()),
            branch: self.branch.clone(),
            permission_mode: self.permission_mode.as_str().to_string(),
            last: self.last_session(),
        }
    }

    /// The newest session other than this one, as its title and age, for the start screen.
    fn last_session(&self) -> Option<(String, String)> {
        let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).ok()?.as_millis() as i64;
        let row = self
            .opts
            .sessions
            .iter()
            .find(|r| r.updated_ms > 0 && Some(r.id.as_str()) != self.opts.session_id.as_deref())?;
        let secs = (now - row.updated_ms).max(0) as u64 / 1000;
        Some((row.title.clone(), crate::render::blocks::age(secs)))
    }

    /// The banner of an empty transcript.
    pub(super) fn push_welcome(&mut self) {
        if self.blocks.is_empty() {
            let b = self.welcome_block();
            self.blocks.push(b);
            self.cache.push(None);
            self.looks.push(Look::default());
            self.layout_ver = self.layout_ver.wrapping_add(1);
            self.live_scan_from = 0;
            self.dirty = true;
        }
    }

    /// Keeps the banner's facts current while it is shown.
    pub(super) fn refresh_welcome(&mut self) {
        if matches!(self.blocks.first(), Some(Block::Welcome { .. })) {
            self.blocks[0] = self.welcome_block();
            self.invalidate(0);
        }
    }

    pub fn has_welcome(&self) -> bool {
        matches!(self.blocks.first(), Some(Block::Welcome { .. }))
    }

    /// Takes the banner off the top (tests that measure a transcript from its first message).
    #[doc(hidden)]
    pub fn drop_banner(&mut self) {
        if self.has_welcome() {
            self.blocks.remove(0);
            if !self.in_sub() {
                self.history_blocks.retain(|_, block| {
                    if let Some(previous) = block.checked_sub(1) {
                        *block = previous;
                        true
                    } else {
                        false
                    }
                });
            }
            self.tasks.shift(1, false);
            self.read_back = None;
            self.live_reply_from = 0;
            self.cache.remove(0);
            self.looks.remove(0);
            self.layout_ver = self.layout_ver.wrapping_add(1);
            self.last_layout_key = None;
            self.live_scan_from = 0;
            self.selected = self.selected.and_then(|i| i.checked_sub(1));
        }
    }

    /// Nothing said yet: only the banner, and maybe notices under it. The banner itself
    /// stays at the top of the transcript and scrolls away with it.
    pub fn fresh(&self) -> bool {
        self.blocks.iter().all(|b| {
            matches!(b, Block::Welcome { .. } | Block::Notice { .. } | Block::Progress { .. } | Block::Problem { .. })
        })
    }

    fn since_opened(&self) -> u64 {
        self.now().saturating_duration_since(self.opened).as_millis() as u64
    }

    /// How far into the opening (the banner coming in, the mark igniting in the sky) the session is, in ms;
    /// `None` once it is over, with the motion off, and once a key cut it short: the end state.
    pub fn intro_ms(&self) -> Option<u64> {
        let ms = self.since_opened();
        (self.opts.animations && !self.fx.intro_cut && self.has_welcome() && ms < crate::render::blocks::INTRO_MS)
            .then_some(ms)
    }

    /// The banner is still coming in (its intro is drawn on the frame clock, a little past its end so the last
    /// frame drawn is the still banner).
    pub fn intro_running(&self) -> bool {
        self.opts.animations
            && !self.fx.intro_cut
            && self.has_welcome()
            && self.since_opened() <= crate::render::blocks::INTRO_MS + 100
    }

    /// A key while the session opens skips the opening to its end state (and the key does what it does).
    pub fn cut_intro(&mut self) {
        if self.intro_running() {
            self.fx.intro_cut = true;
            self.invalidate(0);
        }
    }

    /// `.git/HEAD` of the nearest repository, re-read every five seconds.
    pub(super) fn read_branch(&mut self) {
        self.branch_read = Some(self.now());
        let b = git_branch(&self.cwd);
        if b != self.branch {
            self.branch = b;
            self.refresh_welcome();
            self.dirty = true;
        }
    }
}
