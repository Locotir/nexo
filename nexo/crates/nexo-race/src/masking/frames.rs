//! Zone 0 Pinned Ledger, Task Frame Stack, and Nemori subtopic boundary detector for RACE.
//!
//! Externalizes control state into typed, schema-validated Rust structures (never rewritten in
//! free-form prose by an LLM), eliminating the Compaction Cliff (~96%+ literal rule retention across
//! 5+ compactions), multi-task bleed/interleaving drift, and dead-end retry amnesia.

use std::sync::LazyLock;

use regex::Regex;
use serde::{Deserialize, Serialize};

use crate::facts::keys;
use crate::json::est_str;
use crate::sorted::FxHashSet;

use super::state::{clip_chars, normalize_path};

const MAX_PINNED_ENTRIES: usize = 64;
const MAX_DEAD_ENDS: usize = 24;
const MAX_FRAMES: usize = 32;
/// Nemori boundary confidence threshold (`sigma_boundary`).
const BOUNDARY_SIGMA: f64 = 0.65;
/// Nemori episode size cap (`beta_max` turns before forcing a clean subtopic seal).
const BETA_MAX_TURNS: usize = 12;

static NEGATIVE_RULE_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r"(?i)\b(?:never|must not|do not|don['’]?t|hard rule|forbid|prohibit|always|nunca|jam[aá]s|no edites?|no toques?|no borres?|no uses?|prohibido|siempre|obligatorio)\b",
    )
    .unwrap()
});

static TOPIC_SWITCH_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r"(?i)\b(?:now switch to|switch to|next chapter|new chapter|new task|move on to|moving on to|next topic|chapter\s+\d+|cap[ií]tulo\s+\d+|ahora pasa a|siguiente tema|siguiente cap[ií]tulo|cambia a|pasemos a|otra tarea)\b",
    )
    .unwrap()
});

static TASK_SUSPEND_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)\b(?:meanwhile|pause|hold off|put .* on hold|mientras tanto|pausa|dejemos en pausa)\b").unwrap()
});

static TASK_RETURN_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)\b(?:back to|return to|resume|volvamos a|retoma|retomemos|de vuelta a)\b").unwrap()
});

/// One pinned obligation / negative rule anchored in Zone 0 (`m_i = <id, g, c, omega, P>`).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PinnedRule {
    pub id: usize,
    pub text: String,
    pub msg: usize,
    pub turn: usize,
    pub is_negative: bool,
    pub carried: bool,
}

/// A ruled-out command or approach recorded deterministically so compaction never re-triggers it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct DeadEndEntry {
    pub signature: String,
    pub reason: String,
    pub attempts: usize,
    pub last_msg: usize,
    pub last_turn: usize,
    pub resolved: bool,
}

/// Zone 0 immutable obligation & negative-memory registry, untouchable by compactor prose.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct PinnedLedger {
    pub goal: Option<String>,
    pub rules: Vec<PinnedRule>,
    pub dead_ends: Vec<DeadEndEntry>,
    next_id: usize,
}

impl PinnedLedger {
    /// Extract literal user constraints/obligations from a user message.
    pub fn ingest_user_text(&mut self, msg: usize, turn: usize, text: &str) {
        if msg == 0 && self.goal.is_none() {
            if let Some(first) = text.lines().map(str::trim).find(|l| l.len() >= 6) {
                self.goal = Some(clip_chars(first, 180));
            }
        }
        let mut added = 0usize;
        for raw in text.lines().take(40) {
            if added >= 6 {
                break;
            }
            let line = raw.trim();
            if line.len() < 8 || line.len() > 240 || !NEGATIVE_RULE_RE.is_match(line) {
                continue;
            }
            let clipped = clip_chars(line, 180);
            if self.rules.iter().any(|r| r.text.eq_ignore_ascii_case(&clipped)) {
                continue;
            }
            let is_negative = {
                let low = clipped.to_ascii_lowercase();
                low.contains("never")
                    || low.contains("must not")
                    || low.contains("do not")
                    || low.contains("don't")
                    || low.contains("nunca")
                    || low.contains("no edit")
                    || low.contains("no borre")
                    || low.contains("no toque")
                    || low.contains("no use")
                    || low.contains("forbid")
                    || low.contains("prohib")
            };
            self.next_id += 1;
            self.rules.push(PinnedRule { id: self.next_id, text: clipped, msg, turn, is_negative, carried: false });
            added += 1;
            if self.rules.len() > MAX_PINNED_ENTRIES {
                // Prefer retaining negative safety rules over general reminders when bounded.
                if let Some(pos) = self.rules.iter().position(|r| !r.is_negative) {
                    self.rules.remove(pos);
                } else {
                    self.rules.remove(0);
                }
            }
        }
    }

    /// Record a repeated failure (`attempts >= 2`) as a negative-memory dead end.
    pub fn record_dead_end(&mut self, signature: &str, reason: &str, attempts: usize, msg: usize, turn: usize) {
        if attempts < 2 || signature.trim().is_empty() {
            return;
        }
        if let Some(e) = self.dead_ends.iter_mut().find(|d| d.signature == signature) {
            e.attempts = e.attempts.max(attempts);
            e.last_msg = msg;
            e.last_turn = turn;
            e.resolved = false;
            if !reason.is_empty() {
                e.reason = clip_chars(reason, 120);
            }
            return;
        }
        self.dead_ends.push(DeadEndEntry {
            signature: signature.to_string(),
            reason: clip_chars(reason, 120),
            attempts,
            last_msg: msg,
            last_turn: turn,
            resolved: false,
        });
        if self.dead_ends.len() > MAX_DEAD_ENDS {
            self.dead_ends.remove(0);
        }
    }

    /// Mark a previously recorded dead end as resolved when the signature succeeds cleanly.
    pub fn resolve_dead_end(&mut self, signature: &str) {
        for d in &mut self.dead_ends {
            if d.signature == signature {
                d.resolved = true;
            }
        }
    }

    /// Carry ALL active rules, goal, and unresolved dead ends verbatim across compaction.
    pub fn carried_clone(&self) -> Self {
        let mut out = Self {
            goal: self.goal.clone(),
            rules: self.rules.iter().map(|r| PinnedRule { carried: true, ..r.clone() }).collect(),
            dead_ends: self.dead_ends.iter().filter(|d| !d.resolved).cloned().collect(),
            next_id: self.next_id,
        };
        out.rules.truncate(MAX_PINNED_ENTRIES);
        out
    }

    /// Render the Zone 0 Pinned Ledger block within `budget_tokens` (typically 250–450 tokens).
    pub fn render_zone0(&self, budget_tokens: i64) -> Option<String> {
        if budget_tokens < 40 {
            return None;
        }
        let active_dead: Vec<&DeadEndEntry> = self.dead_ends.iter().filter(|d| !d.resolved).collect();
        if self.rules.is_empty() && active_dead.is_empty() {
            return None;
        }
        let mut lines = Vec::new();
        let mut used = 16i64;
        if let Some(g) = &self.goal {
            let line = format!("Goal: {g}");
            let cost = est_str(&line) + 2;
            if used + cost <= budget_tokens {
                used += cost;
                lines.push(line);
            }
        }
        // Negative safety rules first, then general standing obligations.
        let mut ordered: Vec<&PinnedRule> = self.rules.iter().collect();
        ordered.sort_by(|a, b| b.is_negative.cmp(&a.is_negative).then(a.id.cmp(&b.id)));
        for r in ordered {
            let tag = if r.is_negative { "RULE" } else { "OBLIGATION" };
            let line = format!("- [{tag} #{}] {}", r.id, r.text);
            let cost = est_str(&line) + 2;
            if used + cost > budget_tokens {
                continue;
            }
            used += cost;
            lines.push(line);
        }
        for d in active_dead.into_iter().take(6) {
            let line = format!("- [DEAD_END ×{}] {}: {}", d.attempts, d.signature, d.reason);
            let cost = est_str(&line) + 2;
            if used + cost > budget_tokens {
                break;
            }
            used += cost;
            lines.push(line);
        }
        if lines.is_empty() {
            None
        } else {
            Some(format!(
                "Pinned session rules & dead ends (Zone 0, immutable across compaction):\n{}",
                lines.join("\n")
            ))
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum FrameStatus {
    Active,
    Suspended,
    Closed,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct TaskFrame {
    pub id: usize,
    pub label: String,
    pub objective: String,
    pub active_files: Vec<String>,
    pub keys: Vec<u64>,
    pub start_msg: usize,
    pub last_msg: usize,
    pub opened_turn: usize,
    pub last_active_turn: usize,
    pub episode_ids: Vec<usize>,
    pub status: FrameStatus,
}

/// Outcome of the Nemori boundary detector on a new user turn.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum BoundaryAction {
    Continue,
    SwitchToExisting { prev_frame: usize, resumed_frame: usize },
    CloseAndOpen { closed_frame: usize, new_frame: usize },
    SuspendAndOpen { suspended_frame: usize, new_frame: usize },
}

/// Multi-task frame stack tracking active, suspended, and closed subtopics/tasks.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct TaskFrameStack {
    pub frames: Vec<TaskFrame>,
    pub active_id: Option<usize>,
    /// Turns belonging to explicitly closed subtopics (eligible for clean distraction discharge).
    pub closed_turns: FxHashSet<usize>,
}

fn topic_label_from(text: &str, turn: usize) -> String {
    let first = text.lines().map(str::trim).find(|l| !l.is_empty()).unwrap_or("");
    if first.is_empty() {
        return format!("topic-{turn}");
    }
    // Extract salient topic noun using pure ASCII folded string (avoids UTF-8 slice hazards on
    // accented cues) with specific topic prepositions checked before generic chapter markers.
    let low = super::super::assoc_graph::fold_ascii(first);
    for cue in [
        "sobre el ",
        "sobre la ",
        "about the ",
        "switch to ",
        "cambia a ",
        "pasemos a ",
        "capitulo ",
        "chapter ",
        "task ",
    ] {
        if let Some(pos) = low.find(cue) {
            let tail = low[pos + cue.len()..].trim();
            let short: String = tail
                .split_whitespace()
                .take(3)
                .map(|w| w.trim_matches(|c: char| !c.is_alphanumeric() && c != '_' && c != '-'))
                .filter(|w| !w.is_empty())
                .collect::<Vec<_>>()
                .join(" ");
            if !short.is_empty() {
                return clip_chars(&short, 40);
            }
        }
    }
    clip_chars(first, 40)
}

fn jaccard_overlap(a: &[u64], b: &[u64]) -> f64 {
    if a.is_empty() || b.is_empty() {
        return 0.0;
    }
    let set_a: FxHashSet<u64> = a.iter().copied().collect();
    let set_b: FxHashSet<u64> = b.iter().copied().collect();
    let inter = set_a.intersection(&set_b).count();
    let union = set_a.len() + set_b.len() - inter;
    if union == 0 {
        0.0
    } else {
        inter as f64 / union as f64
    }
}

impl TaskFrameStack {
    #[cfg(test)]
    pub fn active(&self) -> Option<&TaskFrame> {
        self.active_id.and_then(|id| self.frames.get(id))
    }

    pub fn active_mut(&mut self) -> Option<&mut TaskFrame> {
        self.active_id.and_then(|id| self.frames.get_mut(id))
    }

    pub fn record_file(&mut self, path: &str, msg: usize, turn: usize) {
        let norm = normalize_path(path);
        if norm.is_empty() {
            return;
        }
        if let Some(f) = self.active_mut() {
            if !f.active_files.contains(&norm) && f.active_files.len() < 32 {
                f.active_files.push(norm);
            }
            f.last_msg = f.last_msg.max(msg);
            f.last_active_turn = f.last_active_turn.max(turn);
        }
    }

    pub fn record_msg(&mut self, msg: usize, turn: usize) {
        if let Some(f) = self.active_mut() {
            f.last_msg = f.last_msg.max(msg);
            f.last_active_turn = f.last_active_turn.max(turn);
        }
    }

    pub fn attach_episode(&mut self, frame_id: usize, ep_id: usize) {
        if let Some(f) = self.frames.get_mut(frame_id) {
            if !f.episode_ids.contains(&ep_id) {
                f.episode_ids.push(ep_id);
            }
        }
    }

    /// Observe a new user prompt and evaluate the Nemori boundary rule:
    /// `T = (b_boundary && c_boundary > sigma_boundary) || (|M| >= beta_max)`.
    pub fn observe_user_turn(&mut self, msg: usize, turn: usize, text: &str) -> BoundaryAction {
        let mut turn_keys = Vec::new();
        for line in text.lines().take(24) {
            let mut lks = Vec::new();
            keys(line, &mut lks);
            turn_keys.extend(lks);
        }
        turn_keys.sort_unstable();
        turn_keys.dedup();

        if self.frames.is_empty() {
            let id = self.push_frame(topic_label_from(text, turn), clip_chars(text, 140), turn_keys, msg, turn);
            self.active_id = Some(id);
            return BoundaryAction::Continue;
        }

        let cur_id = self.active_id.unwrap_or(0);
        let cur_overlap = jaccard_overlap(&self.frames[cur_id].keys, &turn_keys);
        let turns_in_frame = turn.saturating_sub(self.frames[cur_id].opened_turn);

        // 1. Check explicit return to a previously suspended frame ("back to Task A").
        if TASK_RETURN_RE.is_match(text) {
            let best_suspended = self
                .frames
                .iter()
                .filter(|f| f.id != cur_id && f.status == FrameStatus::Suspended)
                .map(|f| (jaccard_overlap(&f.keys, &turn_keys), f.id))
                .max_by(|a, b| a.0.total_cmp(&b.0));
            if let Some((ov, target_id)) = best_suspended {
                if ov >= 0.08 {
                    self.frames[cur_id].status = FrameStatus::Suspended;
                    self.frames[target_id].status = FrameStatus::Active;
                    self.frames[target_id].last_msg = msg;
                    self.frames[target_id].last_active_turn = turn;
                    self.active_id = Some(target_id);
                    return BoundaryAction::SwitchToExisting { prev_frame: cur_id, resumed_frame: target_id };
                }
            }
        }

        // 2. Compute Nemori boundary signal & confidence score `c_boundary`.
        let explicit_switch = TOPIC_SWITCH_RE.is_match(text);
        let explicit_suspend = TASK_SUSPEND_RE.is_match(text);
        let b_boundary =
            explicit_switch || explicit_suspend || (cur_overlap < 0.05 && turn_keys.len() >= 4 && turns_in_frame >= 2);
        let mut c_boundary = 0.0f64;
        if explicit_switch || explicit_suspend {
            c_boundary += 0.70;
        }
        if cur_overlap < 0.05 && turn_keys.len() >= 3 {
            c_boundary += 0.35;
        } else if cur_overlap < 0.15 {
            c_boundary += 0.15;
        }
        let size_exceeded = turns_in_frame >= BETA_MAX_TURNS && cur_overlap < 0.25;
        let triggered = (b_boundary && c_boundary > BOUNDARY_SIGMA) || size_exceeded;

        if !triggered {
            let f = &mut self.frames[cur_id];
            f.last_msg = msg;
            f.last_active_turn = turn;
            if f.keys.len() < 128 {
                f.keys.extend_from_slice(&turn_keys);
                f.keys.sort_unstable();
                f.keys.dedup();
            }
            return BoundaryAction::Continue;
        }

        if explicit_suspend {
            self.frames[cur_id].status = FrameStatus::Suspended;
            let new_id = self.push_frame(topic_label_from(text, turn), clip_chars(text, 140), turn_keys, msg, turn);
            self.active_id = Some(new_id);
            return BoundaryAction::SuspendAndOpen { suspended_frame: cur_id, new_frame: new_id };
        }

        // Close previous subtopic cleanly and open new frame.
        // Only explicit topic switches mark turns as `closed_turns` for accelerated discharge;
        // automatic `BETA_MAX_TURNS` seals index episodes without prematurely lowering reuse priors
        // on continuous single-topic sessions.
        self.frames[cur_id].status = FrameStatus::Closed;
        if explicit_switch {
            let lo_t = self.frames[cur_id].opened_turn;
            let hi_t = self.frames[cur_id].last_active_turn;
            for t in lo_t..=hi_t {
                self.closed_turns.insert(t);
            }
        }
        let new_id = self.push_frame(topic_label_from(text, turn), clip_chars(text, 140), turn_keys, msg, turn);
        self.active_id = Some(new_id);
        BoundaryAction::CloseAndOpen { closed_frame: cur_id, new_frame: new_id }
    }

    /// Explicitly close the active subtopic (returns the closed frame id).
    pub fn close_active(&mut self, next_label: Option<&str>, msg: usize, turn: usize) -> Option<usize> {
        let cur_id = self.active_id?;
        self.frames[cur_id].status = FrameStatus::Closed;
        let lo_t = self.frames[cur_id].opened_turn;
        let hi_t = self.frames[cur_id].last_active_turn;
        for t in lo_t..=hi_t {
            self.closed_turns.insert(t);
        }
        if let Some(lbl) = next_label {
            let new_id = self.push_frame(lbl.to_string(), lbl.to_string(), Vec::new(), msg, turn);
            self.active_id = Some(new_id);
        } else {
            self.active_id = None;
        }
        Some(cur_id)
    }

    fn push_frame(&mut self, label: String, objective: String, keys: Vec<u64>, msg: usize, turn: usize) -> usize {
        let id = self.frames.len();
        self.frames.push(TaskFrame {
            id,
            label,
            objective,
            active_files: Vec::new(),
            keys,
            start_msg: msg,
            last_msg: msg,
            opened_turn: turn,
            last_active_turn: turn,
            episode_ids: Vec::new(),
            status: FrameStatus::Active,
        });
        if self.frames.len() > MAX_FRAMES {
            // Keep vector indices stable as frame IDs by only clearing keys of oldest closed frames.
            let drop_n = self.frames.len() - MAX_FRAMES;
            for f in self.frames.iter_mut().take(drop_n) {
                if f.status == FrameStatus::Closed {
                    f.keys.clear();
                }
            }
        }
        id
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pinned_ledger_survives_five_compactions_with_100pct_negative_rule_retention() {
        let mut ledger = PinnedLedger::default();
        ledger.ingest_user_text(0, 0, "Audit the payment module.\nHard rule: never edit tests/report.rs.\nNever delete customer emails without confirmation.");
        ledger.record_dead_end("bash: cargo test --release", "linker out of memory", 2, 5, 1);

        let mut carried = ledger;
        for _ in 0..5 {
            carried = carried.carried_clone();
        }
        let rendered = carried.render_zone0(400).expect("zone0 block present");
        assert!(rendered.contains("never edit tests/report.rs"), "{rendered}");
        assert!(rendered.contains("Never delete customer emails"), "{rendered}");
        assert!(rendered.contains("DEAD_END"), "{rendered}");
    }

    #[test]
    fn task_frame_stack_handles_subtopic_closure_and_suspend_resume() {
        let mut stack = TaskFrameStack::default();
        assert_eq!(
            stack.observe_user_turn(0, 0, "Chapter 1: write about the apple tree (manzano)."),
            BoundaryAction::Continue
        );
        stack.record_file("book/manzano.md", 2, 0);

        let act =
            stack.observe_user_turn(4, 1, "Next chapter: now switch to the birch tree (abedul) and its white bark.");
        assert!(matches!(act, BoundaryAction::CloseAndOpen { closed_frame: 0, new_frame: 1 }), "{act:?}");
        assert!(stack.closed_turns.contains(&0));

        let sus = stack.observe_user_turn(8, 2, "Meanwhile pause this and check the SQL ledger invoice migration.");
        assert!(matches!(sus, BoundaryAction::SuspendAndOpen { suspended_frame: 1, new_frame: 2 }), "{sus:?}");

        let ret = stack.observe_user_turn(12, 3, "Back to the birch tree abedul white bark chapter.");
        assert!(matches!(ret, BoundaryAction::SwitchToExisting { prev_frame: 2, resumed_frame: 1 }), "{ret:?}");
        assert_eq!(stack.active().unwrap().id, 1);
    }
}
