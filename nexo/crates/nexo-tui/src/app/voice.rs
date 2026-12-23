//! Dictation in the interface: `/voice` and its key, Enter and Esc while it records, and the text put in the
//! draft. The work is done in [`crate::voice`], off this thread.

use super::submit::ENTER_AGAIN_WAIT;
use super::*;
use crate::voice::{Said, Stage, Voice};

impl App {
    /// `/voice` and its key: starts a recording, or ends the one under way so that it is written.
    pub fn toggle_voice(&mut self) {
        self.dirty = true;
        match self.voice.as_ref().map(|v| v.stage) {
            None => self.voice = Some(Voice::start(&self.voice_setup, self.now())),
            Some(Stage::Writing) => self.flash("still transcribing · Esc discards it"),
            Some(_) => self.stop_voice(),
        }
    }

    fn stop_voice(&mut self) {
        let now = self.now();
        if let Some(v) = &mut self.voice {
            v.stop(now);
        }
    }

    /// For what covers the status bar (`/diff`, the editor): nothing would say that the microphone is open.
    pub(crate) fn end_recording(&mut self) {
        if self.voice_records() {
            self.stop_voice();
        }
    }

    /// Whether the microphone is taken (or being opened): Enter ends it.
    pub fn voice_records(&self) -> bool {
        self.voice.as_ref().is_some_and(|v| v.stage != Stage::Writing)
    }

    /// Enter with a dictation under way: true when it was for the recording, and the draft is not sent.
    pub fn voice_enter(&mut self) -> bool {
        let Some(v) = &self.voice else { return false };
        // still the Enter that sent `/voice` or ended the recording, held down
        if self.now().saturating_duration_since(v.since) < ENTER_AGAIN_WAIT {
            return true;
        }
        // `/voice` typed with its window closed ends it as a command does, and leaves the box
        if !self.voice_records() || crate::commands::parse(self.input.text().trim()) == Some(Command::Voice) {
            return false;
        }
        self.stop_voice();
        true
    }

    /// Esc: throws away the recording, or the transcription under way. False when there is none.
    pub fn discard_voice(&mut self) -> bool {
        let Some(v) = self.voice.take() else { return false };
        self.flash(if v.stage == Stage::Writing { "transcription discarded" } else { "recording discarded" });
        true
    }

    /// Whether what the worker says is taken now. With a window over the draft it waits: the text is for the
    /// draft, not for the `/` or `@` being typed.
    pub fn voice_heard(&self) -> bool {
        self.voice.is_some() && self.palette.is_none() && self.kept_draft.is_none()
    }

    pub fn voice_said(&mut self, said: Said) {
        self.dirty = true;
        let now = self.now();
        let Some(v) = &mut self.voice else { return };
        let done = match said {
            Said::Recording if v.stage == Stage::Opening => return (v.stage, v.since) = (Stage::Recording, now),
            Said::Writing if v.stage != Stage::Writing => return (v.stage, v.since) = (Stage::Writing, now),
            Said::Recording | Said::Writing => return,
            Said::Done(done) => done,
        };
        self.voice = None;
        match done {
            Ok(text) if text.is_empty() => self.flash_level(Level::Warn, "/voice understood no words"),
            Ok(text) => self.insert_spoken(&text),
            Err(e) => self.on_main(|a| a.notice(Level::Warn, e)),
        }
    }

    /// The words at the cursor, apart from the ones around them. Never sent.
    fn insert_spoken(&mut self, words: &str) {
        let (text, at) = (self.input.text(), self.input.cursor_offset());
        let (before, after) = text.split_at_checked(at).unwrap_or((&text, ""));
        let open = if before.ends_with(|c: char| !c.is_whitespace()) { " " } else { "" };
        let close = if after.starts_with(|c: char| c.is_alphanumeric()) { " " } else { "" };
        self.input.insert_text(&format!("{open}{words}{close}"));
        self.refresh_palette();
    }

    /// The clock of the status bar counts seconds.
    pub(super) fn voice_tick(&mut self) {
        let now = self.now();
        self.dirty |= self.voice.as_mut().is_some_and(|v| v.clock_moved(now));
    }
}
