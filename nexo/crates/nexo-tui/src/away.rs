//! Whether the terminal has the person's focus, what asks for them while it has not (a desktop notification,
//! see `notify`) and the one line that says what happened while they were away.

use std::time::Instant;

use nexo_core::agent::Level;

use crate::App;

/// Away for at least this long, the return gets a summary line.
pub const AWAY_SECS: u64 = 5 * 60;
/// A turn that ran at least this long (seconds) tells the person when it ends, if they are elsewhere.
pub const LONG_TURN_SECS: u64 = 20;

/// Focus of the terminal and the tally of what happened since it was lost.
#[derive(Debug, Default)]
pub struct Focus {
    /// The terminal reported focus at least once.
    pub reported: bool,
    pub lost: bool,
    pub lost_at: Option<Instant>,
    pub turns: u64,
    pub jobs: u64,
    pub failed: u64,
    pub goal_met: bool,
    /// The end of the last turn was sent as a notification.
    pub end_told: bool,
}

impl Focus {
    /// The terminal said the person is elsewhere (one that never reports focus never notifies).
    fn elsewhere(&self) -> bool {
        self.lost
    }
}

impl App {
    /// The terminal gained or lost the focus.
    pub fn focus_changed(&mut self, gained: bool) {
        self.focus.reported = true;
        if !gained {
            if !self.focus.lost {
                let (reported, now) = (self.focus.reported, self.now());
                self.focus = Focus { reported, lost: true, lost_at: Some(now), ..Focus::default() };
            }
            return;
        }
        if self.opts.theme.trim().eq_ignore_ascii_case("auto") {
            let picked = crate::theme::Theme::pick_fresh("auto");
            if picked.name != self.theme.name {
                self.apply_theme(picked);
                self.dirty = true;
            }
        }
        if !self.focus.lost {
            return;
        }
        let secs = self.focus.lost_at.map_or(0, |t| self.now().saturating_duration_since(t).as_secs());
        let f = std::mem::take(&mut self.focus);
        self.focus.reported = true;
        if !self.opts.away_summary || secs < AWAY_SECS {
            return;
        }
        let mut parts = Vec::new();
        if f.turns > 0 {
            parts.push(nexo_core::count(f.turns as usize, "turn"));
        }
        if f.jobs > 0 {
            let mut p = format!("{} ended", nexo_core::count(f.jobs as usize, "job"));
            if f.failed > 0 {
                p.push_str(&format!(" ({} failed)", f.failed));
            }
            parts.push(p);
        }
        if f.goal_met {
            parts.push("goal met".into());
        }
        if parts.is_empty() {
            return;
        }
        let (done, total) = crate::render::blocks::todo_counts(&self.todo);
        if total > 0 {
            parts.push(format!("todo {done}/{total}"));
        }
        let line = format!("While you were away ({}): {}.", crate::notify::away_for(secs), parts.join(", "));
        self.notice(Level::Info, line);
    }

    /// A job ended: counted for the summary while the person is away.
    pub(crate) fn away_job_ended(&mut self, failed: bool) {
        if self.focus.lost {
            self.focus.jobs += 1;
            self.focus.failed += u64::from(failed);
        }
    }

    pub(crate) fn away_turn_ended(&mut self) {
        if self.focus.lost {
            self.focus.turns += 1;
        }
    }

    pub(crate) fn away_goal_met(&mut self) {
        if self.focus.lost {
            self.focus.goal_met = true;
        }
    }

    /// Sends `text` to the person when they are not looking at the terminal and `[ui] notify` is on.
    pub fn notify_away(&mut self, text: &str) {
        if self.opts.notify && self.focus.elsewhere() {
            self.notifier.send(text);
        }
    }

    /// A turn ended after `ms`: a long one tells the person.
    pub(crate) fn notify_turn_end(&mut self, ms: u64, how: Option<&str>) {
        self.focus.end_told = false;
        let Some(how) = how else { return };
        if self.opts.notify_after > 0 && ms >= self.opts.notify_after.max(1) * 1000 {
            let text = format!("Turn {how} {}", crate::notify::took(ms / 1000));
            self.notify_away(&text);
            self.focus.end_told = true;
        }
    }
}
