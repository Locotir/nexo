//! Which tool results may be masked, at which tier and with what reuse risk.

use super::*;

impl MaskPlanner {
    /// The candidates of this epoch: every unmasked tool result in view with its tier, reuse prior and stub;
    /// outputs held back (recent, undigested, recalled, failed, active file) hold their older siblings too.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn candidates(
        &self,
        cfg: &Config,
        has_recall: bool,
        current_turn: usize,
        last_assistant_text_msg: Option<usize>,
        last_msg: usize,
        forced: bool,
        results: &[ToolResultMeta],
        files: &FileVersionTable,
        failures: &FailureGuard,
        recalled_msgs: &crate::sorted::FxHashMap<usize, usize>,
        pinned_paths: &FxHashSet<String>,
        closed_turns: &FxHashSet<usize>,
    ) -> Vec<Candidate> {
        // Latest copy of each body_hash currently unmasked in view (for duplicate detection).
        let mut latest_hash: FxHashMap<u64, (usize, usize)> = FxHashMap::default();
        for r in results {
            if (r.msg == 0 || r.msg >= self.evicted_until)
                && !self.masked.contains_key(&(r.msg, r.block))
                && r.body_hash != 0
            {
                latest_hash.insert(r.body_hash, (r.msg, r.block));
            }
        }

        // Protect the newest reading burst of the active turn when the agent has not written prose
        // or a note since receiving those results (bounded by `UNDIGESTED_CAP` so silent loops still cut).
        let mut undigested_from = usize::MAX;
        if cfg.protect_turns > 0 {
            let after_write = last_assistant_text_msg.map_or(0, |m| m + 1);
            let mut undigested_tok = 0i64;
            for r in results.iter().rev() {
                if r.msg < after_write || r.turn != current_turn {
                    break;
                }
                if r.msg < self.evicted_until || self.masked.contains_key(&(r.msg, r.block)) {
                    continue;
                }
                if undigested_tok + r.raw_tokens > UNDIGESTED_CAP && undigested_from != usize::MAX {
                    break;
                }
                undigested_tok += r.raw_tokens;
                undigested_from = r.msg;
            }
        }

        let total_results = results.len();
        let recent_results = (cfg.protect_turns * 3).max(4);
        let mut cands = Vec::new();
        // Outputs of one tool-results message are masked as one batch (the model recalls them together): when any
        // output of a message is held back (recent, undigested, recalled, failed, active file), its older siblings are held too.
        let mut held: FxHashSet<usize> = FxHashSet::default();
        let active_turns = cfg.protect_turns.max(2);
        for (r_idx, r) in results.iter().enumerate() {
            if r.msg < self.evicted_until || r.msg == last_msg || self.masked.contains_key(&(r.msg, r.block)) {
                continue;
            }
            // a recalled output is held for the turns it was recalled for. After that it is no longer pinned, but the
            // person (or the model) fetched it on purpose: it is let go only when a cut is forced anyway (last, tier 3),
            // never as the reason for a voluntary one, which would rewrite the cache to hide what was just asked for.
            let recalled_released = match recalled_msgs.get(&r.msg) {
                Some(&t) if current_turn.saturating_sub(t) < cfg.protect_turns.max(1) => {
                    held.insert(r.msg);
                    continue;
                }
                Some(_) => true,
                None => false,
            };
            let age_turns = current_turn.saturating_sub(r.turn);
            let age_results = total_results.saturating_sub(1).saturating_sub(r_idx);
            let is_recent = (age_turns < cfg.protect_turns && age_results < recent_results)
                || (r.msg >= undigested_from && cfg.protect_turns > 0);
            let is_read = r.kind == Some(crate::tools::Kind::Read);
            // only a read has a read state: an edit's diff is not "superseded by a read" of the file it changed
            let read_status = match r.path.as_deref() {
                Some(p) if is_read => files.status_of(p, r.msg, r.block, r.partial),
                _ => ReadStatus::Current,
            };
            let is_dup = r.body_hash != 0 && latest_hash.get(&r.body_hash).is_some_and(|&pos| pos != (r.msg, r.block));
            let from_closed_subtopic = closed_turns.contains(&r.turn);
            let is_circuit_pinned = is_read
                && matches!(read_status, ReadStatus::Current)
                && r.path.as_deref().is_some_and(|p| pinned_paths.contains(&super::super::state::normalize_path(p)));

            let (tier, p_reuse, reason, rule) = match read_status {
                ReadStatus::SupersededByEdit(em) => {
                    (0u8, 0.005, format!("superseded by edit in m{:05}", em + 1), MaskRule::Superseded)
                }
                ReadStatus::StaleByEdit(em) => {
                    (0u8, 0.005, format!("file changed by the edit in m{:05}", em + 1), MaskRule::Stale)
                }
                ReadStatus::SupersededByRead(rm) => {
                    (0u8, 0.01, format!("re-read in m{:05}", rm + 1), MaskRule::Superseded)
                }
                ReadStatus::Current if is_dup => {
                    (1u8, 0.005, "identical output appears later".to_string(), MaskRule::Dup)
                }
                ReadStatus::Current => {
                    if is_circuit_pinned && !forced {
                        held.insert(r.msg);
                        continue;
                    }
                    let failure_held = r.failed
                        && ((age_turns < cfg.protect_turns.max(1) && age_results < recent_results)
                            || failures.is_unresolved_msg(r.msg, current_turn));
                    if failure_held && !forced {
                        held.insert(r.msg);
                        continue;
                    }
                    let active_file_recent = is_read
                        && r.path
                            .as_deref()
                            .is_some_and(|p| files.is_recently_edited(p, current_turn, last_msg, active_turns, 48));
                    let active_file_ever = is_read && r.path.as_deref().is_some_and(|p| files.is_active_file(p));
                    if active_file_recent && !forced {
                        // Latest intact read of a recently edited file stays protected below ceiling.
                        held.insert(r.msg);
                        continue;
                    }
                    // Closed subtopics sealed into AssocGraph discharge cleanly without waiting for
                    // `protect_turns`, eliminating cross-chapter hard-distractor rot.
                    let effective_recent = is_recent && !(from_closed_subtopic && !active_file_recent);
                    if effective_recent && !forced {
                        held.insert(r.msg);
                        continue;
                    }
                    let tier = if !effective_recent
                        && !active_file_recent
                        && !failure_held
                        && !recalled_released
                        && !is_circuit_pinned
                    {
                        2u8
                    } else {
                        3u8
                    };
                    // Age- and tool-kind-aware reuse prior, scaled monotonically by `cfg.reread_prior`.
                    let kind_mul = match r.kind.unwrap_or(crate::tools::Kind::Other) {
                        crate::tools::Kind::Read if active_file_ever => 2.0,
                        crate::tools::Kind::Read => 1.25,
                        crate::tools::Kind::Exec if r.failed => 1.25,
                        crate::tools::Kind::Exec => 0.80,
                        crate::tools::Kind::Search => 0.70,
                        crate::tools::Kind::Write => 0.30,
                        crate::tools::Kind::Other => 0.85,
                    };
                    let excess_turns = age_turns.saturating_sub(cfg.protect_turns) as f64;
                    let excess_results = age_results.saturating_sub(recent_results) as f64;
                    // Intact source-file reads retain reuse value longer across a task than transient
                    // exec/search logs, which decay sharply with age.
                    let decay = if is_read {
                        1.0 / (1.0 + excess_turns / 12.0 + excess_results / 48.0)
                    } else {
                        1.0 / (1.0 + excess_turns / 4.0 + excess_results / 24.0)
                    };
                    let p = if cfg.reread_prior <= 0.0 {
                        0.0
                    } else if is_circuit_pinned {
                        0.30
                    } else if active_file_recent {
                        (cfg.reread_prior * 2.5).min(0.25)
                    } else if from_closed_subtopic && !active_file_ever {
                        0.008
                    } else {
                        (cfg.reread_prior * kind_mul * decay).clamp(0.004, 0.25)
                    };
                    let why = if from_closed_subtopic {
                        "closed subtopic output".to_string()
                    } else {
                        "older tool output".to_string()
                    };
                    (tier, p, why, MaskRule::Old)
                }
            };

            if tier == 3 && !forced {
                held.insert(r.msg);
                continue;
            }
            let stub = format_stub(r, &reason, has_recall, if forced && tier >= 3 { MaskRule::Forced } else { rule });
            let saving = r.raw_tokens - stub.tokens;
            if saving < MIN_MASK_SAVING && !r.has_media {
                continue;
            }
            let stale = matches!(read_status, ReadStatus::StaleByEdit(_));
            cands.push(Candidate {
                msg: r.msg,
                block: r.block,
                tier,
                p_reuse,
                saving: saving.max(1),
                raw_tokens: r.raw_tokens.max(1),
                is_read,
                stub,
                stale,
                rule,
            });
        }

        // Superseded and duplicate outputs (tiers 0 and 1) go whatever their siblings do; the older ones follow the batch.
        cands.retain(|c| c.tier < 2 || !held.contains(&c.msg));
        cands
    }
}
