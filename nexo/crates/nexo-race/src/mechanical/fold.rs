//! The folds of repeated, similar and same-shaped lines.

use super::*;

/// Which lines of a run stand out: in a column (the words counted from the start of the line, and from its
/// end) where most lines of the run say the same word, a line that says another one (`FAILED` among `ok`,
/// `ERROR` among `INFO`, `exit 1` among `exit 0`) carries news, and no fold may hide it. A column whose words
/// all differ (a counter, a name, a time) says nothing either way.
pub(super) fn odd_lines(lines: &[String]) -> Vec<bool> {
    const FROM_START: usize = 8;
    const FROM_END: usize = 2;
    let n = lines.len();
    let cols: Vec<[&str; FROM_START + FROM_END]> = lines
        .iter()
        .map(|l| {
            let w: Vec<&str> = textops::split_ws(l).collect();
            let mut c = [""; FROM_START + FROM_END];
            for (k, x) in w.iter().take(FROM_START).enumerate() {
                c[k] = x;
            }
            for (k, x) in w.iter().rev().take(FROM_END).enumerate() {
                c[FROM_START + k] = x;
            }
            c
        })
        .collect();
    let mut odd = vec![false; n];
    for k in 0..FROM_START + FROM_END {
        let mut count: std::collections::HashMap<&str, usize> = std::collections::HashMap::new();
        for c in &cols {
            *count.entry(c[k]).or_insert(0) += 1;
        }
        let Some((&top, &most)) = count.iter().max_by_key(|(_, &c)| c) else { continue };
        if 2 * most > n && most < n {
            for (j, c) in cols.iter().enumerate() {
                if c[k] != top {
                    odd[j] = true;
                }
            }
        }
    }
    odd
}

/// The fold that hides most at line `i`: (period, repeats), or (0, 0). Without `lossy` only blocks that are
/// the same, character for character, fold (their count brings every one back); single lines of one form
/// still do, as a table of what differs (`table`). A line that stands out never joins a fold here: a word
/// that differs changes its template, a number that differs makes the run data (`is_data`).
pub(super) fn best_run(rows: &Rows, tmpl: &[String], i: usize, lossy: bool) -> (usize, usize) {
    let lines = rows.lines;
    let mut best = (0, 0);
    let mut best_hidden = 0;
    let n = lines.len();
    for period in 1..=MAX_PERIOD {
        if i + 2 * period > n {
            break;
        }
        let block = &tmpl[i..i + period];
        if period > 1 && block.iter().all(|b| *b == block[0]) {
            continue;
        }
        let mut r = 1;
        while i + (r + 1) * period <= n && tmpl[i + r * period..i + (r + 1) * period] == *block {
            r += 1;
        }
        let hidden = if period == 1 {
            let identical = same_blocks(lines, i, 1, r);
            if identical && r >= IDENTICAL_RUN {
                r - 1
            } else if r >= SIMILAR_RUN && !is_data(rows, i, 1, r) {
                r - SIMILAR_HEAD - SIMILAR_TAIL
            } else {
                continue;
            }
        } else {
            if r < BLOCK_REPEATS || is_data(rows, i, period, r) || (!lossy && !same_blocks(lines, i, period, r)) {
                continue;
            }
            // blocks that only share their form show the last one too, as similar lines do
            if same_blocks(lines, i, period, r) {
                (r - 1) * period
            } else {
                (r - 2) * period
            }
        };
        if hidden > best_hidden {
            best = (period, r);
            best_hidden = hidden;
        }
    }
    best
}

/// Lines of one form that differ only in their counters, names with digits and hashes (a log, a progress
/// report), as one line that gives the form, with `{}` where they differ, and below it one row per line with
/// what goes in each `{}`, in order: every line comes back from it, and the parts all of them share are said
/// once. The longest run from the first line whose form is the same, when it is `SIMILAR_RUN` lines or more
/// and saves a third of them: (lines taken, lines to send).
pub(super) fn table(lines: &[String]) -> Option<(usize, Vec<String>)> {
    fn split(l: &str) -> (String, Vec<&str>) {
        let (mut form, mut vals, mut at) = (String::new(), Vec::new(), 0);
        for (a, b) in VARIABLE.find_all(l) {
            form.push_str(&l[at..a]);
            form.push_str("{}");
            vals.push(&l[a..b]);
            at = b;
        }
        form.push_str(&l[at..]);
        (form, vals)
    }
    let (form, first) = split(&lines[0]);
    if first.is_empty() || form.matches("{}").count() != first.len() {
        return None;
    }
    let mut rows = vec![first.join(" ")];
    for l in &lines[1..] {
        let (f, v) = split(l);
        if f != form {
            break;
        }
        rows.push(v.join(" "));
    }
    let k = rows.len();
    let head = format!("{MARK} {k} lines of the form «{form}»; each row below holds what fills its {{}}, in order:");
    let whole: usize = lines[..k].iter().map(|l| textops::len(l) + 1).sum();
    let short: usize = textops::len(&head) + rows.iter().map(|r| textops::len(r) + 1).sum::<usize>();
    if k < SIMILAR_RUN || 3 * short > 2 * whole {
        return None;
    }
    rows.insert(0, head);
    Some((k, rows))
}

pub(super) fn collapse(lines: Vec<String>, lossy: bool) -> Vec<String> {
    let tmpl: Vec<String> = lines.iter().map(|l| template(l)).collect();
    let rows = Rows::new(&lines);
    let mut out = Vec::with_capacity(lines.len());
    let n = lines.len();
    let mut i = 0;
    while i < n {
        if tmpl[i].is_empty() {
            out.push(lines[i].clone());
            i += 1;
            continue;
        }
        let (period, r) = best_run(&rows, &tmpl, i, lossy);
        if period == 0 {
            out.push(lines[i].clone());
            i += 1;
            continue;
        }
        let end = i + period * r;
        if period == 1 {
            if same_blocks(&lines, i, 1, r) {
                out.push(lines[i].clone());
                out.push(format!("{MARK} … (×{} more identical lines)", r - 1));
            } else if !lossy {
                match table(&lines[i..end]) {
                    Some((k, t)) => {
                        out.extend(t);
                        i += k;
                    }
                    None => {
                        out.push(lines[i].clone());
                        i += 1;
                    }
                }
                continue;
            } else {
                out.extend(lines[i..i + SIMILAR_HEAD].iter().cloned());
                out.push(format!("{MARK} … (+{} more lines with the same pattern)", r - SIMILAR_HEAD - SIMILAR_TAIL));
                out.extend(lines[end - SIMILAR_TAIL..end].iter().cloned());
            }
        } else if same_blocks(&lines, i, period, r) {
            out.extend(lines[i..i + period].iter().cloned());
            out.push(format!("{MARK} … (the {period}-line block above repeats {} more times)", r - 1));
        } else {
            out.extend(lines[i..i + period].iter().cloned());
            out.push(format!("{MARK} … (+{} more {period}-line blocks with the same pattern)", r - 2));
            out.extend(lines[end - period..end].iter().cloned());
        }
        i = end;
    }
    out
}

pub(super) fn group_paths(lines: Vec<String>) -> Vec<String> {
    let mut out = Vec::with_capacity(lines.len());
    let n = lines.len();
    let mut i = 0;
    while i < n {
        let line = &lines[i];
        let trimmed = line.trim_end_matches('/');
        if !trimmed.contains('/') || !PATH_LINE.is_match(line) {
            out.push(line.clone());
            i += 1;
            continue;
        }
        let d = format!("{}/", trimmed.rsplit_once('/').map_or(trimmed, |(a, _)| a));
        let mut j = i;
        let mut names: Vec<&str> = Vec::new();
        while j < n
            && lines[j].starts_with(&d)
            && !lines[j][d.len()..].trim_end_matches('/').contains('/')
            && PATH_LINE.is_match(&lines[j])
        {
            names.push(&lines[j][d.len()..]);
            j += 1;
        }
        if names.len() >= 3 {
            out.push(format!("{d}{{{}}}", names.join(", ")));
            i = j;
        } else {
            out.push(line.clone());
            i += 1;
        }
    }
    out
}

pub(super) fn group_grep(lines: Vec<String>) -> Vec<String> {
    let mut out = Vec::with_capacity(lines.len());
    let n = lines.len();
    let mut i = 0;
    let span = |l: &str, c: &textops::Caps, g: usize| c[g].map_or(String::new(), |(a, b)| l[a..b].to_string());
    while i < n {
        let Some(m) = GREP_LINE.search(&lines[i]) else {
            out.push(lines[i].clone());
            i += 1;
            continue;
        };
        let f = span(&lines[i], &m, 1);
        let mut j = i;
        let mut group = Vec::new();
        while j < n {
            let Some(mj) = GREP_LINE.search(&lines[j]) else { break };
            if span(&lines[j], &mj, 1) != f {
                break;
            }
            group.push(format!("  {}{} {}", span(&lines[j], &mj, 2), span(&lines[j], &mj, 3), span(&lines[j], &mj, 4)));
            j += 1;
        }
        if group.len() >= 2 {
            out.push(format!("{f}:"));
            out.extend(group);
            i = j;
        } else {
            out.push(lines[i].clone());
            i += 1;
        }
    }
    out
}

pub(super) fn shape(line: &str) -> String {
    let mut out = String::new();
    for t in textops::split_ws(line).take(4) {
        if !out.is_empty() {
            out.push(' ');
        }
        let c = if textops::first(t).is_some_and(textops::is_digit) || NUMLIKE.is_match(t) {
            '0'
        } else if t.contains('/') {
            'P'
        } else {
            'w'
        };
        out.push(c);
    }
    out
}

/// A very long run of lines of one form keeps its head and its tail; of the middle only the lines that
/// stand out (`odd_lines`: the one `FAILED` among hundreds of `ok`) stay, in place, as many as the head
/// holds (past that it is a second kind of line more than news, and the rest of it folds).
pub(super) fn clip_shape_runs(lines: Vec<String>) -> Vec<String> {
    let shapes: Vec<String> = lines.iter().map(|l| shape(l)).collect();
    let mut out = Vec::with_capacity(lines.len());
    let n = lines.len();
    let mut i = 0;
    while i < n {
        let sig = &shapes[i];
        let mut j = i + 1;
        while j < n && !sig.is_empty() && shapes[j] == *sig {
            j += 1;
        }
        let r = j - i;
        if !sig.is_empty() && r > SHAPE_RUN {
            let odd = odd_lines(&lines[i..j]);
            out.extend(lines[i..i + SHAPE_HEAD].iter().cloned());
            let mut hidden = 0;
            let mut kept = 0;
            for k in i + SHAPE_HEAD..j - SHAPE_TAIL {
                if odd[k - i] && kept < SHAPE_HEAD {
                    kept += 1;
                    if hidden > 0 {
                        out.push(format!("{MARK} … (+{hidden} more lines of the same form)"));
                    }
                    hidden = 0;
                    out.push(lines[k].clone());
                } else {
                    hidden += 1;
                }
            }
            if hidden > 0 {
                out.push(format!("{MARK} … (+{hidden} more lines of the same form)"));
            }
            out.extend(lines[j - SHAPE_TAIL..j].iter().cloned());
        } else {
            out.extend(lines[i..j].iter().cloned());
        }
        i = j;
    }
    out
}

/// A line, or a block of lines, that the same output already sent further up, apart from this place (a
/// warning printed for each file, a stack trace logged at each retry): it goes as one line that says where
/// the first copy is, by the words that copy starts with. Exact: the copy stays above, whole. Only a run
/// that is at least twice as long as the line that stands for it goes.
pub(super) fn repeats(lines: Vec<String>) -> Vec<String> {
    let mut out: Vec<String> = Vec::with_capacity(lines.len());
    let mut first: std::collections::HashMap<&str, usize> = std::collections::HashMap::new();
    let n = lines.len();
    let mut i = 0;
    while i < n {
        let l = &lines[i];
        let plain = !l.trim().is_empty() && !l.contains(MARK);
        if let Some(&j) = first.get(l.as_str()).filter(|_| plain) {
            let mut k = 0;
            while i + k < n && j + k < out.len() && out[j + k] == lines[i + k] && !lines[i + k].contains(MARK) {
                k += 1;
            }
            while k > 1 && lines[i + k - 1].trim().is_empty() {
                k -= 1;
            }
            let start = l.trim_start();
            let q = textops::head(start, QUOTE);
            let cut = if q.len() < start.len() { "…" } else { "" };
            let pointer = if k == 1 {
                format!("{MARK} … (again the first line above that starts «{q}{cut}»)")
            } else {
                format!("{MARK} … (again the {k} lines above from the first one that starts «{q}{cut}»)")
            };
            let run: usize = lines[i..i + k].iter().map(|x| textops::len(x) + 1).sum();
            if run >= 2 * textops::len(&pointer) && !out[..j].iter().any(|x| x.trim_start().starts_with(q)) {
                out.push(pointer);
                i += k;
                continue;
            }
        }
        if plain {
            first.entry(l.as_str()).or_insert(out.len());
        }
        out.push(l.clone());
        i += 1;
    }
    out
}
