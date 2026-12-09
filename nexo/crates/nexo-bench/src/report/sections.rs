//! The optional sections of `summary.md`: the closed-book control, graded parts, time and steps.

use super::*;

/// The closed-book control: for each task `X-closed` whose open twin `X` also ran, per arm the
/// open and the closed score and solves side by side. A closed run that solves the task answered
/// from memory of the text, so the open result for that task proves nothing about reading. A
/// closed score above zero alone is expected: parts the edits do not touch can be recalled.
pub(super) fn closed_book(records: &[Record], arms: &[&str]) -> String {
    let mut s = String::new();
    let mut tasks: Vec<&str> = Vec::new();
    for r in records {
        let twin = r.task.strip_suffix("-closed");
        if twin.is_some_and(|t| records.iter().any(|o| o.task == t)) && !tasks.contains(&r.task.as_str()) {
            tasks.push(&r.task);
        }
    }
    if tasks.is_empty() {
        return s;
    }
    s.push_str(
        "\n## Closed-book control\n\nThe same task with no book in the folder. Passing it means the answer came from \
         memory, not from reading (contaminated). A partial closed score is expected: the parts the edits do not \
         touch can be recalled.\n\n| task | arm | open score | open solved | closed score | closed solved | verdict |\n\
         |---|---|---|---|---|---|---|\n",
    );
    for closed in tasks {
        let open = closed.trim_end_matches("-closed");
        for arm in arms {
            let pick = |task: &str| -> Vec<&Record> {
                records.iter().filter(|r| r.task == task && r.arm == *arm && r.stop != Some(Stop::Budget)).collect()
            };
            let (o, c) = (pick(open), pick(closed));
            if o.is_empty() || c.is_empty() {
                continue;
            }
            let mean = |v: &[&Record]| v.iter().map(|r| r.score).sum::<f64>() / v.len() as f64;
            let solved = |v: &[&Record]| format!("{}/{}", v.iter().filter(|r| r.ok).count(), v.len());
            let verdict = if c.iter().any(|r| r.ok) { "CONTAMINATED: solved without the book" } else { "clean" };
            s.push_str(&format!(
                "| {open} | {arm} | {:.2} | {} | {:.2} | {} | {verdict} |\n",
                mean(&o),
                solved(&o),
                mean(&c),
                solved(&c)
            ));
        }
    }
    s
}

/// For each task whose runs have graded parts: every run's parts and each part's rate per arm,
/// then per arm the right parts and the cost (mean ± sd), the cost per right part, and the right
/// parts minus the first arm's (± the standard error of that difference). Runs stopped by the
/// budget are listed but left out of the rest.
pub(super) fn parts(records: &[Record], arms: &[&str]) -> String {
    let mut s = String::new();
    let mut tasks: Vec<&str> = Vec::new();
    for r in records.iter().filter(|r| !r.parts.is_empty()) {
        if !tasks.contains(&r.task.as_str()) {
            tasks.push(&r.task);
        }
    }
    let cut = |r: &Record| r.stop == Some(Stop::Budget);
    for task in tasks {
        let runs: Vec<&Record> = records.iter().filter(|r| r.task == task && !r.parts.is_empty()).collect();
        let unknown = runs.iter().any(|r| r.estimated);
        let ids: Vec<&str> = runs[0].parts.iter().map(|p| p.id.as_str()).collect();
        let ok = |r: &Record, id: &str| r.parts.iter().find(|p| p.id == id).and_then(|p| p.ok);
        let right = |r: &Record| ids.iter().filter(|id| ok(r, id) == Some(true)).count();
        let numbers: Vec<String> = (1..=ids.len()).map(|i| i.to_string()).collect();
        s.push_str(&format!(
            "\n## Parts of {task}\n\n1 right, x wrong, · not answered. Runs stopped by the budget are left out of \
             the rates and the means.\n\n| arm | run | {} | right | cost $ |\n|{}\n",
            numbers.join(" | "),
            "---|".repeat(ids.len() + 4)
        ));
        let mut means: Vec<(&str, Vec<f64>, Vec<f64>)> = Vec::new();
        for arm in arms {
            let mine: Vec<&Record> = runs.iter().copied().filter(|r| r.arm == *arm).collect();
            if mine.is_empty() {
                continue;
            }
            for r in &mine {
                let marks: Vec<&str> = ids
                    .iter()
                    .map(|id| match ok(r, id) {
                        Some(true) => "1",
                        Some(false) => "x",
                        None => "·",
                    })
                    .collect();
                let run = format!("#{}{}", r.rep, if cut(r) { " (budget)" } else { "" });
                s.push_str(&format!(
                    "| {arm} | {run} | {} | {} | {} |\n",
                    marks.join(" | "),
                    right(r),
                    usd(r.estimated, r.cost, 4)
                ));
            }
            let whole: Vec<&Record> = mine.into_iter().filter(|r| !cut(r)).collect();
            let rates: Vec<String> = ids
                .iter()
                .map(|id| format!("{}/{}", whole.iter().filter(|r| ok(r, id) == Some(true)).count(), whole.len()))
                .collect();
            s.push_str(&format!("| {arm} | rate | {} | | |\n", rates.join(" | ")));
            means.push((arm, whole.iter().map(|r| right(r) as f64).collect(), whole.iter().map(|r| r.cost).collect()));
        }
        let legend: Vec<String> = ids.iter().enumerate().map(|(i, id)| format!("{} `{id}`", i + 1)).collect();
        s.push_str(&format!("\n{}\n", legend.join(" · ")));
        let Some((base, base_right, _)) = means.first().cloned() else { continue };
        s.push_str(&format!(
            "\n| arm | runs | right | cost $ | $ per right | Δ right vs {base} |\n|---|---|---|---|---|---|\n"
        ));
        let pm = |(mean, sd): (f64, Option<f64>), places: usize| match sd {
            Some(d) => format!("{mean:.places$} ± {d:.places$}"),
            None => format!("{mean:.places$}"),
        };
        for (arm, rights, costs) in &means {
            let total: f64 = rights.iter().sum();
            let per = if unknown {
                "unknown".into()
            } else if total > 0.0 {
                format!("{:.4}", costs.iter().sum::<f64>() / total)
            } else {
                "–".into()
            };
            let delta = if *arm == base {
                String::new()
            } else {
                let ((a, sa), (b, sb)) = (spread(rights), spread(&base_right));
                let se = sa
                    .zip(sb)
                    .map(|(sa, sb)| (sa * sa / rights.len() as f64 + sb * sb / base_right.len() as f64).sqrt());
                match se {
                    Some(e) => format!("{:+.2} ± {e:.2}", a - b),
                    None => format!("{:+.2}", a - b),
                }
            };
            s.push_str(&format!(
                "| {arm} | {} | {} | {} | {per} | {delta} |\n",
                rights.len(),
                pm(spread(rights), 2),
                if unknown { "unknown".into() } else { pm(spread(costs), 4) }
            ));
        }
    }
    s
}

/// Wall time and tool time per arm, in seconds: where calls ran at once the time saved shows, not only the steps.
pub(super) fn time_section(records: &[Record], arms: &[&str]) -> String {
    let mut s = String::from(
        "\n## Time\n\nTotals over runs, in seconds. Tool time: one call running alone, two or more at once, and the time \
         that overlap saved. Results from before this was recorded show `-`.\n\n\
         | arm | wall s | tool alone s | tool at once s | saved s |\n|---|---|---|---|---|\n",
    );
    for arm in arms {
        let rows: Vec<&Record> = records.iter().filter(|r| r.arm == *arm && !r.contaminated).collect();
        let ms = |f: fn(&Record) -> u64| rows.iter().map(|r| f(r)).sum::<u64>() as f64 / 1000.0;
        let wall = rows.iter().map(|r| if r.wall_ms > 0 { r.wall_ms as f64 / 1000.0 } else { r.wall_s }).sum::<f64>();
        let timed = rows.iter().any(|r| r.wall_ms > 0);
        let cell = |v: f64| if timed { format!("{v:.1}") } else { "-".into() };
        s.push_str(&format!(
            "| {arm} | {wall:.1} | {} | {} | {} |\n",
            cell(ms(|r| r.tool_serial_ms)),
            cell(ms(|r| r.tool_overlap_ms)),
            cell(ms(|r| r.tool_saved_ms)),
        ));
    }
    s
}

/// Duplicate lines over all lines tools returned, for `rows` together.
pub(super) fn dup_percent(rows: &[&Record]) -> String {
    let c = rows.iter().fold(crate::counters::Counters::default(), |mut a, r| {
        a.dup_lines += r.counters.dup_lines;
        a.result_lines += r.counters.result_lines;
        a
    });
    format!("{:.1}", c.dup_percent())
}

/// Steps per run for each arm with their interval, and the runs that ended by the step cap or the
/// budget counted apart from the ones the agent finished. Runs the budget stopped are left out of
/// the steps.
pub(super) fn steps_table(records: &[Record], arms: &[&str]) -> String {
    let mut s = format!(
        "\n## Steps per run\n\nMean over the runs not stopped by the budget, with the 95% bootstrap interval over runs \
         (the mark \"not enough runs\" under {MIN_TASKS} runs).\n\n\
         | arm | runs | finished | hit step cap | stopped by budget | broke or timed out | steps per run |\n|---|---|---|---|---|---|---|\n"
    );
    for arm in arms {
        let mine: Vec<&Record> = records.iter().filter(|r| r.arm == *arm).collect();
        let whole: Vec<&Record> = mine.iter().copied().filter(|r| r.stop != Some(Stop::Budget)).collect();
        let steps: Vec<f64> = whole.iter().map(|r| r.steps as f64).collect();
        let d = Delta { mean: spread(&steps).0, ci: bootstrap(&steps, RESAMPLES, 0x6e65_786f) };
        let count = |stop: Stop| mine.iter().filter(|r| r.stop == Some(stop.clone())).count();
        let finished = mine.iter().filter(|r| r.finished).count();
        // A provider error, a timeout, a cancel or a panic ends a run without the agent finishing it; they stay in the
        // means, so the reader needs to see how many there were.
        let broke = mine
            .iter()
            .filter(|r| matches!(r.stop, Some(Stop::Error | Stop::Timeout | Stop::Cancelled | Stop::Other(_))))
            .count();
        s.push_str(&format!(
            "| {arm} | {} | {finished} | {} | {} | {broke} | {} |\n",
            mine.len(),
            count(Stop::MaxSteps),
            count(Stop::Budget),
            delta(d, 1.0, 1, whole.len() >= MIN_TASKS).replacen('+', "", 1)
        ));
    }
    s
}

/// Unbiased combinatorial `pass^k = C(c, k) / C(n, k)` reliability estimator.
fn pass_hat_k(n: usize, c: usize, k: usize) -> f64 {
    if k == 0 || n == 0 || c < k || n < k {
        return 0.0;
    }
    let mut prod = 1.0f64;
    for i in 0..k {
        prod *= (c - i) as f64 / (n - i) as f64;
    }
    prod.clamp(0.0, 1.0)
}

/// Causal subset breakdown (`rewrites > 0` where the candidate modified the view vs `rewrites == 0`
/// where it stayed silent) alongside multi-seed `pass^k` reliability per arm.
pub(super) fn causal_and_pass_k(records: &[Record], arms: &[&str]) -> String {
    if arms.len() < 2 {
        return String::new();
    }
    let base = arms[0];
    let unknown = records.iter().any(|r| r.estimated);
    let mut out = String::new();
    let mut rows = Vec::new();
    for &arm in &arms[1..] {
        let mut base_by: std::collections::BTreeMap<(&str, u32), &Record> = std::collections::BTreeMap::new();
        let mut cand_by: std::collections::BTreeMap<(&str, u32), &Record> = std::collections::BTreeMap::new();
        for r in records.iter().filter(|r| !r.contaminated && r.stop != Some(Stop::Budget)) {
            if r.arm == base {
                base_by.insert((r.task.as_str(), r.rep), r);
            } else if r.arm == arm {
                cand_by.insert((r.task.as_str(), r.rep), r);
            }
        }
        let mut causal = Vec::new();
        let mut non_causal = Vec::new();
        for (k, b) in base_by {
            if let Some(&c) = cand_by.get(&k) {
                if c.rewrites > 0 {
                    causal.push((b, c));
                } else {
                    non_causal.push((b, c));
                }
            }
        }
        if causal.is_empty() && non_causal.is_empty() {
            continue;
        }
        for (label, subset) in [("causal (rewrites > 0)", &causal), ("non-causal (rewrites == 0)", &non_causal)] {
            if subset.is_empty() {
                continue;
            }
            let n = subset.len() as f64;
            let b_pass = subset.iter().filter(|(b, _)| b.ok).count();
            let c_pass = subset.iter().filter(|(_, c)| c.ok).count();
            let b_cost: f64 = subset.iter().map(|(b, _)| b.cost).sum();
            let c_cost: f64 = subset.iter().map(|(_, c)| c.cost).sum();
            let b_steps: f64 = subset.iter().map(|(b, _)| b.steps as f64).sum();
            let c_steps: f64 = subset.iter().map(|(_, c)| c.steps as f64).sum();
            let mut by_task: std::collections::BTreeMap<&str, (usize, usize, usize)> =
                std::collections::BTreeMap::new();
            for &(b, c) in subset {
                let e = by_task.entry(b.task.as_str()).or_insert((0, 0, 0));
                e.0 += 1;
                e.1 += usize::from(b.ok);
                e.2 += usize::from(c.ok);
            }
            let min_n = by_task.values().map(|v| v.0).min().unwrap_or(1).max(1);
            let k_eval = min_n.min(3);
            let tasks_f = by_task.len().max(1) as f64;
            let b_pk = 100.0 * by_task.values().map(|&(tn, bc, _)| pass_hat_k(tn, bc, k_eval)).sum::<f64>() / tasks_f;
            let c_pk = 100.0 * by_task.values().map(|&(tn, _, cc)| pass_hat_k(tn, cc, k_eval)).sum::<f64>() / tasks_f;
            let cost_cell = if unknown {
                "unknown".to_string()
            } else if b_cost > 1e-9 {
                format!("{:+.1}%", 100.0 * (c_cost - b_cost) / b_cost)
            } else {
                "0.0%".to_string()
            };
            let step_cell = if b_steps > 1e-9 {
                format!("{:+.1}%", 100.0 * (c_steps - b_steps) / b_steps)
            } else {
                "0.0%".to_string()
            };
            rows.push(format!(
                "| {arm} | {label} | {} | {:.1}% → {:.1}% | pass^{k_eval}: {:.1}% → {:.1}% | {cost_cell} | {step_cell} |\n",
                subset.len(),
                100.0 * b_pass as f64 / n,
                100.0 * c_pass as f64 / n,
                b_pk,
                c_pk,
            ));
        }
    }
    if rows.is_empty() {
        return out;
    }
    out.push_str(&format!(
        "\n## Causal subset & pass^k (vs {base})\n\nPaired non-budget runs split by whether the candidate actually modified the view (`rewrites > 0`) or stayed silent (`rewrites == 0`, noise-floor check).\n\n\
         | arm | subset | pairs | solved ({base} → arm) | reliability | Δ cost | Δ steps |\n|---|---|---|---|---|---|---|\n"
    ));
    for r in rows {
        out.push_str(&r);
    }
    out
}
