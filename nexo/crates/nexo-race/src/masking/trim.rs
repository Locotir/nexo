//! On-demand RACE trimming (`/compact` without LLM summarisation):
//! - `CurrentTopic`: sheds off-topic earlier turns and dead/non-topic tool outputs while keeping
//!   `m0`, the current topic's turns, latest intact reads of active topic files, unresolved
//!   failures, and every rule/fact in the ledger (all hidden/masked messages stay recallable).
//! - `TargetTokens(n)` / `DropTokens(n)`: one-shot forced trim down to `n` tokens (or removing `n`
//!   tokens) ordered from lowest to highest value, without imposing a permanent small window.

use super::planner::{MaskRule, MaskStub, MIN_MASK_SAVING};
use super::state::{normalize_path, ReadStatus};
use super::*;
use crate::facts::key;

/// What an explicit user-triggered RACE trim aims to keep or reach.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TrimGoal {
    /// Keep only material relevant to the current topic (plus `m0` and active rules).
    CurrentTopic,
    /// Hide earlier turns even when they share the latest request’s topic.
    NewTopic,
    /// Trim the view down to at most `tokens` estimated tokens (one-shot).
    TargetTokens(u64),
    /// Trim at least `tokens` estimated tokens off the current view (one-shot).
    DropTokens(u64),
}

/// What an explicit RACE trim actually changed.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct TrimReport {
    pub before_tokens: u64,
    pub after_tokens: u64,
    pub masked_outputs: usize,
    pub hidden_messages: usize,
    pub hidden_rule_requests: usize,
    /// True when an explicit token target could not be reached without violating invariants
    /// (`m0`, latest human ask, current-turn media, or tool call/result pairing).
    pub hit_floor: bool,
}

/// Cap contiguous kept turns in `CurrentTopic` mode so a long single-repo session still drops
/// stale turns from far earlier in the conversation.
const MAX_TOPIC_KEEP_TURNS: usize = 4;

/// How many newest unmasked outputs in the current turn stay whole under `CurrentTopic`.
const KEEP_CURRENT_TURN_RESULTS: usize = 4;

/// Maximum lines per message scanned when extracting topic keywords.
const TOPIC_SCAN_LINES: usize = 48;

/// Posting-list ceiling for a key to count as a selective topic link across turns.
const RARE_TOPIC_DF: usize = 12;

fn extract_msg_keys(m: &Value, out: &mut FxHashSet<u64>) {
    let role = get_str(m, "role");
    let mut scan = |text: &str| {
        for line in text.lines().take(TOPIC_SCAN_LINES) {
            for word in crate::distinctive_words(line) {
                out.insert(key(&word));
            }
        }
    };
    let Some(content) = m.get("content") else { return };
    if let Some(s) = content.as_str() {
        if role == "user" {
            if is_person(m) {
                scan(person_words(s));
            }
        } else if role == "assistant" {
            scan(s);
        }
        return;
    }
    if let Some(arr) = content.as_array() {
        for b in arr {
            match (role, get_str(b, "type")) {
                ("user", "text") if is_person(m) => {
                    if let Some(t) = b.get("text").and_then(Value::as_str) {
                        scan(person_words(t));
                    }
                }
                ("assistant", "text") => {
                    if let Some(t) = b.get("text").and_then(Value::as_str) {
                        scan(t);
                    }
                }
                _ => {}
            }
        }
    }
}

fn format_trim_stub(meta: &ToolResultMeta, reason: &str, has_recall: bool, rule: MaskRule, round: u64) -> MaskStub {
    let target = meta.path.as_deref().map(|p| format!("{} {}", meta.tool, p)).unwrap_or_else(|| meta.tool.clone());
    let recall_hint = if has_recall { format!("; recall m{:05}", meta.msg + 1) } else { String::new() };
    let what = meta.shell.as_ref().map(super::stub::ShellFail::describe).unwrap_or_default();
    let peek = meta.preview.as_ref().map(super::stub::Preview::describe).unwrap_or_default();
    let sym = if matches!(rule, MaskRule::Old | MaskRule::Forced | MaskRule::Cold) {
        meta.symbolic.as_ref().map(super::stub::SymbolicFacts::describe).unwrap_or_default()
    } else {
        String::new()
    };
    let text = format!(
        "[curator] m{:05} ({target}{}, ~{}t, {reason}{what}{peek}{sym}{recall_hint})",
        meta.msg + 1,
        meta.shell.as_ref().and_then(|f| f.exit).map(|c| format!(", exit {c}")).unwrap_or_default(),
        meta.raw_tokens
    );
    let tokens = est_str(&text) + 4;
    let saved_tokens = (meta.raw_tokens - tokens).max(0);
    MaskStub { text, tokens, rule, round, saved_tokens }
}

struct TopicScope {
    current_turn: usize,
    topic_start_turn: usize,
    topic_start_msg: usize,
    topic_files: FxHashSet<String>,
}

impl MaskingEngine {
    fn current_plan_sizes(&self, msgs: &[Value]) -> Vec<i64> {
        let use_host_overhead = self.extra_msg_tokens.len() == msgs.len();
        let turn_from = (0..msgs.len()).rev().find(|&i| is_person(&msgs[i])).map_or(0, |i| i + 1);
        let mut sizes = self.base_msg_sizes.clone();
        if sizes.len() < msgs.len() {
            sizes.resize(msgs.len(), 0);
        }
        for (mi, m) in msgs.iter().enumerate() {
            let slot = &mut sizes[mi];
            let op = if use_host_overhead {
                self.extra_msg_tokens[mi].max(0)
            } else if mi >= turn_from {
                crate::json::opaque_tokens(m)
            } else {
                0
            };
            if op > 0 {
                *slot = slot.saturating_add(op);
            }
            if self.pin_tails {
                if let Some(p) = self.pinned_tails.get(&mi) {
                    *slot = slot.saturating_add(est_str(p) + 8);
                }
            }
        }
        for r in &self.results {
            if let Some(stub) = self.planner.masked.get(&(r.msg, r.block)) {
                let saved = (r.raw_tokens - stub.tokens).max(0);
                if let Some(slot) = sizes.get_mut(r.msg) {
                    *slot = (*slot - saved).max(0);
                }
            }
        }
        sizes
    }

    /// Identifies the active topic's files and contiguous starting turn.
    fn topic_scope(&self, msgs: &[Value]) -> TopicScope {
        let current_turn = self.msg_turns.last().copied().unwrap_or(0);
        let last_msg = msgs.len().saturating_sub(1);

        // If the latest human turn is a terse follow-up ("ok", "do it", "continue") with at most
        // one distinctive key and no files touched yet in `current_turn`, anchor topic extraction
        // on `current_turn - 1` as well so the active thread is not dropped.
        let mut cur_person_keys = FxHashSet::default();
        let mut cur_person_words = 0usize;
        for (mi, m) in msgs.iter().enumerate() {
            if self.msg_turns.get(mi).copied() == Some(current_turn) && get_str(m, "role") == "user" && is_person(m) {
                extract_msg_keys(m, &mut cur_person_keys);
                let txt = text_of(m.get("content"));
                cur_person_words += person_words(&txt).split_whitespace().count();
            }
        }
        let prev_closed = current_turn > 0 && self.state.frames.closed_turns.contains(&(current_turn - 1));
        let cur_turn_has_files = self.results.iter().any(|r| r.turn == current_turn && r.path.is_some());
        let anchor_start_turn = if !cur_turn_has_files
            && !prev_closed
            && cur_person_keys.len() <= 1
            && cur_person_words <= 5
            && current_turn > 0
        {
            current_turn - 1
        } else {
            current_turn
        };

        let mut topic_keys: FxHashSet<u64> = FxHashSet::default();
        let mut topic_files: FxHashSet<String> = FxHashSet::default();

        for (mi, m) in msgs.iter().enumerate() {
            let t = self.msg_turns.get(mi).copied().unwrap_or(0);
            if t < anchor_start_turn {
                continue;
            }
            extract_msg_keys(m, &mut topic_keys);
            // Also extract file paths from assistant tool_use calls in the anchor turns.
            if get_str(m, "role") == "assistant" {
                if let Some(arr) = m.get("content").and_then(Value::as_array) {
                    for b in arr {
                        if get_str(b, "type") == "tool_use" {
                            let (_, path, _) = tools::classify(get_str(b, "name"), b.get("input"));
                            if let Some(p) = path {
                                let norm = normalize_path(&p);
                                if !norm.is_empty() {
                                    topic_files.insert(norm);
                                }
                            }
                        }
                    }
                }
            }
        }
        for r in &self.results {
            if let Some(p) = r.path.as_deref() {
                let norm = normalize_path(p);
                if norm.is_empty() {
                    continue;
                }
                if r.turn >= anchor_start_turn || self.state.files.is_recently_edited(p, current_turn, last_msg, 2, 32)
                {
                    topic_files.insert(norm);
                }
            }
        }

        // Walk backward turn-by-turn from `anchor_start_turn` while turns stay on-topic, bounded
        // by `MAX_TOPIC_KEEP_TURNS` so long single-repo sessions still trim older turns.
        let mut topic_start_turn = anchor_start_turn;
        let min_keep_turn = current_turn.saturating_sub(MAX_TOPIC_KEEP_TURNS.saturating_sub(1)).max(1);
        let mut t = anchor_start_turn;
        while t > min_keep_turn {
            let cand_turn = t - 1;
            if cand_turn == 0 || self.state.frames.closed_turns.contains(&cand_turn) {
                break;
            }
            let touches_file = self.results.iter().any(|r| {
                r.turn == cand_turn && r.path.as_deref().is_some_and(|p| topic_files.contains(&normalize_path(p)))
            });
            let mut turn_keys = FxHashSet::default();
            for (mi, m) in msgs.iter().enumerate() {
                if self.msg_turns.get(mi).copied() == Some(cand_turn) {
                    extract_msg_keys(m, &mut turn_keys);
                }
            }
            let mut hits = 0usize;
            let mut rare_hit = false;
            for &k in &turn_keys {
                if topic_keys.contains(&k) {
                    hits += 1;
                    let df = self.evidence.index.post_count(k);
                    if df > 0 && df <= RARE_TOPIC_DF {
                        rare_hit = true;
                        break;
                    }
                    if hits >= 2 {
                        break;
                    }
                }
            }
            if touches_file || rare_hit || hits >= 2 {
                topic_start_turn = cand_turn;
                t = cand_turn;
            } else {
                break;
            }
        }

        let topic_start_msg = if topic_start_turn == 0 {
            0
        } else {
            self.msg_turns.iter().position(|&mt| mt >= topic_start_turn).unwrap_or(msgs.len().saturating_sub(1)).max(1)
        };
        TopicScope { current_turn, topic_start_turn, topic_start_msg, topic_files }
    }

    /// Perform an explicit one-shot RACE trim on `msgs` without calling a model or mutating history.
    pub(crate) fn force_trim(&mut self, msgs: &[Value], goal: TrimGoal) -> TrimReport {
        if msgs.len() <= 2 || self.cfg.mode == Mode::Off {
            let cur = self.last_view_tokens.max(0) as u64;
            return TrimReport { before_tokens: cur, after_tokens: cur, ..Default::default() };
        }

        let mut cur_sizes = self.current_plan_sizes(msgs);
        let before_view: i64 =
            (0..msgs.len()).filter(|&mi| mi == 0 || mi >= self.planner.evicted_until).map(|mi| cur_sizes[mi]).sum();
        let target_view: Option<i64> = match goal {
            TrimGoal::CurrentTopic | TrimGoal::NewTopic => None,
            TrimGoal::TargetTokens(t) => Some(t.min(i64::MAX as u64) as i64),
            TrimGoal::DropTokens(d) => Some(before_view.saturating_sub(d.min(i64::MAX as u64) as i64).max(1)),
        };
        if let Some(target) = target_view {
            if before_view <= target {
                return TrimReport {
                    before_tokens: before_view.max(0) as u64,
                    after_tokens: before_view.max(0) as u64,
                    ..Default::default()
                };
            }
        }

        self.view_clock += 1;
        let round = self.view_clock;
        let last_msg = msgs.len().saturating_sub(1);
        let scope = self.topic_scope(msgs);

        // Latest copy of each body_hash currently unmasked in view (for duplicate detection).
        let mut latest_hash: FxHashMap<u64, (usize, usize)> = FxHashMap::default();
        for r in &self.results {
            if (r.msg == 0 || r.msg >= self.planner.evicted_until)
                && !self.planner.masked.contains_key(&(r.msg, r.block))
                && r.body_hash != 0
            {
                latest_hash.insert(r.body_hash, (r.msg, r.block));
            }
        }

        // Newest unmasked results in the current turn to keep whole under `CurrentTopic`.
        let mut keep_recent_cur: FxHashSet<(usize, usize)> = FxHashSet::default();
        for r in self.results.iter().rev() {
            if r.turn != scope.current_turn {
                break;
            }
            if r.msg < self.planner.evicted_until
                || r.msg == last_msg
                || self.planner.masked.contains_key(&(r.msg, r.block))
            {
                continue;
            }
            let is_read = r.kind == Some(Kind::Read);
            let status = match r.path.as_deref() {
                Some(p) if is_read => self.state.files.status_of(p, r.msg, r.block, r.partial),
                _ => ReadStatus::Current,
            };
            let is_dup = r.body_hash != 0 && latest_hash.get(&r.body_hash).is_some_and(|&pos| pos != (r.msg, r.block));
            if matches!(status, ReadStatus::Current) && !is_dup {
                keep_recent_cur.insert((r.msg, r.block));
                if keep_recent_cur.len() >= KEEP_CURRENT_TURN_RESULTS {
                    break;
                }
            }
        }

        // Classify every unmasked eligible tool output into trim priority tiers.
        // Tier 0: superseded / stale reads
        // Tier 1: duplicate outputs
        // Tier 2: off-topic outputs
        // Tier 3: older on-topic outputs (not in keep_recent_cur, not active topic-file read, not unresolved failure)
        // Tier 4: kept on-topic / current-turn outputs (only touched for explicit TargetTokens/DropTokens)
        struct TrimCand {
            msg: usize,
            block: usize,
            tier: u8,
            saving: i64,
            stub: MaskStub,
        }
        let mut cands: Vec<TrimCand> = Vec::new();
        for r in &self.results {
            if r.msg < self.planner.evicted_until
                || r.msg == last_msg
                || self.planner.masked.contains_key(&(r.msg, r.block))
            {
                continue;
            }
            // Never mask images from the current turn (preserves fail-closed media admission).
            if r.has_media && r.turn == scope.current_turn {
                continue;
            }
            // The normal stub includes a preview, which would carry old content into the new topic.
            if goal == TrimGoal::NewTopic {
                let text = format!("[curator] m{:05}", r.msg + 1);
                let tokens = est_str(&text) + 4;
                let saved_tokens = (r.raw_tokens - tokens).max(0);
                let stub = MaskStub { text, tokens, rule: MaskRule::Forced, round, saved_tokens };
                cands.push(TrimCand { msg: r.msg, block: r.block, tier: 0, saving: saved_tokens, stub });
                continue;
            }
            let is_read = r.kind == Some(Kind::Read);
            let read_status = match r.path.as_deref() {
                Some(p) if is_read => self.state.files.status_of(p, r.msg, r.block, r.partial),
                _ => ReadStatus::Current,
            };
            let is_dup = r.body_hash != 0 && latest_hash.get(&r.body_hash).is_some_and(|&pos| pos != (r.msg, r.block));
            let is_topic_file_read = is_read
                && matches!(read_status, ReadStatus::Current)
                && r.turn >= scope.topic_start_turn
                && r.path.as_deref().is_some_and(|p| scope.topic_files.contains(&normalize_path(p)));
            let is_unresolved_fail = r.failed && self.state.failures.is_unresolved_msg(r.msg, scope.current_turn);
            let is_kept_current = keep_recent_cur.contains(&(r.msg, r.block));

            let (tier, reason, rule) = match read_status {
                ReadStatus::SupersededByEdit(em) => {
                    (0u8, format!("superseded by edit in m{:05}", em + 1), MaskRule::Superseded)
                }
                ReadStatus::StaleByEdit(em) => {
                    (0u8, format!("file changed by the edit in m{:05}", em + 1), MaskRule::Stale)
                }
                ReadStatus::SupersededByRead(rm) => (0u8, format!("re-read in m{:05}", rm + 1), MaskRule::Superseded),
                ReadStatus::Current if is_dup => (1u8, "identical output appears later".to_string(), MaskRule::Dup),
                ReadStatus::Current if r.turn < scope.topic_start_turn && !is_topic_file_read => {
                    (2u8, "off-topic tool output".to_string(), MaskRule::Forced)
                }
                ReadStatus::Current if !is_kept_current && !is_topic_file_read && !is_unresolved_fail => {
                    (3u8, "older tool output".to_string(), MaskRule::Old)
                }
                ReadStatus::Current => (4u8, "trimmed on request".to_string(), MaskRule::Forced),
            };
            if matches!(goal, TrimGoal::CurrentTopic) && tier >= 4 {
                continue;
            }
            let stub = format_trim_stub(r, &reason, self.has_recall, rule, round);
            let saving = r.raw_tokens - stub.tokens;
            if saving < MIN_MASK_SAVING && !r.has_media {
                continue;
            }
            cands.push(TrimCand { msg: r.msg, block: r.block, tier, saving: saving.max(1), stub });
        }

        // Order lowest tier first, oldest messages first within a tier (largest saving first on ties),
        // keeping outputs of the same message contiguous.
        cands.sort_by(|a, b| {
            a.tier.cmp(&b.tier).then(a.msg.cmp(&b.msg)).then(b.saving.cmp(&a.saving)).then(a.block.cmp(&b.block))
        });

        let mut post_view = before_view;
        let mut first_changed: Option<usize> = None;
        let mut masked_outputs = 0usize;
        let mut newly_masked_msgs: Vec<usize> = Vec::new();
        let mut last_masked_msg: Option<usize> = None;

        for c in cands {
            let same_msg = last_masked_msg == Some(c.msg);
            if let Some(target) = target_view {
                if post_view <= target && !same_msg {
                    break;
                }
            }
            self.planner.masked.insert((c.msg, c.block), c.stub);
            if let Some(slot) = cur_sizes.get_mut(c.msg) {
                *slot = (*slot - c.saving).max(0);
            }
            post_view = (post_view - c.saving).max(0);
            masked_outputs += 1;
            newly_masked_msgs.push(c.msg);
            first_changed = Some(first_changed.map_or(c.msg, |f| f.min(c.msg)));
            last_masked_msg = Some(c.msg);
        }

        // Hide older turns along valid `assistant` boundaries (S2/S3):
        // - Always keep `m0`, the latest human ask, and the last message.
        // - In `CurrentTopic`: hide messages strictly before the current topic's starting turn.
        // - In `TargetTokens`/`DropTokens`: hide only if `post_view` is still above `target_view`.
        let latest_ask =
            (1..msgs.len()).rev().find(|&i| get_str(&msgs[i], "role") == "user" && crate::json::is_person(&msgs[i]));
        let first_cur_media = (1..msgs.len())
            .find(|&i| self.msg_turns.get(i).copied() == Some(scope.current_turn) && crate::race::has_media(&msgs[i]));
        let mut hard_limit = latest_ask.unwrap_or(last_msg);
        if let Some(media_mi) = first_cur_media {
            // Keep the assistant call immediately preceding a media tool_result intact too.
            let keep_from = if media_mi > 1 && get_str(&msgs[media_mi - 1], "role") == "assistant" {
                media_mi - 1
            } else {
                media_mi
            };
            hard_limit = hard_limit.min(keep_from);
        }
        let evict_limit = match goal {
            TrimGoal::CurrentTopic => scope.topic_start_msg.min(hard_limit),
            TrimGoal::NewTopic | TrimGoal::TargetTokens(_) | TrimGoal::DropTokens(_) => hard_limit,
        };
        let need_evict = match target_view {
            None => evict_limit > self.planner.evicted_until,
            Some(target) => post_view > target && evict_limit > self.planner.evicted_until,
        };

        let mut hidden_messages = 0usize;
        let previous_count = self.planner.rule_count;
        if need_evict {
            let mut running = post_view;
            let mut kept = post_view;
            let mut mi = self.planner.evicted_until;
            let mut new_start = self.planner.evicted_until;
            while mi < evict_limit {
                if let Some(target) = target_view {
                    if kept <= target {
                        break;
                    }
                }
                running -= cur_sizes[mi];
                mi += 1;
                // A fresh topic can start directly at a human request, never a tool result.
                if (goal == TrimGoal::NewTopic && Some(mi) == latest_ask)
                    || (mi < msgs.len() && get_str(&msgs[mi], "role") == "assistant")
                {
                    new_start = mi;
                    kept = running.max(0);
                }
            }
            if new_start > self.planner.evicted_until {
                for (em, &sz) in cur_sizes.iter().enumerate().take(new_start).skip(self.planner.evicted_until) {
                    if goal == TrimGoal::NewTopic
                        && is_person(&msgs[em])
                        && EntityStateLedger::user_rules_truncated(person_words(&text_of(msgs[em].get("content"))))
                    {
                        self.planner.rule_count += 1;
                        self.planner.rule_requests.insert(0, em);
                        self.planner.rule_requests.truncate(8);
                    }
                    self.planner.evicted_records.entry(em).or_insert((round, sz));
                }
                hidden_messages = new_start - self.planner.evicted_until;
                self.planner.evicted_until = new_start;
                first_changed = Some(first_changed.map_or(1, |f| f.min(1)));
                post_view = kept;
            }
        }

        if let Some(fc) = first_changed {
            self.pinned_tails.clear();
            self.pinned_tails.retain(|&mi, _| mi == 0 || (mi >= self.planner.evicted_until && mi < msgs.len()));
            for &mi in &newly_masked_msgs {
                self.msg_exact_sizes.remove(&mi);
                if let Some(idxs) = self.results_by_msg.get(&mi) {
                    for &idx in idxs {
                        if let Some(r) = self.results.get(idx) {
                            if r.kind == Some(Kind::Read) && self.planner.masked.contains_key(&(r.msg, r.block)) {
                                if let Some(p) = r.path.as_deref() {
                                    self.masked_read_paths.insert(normalize_path(p));
                                }
                            }
                        }
                    }
                }
            }
            if masked_outputs > 0 {
                self.log_new_masks();
            }
            let miss: i64 = (fc..msgs.len())
                .filter(|&mi| mi == 0 || mi >= self.planner.evicted_until)
                .map(|mi| cur_sizes[mi])
                .sum();
            *self.stats.entry("epochs").or_insert(0) += 1;
            *self.stats.entry("masked").or_insert(0) += masked_outputs as i64;
            *self.stats.entry("evicted").or_insert(0) += hidden_messages as i64;
            *self.stats.entry("miss").or_insert(0) += miss.max(0);
            self.planner.last_landed = self.head + post_view;
            self.planner.last_refused_sig = (0, 0);
            self.planner.epochs_applied += 1;
            self.last_view_tokens = post_view;
        }

        let hit_floor = target_view.is_some_and(|t| post_view > t);
        TrimReport {
            before_tokens: before_view.max(0) as u64,
            after_tokens: post_view.max(0) as u64,
            masked_outputs,
            hidden_messages,
            hidden_rule_requests: self.planner.rule_count - previous_count,
            hit_floor,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::race::Race;

    #[test]
    fn cut_keeps_seventh_rule() {
        let rules = (1..=7).map(|i| format!("Never edit tests/report{i}.rs.")).collect::<Vec<_>>().join("\n");
        let msgs = vec![
            json!({"role":"user","content":"start"}),
            json!({"role":"assistant","content":"ok"}),
            json!({"role":"user","content":rules}),
            json!({"role":"assistant","content":"understood"}),
            json!({"role":"user","content":"next"}),
            json!({"role":"assistant","content":"done"}),
        ];
        let mut race = Race::new("").unwrap();
        race.view(0, &msgs, 0.0).unwrap();
        race.force_trim(&msgs, TrimGoal::NewTopic).unwrap();
        let view = race.view(0, &msgs, 0.0).unwrap().view;
        assert!(!view.contains(&msgs[2]));
        assert!(json!(view).to_string().contains("more rules: recall m00003"));
    }

    fn old_topic(request: String) -> (Race, Vec<Value>) {
        let mut msgs = vec![
            json!({"role":"user","content":"start"}),
            json!({"role":"assistant","content":"ok"}),
            json!({"role":"user","content":request}),
            json!({"role":"assistant","content":"received"}),
        ];
        for i in 0..6 {
            msgs.push(json!({"role":"user","content":format!("request{i}")}));
            msgs.push(json!({"role":"assistant","content":format!("answer{i}")}));
        }
        let mut race = Race::new("").unwrap();
        let before = race.view(0, &msgs, 0.0).unwrap().tokens;
        race.force_trim(&msgs, TrimGoal::NewTopic).unwrap();
        let after = race.view(0, &msgs, 0.0).unwrap().tokens;
        eprintln!("tokens {before} -> {after}");
        (race, msgs)
    }

    fn paragraph() -> String {
        format!("never {}", "x".repeat(594))
    }

    #[test]
    fn cut_paragraph() {
        let (mut race, msgs) = old_topic(paragraph());
        let view = race.view(0, &msgs, 0.0).unwrap().view;
        assert_eq!(view.len(), 3);
        assert!(json!(view).to_string().contains("more rules: recall m00003"));
    }

    #[test]
    fn cut_log() {
        let (mut race, msgs) = old_topic((0..30).map(|i| format!("setting{i}: value{i}\n")).collect());
        let view = race.view(0, &msgs, 0.0).unwrap().view;
        assert_eq!(view.len(), 3);
        assert!(!json!(view).to_string().contains("more rules"));
    }

    #[test]
    fn cut_twice() {
        let (mut race, mut msgs) = old_topic(paragraph());
        msgs.push(json!({"role":"user","content":"next"}));
        race.force_trim(&msgs, TrimGoal::NewTopic).unwrap();
        assert!(json!(race.view(0, &msgs, 0.0).unwrap().view).to_string().contains("more rules: recall m00003"));
    }

    #[test]
    fn cut_resume() {
        use crate::snapshot::{history_hash, message_hash};
        let (race, mut msgs) = old_topic(paragraph());
        let hashes = msgs.iter().map(message_hash).collect::<Vec<_>>();
        let bytes = race.save(2, history_hash(&hashes)).encode();
        let (mut race, _) = Race::restore("", &bytes, &msgs, &hashes).unwrap();
        msgs.push(json!({"role":"user","content":"continue"}));
        assert!(json!(race.view(0, &msgs, 0.0).unwrap().view).to_string().contains("more rules: recall m00003"));
    }

    #[test]
    fn cut_shared_files() {
        let mut msgs = Vec::new();
        for i in 0..8 {
            msgs.push(json!({"role":"user","content":format!("Audit shared module src/main.rs request{i}")}));
            let (call, result) = read_pair(
                &format!("c{i}"),
                "src/main.rs",
                &format!("payload{i} {}", "shared module details ".repeat(120)),
            );
            msgs.extend([
                call,
                result,
                json!({"role":"assistant","content":format!("answer{i} {}", "shared module details ".repeat(120))}),
            ]);
        }
        for goal in [TrimGoal::CurrentTopic, TrimGoal::NewTopic] {
            let mut race = Race::new("").unwrap();
            let before = race.view(0, &msgs, 0.0).unwrap();
            race.force_trim(&msgs, goal).unwrap();
            let after = race.view(0, &msgs, 0.0).unwrap();
            eprintln!("{goal:?} {} -> {}", before.tokens, after.tokens);
            let sent = serde_json::to_string(&after.view).unwrap();
            assert_eq!(sent.contains("answer6"), goal == TrimGoal::CurrentTopic);
            if goal == TrimGoal::NewTopic {
                assert!(!sent.contains("payload7"));
                assert_eq!(after.view.len(), 5);
                assert_eq!(after.view[2]["content"][0]["id"], "c7");
                assert_eq!(after.view[3]["content"][0]["tool_use_id"], "c7");
            }
            assert!(sent.contains("answer7") && sent.contains("request7") && sent.contains("request0"));
        }
    }

    fn read_pair(id: &str, path: &str, body: &str) -> (Value, Value) {
        (
            json!({"role": "assistant", "content": [{"type": "tool_use", "id": id, "name": "read", "input": {"path": path}}]}),
            json!({"role": "user", "content": [{"type": "tool_result", "tool_use_id": id, "content": body}]}),
        )
    }

    fn bash_pair(id: &str, cmd: &str, body: &str) -> (Value, Value) {
        (
            json!({"role": "assistant", "content": [{"type": "tool_use", "id": id, "name": "bash", "input": {"command": cmd}}]}),
            json!({"role": "user", "content": [{"type": "tool_result", "tool_use_id": id, "content": body}]}),
        )
    }

    #[test]
    fn current_topic_trim_drops_off_topic_turns_and_keeps_active_topic_and_m0() {
        let mut race = Race::new("").unwrap();
        race.tools(&["read".into(), "bash".into(), "recall".into()]);
        let big_auth = format!("auth module details\n{}", "fn check_oauth_token() { /* auth */ }\n".repeat(400));
        let big_billing = format!("billing module details\n{}", "fn invoice_tax_rate() { /* bill */ }\n".repeat(400));
        let big_log = "compile step ok\n".repeat(400);

        let (a_call, a_res) = read_pair("c1", "src/auth.rs", &big_auth);
        let (l_call, l_res) = bash_pair("c2", "cargo test auth", &big_log);
        let (b_call, b_res) = read_pair("c3", "src/billing.rs", &big_billing);

        let msgs = vec![
            json!({"role": "user", "content": "Rule: never change public APIs. Start by auditing src/auth.rs"}),
            a_call,
            a_res,
            l_call,
            l_res,
            json!({"role": "assistant", "content": "Auth audit complete: OAuth token check passes."}),
            json!({"role": "user", "content": "Now switch to the billing invoice bug in src/billing.rs"}),
            b_call,
            b_res,
            json!({"role": "assistant", "content": "Looking at invoice_tax_rate in src/billing.rs."}),
        ];

        let before = race.view(0, &msgs, 0.0).unwrap();
        let report = race.force_trim(&msgs, TrimGoal::CurrentTopic).expect("masking engine supports trim");
        assert!(report.after_tokens < report.before_tokens, "{report:?}");
        assert!(report.masked_outputs > 0, "old off-topic tool outputs should be masked: {report:?}");
        assert!(report.hidden_messages > 0, "off-topic auth turn should be hidden: {report:?}");

        let after = race.view(0, &msgs, 0.0).unwrap();
        assert!(
            after.tokens < before.tokens / 2,
            "expected >50% reduction: before={} after={}",
            before.tokens,
            after.tokens
        );
        // m0 and the active billing read stay intact in the view.
        let rendered = serde_json::to_string(&after.view).unwrap();
        assert!(rendered.contains("never change public APIs"), "m0 must remain intact");
        assert!(rendered.contains("invoice_tax_rate"), "active topic file read must remain intact");
        assert!(!rendered.contains("check_oauth_token"), "off-topic auth read should be gone from view");
    }

    #[test]
    fn terse_followup_inherits_previous_turn_topic() {
        let mut race = Race::new("").unwrap();
        race.tools(&["read".into(), "recall".into()]);
        let big_old = "legacy css rule color: red;\n".repeat(400);
        let big_sql = "SELECT * FROM ledger_entries WHERE account_id = 42;\n".repeat(400);
        let (c1, r1) = read_pair("c1", "web/style.css", &big_old);
        let (c2, r2) = read_pair("c2", "db/ledger.sql", &big_sql);

        let msgs = vec![
            json!({"role": "user", "content": "Inspect web/style.css"}),
            c1,
            r1,
            json!({"role": "assistant", "content": "Checked web/style.css."}),
            json!({"role": "user", "content": "Now fix the SQL query in db/ledger.sql"}),
            c2,
            r2,
            json!({"role": "assistant", "content": "Found the bug in db/ledger.sql."}),
            json!({"role": "user", "content": "ok do it"}),
        ];

        race.view(0, &msgs, 0.0).unwrap();
        let report = race.force_trim(&msgs, TrimGoal::CurrentTopic).unwrap();
        assert!(report.after_tokens < report.before_tokens);
        let after = race.view(0, &msgs, 0.0).unwrap();
        let rendered = serde_json::to_string(&after.view).unwrap();
        assert!(rendered.contains("ledger_entries"), "terse follow-up must keep previous turn's topic file");
        assert!(!rendered.contains("legacy css rule"), "earlier off-topic css turn should be trimmed");
    }

    #[test]
    fn target_and_drop_tokens_trim_to_requested_size_and_survive_snapshot() {
        let mut race = Race::new("").unwrap();
        race.tools(&["read".into(), "bash".into(), "recall".into()]);
        let mut msgs = vec![json!({"role": "user", "content": "Work on project alpha"})];
        for i in 0..8 {
            let body = format!("file_{i} content line\n").repeat(300);
            let (c, r) = read_pair(&format!("c{i}"), &format!("src/f{i}.rs"), &body);
            msgs.push(c);
            msgs.push(r);
            msgs.push(json!({"role": "assistant", "content": format!("Finished step {i} on src/f{i}.rs.")}));
            msgs.push(json!({"role": "user", "content": format!("Continue with step {}", i + 1)}));
        }

        let initial = race.view(0, &msgs, 0.0).unwrap();
        assert!(initial.tokens > 10_000, "fixture should start large: {}", initial.tokens);

        let drop_rep = race.force_trim(&msgs, TrimGoal::DropTokens(4_000)).unwrap();
        assert!(drop_rep.before_tokens - drop_rep.after_tokens >= 4_000, "{drop_rep:?}");

        let target_rep = race.force_trim(&msgs, TrimGoal::TargetTokens(2_500)).unwrap();
        assert!(target_rep.after_tokens <= 2_500 || target_rep.hit_floor, "{target_rep:?}");
        assert!(target_rep.after_tokens < drop_rep.after_tokens);

        // Trimmed state must persist across snapshot save/restore.
        let hashes: Vec<u64> = msgs.iter().map(crate::snapshot::message_hash).collect();
        let bytes = race.save(2, crate::snapshot::history_hash(&hashes)).encode();
        let (mut restored, _) = Race::restore("", &bytes, &msgs, &hashes).unwrap();
        restored.tools(&["read".into(), "bash".into(), "recall".into()]);
        let view = restored.view(0, &msgs, 0.0).unwrap();
        assert!(
            (view.tokens as u64) <= target_rep.after_tokens + 600,
            "restored view {} should stay trimmed near {}",
            view.tokens,
            target_rep.after_tokens
        );
    }

    #[test]
    fn current_turn_media_is_never_masked_by_trim() {
        let mut race = Race::new("").unwrap();
        race.tools(&["read".into(), "recall".into()]);
        let img = "A".repeat(20_000);
        let msgs = vec![
            json!({"role": "user", "content": "Inspect the screenshot"}),
            json!({"role": "assistant", "content": [{"type": "tool_use", "id": "c1", "name": "read", "input": {"path": "shot.png"}}]}),
            json!({"role": "user", "content": [{"type": "tool_result", "tool_use_id": "c1", "content": [{"type": "image", "source": {"type": "base64", "media_type": "image/png", "data": img}}]}]}),
            json!({"role": "assistant", "content": "I see the screenshot."}),
        ];
        race.view(0, &msgs, 0.0).unwrap();
        let rep = race.force_trim(&msgs, TrimGoal::TargetTokens(500)).unwrap();
        assert_eq!(rep.masked_outputs, 0, "current-turn image output must stay intact");
        let after = race.view(0, &msgs, 0.0).unwrap();
        assert!(serde_json::to_string(&after.view).unwrap().contains(&img));
    }
}
