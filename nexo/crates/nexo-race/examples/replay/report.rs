//! Optional prints after the totals: oracles by run length, rows for a study, lines cited after a cut,
//! and each call that asked again.

use super::*;

/// `REPLAY_CHUNKS=1`: the oracle when a cut keeps or drops whole runs of lines rather than single lines.
pub(super) fn print_chunk_oracles(requests: &[Request], life: f64, times: &[f64]) {
    if std::env::var("REPLAY_CHUNKS").is_ok_and(|v| v == "1") {
        // how much of the saving is left when a cut keeps or drops whole runs of lines, not single lines
        for chunk in [2, 4, 8, 16, 32, 64] {
            let or = [false, true]
                .map(|b| {
                    let (m, h, _, _) = oracle(requests, b, chunk, Digest::No, life, times);
                    dollars(m, h)
                })
                .into_iter()
                .fold(f64::MAX, f64::min);
            println!("oracle that cuts results down to the runs of {chunk} lines used later: {or:.4} $");
        }
    }
}

/// `REPLAY_PREDICT=FILE`: appends the rows for the study of what predicts that a run of lines is used later.
pub(super) fn write_predict(requests: &[Request]) {
    if let Ok(out) = std::env::var("REPLAY_PREDICT") {
        // what predicts that a run of result lines is used later: rows for a study, appended to a file
        use std::io::Write;
        let (rows, texts) = chunk_rows(requests);
        let mut f = std::fs::OpenOptions::new().create(true).append(true).open(&out).expect("REPLAY_PREDICT file");
        for row in &rows {
            writeln!(f, "{row}").expect("REPLAY_PREDICT write");
        }
        let mut f = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(format!("{out}.texts"))
            .expect("REPLAY_PREDICT texts file");
        for (k, t) in &texts {
            writeln!(f, "{}", json!({"k": k.to_string(), "text": t})).expect("REPLAY_PREDICT write");
        }
        println!("predict: {} rows to {out}, {} texts to {out}.texts", rows.len(), texts.len());
    }
}

/// Lines of a block a window cut took out that a reply written after the cut cites word for word.
pub(super) fn cited_after_cut(
    first_cut: &std::collections::BTreeMap<(usize, usize), usize>,
    last_msgs: &[Value],
    requests: &[Request],
) -> usize {
    let mut cited = 0usize;
    for (&(mi, bi), &at) in first_cut {
        let Some(block) = last_msgs.get(mi).map(blocks_of).and_then(|b| b.get(bi).cloned()) else { continue };
        let text = text_of(&json!({"content": [block]}));
        let from = requests[at].messages.len();
        let replies: Vec<String> = last_msgs
            .iter()
            .skip(from)
            .filter(|m| m.get("role").and_then(Value::as_str) == Some("assistant"))
            .map(text_of)
            .collect();
        let lines: HashSet<&str> = text.lines().map(str::trim).filter(|l| l.chars().count() >= 16).collect();
        let hit: Vec<&&str> = lines.iter().filter(|l| replies.iter().any(|r| r.contains(**l))).collect();
        // REPLAY_CITED=1 names the lines of a cut block that a later reply cites
        if std::env::var("REPLAY_CITED").is_ok_and(|v| v == "1") {
            for l in &hit {
                println!("cited after the cut at r{}: m{mi} b{bi}: {l}", at + 1);
            }
        }
        cited += hit.len();
    }
    cited
}

/// `REPLAY_REREAD=1` names each call that asked again; `=2` adds the tool, whether input and output were the
/// same, the requests apart, a write in between and how the earlier result stood in the view.
pub(super) fn print_reread_lines(rereads: &Rereads) {
    let reread = std::env::var("REPLAY_REREAD").unwrap_or_default();
    if reread == "1" {
        for l in &rereads.lines {
            println!("{l}");
        }
    }
    if reread == "2" {
        for d in &rereads.detail {
            let same = match d.identical {
                Some(true) => "same-out",
                Some(false) => "diff-out",
                None => "no-out",
            };
            println!(
                "repeat\t{}\t{}\t{same}\tapart={}\t{}\tsaw={}\t{}",
                d.tool,
                if d.same_input { "same-in" } else { "diff-in" },
                d.apart,
                if d.wrote_between { "wrote" } else { "nowrite" },
                d.saw,
                rereads.lines.get(d.line).map_or("", String::as_str)
            );
        }
    }
}
