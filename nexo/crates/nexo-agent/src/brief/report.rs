//! The report coming back from a sub-agent, compacted.

use super::*;

/// Maximum quoted/fenced code lines kept in a sub-agent report before collapsing pasted dumps.
const MAX_QUOTED_LINES: usize = 20;

/// The report as it enters the main conversation: lines that repeat the
/// briefing's excerpts word for word left out (the main agent has them),
/// pasted code dumps capped at 20 lines so `path:line` citations stay crisp,
/// and the whole report capped at `cap` tokens (`0`: uncapped).
pub fn compact_report(report: &str, brief: Option<&str>, cap: usize) -> String {
    let known: BTreeSet<&str> =
        brief.map(|b| b.lines().map(str::trim).filter(|l| l.len() >= 40).collect()).unwrap_or_default();
    let mut out = String::new();
    let mut dropped = 0usize;
    let mut in_fence = false;
    let mut quoted_kept = 0usize;
    let mut quoted_dropped = 0usize;
    let flush = |out: &mut String, dropped: &mut usize| {
        if *dropped > 0 {
            out.push_str(&format!("(… {} line{} you already have)\n", *dropped, if *dropped == 1 { "" } else { "s" }));
            *dropped = 0;
        }
    };
    let flush_quoted = |out: &mut String, qd: &mut usize| {
        if *qd > 0 {
            out.push_str(&format!(
                "(… {} pasted code line{} omitted; cite path:line instead)\n",
                *qd,
                if *qd == 1 { "" } else { "s" }
            ));
            *qd = 0;
        }
    };
    for line in report.lines() {
        let trimmed = line.trim();
        if trimmed.starts_with("```") || trimmed.starts_with("~~~") {
            flush(&mut out, &mut dropped);
            if in_fence {
                flush_quoted(&mut out, &mut quoted_dropped);
                in_fence = false;
            } else {
                in_fence = true;
            }
            out.push_str(line);
            out.push('\n');
            continue;
        }
        let t = trimmed.trim_start_matches(['>', '-', '*', ' ']);
        let body = numbered(t).map(|(_, r)| r.trim()).unwrap_or(t);
        if t.len() >= 40 && (known.contains(t) || known.iter().any(|k| k.ends_with(body) && body.len() >= 40)) {
            dropped += 1;
            continue;
        }
        if in_fence || trimmed.starts_with('>') {
            if quoted_kept >= MAX_QUOTED_LINES {
                quoted_dropped += 1;
                continue;
            }
            quoted_kept += 1;
        } else {
            flush_quoted(&mut out, &mut quoted_dropped);
        }
        flush(&mut out, &mut dropped);
        out.push_str(line);
        out.push('\n');
    }
    flush_quoted(&mut out, &mut quoted_dropped);
    flush(&mut out, &mut dropped);
    let out = out.trim_end().to_string();
    if cap == 0 || tokens(&out) <= cap {
        return out;
    }
    let mut cut = String::new();
    for line in out.lines() {
        if tokens(&cut) + tokens(line) > cap.saturating_sub(20) {
            break;
        }
        cut.push_str(line);
        cut.push('\n');
    }
    format!("{}\n(… the report went on; cut at about {cap} tokens)", cut.trim_end())
}
