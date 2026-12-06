use super::*;

impl DualGraph {
    /// True when the session has enough multi-step depth or an active coordination gap that the
    /// dual-graph digest adds signal. Never fires on trivial 1-round exchanges or plain 2-read
    /// lookups where every fact is already in the immediately preceding message.
    pub fn should_render(&self) -> bool {
        let unverified = self.entities.unverified_edits();
        let has_aged_unverified = unverified.len() >= 2
            || unverified.iter().any(|e| e.last_edit_round.is_some_and(|r| self.total_rounds > r));
        let has_failing = !self.entities.failing_checks().is_empty();
        let has_stale = !self.entities.stale_checks().is_empty();
        let has_dead_end = self.exec.nodes.iter().any(|n| n.kind == ExecKind::DeadEnd);
        let has_worker = self.exec.nodes.iter().any(|n| n.kind == ExecKind::Intent && n.label.starts_with("delegate:"));
        let has_cold = !self.exec.cold_blocks(self.total_steps).is_empty();
        self.total_rounds >= 3
            || has_aged_unverified
            || has_failing
            || has_stale
            || has_dead_end
            || has_worker
            || has_cold
    }

    /// Compact 1-line summary for `/status`.
    pub fn status_line(&self) -> Option<String> {
        if self.entities.entities.is_empty() && self.exec.nodes.is_empty() {
            return None;
        }
        let unverified = self.entities.unverified_edits().len();
        let failing = self.entities.failing_checks().len();
        let dead_ends = self.exec.nodes.iter().filter(|n| n.kind == ExecKind::DeadEnd).count();
        let hot = self.exec.hot_set().len();
        let folded: usize = self.exec.cold_blocks(self.total_steps).iter().map(|b| b.members.len()).sum();
        let mut gaps = Vec::new();
        if unverified > 0 {
            gaps.push(format!("{unverified} unverified edit{}", if unverified == 1 { "" } else { "s" }));
        }
        if failing > 0 {
            gaps.push(format!("{failing} failing check{}", if failing == 1 { "" } else { "s" }));
        }
        if dead_ends > 0 {
            gaps.push(format!("{dead_ends} ruled out"));
        }
        let gap_str = if gaps.is_empty() { "no open gaps".into() } else { gaps.join(", ") };
        Some(format!("{} entities · {hot} hot / {folded} folded nodes · {gap_str}", self.entities.entities.len()))
    }

    /// Renders a token-bounded `<coordination-graph>` ephemeral tail for the coordinator.
    /// Returns `None` when the session is still trivial or budget is too small.
    pub fn render_coordinator(&self, budget_tokens: usize, has_goal_note: bool) -> Option<String> {
        if !self.should_render() || budget_tokens < 40 {
            return None;
        }
        let max_chars = budget_tokens.saturating_mul(4);
        let mut out = String::from("<coordination-graph>\n");
        let mut has_graph_body = false;

        // 1. Objective anchor (immutable by tool output)
        if !has_goal_note {
            if let Some(obj) = &self.objective {
                push_bounded(&mut out, &format!("Objective anchor: {obj}\n"), max_chars);
            }
        }

        // 2. Graph 1 — Entity & Coverage summary (unverified edits, failing/stale checks, key facts)
        let unverified = self.entities.unverified_edits();
        let failing = self.entities.failing_checks();
        let stale = self.entities.stale_checks();
        let verified_files: Vec<&Entity> = self
            .entities
            .entities
            .iter()
            .filter(|e| e.kind == EntityKind::File && e.state == CoverageState::Verified)
            .collect();
        let facts: Vec<&Entity> =
            self.entities.entities.iter().filter(|e| e.kind == EntityKind::Fact).rev().take(3).collect();

        let mut surface_lines = Vec::new();
        if !unverified.is_empty() {
            let names: Vec<String> = unverified.iter().take(5).map(|e| format!("{} [e{}]", e.label, e.id.0)).collect();
            let more = unverified.len().saturating_sub(5);
            let extra = if more > 0 { format!(" (+{more})") } else { String::new() };
            surface_lines.push(format!("- Edited, unverified: {}{extra}", names.join(", ")));
        }
        if !verified_files.is_empty() {
            let names: Vec<String> = verified_files.iter().take(4).map(|e| e.label.clone()).collect();
            let more = verified_files.len().saturating_sub(4);
            let extra = if more > 0 { format!(" (+{more})") } else { String::new() };
            surface_lines.push(format!("- Edited, verified: {}{extra}", names.join(", ")));
        }
        for chk in failing.iter().take(2) {
            let det = chk.detail.as_deref().map(|d| format!(" — {d}")).unwrap_or_default();
            surface_lines.push(format!("- Failing check [e{}]: {}{det}", chk.id.0, chk.label));
        }
        if !stale.is_empty() && failing.is_empty() {
            let names: Vec<&str> = stale.iter().take(2).map(|e| e.label.as_str()).collect();
            surface_lines.push(format!("- Stale checks (re-run after edits): {}", names.join(", ")));
        }
        for f in facts {
            surface_lines.push(format!("- Fact: {}", f.label));
        }
        if !surface_lines.is_empty() && push_bounded(&mut out, "Surface & coverage (Graph 1):\n", max_chars) {
            for line in surface_lines {
                if !push_bounded(&mut out, &format!("{line}\n"), max_chars) {
                    break;
                }
                has_graph_body = true;
            }
        }

        // 3. Graph 2 — Execution frontier, ruled-out hypotheses, and folded cold history
        let hot = self.exec.hot_set();
        let cold_blocks = self.exec.cold_blocks(self.total_steps);
        let dead_ends: Vec<&ExecNode> = self.exec.nodes.iter().filter(|n| n.kind == ExecKind::DeadEnd).collect();
        let hot_frontier: Vec<&ExecNode> = self
            .exec
            .nodes
            .iter()
            .filter(|n| {
                hot.contains(&n.id)
                    && n.kind == ExecKind::Intent
                    && matches!(n.state, ExecState::Open | ExecState::Active | ExecState::Blocked)
            })
            .rev()
            .take(4)
            .collect();
        let folded_count: usize = cold_blocks.iter().map(|b| b.members.len()).sum();

        if (!hot_frontier.is_empty() || !dead_ends.is_empty() || folded_count > 0)
            && push_bounded(&mut out, "Execution frontier (Graph 2):\n", max_chars)
        {
            for n in hot_frontier.iter().rev() {
                let mark = match n.state {
                    ExecState::Active => "active",
                    ExecState::Blocked => "blocked",
                    ExecState::Open => "open",
                    _ => "done",
                };
                let anchor_str = format_anchors(&n.anchors);
                if !push_bounded(&mut out, &format!("- [{mark}] {}{anchor_str}\n", n.label), max_chars) {
                    break;
                }
                has_graph_body = true;
            }
            for d in dead_ends.iter().rev().take(3) {
                let anchor_str = format_anchors(&d.anchors);
                if !push_bounded(
                    &mut out,
                    &format!("- [ruled out] {}{anchor_str} — do not retry unchanged; switch approach\n", d.label),
                    max_chars,
                ) {
                    break;
                }
                has_graph_body = true;
            }
            if folded_count > 0
                && push_bounded(
                    &mut out,
                    &format!("- Folded {folded_count} settled step(s) across {} cold branch(es)\n", cold_blocks.len()),
                    max_chars,
                )
            {
                has_graph_body = true;
            }
        }

        // 4. Next-step signal derived strictly from graph coverage gaps & dead ends
        let next = self.next_signal(&unverified, &failing, &dead_ends);
        if let Some(hint) = next {
            if push_bounded(&mut out, &format!("Next: {hint}\n"), max_chars) {
                has_graph_body = true;
            }
        }

        if !has_graph_body {
            return None;
        }
        out.push_str("</coordination-graph>");
        Some(out)
    }

    fn next_signal(&self, unverified: &[&Entity], failing: &[&Entity], dead_ends: &[&ExecNode]) -> Option<String> {
        if !dead_ends.is_empty() {
            return Some(format!(
                "{} repeated failure(s) ruled out; pivot strategy instead of retrying the same step.",
                dead_ends.len()
            ));
        }
        if let Some(chk) = failing.first() {
            return Some(format!("fix failing check `{}` before concluding.", chk.label));
        }
        if !unverified.is_empty() {
            let list: Vec<&str> = unverified.iter().take(3).map(|e| e.label.as_str()).collect();
            return Some(format!("verify edited file(s) ({}) with a check.", list.join(", ")));
        }
        None
    }

    /// Renders a focused anchored slice for a delegated sub-agent briefing (matching ARTEX's
    /// intent context + shared worker memory), keeping only entities relevant to `task` plus
    /// any closed hypotheses the worker must not waste steps repeating.
    pub fn render_for_worker(&self, task: &str, budget_tokens: usize) -> Option<String> {
        if budget_tokens < 40 || (self.entities.entities.is_empty() && self.exec.nodes.is_empty()) {
            return None;
        }
        let max_chars = budget_tokens.saturating_mul(4);
        let dead_ends: Vec<&ExecNode> = self.exec.nodes.iter().filter(|n| n.kind == ExecKind::DeadEnd).collect();
        let unverified = self.entities.unverified_edits();
        let failing = self.entities.failing_checks();
        let relevant_anchors = self.match_entity_anchors(task);
        if dead_ends.is_empty() && unverified.is_empty() && failing.is_empty() && relevant_anchors.is_empty() {
            return None;
        }
        let mut out = String::from("Coordination state (parent dual graph):\n");
        for eid in relevant_anchors.iter().take(4) {
            let e = self.entities.get(*eid);
            let _ = push_bounded(
                &mut out,
                &format!("- Anchor [e{}] {}: {}\n", e.id.0, e.label, e.state.as_str()),
                max_chars,
            );
        }
        for e in unverified.iter().take(3) {
            if !relevant_anchors.contains(&e.id) {
                let _ = push_bounded(&mut out, &format!("- Edited, unverified: {}\n", e.label), max_chars);
            }
        }
        for chk in failing.iter().take(2) {
            let det = chk.detail.as_deref().map(|d| format!(" — {d}")).unwrap_or_default();
            let _ = push_bounded(&mut out, &format!("- Failing check: {}{det}\n", chk.label), max_chars);
        }
        for d in dead_ends.iter().rev().take(3) {
            let _ = push_bounded(
                &mut out,
                &format!("- Already ruled out: {} (do not repeat unchanged)\n", d.label),
                max_chars,
            );
        }
        if out.lines().count() <= 1 {
            return None;
        }
        Some(out.trim_end().to_string())
    }
}

fn push_bounded(out: &mut String, line: &str, max_chars: usize) -> bool {
    let reserve = "</coordination-graph>".len() + 2;
    if out.len() + line.len() + reserve > max_chars {
        return false;
    }
    out.push_str(line);
    true
}

fn format_anchors(anchors: &[EntityId]) -> String {
    if anchors.is_empty() {
        return String::new();
    }
    let ids: Vec<String> = anchors.iter().take(3).map(|a| format!("e{}", a.0)).collect();
    format!(" [{}]", ids.join(","))
}
