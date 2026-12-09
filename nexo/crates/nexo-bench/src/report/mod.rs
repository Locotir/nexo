//! `summary.md`: the settings, one row per arm (totals), the arms paired with the first one by
//! task, the graded parts of tasks that have them, then one row per run. `results.jsonl` has every
//! number; this is the short view.

mod sections;
#[cfg(test)]
mod tests;

use crate::client::Stop;
use crate::run::Record;
use crate::stats::{bootstrap, paired, spread, Delta, RESAMPLES};
use sections::*;

/// Fewest tasks, and fewest runs per task and arm, for which an interval is shown as one.
pub const MIN_TASKS: usize = 5;
pub const MIN_REPEATS: usize = 3;

/// What the summary's header says about the benchmark.
pub struct Header {
    pub model: String,
    pub upstream: String,
    /// The nexo commit measured.
    pub commit: String,
    pub max_steps: u32,
    pub max_tokens: Option<u32>,
    pub temperature: Option<f32>,
    pub repeats: u32,
    pub budget: Option<f64>,
    /// Tasks this machine could not run, with why.
    pub skipped: Vec<String>,
    /// How the arms were ordered in each repeat (none: not known, rebuilt from results).
    pub arm_order: Option<String>,
    /// The prices given with `--price`, as the summary shows them (none: nexo's own for the model).
    pub price: Option<String>,
    /// Why the benchmark stopped early, if it did.
    pub stopped: Option<String>,
    /// What every priced reply cost, runs that ended in an error included (none: the records' sum).
    pub spent: Option<f64>,
    /// The command that repeats the benchmark, for the Polyglot section.
    pub repro: Option<String>,
}

/// The columns after the arm or the run, in both tables. What counts is what a solved task costs
/// (every check passed): a cheap run that does not solve it saved nothing, so `$ / solved` and
/// `steps / solved` come first and spread the cost of the failed runs over the solved ones.
const COLUMNS: [&str; 21] = [
    "solved",
    "$ / solved",
    "steps / solved",
    "score",
    "steps",
    "requests",
    "input",
    "cache read",
    "cache write",
    "output",
    "cost $",
    "wall s",
    "tool errors",
    "final view",
    "max view",
    "compactions",
    "rewrites",
    "recall calls",
    "re-reads",
    "needless",
    "dup lines %",
];

/// A header read from the records themselves, for reports rebuilt from old results.
pub fn header_of(records: &[Record]) -> Header {
    let first = records.first().cloned().unwrap_or_default();
    Header {
        model: first.model,
        upstream: String::from("n/a (rebuilt from results.jsonl)"),
        commit: first.commit,
        max_steps: first.max_steps,
        max_tokens: first.max_tokens,
        temperature: first.temperature,
        repeats: records.iter().map(|r| r.rep + 1).max().unwrap_or(1),
        budget: None,
        price: None,
        arm_order: None,
        skipped: vec![],
        stopped: None,
        spent: None,
        repro: None,
    }
}

/// The settings the records do not agree on, if any. A forced context window, `close_on_verified` (it
/// changes the recorded stop and the score) and the run time limit count: results made with unlike values
/// are not comparable. Prices are not recorded, so a price difference cannot be seen here; the cost column
/// shows it.
fn mixed(records: &[Record]) -> Option<String> {
    let key = |r: &Record| {
        (
            r.model.clone(),
            r.commit.clone(),
            r.temperature,
            r.max_steps,
            r.max_tokens,
            r.window,
            r.close_on_verified,
            r.run_timeout_s,
        )
    };
    let mut groups: Vec<_> = Vec::new();
    for r in records {
        if !groups.contains(&key(r)) {
            groups.push(key(r));
        }
    }
    if groups.len() < 2 {
        return None;
    }
    let list: Vec<String> = groups
        .iter()
        .map(|(m, c, t, s, k, w, v, o)| {
            format!(
                "{m} @ {c}, temperature {}, max steps {s}, max tokens {}, context window {}, close on verified {}, run time limit {}",
                t.map_or("default".into(), |t| t.to_string()),
                k.map_or("default".into(), |n| n.to_string()),
                w.map_or("default".into(), |n| n.to_string()),
                if *v { "on" } else { "off" },
                o.map_or("none".into(), |n| format!("{n} s"))
            )
        })
        .collect();
    Some(format!(
        "**Mixed settings**: these results come from {} different setups, so the header above is only the first \
         record's and arms are not comparable across them: {}.",
        groups.len(),
        list.join("; ")
    ))
}

/// A note when some runs are recorded as sealed and others are not. A machine without unprivileged user namespaces runs
/// the tasks that are not marked sealed open (network on, host files visible), so one results file can mix both and
/// the open runs are checked only by the contamination scan. Records from before the field existed carry no value
/// and read as not sealed even when their task ran sealed, so the line says "not recorded as sealed" and is only
/// shown when at least one run was recorded as sealed.
fn isolation(records: &[Record]) -> Option<String> {
    let sealed = records.iter().filter(|r| r.sealed).count();
    let open = records.len() - sealed;
    if sealed == 0 || open == 0 {
        return None;
    }
    Some(format!(
        "**Mixed isolation**: {sealed} run(s) ran sealed and {open} are not recorded as sealed (older results files carry no value, otherwise network on and host files visible); those are checked only by the contamination scan."
    ))
}

/// `x` dollars, or `unknown` when the model has no known price.
fn usd(unknown: bool, x: f64, places: usize) -> String {
    if unknown {
        "unknown".into()
    } else {
        format!("{x:.places$}")
    }
}

/// Prices given on the command line, as the summary shows them.
pub fn price_line(p: &nexo_core::Pricing) -> String {
    let write = if p.cache_write > 0.0 { format!(", ${} a cache write", p.cache_write) } else { String::new() };
    format!(
        "${} input on a cache miss, ${} on a cache hit, ${} output{write}, per million tokens",
        p.input, p.cache_read, p.output
    )
}

/// The summary of `records` in Markdown.
pub fn summary(h: &Header, records: &[Record]) -> String {
    let recorded: f64 = records.iter().map(|r| r.cost).sum();
    // what the provider billed: runs that ended in an error (no record) spent money too
    let total = h.spent.unwrap_or(recorded).max(recorded);
    let estimated = records.iter().any(|r| r.estimated);
    let mut s = format!(
        "# nexo bench\n\n| model | commit | max steps | max tokens | temperature | repeats | budget | spent |\n\
         |---|---|---|---|---|---|---|---|\n| `{}` | `{}` | {} | {} | {} | {} | {} | **{}** |\n\nUpstream: {}\n",
        h.model,
        h.commit,
        h.max_steps,
        h.max_tokens.map_or("default".into(), |n| n.to_string()),
        h.temperature.map_or("default".into(), |t| t.to_string()),
        h.repeats,
        h.budget.map_or("none".into(), |b| format!("${b}")),
        if estimated { "unknown".into() } else { format!("${total:.4}") },
        h.upstream,
    );
    if !estimated && total - recorded >= 0.00005 {
        s.push_str(&format!("\nOf what was spent, ${:.4} went to runs that were skipped.\n", total - recorded));
    }
    if let Some(p) = &h.price {
        s.push_str(&format!("\nPrices given with --price: {p}.\n"));
    }
    if estimated {
        s.push_str("\nPrices unknown: nexo has no price list for this model, so costs are shown as unknown, not guessed from another vendor (--price gives them).\n");
    }
    if let Some(order) = &h.arm_order {
        s.push_str(&format!("\nArm order: {order}.\n"));
    }
    if let Some(m) = mixed(records) {
        s.push_str(&format!("\n{m}\n"));
    }
    if let Some(m) = isolation(records) {
        s.push_str(&format!("\n{m}\n"));
    }
    if let Some(why) = &h.stopped {
        s.push_str(&format!("\n**Stopped early**: {why}.\n"));
    }
    for why in &h.skipped {
        s.push_str(&format!("\nSkipped: {why}\n"));
    }
    let dirty = records.iter().filter(|r| r.contaminated).count();
    let clean: Vec<Record> = records.iter().filter(|r| !r.contaminated).cloned().collect();
    let mut arms: Vec<&str> = Vec::new();
    for r in records {
        if !arms.contains(&r.arm.as_str()) {
            arms.push(&r.arm);
        }
    }
    if arms.is_empty() {
        return s;
    }
    if let Some(p) = crate::polyglot::report::section(h.repro.as_deref(), records) {
        s.push_str(&p);
    }
    s.push_str("\n## Arms\n\nScore and views are means over runs; the other counts are totals. Runs that reached outside their folders (contaminated) are left out of the numbers and counted apart. Runs stopped by the budget are in these numbers but not in the paired table, which is why they are counted in their own column.\n\n");
    s.push_str(&header(&["arm", "settings", "runs", "contaminated", "budget stops"]));
    for arm in &arms {
        let all: Vec<&Record> = records.iter().filter(|r| r.arm == *arm).collect();
        let rows: Vec<&Record> = all.iter().copied().filter(|r| !r.contaminated).collect();
        let bad = all.len() - rows.len();
        let budget_stops = all.iter().filter(|r| r.stop == Some(Stop::Budget)).count();
        s.push_str(&row(
            &[arm.to_string(), settings(all[0]), rows.len().to_string(), bad.to_string(), budget_stops.to_string()],
            &numbers(&rows),
        ));
    }
    s.push_str(&time_section(records, &arms));
    let base = arms[0];
    let pairs: Vec<_> = arms[1..].iter().filter_map(|a| paired(records, base, a)).collect();
    if !pairs.is_empty() {
        s.push_str(&format!(
            "\n## Paired with {base}\n\nPer task (repeats averaged), arm minus {base}; mean and 95% bootstrap \
             interval over tasks. Runs stopped by the budget are left out. With fewer than {MIN_TASKS} tasks or {MIN_REPEATS} runs \
             per task and arm the interval is not shown: the mark \"not enough runs\" stands in its place.\n\n| arm | tasks | min runs | Δ score (points) | Δ cost $ | Δ steps | Δ recall calls | Δ re-reads (naive) | Δ needless | Δ dup lines (points) | Δ wall s |\n|---|---|---|---|---|---|---|---|---|---|---|\n"
        ));
        let unknown = records.iter().any(|r| r.estimated);
        for p in &pairs {
            let enough = p.tasks >= MIN_TASKS && p.reps_min >= MIN_REPEATS;
            let d = |d: Delta, k: f64, places: usize| delta(d, k, places, enough);
            s.push_str(&format!(
                "| {} | {} | {} | {} | {} | {} | {} | {} | {} | {} | {} |\n",
                p.arm,
                p.tasks,
                p.reps_min,
                d(p.score, 100.0, 1),
                if unknown { "unknown".into() } else { d(p.cost, 1.0, 4) },
                d(p.steps, 1.0, 1),
                d(p.recalls, 1.0, 1),
                d(p.re_reads, 1.0, 1),
                d(p.needless, 1.0, 1),
                d(p.dup, 1.0, 1),
                d(p.wall, 1.0, 1)
            ));
        }
        let left_out: Vec<&str> = pairs.iter().flat_map(|p| p.excluded.iter().map(String::as_str)).collect();
        if !left_out.is_empty() {
            let mut left_out = left_out;
            left_out.sort();
            left_out.dedup();
            s.push_str(&format!("\nLeft out (stopped by the budget): {}.\n", left_out.join(", ")));
        }
        let mut dirty_runs: Vec<&str> = pairs.iter().flat_map(|p| p.contaminated.iter().map(String::as_str)).collect();
        dirty_runs.sort();
        dirty_runs.dedup();
        if !dirty_runs.is_empty() {
            s.push_str(&format!("\nLeft out (contaminated): {}.\n", dirty_runs.join(", ")));
        }
        for p in pairs.iter().filter(|p| p.capped > 0) {
            s.push_str(&format!(
                "\n{}: {} run(s) of {} and {base} hit the step cap; kept, counted apart.\n",
                p.arm, p.capped, p.arm
            ));
        }
    }
    s.push_str(&causal_and_pass_k(&clean, &arms));
    s.push_str(&steps_table(&clean, &arms));
    s.push_str(&parts(&clean, &arms));
    s.push_str(&closed_book(&clean, &arms));
    if dirty > 0 {
        s.push_str(&format!(
            "\n## Contaminated runs\n\n{dirty} run(s) used absolute paths outside their working directory, so they may have read the answer elsewhere; they are left out of the means and deltas above.\n\n| task | arm | paths |\n|---|---|---|\n"
        ));
        for r in records.iter().filter(|r| r.contaminated) {
            let paths: Vec<String> = r.outside.iter().map(|p| format!("`{p}`")).collect();
            s.push_str(&format!("| {} #{} | {} | {} |\n", r.task, r.rep, r.arm, paths.join(", ")));
        }
    }
    s.push_str("\n## Runs\n\n");
    s.push_str(&header(&["task", "arm"]));
    for r in records {
        let mut task = r.task.clone();
        if h.repeats > 1 {
            task.push_str(&format!(" #{}", r.rep));
        }
        if !r.finished {
            task.push_str(" (stopped)");
        }
        if r.contaminated {
            task.push_str(" (contaminated)");
        }
        s.push_str(&row(&[task, r.arm.clone()], &numbers(&[r])));
    }
    s
}

/// What sets an arm apart: its policy and parameters.
fn settings(r: &Record) -> String {
    match (r.policy.as_str(), r.compact_at) {
        ("compact", Some(at)) => format!("compact at {at}"),
        (p, _) if !r.spec.is_empty() => format!("{p} `{}`", r.spec),
        (p, _) => p.to_string(),
    }
}

fn header(first: &[&str]) -> String {
    let names: Vec<&str> = first.iter().chain(COLUMNS.iter()).copied().collect();
    format!("| {} |\n|{}\n", names.join(" | "), "---|".repeat(names.len()))
}

fn row(first: &[String], rest: &[String]) -> String {
    format!("| {} | {} |\n", first.join(" | "), rest.join(" | "))
}

/// [`COLUMNS`] over `rows`: score and views averaged, the rest summed.
fn numbers(rows: &[&Record]) -> Vec<String> {
    let sum = |f: fn(&Record) -> f64| rows.iter().map(|r| f(r)).sum::<f64>();
    let mean = |f: fn(&Record) -> f64| sum(f) / rows.len().max(1) as f64;
    let solved = rows.iter().filter(|r| r.ok).count();
    let unknown = rows.iter().any(|r| r.estimated);
    vec![
        format!("{solved}/{}", rows.len()),
        if solved == 0 { "-".into() } else { usd(unknown, sum(|r| r.cost) / solved as f64, 4) },
        if solved == 0 { "-".into() } else { format!("{:.1}", sum(|r| r.steps as f64) / solved as f64) },
        format!("{:.2}%", mean(|r| r.score) * 100.0),
        format!("{}", sum(|r| r.steps as f64)),
        format!("{}", sum(|r| r.requests as f64)),
        format!("{}", sum(|r| r.input as f64)),
        format!("{}", sum(|r| r.cache_read as f64)),
        format!("{}", sum(|r| r.cache_write as f64)),
        format!("{}", sum(|r| r.output as f64)),
        usd(rows.iter().any(|r| r.estimated), sum(|r| r.cost), 4),
        format!("{:.1}", sum(|r| r.wall_s)),
        format!("{}", sum(|r| r.tool_errors as f64)),
        format!("{:.0}", mean(|r| r.final_view_tokens as f64)),
        format!("{:.0}", mean(|r| r.max_view_tokens as f64)),
        format!("{}", sum(|r| r.compactions as f64)),
        format!("{}", sum(|r| r.rewrites as f64)),
        format!("{}", sum(|r| r.counters.recall_calls as f64)),
        format!("{}", sum(|r| r.counters.re_reads as f64)),
        format!("{}", sum(|r| r.counters.needless.len() as f64)),
        dup_percent(rows),
    ]
}

/// `d` scaled by `k` with `places` decimals, then its interval, or the mark when `enough` is false.
fn delta(d: Delta, k: f64, places: usize, enough: bool) -> String {
    let n = |x: f64| format!("{:+.*}", places, x * k);
    match d.ci {
        _ if !enough => format!("{} (not enough runs)", n(d.mean)),
        Some((lo, hi)) => format!("{} [{}, {}]", n(d.mean), n(lo), n(hi)),
        None => n(d.mean),
    }
}
