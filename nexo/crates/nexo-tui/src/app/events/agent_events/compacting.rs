//! The line that says a compaction is running: it turns until the outcome arrives, which takes its place.

use super::*;
use crate::render::blocks::notice::{self, Step};

impl App {
    /// The line of a compaction that still runs.
    fn compacting(&self) -> Option<usize> {
        self.blocks.iter().rposition(|b| matches!(b, Block::Progress { .. }))
    }

    /// Puts a notice where block `i` is.
    fn settle_at(&mut self, i: usize, text: String) {
        self.blocks[i] = Block::Notice { level: Level::Info, text };
        self.invalidate(i);
    }

    /// An info notice that is a step of a compaction. Returns whether it was taken: the start becomes the
    /// running line, and the result (or the word that there was nothing to do) takes that line's place. One
    /// that finds no line to replace is a notice like any other.
    pub(in crate::app) fn compaction_notice(&mut self, text: &str) -> bool {
        let at = match notice::compaction_step(text) {
            Some(Step::Started) => {
                // a line whose compaction never told its end would turn for ever under the new one
                self.stop_compacting();
                let started = Some(self.now());
                self.push(Block::Progress { text: text.to_string(), started });
                return true;
            }
            // the agent's line counts the messages too: it replaces the sizes the event already put there
            Some(Step::Done) => self.compacting().or_else(|| {
                let stub = notice::stub_of(text)?;
                self.blocks.iter().rposition(|b| matches!(b, Block::Notice { text: t, .. } if *t == stub))
            }),
            Some(Step::Nothing) => self.compacting(),
            None => None,
        };
        match at {
            Some(i) => {
                self.settle_at(i, text.to_string());
                true
            }
            None => false,
        }
    }

    /// `AgentEvent::Compacted`: the running line says the result at once, in the sizes the event gives.
    pub(in crate::app) fn compaction_done(&mut self, before_tokens: u32, after_tokens: u32) {
        if let Some(i) = self.compacting() {
            self.settle_at(i, notice::compacted_stub(before_tokens.into(), after_tokens.into()));
        }
    }

    /// A compaction ended with no result (it failed, it was interrupted, or its end was never told): the line
    /// that said it was running says it stopped.
    pub(in crate::app) fn stop_compacting(&mut self) {
        while let Some(i) = self.compacting() {
            self.settle_at(i, notice::COMPACTION_STOPPED.to_string());
        }
    }
}
