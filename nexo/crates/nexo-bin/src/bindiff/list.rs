//! The list of functions that changed, were added or removed.

use super::*;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(super) enum Status {
    Changed,
    Added,
    Removed,
    Same,
}

impl Status {
    pub(super) fn word(self) -> &'static str {
        match self {
            Status::Changed => "changed",
            Status::Added => "added",
            Status::Removed => "removed",
            Status::Same => "same",
        }
    }
}

/// One row of the list.
pub(super) struct Entry {
    pub(super) status: Status,
    pub(super) a: Option<usize>,
    pub(super) b: Option<usize>,
    pub(super) by: Option<By>,
    /// Same code, but a call or pointer now goes to another function or global.
    pub(super) elsewhere: bool,
    /// An added (removed) function has the code of this removed (added) one.
    pub(super) twin: Option<usize>,
}

pub(super) fn status_of(p: &Pairs, a: &Side, b: &Side, i: usize, j: usize) -> (Status, bool) {
    if a.sums[i].hash != b.sums[j].hash {
        (Status::Changed, false)
    } else if !same_targets(p, a, b, i, j) {
        (Status::Changed, true)
    } else {
        (Status::Same, false)
    }
}

pub(super) fn entries(p: &Pairs, a: &Side, b: &Side) -> Vec<Entry> {
    let mut out = Vec::new();
    let mut gone: HashMap<u64, usize> = HashMap::new();
    let mut new: HashMap<u64, usize> = HashMap::new();
    for i in (0..a.funcs.len()).filter(|&i| p.ab[i].is_none() && a.sums[i].insns >= TWIN_INSNS) {
        gone.entry(a.sums[i].hash).or_insert(i);
    }
    for j in (0..b.funcs.len()).filter(|&j| p.ba[j].is_none() && b.sums[j].insns >= TWIN_INSNS) {
        new.entry(b.sums[j].hash).or_insert(j);
    }
    for i in 0..a.funcs.len() {
        let e = match p.ab[i] {
            Some(j) => {
                let (status, elsewhere) = status_of(p, a, b, i, j);
                Entry { status, a: Some(i), b: Some(j), by: p.by[i], elsewhere, twin: None }
            }
            None => {
                let twin = new.get(&a.sums[i].hash).copied().filter(|&j| same_data(&a.sums[i].data, &b.sums[j].data));
                Entry { status: Status::Removed, a: Some(i), b: None, by: None, elsewhere: false, twin }
            }
        };
        out.push(e);
    }
    for j in (0..b.funcs.len()).filter(|&j| p.ba[j].is_none()) {
        let twin = gone.get(&b.sums[j].hash).copied().filter(|&i| same_data(&a.sums[i].data, &b.sums[j].data));
        out.push(Entry { status: Status::Added, a: None, b: Some(j), by: None, elsewhere: false, twin });
    }
    let addr = |e: &Entry| match (e.a, e.b) {
        (Some(i), _) => a.funcs[i].start,
        (None, Some(j)) => b.funcs[j].start,
        _ => 0,
    };
    out.sort_by_key(|e| (e.status, addr(e)));
    out
}

#[allow(clippy::too_many_arguments)]
pub(super) fn list(
    sa: &Side,
    sb: &Side,
    p: &Pairs,
    re: Option<&regex::Regex>,
    grep: Option<&str>,
    all: bool,
    base: &str,
    from: Option<u64>,
    budget: usize,
) -> Result<Output> {
    let found = entries(p, sa, sb);
    let count = |s: Status| found.iter().filter(|e| e.status == s).count();
    let (changed, added, removed, same) =
        (count(Status::Changed), count(Status::Added), count(Status::Removed), count(Status::Same));
    let hit = |s: &Side, i: Option<usize>| {
        i.is_some_and(|i| {
            let f = &s.funcs[i];
            re.is_none_or(|r| {
                r.is_match(s.name(i))
                    || r.is_match(&f.name)
                    || s.img.raw_name_at(f.start).is_some_and(|n| r.is_match(n))
            })
        })
    };
    let shown: Vec<&Entry> =
        found.iter().filter(|e| all || e.status != Status::Same).filter(|e| hit(sa, e.a) || hit(sb, e.b)).collect();
    let path = |s: &Side| shell_word(&s.img.path.display().to_string());
    let mut by: Vec<(By, usize)> =
        By::ALL.iter().map(|&w| (w, p.by.iter().filter(|x| **x == Some(w)).count())).filter(|&(_, n)| n > 0).collect();
    by.sort_by_key(|&(w, n)| (std::cmp::Reverse(n), w as u8));
    let mut head = vec![format!(
        "diff {} -> {}: {} functions -> {}; {changed} changed, {added} added, {removed} removed, {same} same",
        path(sa),
        path(sb),
        sa.funcs.len(),
        sb.funcs.len()
    )];
    head.push(if by.is_empty() {
        "matched: none".to_string()
    } else {
        let parts: Vec<String> = by.iter().map(|(w, n)| format!("{n} by {}", w.word())).collect();
        format!("matched: {}", parts.join(", "))
    });
    if sa.img.sha256 == sb.img.sha256 {
        head.push("the two files are the same bytes".into());
    }
    if by.iter().any(|&(w, _)| w == By::Callees) {
        head.push("note: a pair matched by callees only is a guess; check it with its instruction diff".into());
    }
    if p.capped {
        head.push(format!(
            "note: pairing stopped after {MAX_ROUNDS} rounds; some added and removed functions may be pairs not found"
        ));
    }
    if let Some(e) = found.iter().find(|e| e.status == Status::Changed) {
        let i = e.a.unwrap_or(0);
        let t = match sa.names[i] {
            Some(n) if sa.funcs.iter().filter(|f| f.name == n).count() == 1 => shell_word(n),
            _ => format!("{:#x}", sa.funcs[i].start),
        };
        head.push(format!("next: {base} {t}  (its instructions side by side)"));
    }
    pub(super) enum L<'e> {
        Text(String),
        Fn(&'e Entry),
    }
    let mut items: Vec<L> = head.into_iter().map(L::Text).collect();
    items.push(L::Text(format!("{:<8} {:<10}  {:<10}  {:<18}  name", "status", "a", "b", "size a -> b")));
    if shown.is_empty() {
        items.push(L::Text(match grep {
            Some(g) => format!("no function matches {g:?}"),
            None if changed + added + removed == 0 => "no function differs".into(),
            None => "nothing to list".into(),
        }));
    }
    items.extend(shown.iter().map(|e| L::Fn(e)));
    if !all && same > 0 {
        items.push(L::Text(format!("the {same} same functions are left out (--all lists them)")));
    }
    items.push(L::Text(
        "same = the same instructions once addresses are set aside; data bytes (initial values of globals) are not compared"
            .into(),
    ));
    let (rows, tail) = cut(&items, from, budget, |it| match it {
        L::Text(s) => text_row(s.clone()),
        L::Fn(e) => entry_row(sa, sb, e),
    });
    let mut rest = String::new();
    if let Some(g) = grep {
        rest.push_str(&format!(" --grep {}", shell_word(g)));
    }
    if all {
        rest.push_str(" --all");
    }
    let matched_by: serde_json::Map<String, Value> = by.iter().map(|(w, n)| (w.word().to_string(), json!(n))).collect();
    let meta = json!({
        "a": sa.img.path.display().to_string(), "b": sb.img.path.display().to_string(),
        "functions_a": sa.funcs.len(), "functions_b": sb.funcs.len(),
        "changed": changed, "added": added, "removed": removed, "same": same,
        "matched_by": matched_by, "listed": shown.len(), "grep": grep, "all": all,
    });
    Ok(Output { op: "diff", meta, rows, tail, command: format!("{base}{rest}") })
}

pub(super) fn entry_row(sa: &Side, sb: &Side, e: &Entry) -> Row {
    let addr = |s: &Side, i: Option<usize>| i.map_or("-".to_string(), |i| format!("{:#010x}", s.funcs[i].start));
    let size = |s: &Side, i: Option<usize>| i.map_or("-".to_string(), |i| s.sums[i].size.to_string());
    let delta = match (e.a, e.b) {
        (Some(i), Some(j)) => Some(sb.sums[j].size as i64 - sa.sums[i].size as i64),
        _ => None,
    };
    let sizes = match delta {
        Some(d) if d != 0 => format!("{} -> {} ({d:+})", size(sa, e.a), size(sb, e.b)),
        _ => format!("{} -> {}", size(sa, e.a), size(sb, e.b)),
    };
    let (na, nb) = (e.a.map(|i| sa.name(i)), e.b.map(|j| sb.name(j)));
    let name = match (na, nb) {
        (Some(x), Some(y)) if x != y => format!("{x} -> {y}"),
        (Some(x), _) => x.to_string(),
        (None, Some(y)) => y.to_string(),
        (None, None) => String::new(),
    };
    let mut notes: Vec<String> = Vec::new();
    if let Some(by) = e.by.filter(|&w| w != By::Name) {
        notes.push(format!("matched by {}", by.word()));
    }
    if e.elsewhere {
        notes.push("same code, but it now calls or points at another function or global".into());
    }
    if let Some(t) = e.twin {
        let (other, side, at) = match e.status {
            Status::Added => (sa.name(t), "a", sa.funcs[t].start),
            _ => (sb.name(t), "b", sb.funcs[t].start),
        };
        notes.push(format!("same code as {other} ({at:#x}) in {side}"));
    }
    let bad: usize = e.a.map_or(0, |i| sa.sums[i].bad) + e.b.map_or(0, |j| sb.sums[j].bad);
    if bad > 0 {
        notes.push(format!("{bad} bytes do not decode as instructions"));
    }
    if e.a.is_some_and(|i| sa.sums[i].big) || e.b.is_some_and(|j| sb.sums[j].big) {
        notes.push(format!("only the first {} MiB compared", MAX_FUNC >> 20));
    }
    let tail = if notes.is_empty() { String::new() } else { format!("  [{}]", notes.join("; ")) };
    let text =
        format!("{:<8} {:<10}  {:<10}  {sizes:<18}  {name}{tail}", e.status.word(), addr(sa, e.a), addr(sb, e.b));
    let json = json!({
        "status": e.status.word(),
        "a_addr": e.a.map(|i| sa.funcs[i].start), "b_addr": e.b.map(|j| sb.funcs[j].start),
        "a_size": e.a.map(|i| sa.sums[i].size), "b_size": e.b.map(|j| sb.sums[j].size), "delta": delta,
        "name_a": na, "name_b": nb, "by": e.by.map(By::word), "notes": notes,
    });
    Row { key: 0, text, json: Some(json) }
}
