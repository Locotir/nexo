//! Reading the reports of a step into its outcome.

use super::*;

/// The last JSON array of strings in a report. No array, or only arrays of something else: why not.
pub fn parse_list(report: &str) -> Result<Vec<String>, String> {
    let mut found: Option<Vec<String>> = None;
    let mut any = false;
    let mut from = 0;
    for (i, c) in report.char_indices() {
        // an array inside one already read is part of it
        if c != '[' || i < from {
            continue;
        }
        let mut it = serde_json::Deserializer::from_str(&report[i..]).into_iter::<Value>();
        if let Some(Ok(Value::Array(a))) = it.next() {
            from = i + it.byte_offset();
            any = true;
            let strings: Option<Vec<String>> = a.iter().map(|v| v.as_str().map(str::to_string)).collect();
            if strings.is_some() {
                found = strings;
            }
        }
    }
    match (found, any) {
        (Some(items), _) => Ok(items),
        (None, true) => Err("the report has a JSON array, but not one of strings".into()),
        (None, false) => Err("the report has no JSON array of strings at its end".into()),
    }
}

/// Which of `answers` a report begins with: ignoring case and the characters before its first letter or digit; the
/// longest entry wins when one begins with another.
pub(super) fn answer_of(report: &str, answers: &[String]) -> Option<usize> {
    let rest = answer_key(report);
    answers
        .iter()
        .enumerate()
        .map(|(i, a)| (i, answer_key(a)))
        .filter(|(_, a)| !a.is_empty() && rest.starts_with(a.as_str()))
        .max_by_key(|(_, a)| a.chars().count())
        .map(|(i, _)| i)
}

/// `REAL 2 of 3, NOT REAL 1 of 3` for the copies of one item, only when every copy began with one of `answers`.
pub(super) fn count_line(copies: &[&str], answers: &[String]) -> Option<String> {
    if copies.len() < 2 || answers.is_empty() {
        return None;
    }
    let mut counts = vec![0usize; answers.len()];
    for r in copies {
        counts[answer_of(r, answers)?] += 1;
    }
    let parts: Vec<String> = answers
        .iter()
        .zip(&counts)
        .filter(|(_, n)| **n > 0)
        .map(|(a, n)| format!("{a} {n} of {}", copies.len()))
        .collect();
    Some(parts.join(", "))
}

/// One line of an item, for a header.
pub(super) fn one_line(text: &str, max: usize) -> String {
    let line = text.lines().next().unwrap_or("").trim();
    let cut: String = line.chars().take(max).collect();
    if line.chars().count() > max || text.trim().lines().count() > 1 {
        format!("{cut} ...")
    } else {
        cut
    }
}

pub(super) fn finish_step(
    step: &Step,
    phase: usize,
    mine: &[(&Unit, &Option<Done>)],
    stop: Option<Stop>,
) -> StepOutcome {
    let mut o = unrun(step, phase, State::Ok);
    let (mut ok, mut failed, mut unrun_n) = (0usize, 0usize, 0usize);
    let mut first_error: Option<String> = None;
    let (mut first, mut last): (Option<Instant>, Option<Instant>) = (None, None);
    let mut seen = std::collections::HashSet::new();
    let mut all_items: Vec<String> = Vec::new();
    let (mut merged, mut unmetered) = (0usize, 0usize);
    for (_, d) in mine {
        let Some(d) = d else {
            unrun_n += 1;
            continue;
        };
        if d.ran {
            o.agents += 1;
        }
        o.tokens += d.tokens;
        // a sub-agent that reported and gave no usage: it counts as 0 tokens, and the result says so. One that
        // failed, was stopped or errored before any usage had nothing to report it with.
        if d.ran && d.tokens == 0 && d.result.is_ok() {
            unmetered += 1;
        }
        first = first.into_iter().chain(d.started).min();
        last = last.into_iter().chain(d.ended).max();
        match &d.result {
            Ok(_) => {
                ok += 1;
                for i in &d.items {
                    if seen.insert(i.clone()) {
                        all_items.push(i.clone());
                    } else {
                        merged += 1;
                    }
                }
            }
            Err(e) => {
                failed += 1;
                first_error.get_or_insert_with(|| e.clone());
            }
        }
    }
    o.secs = match (first, last) {
        (Some(a), Some(b)) => b.duration_since(a).as_secs(),
        _ => 0,
    };
    if merged > 0 {
        o.notes.push(format!("{merged} equal item{} merged", if merged == 1 { "" } else { "s" }));
    }
    if unmetered > 0 {
        o.notes.push(format!(
            "token use was not reported for {unmetered} sub-agent{}; {} counted as 0 tokens",
            if unmetered == 1 { "" } else { "s" },
            if unmetered == 1 { "it is" } else { "they are" }
        ));
    }
    if all_items.len() > MAX_ITEMS {
        o.notes.push(format!(
            "it returned {} items; the first {MAX_ITEMS} are used and the rest are left out",
            all_items.len()
        ));
        all_items.truncate(MAX_ITEMS);
    }
    if step.list && mine.is_empty() {
        o.notes.push("there was nothing to run it on".into());
    }
    o.items = all_items;
    o.parts = join(step, mine);
    o.state = if ok == mine.len() {
        State::Ok
    } else if ok > 0 {
        State::Partial { missing: failed + unrun_n }
    } else if failed == 0 && unrun_n > 0 {
        State::NotRun(stop.map_or_else(|| "the run was stopped".into(), Stop::text))
    } else {
        State::Failed(first_error.unwrap_or_else(|| "it ended without a report".into()))
    };
    o
}

/// The reports of a step: a step with one sub-agent gives its report as it is; with several, each has a header, and
/// the copies of an item that all gave one of `answers` get a count line first.
pub(super) fn join(step: &Step, mine: &[(&Unit, &Option<Done>)]) -> Vec<Part> {
    let reports: Vec<(&Unit, &str)> = mine
        .iter()
        .filter_map(|(u, d)| match d.as_ref().map(|d| &d.result) {
            Some(Ok(r)) => Some((*u, r.as_str())),
            _ => None,
        })
        .collect();
    if step.each.is_none() && step.votes == 1 {
        return reports
            .first()
            .map(|(_, r)| Part { count: None, head: String::new(), text: r.to_string() })
            .into_iter()
            .collect();
    }
    let mut out = Vec::new();
    let mut last: Option<Option<usize>> = None;
    for (u, r) in &reports {
        let item = u.item.as_ref().map(|(n, _)| *n);
        let mut count = None;
        if step.votes > 1 && last != Some(item) {
            // a new item: the count of its copies, when every copy ended with a report
            let copies: Vec<&str> =
                reports.iter().filter(|(o, _)| o.item.as_ref().map(|(n, _)| *n) == item).map(|(_, r)| *r).collect();
            let all = mine.iter().filter(|(o, _)| o.item.as_ref().map(|(n, _)| *n) == item).count();
            if copies.len() == all {
                count = count_line(&copies, &step.answers)
                    .map(|line| format!("{}{line}", item.map_or(String::new(), |n| format!("item {n}: "))));
            }
        }
        last = Some(item);
        let mut head = format!("--- {} #{}", step.id, u.number);
        if let Some((n, t)) = &u.item {
            head.push_str(&format!(" (item {n}: {})", one_line(t, 80)));
        }
        if let Some(c) = u.copy {
            head.push_str(&format!(" (copy {c})"));
        }
        head.push_str(" ---");
        out.push(Part { count, head, text: r.trim_end().to_string() });
    }
    out
}
