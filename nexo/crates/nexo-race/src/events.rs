//! What RACE masked and what the model took back, as the session record keeps it (`{"type":"race",...}` lines,
//! see docs/race.md). Counts and ids only, never text: the lines are never sent to the model.

use std::collections::{BTreeMap, BTreeSet};

use serde::{Deserialize, Serialize};

/// One event. `ev` is `mask` (an output was replaced by its stub) or `recall` (the model asked for a masked
/// output). `msg` is the 0-based index of the message that held the output (`m00042` is index 41).
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct MaskEvent {
    pub ev: String,
    pub msg: usize,
    /// Recall only: the index of the message that carries the recall's answer.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub at: Option<usize>,
    /// The kind of tool: `read`, `write`, `exec`, `search` or `other`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tool: Option<String>,
    /// Mask only: tokens of the output before and of its stub.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub orig: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stub: Option<i64>,
    /// Views the curator had built when it happened (restarts from 0 when the curator is rebuilt).
    #[serde(default)]
    pub round: u64,
    /// Recall only: the line range asked for (absent: the whole output) and the tokens of the answer.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub from: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub to: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tokens: Option<i64>,
    /// Recall only: rounds between the mask and the recall.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub since: Option<u64>,
}

/// The sums of the events of one session (or of several, added together).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct EventStats {
    pub masks: u64,
    pub recalls: u64,
    pub orig_tokens: i64,
    pub stub_tokens: i64,
    pub recalled_tokens: i64,
    pub rounds_since: u64,
    /// Per kind of tool: (masks, recalls).
    pub by_tool: BTreeMap<String, (u64, u64)>,
}

impl EventStats {
    pub fn add(&mut self, e: &MaskEvent) {
        let tool = e.tool.clone().unwrap_or_else(|| "other".to_string());
        let slot = self.by_tool.entry(tool).or_insert((0, 0));
        if e.ev == "mask" {
            self.masks += 1;
            self.orig_tokens += e.orig.unwrap_or(0);
            self.stub_tokens += e.stub.unwrap_or(0);
            slot.0 += 1;
        } else if e.ev == "recall" {
            self.recalls += 1;
            self.recalled_tokens += e.tokens.unwrap_or(0);
            self.rounds_since += e.since.unwrap_or(0);
            slot.1 += 1;
        }
    }

    /// Tokens the masks took out of the history.
    pub fn saved_tokens(&self) -> i64 {
        self.orig_tokens - self.stub_tokens
    }

    /// Recalls per 1000 tokens masked (of the originals).
    pub fn recalls_per_1k_masked(&self) -> f64 {
        if self.orig_tokens <= 0 {
            0.0
        } else {
            self.recalls as f64 * 1000.0 / self.orig_tokens as f64
        }
    }

    /// Mean rounds between a mask and the recall of it.
    pub fn mean_rounds_to_recall(&self) -> f64 {
        if self.recalls == 0 {
            0.0
        } else {
            self.rounds_since as f64 / self.recalls as f64
        }
    }
}

/// The events of a session file's text. Only lines that start `{"type":"race"` are looked at, and a line that
/// does not parse is skipped. A mask of the same message, or a recall at the same message, counts once (a
/// rebuilt curator can say it again).
pub fn read_events(text: &str) -> EventStats {
    let mut stats = EventStats::default();
    let mut seen: BTreeSet<(bool, usize, usize)> = BTreeSet::new();
    for line in text.lines() {
        let line = line.trim();
        if !line.starts_with(r#"{"type":"race""#) {
            continue;
        }
        let Ok(e) = serde_json::from_str::<MaskEvent>(line) else { continue };
        if seen.insert((e.ev == "mask", e.msg, e.at.unwrap_or(usize::MAX))) {
            stats.add(&e);
        }
    }
    stats
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_reader_sums_masks_and_recalls_and_skips_other_lines() {
        let text = concat!(
            "{\"type\":\"meta\",\"id\":\"x\"}\n",
            "{\"type\":\"race\",\"ev\":\"mask\",\"msg\":2,\"tool\":\"read\",\"orig\":1000,\"stub\":60,\"round\":3}\n",
            "{\"type\":\"race\",\"ev\":\"mask\",\"msg\":2,\"tool\":\"read\",\"orig\":1000,\"stub\":60,\"round\":3}\n",
            "{\"type\":\"race\",\"ev\":\"recall\",\"msg\":2,\"at\":9,\"tool\":\"read\",\"round\":7,\"tokens\":400,\"since\":4}\n",
            "{\"type\":\"race\",\"ev\":\"mask\",\"msg\":\n",
        );
        let s = read_events(text);
        assert_eq!((s.masks, s.recalls), (1, 1));
        assert_eq!(s.saved_tokens(), 940);
        assert_eq!(s.recalled_tokens, 400);
        assert_eq!(s.mean_rounds_to_recall(), 4.0);
        assert_eq!(s.by_tool["read"], (1, 1));
    }

    #[test]
    fn an_event_round_trips_without_empty_fields() {
        let e = MaskEvent { ev: "mask".into(), msg: 1, orig: Some(10), stub: Some(2), ..Default::default() };
        let s = serde_json::to_string(&e).unwrap();
        assert!(!s.contains("tokens") && !s.contains("since"), "{s}");
        assert_eq!(serde_json::from_str::<MaskEvent>(&s).unwrap(), e);
    }
}
