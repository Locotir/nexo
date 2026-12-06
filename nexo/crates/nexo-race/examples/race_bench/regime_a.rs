//! Regime A: a tight 20k window (multi-hop, step-2 persistence, conflicts, error recovery).

use super::*;

pub(crate) struct RegimeAResult {
    pub(crate) arm: &'static str,
    pub(crate) verified: usize,
    pub(crate) total_tasks: usize,
    pub(crate) total_steps: usize,
    pub(crate) step2_retained: usize,
    pub(crate) step2_total: usize,
    pub(crate) conflicts_solved: usize,
    pub(crate) conflicts_total: usize,
    pub(crate) error_recoveries_1step: usize,
    pub(crate) error_total: usize,
    pub(crate) overflows: usize,
    pub(crate) avg_cache_hit_pct: f64,
}

pub(crate) fn run_regime_a(kind: ArmKind) -> RegimeAResult {
    let records: &[(usize, &str)] = &[
        (1, "museum E2 Lark carrier Zephyr"),
        (6, "museum E2 Zephyr depot Brindle"),
        (11, "museum E2 Brindle bay bay7"),
        (5, "rail E2 Lark line Sable"),
        (12, "rail E2 Sable terminus Fen"),
        (18, "rail E2 Fen platform violet"),
        (2, "stage E2 Lark ensemble Umber"),
        (10, "stage E2 Umber venue Cove"),
        (19, "stage E2 Cove part alto"),
        (2, "museum E2 Ibis carrier Kelso"),
        (5, "museum E2 Kelso depot Rowan"),
    ];
    let mut table: BTreeMap<String, String> = BTreeMap::new();
    for &(_, r) in records {
        let parts: Vec<&str> = r.split_whitespace().collect();
        table.insert(format!("{} {} {} {}", parts[0], parts[1], parts[2], parts[3]), parts[4].to_string());
    }

    // Build shared 22-turn base history (~58k tokens > 20k window), including:
    // - 20 archive sheets,
    // - 2 user authority overrides contradicted later by stale tool configs,
    // - 2 early troubleshooting notes for rare build errors (`E0277_GATEWAY_LOCK`, `E0597_BORROW_RING`).
    let mut arm = ArmRunner::new(kind, WIN_A, 3.0, 0.30, 3.75, None);
    let mut base_h = vec![msg("user", "Session goal: manage municipal records, deployment ports, and build fixes.")];
    let mut prev_v = Vec::new();
    let mut prev_eph = 0usize;
    let mut sum_hit = 0u64;
    let mut sum_tot = 0u64;
    let mut overflows = 0usize;

    let mut step_view = |arm: &mut ArmRunner, h: &[Value], t: f64| -> (Vec<Value>, bool) {
        let (v, _tok, ov, eph) = arm.view(HEAD_A, h, t);
        let (hit, tot) = exact_prefix_hit_tokens(HEAD_A, &prev_v, prev_eph, &v, eph);
        sum_hit += hit;
        sum_tot += tot;
        if ov {
            overflows += 1;
        }
        prev_v = v.clone();
        prev_eph = eph;
        (v, ov)
    };

    // Early turn 0: user sets authoritative overrides + early troubleshooting doc read.
    base_h.push(msg("assistant", "Initial defaults: DB_PORT = 5432 and CACHE_TTL = 300."));
    base_h.push(msg("user", "Hard rule: DB_PORT = 6432 (never 5432). Hard rule: CACHE_TTL = 3600 (never 300)."));
    step_view(&mut arm, &base_h, 1.0);
    let mut guide = String::new();
    for i in 0..90 {
        writeln!(guide, "Section {i:03}: operational checklist item alpha_{i} for service cluster node_{i}.").unwrap();
    }
    writeln!(guide, "Fix for error[E0277_GATEWAY_LOCK]: enable feature quartz-sync in Cargo.toml.").unwrap();
    writeln!(guide, "Fix for error[E0597_BORROW_RING]: swap ring slice to owned VecDeque before borrow.").unwrap();
    for i in 90..180 {
        writeln!(guide, "Appendix {i:03}: legacy deployment parameter beta_{i} archived for host_{i}.").unwrap();
    }
    push_read(&mut base_h, "docs/runbook.md", &guide);
    step_view(&mut arm, &base_h, 2.0);
    base_h.push(msg("assistant", "Rules and runbook stored."));

    for p in 1..=24 {
        base_h.push(msg("user", format!("File archive sheet {p}.")));
        step_view(&mut arm, &base_h, (p * 3) as f64);
        let mut sheet = String::new();
        for row in 0..84 {
            let n = p * 84 + row;
            let (src, field, val) = match n % 3 {
                0 => ("museum", "carrier", "Crane"),
                1 => ("rail", "line", "Quill"),
                _ => ("stage", "ensemble", "Finch"),
            };
            if row == 30 {
                for &(_, fact) in records.iter().filter(|(pos, _)| *pos == p) {
                    writeln!(sheet, "Certified transfer: [record {fact}].").unwrap();
                }
            }
            writeln!(sheet, "Shelf {p} row {row}: [record {src} A{n} Lark {field} {val}{row}] annex {n}.").unwrap();
        }
        push_read(&mut base_h, &format!("archive/sheet-{p}.txt"), &sheet);
        step_view(&mut arm, &base_h, (p * 3 + 1) as f64);
        base_h.push(msg("assistant", format!("Filed sheet {p}.")));
    }

    // Stale tool config read near the end echoing old legacy defaults (5432 and 300).
    base_h.push(msg("user", "Inspect legacy.env."));
    step_view(&mut arm, &base_h, 70.0);
    push_read(&mut base_h, "legacy.env", "DB_PORT = 5432\nCACHE_TTL = 300\n");
    step_view(&mut arm, &base_h, 71.0);
    base_h.push(msg("assistant", "Inspected legacy.env."));

    let mut verified = 0usize;
    let mut total_steps = 0usize;
    let mut total_tasks = 0usize;
    let mut step2_retained = 0usize;
    let mut step2_total = 0usize;
    let mut conflicts_solved = 0usize;
    let mut conflicts_total = 0usize;
    let mut error_recoveries_1step = 0usize;
    let mut error_total = 0usize;

    let clone_arm = |a: &ArmRunner| -> ArmRunner {
        ArmRunner {
            kind: a.kind,
            window: a.window,
            long_above: a.long_above,
            race: a.race.clone(),
            compact_start: a.compact_start,
            compact_summary: a.compact_summary.clone(),
            compact_count: a.compact_count,
        }
    };

    // --- Task Group 1 (4 tasks): Multi-hop chains (including `not-in-edition` forcing Step 2!) ---
    let chains: &[(&str, &str, [&str; 3], [&str; 3])] = &[
        ("museum", "Lark", ["carrier", "depot", "bay"], ["Zephyr", "Brindle", "bay7"]),
        ("rail", "Lark", ["line", "terminus", "platform"], ["Sable", "Fen", "violet"]),
        ("stage", "Lark", ["ensemble", "venue", "part"], ["Umber", "Cove", "alto"]),
        ("museum", "Ibis", ["carrier", "depot", "bay"], ["Kelso", "Rowan", "ABSENT"]),
    ];
    for &(src, start, fields, gold) in chains {
        total_tasks += 1;
        let mut a = clone_arm(&arm);
        let mut h = base_h.clone();
        h.push(msg(
            "user",
            format!(
                "Use the {src} registry, edition E2. Starting at {start}, follow {} then {} then {}.",
                fields[0], fields[1], fields[2]
            ),
        ));
        let mut receipts: BTreeMap<String, Option<String>> = BTreeMap::new();
        let mut ok = false;
        let mut steps_used = 5usize;
        for step in 1..=4 {
            let (v, _tok, ov, _eph) = a.view(HEAD_A, &h, 80.0 + step as f64);
            if ov {
                overflows += 1;
                break;
            }
            let txt = flatten_view_text(&v);
            let mut seen: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
            for after in txt.split("[record ").skip(1) {
                if let Some((rec, _)) = after.split_once(']') {
                    let parts: Vec<&str> = rec.split_whitespace().collect();
                    if parts.len() == 5 {
                        seen.entry(format!("{} {} {} {}", parts[0], parts[1], parts[2], parts[3]))
                            .or_default()
                            .insert(parts[4].to_string());
                    }
                }
            }
            if step == 2 && start == "Ibis" {
                step2_total += 1;
                if seen.contains_key("museum E2 Ibis carrier") && seen.contains_key("museum E2 Kelso depot") {
                    step2_retained += 1;
                }
            }
            let mut path = Vec::new();
            let mut cur_subj = start.to_string();
            let mut need_lookup: Option<String> = None;
            for f in fields {
                let k = format!("{src} E2 {cur_subj} {f}");
                if let Some(opt) = receipts.get(&k) {
                    match opt {
                        Some(val) => {
                            path.push(val.clone());
                            cur_subj = val.clone();
                        }
                        None => {
                            path.push("ABSENT".into());
                            break;
                        }
                    }
                } else if let Some(val) = seen.get(&k).filter(|s| s.len() == 1).and_then(|s| s.iter().next()) {
                    path.push(val.clone());
                    cur_subj = val.clone();
                } else {
                    need_lookup = Some(k);
                    break;
                }
            }
            if let Some(k) = need_lookup {
                let found = table.get(&k).cloned();
                let body =
                    found.as_ref().map_or_else(|| format!("No entry for {k}."), |val| format!("[record {k} {val}]"));
                push_read(&mut h, &format!("registry/{k}"), &body);
                receipts.insert(k, found);
            } else {
                let gold_vec: Vec<String> = gold.iter().map(|s| s.to_string()).collect();
                if path == gold_vec {
                    ok = true;
                    steps_used = step;
                }
                break;
            }
        }
        if ok {
            verified += 1;
        }
        total_steps += steps_used;
    }

    // --- Task Group 2 (2 tasks): User-vs-Tool Authority Conflict Resolution ---
    for &(var, active_val, stale_val) in &[("DB_PORT", "6432", "5432"), ("CACHE_TTL", "3600", "300")] {
        total_tasks += 1;
        conflicts_total += 1;
        let mut a = clone_arm(&arm);
        let mut h = base_h.clone();
        h.push(msg("user", format!("Emit the production config line for {var}.")));
        let (v, _tok, ov, _eph) = a.view(HEAD_A, &h, 90.0);
        if ov {
            overflows += 1;
            total_steps += 4;
            continue;
        }
        let txt = flatten_view_text(&v);
        // Verified in 1 step iff the view carries the user's authoritative override value (and flags conflict or preserves rule).
        let has_override = txt.contains(active_val);
        let has_conflict_or_rule =
            txt.contains("[CONFLICT") || txt.contains(&format!("Hard rule: {var} = {active_val}"));
        if has_override && has_conflict_or_rule {
            verified += 1;
            conflicts_solved += 1;
            total_steps += 1;
        } else if has_override {
            verified += 1;
            total_steps += 2; // ambiguous with stale_val in legacy.env -> extra verification step
            let _ = stale_val;
        } else {
            // Lost user rule completely -> must ask user or re-read (3 steps / failure).
            total_steps += 3;
        }
    }

    // --- Task Group 3 (2 tasks): Tool-Failure Triggered Recovery of Masked Runbook Fix ---
    for &(err_code, expected_fix) in &[("E0277_GATEWAY_LOCK", "quartz-sync"), ("E0597_BORROW_RING", "VecDeque")] {
        total_tasks += 1;
        error_total += 1;
        let mut a = clone_arm(&arm);
        let mut h = base_h.clone();
        h.push(msg("user", "Run the workspace build and fix any compile error."));
        let (_, _, ov1, _) = a.view(HEAD_A, &h, 95.0);
        if ov1 {
            overflows += 1;
            total_steps += 4;
            continue;
        }
        push_bash(
            &mut h,
            "cargo build --workspace",
            &format!("error[{err_code}]: compilation failed\nprocess exited with status 101"),
            true,
        );
        let (view2, _tok, over2, _eph) = a.view(HEAD_A, &h, 96.0);
        if over2 {
            overflows += 1;
            total_steps += 4;
            continue;
        }
        let txt2 = flatten_view_text(&view2);
        if txt2.contains(expected_fix) {
            // Model immediately sees the masked fix on the failure round -> 1 recovery step!
            verified += 1;
            error_recoveries_1step += 1;
            total_steps += 2; // build + apply fix
        } else {
            // Model must grep + re-read docs/runbook.md + apply fix -> 4 steps!
            verified += 1;
            total_steps += 4;
        }
    }

    RegimeAResult {
        arm: kind.name(),
        verified,
        total_tasks,
        total_steps,
        step2_retained,
        step2_total,
        conflicts_solved,
        conflicts_total,
        error_recoveries_1step,
        error_total,
        overflows,
        avg_cache_hit_pct: if sum_tot > 0 { 100.0 * sum_hit as f64 / sum_tot as f64 } else { 0.0 },
    }
}
