//! Replay lifetime tracking; transcript layout is demand-driven, never a loading cover.

use super::{AgentEvent, App};

#[derive(Debug, Default)]
pub(crate) struct ResumeArm {
    on: bool,
}

pub(crate) struct ResumeLoad;

impl App {
    /// Reduce the tail off to the side. It has no mailbox, live command receiver or completion index.
    pub(super) fn prepare_preview(&mut self, events: Vec<AgentEvent>) {
        if self.replay_remaining == 0 || !self.follow {
            return;
        }
        let mut opts = self.opts.clone();
        opts.animations = false;
        opts.complete_words = false;
        let mut tail = App::blank(opts, tokio::sync::mpsc::unbounded_channel().0);
        tail.lazy_history = true;
        for event in events {
            tail.preview_event(event);
        }
        self.preview = Some(Box::new(tail));
    }

    pub(crate) fn showing_preview(&self) -> bool {
        self.preview.is_some()
            && !self.in_sub()
            && self.follow
            && self.selected.is_none()
            && self.search.is_none()
            && self.selection.is_none()
            && self.modal.is_none()
    }

    pub(crate) fn preview_mut(&mut self) -> Option<&mut App> {
        if !self.showing_preview() {
            return None;
        }
        self.preview.as_deref_mut()
    }

    pub(super) fn note_resume_load(&mut self) {
        if self.resume_arm.on || self.resume_load.is_some() {
            self.resume_arm.on = false;
            self.resume_load = Some(ResumeLoad);
            self.lazy_history = true;
            self.estimated = true;
            self.last_layout_key = None;
            self.dirty = true;
        }
    }

    pub(super) fn arm_resume_load(&mut self) {
        self.resume_arm.on = true;
        self.lazy_history = false;
    }

    pub(super) fn finish_resume_load(&mut self) {
        self.resume_arm.on = false;
        self.resume_load = None;
        self.dirty = true;
    }

    pub(super) fn cancel_resume_load(&mut self) {
        self.finish_resume_load();
        self.context_wait = false;
        self.words.defer(false);
        self.send(nexo_core::agent::AgentCommand::Interrupt);
        self.esc_interrupted = true;
        self.flash("resume stopped");
    }
}
