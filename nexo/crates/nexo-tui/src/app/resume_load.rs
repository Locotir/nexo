//! Replay lifetime tracking; transcript layout is demand-driven, never a loading cover.

use super::App;

#[derive(Debug, Default)]
pub(crate) struct ResumeArm {
    on: bool,
}

pub(crate) struct ResumeLoad;

impl App {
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
