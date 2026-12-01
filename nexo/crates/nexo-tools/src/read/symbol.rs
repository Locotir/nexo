use nexo_core::{ToolContext, ToolDisplay, ToolOutput};

use super::{FILE_CAP, LINE_CHARS};
use crate::util::{cut_line, Cuts};
/// Parse Rust rather than guessing brace boundaries in comments, strings or macros.
pub(super) fn read_symbol(
    ctx: &ToolContext,
    path: &std::path::Path,
    shown: &str,
    text: &str,
    name: &str,
) -> ToolOutput {
    let found = match crate::rust_items::find(text, name) {
        Ok(found) => found,
        Err(e) => return ToolOutput::error(format!("read: cannot parse {shown} as Rust: {e}; use line ranges")),
    };
    match found.spans.as_slice() {
        [] => ToolOutput::error(format!("read: symbol {name:?} not found in {shown}")),
        [(start, end)] => {
            let (start, end) = (*start, *end);
            let mut out = String::new();
            let mut raw = String::new();
            let mut last = start - 1;
            let mut cuts = Cuts::default();
            let mut chars = 0;
            // the call's cap, held to what the window leaves of a request
            let cap = ctx.cap(FILE_CAP);
            for (i, whole) in text.lines().enumerate().skip(start - 1).take(end - start + 1) {
                let line = cut_line(whole, LINE_CHARS);
                let numbered = format!("{:>6}│ {line}\n", i + 1);
                let len = numbered.chars().count();
                if last >= start && chars + len > cap {
                    break;
                }
                out.push_str(&numbered);
                raw.push_str(&line);
                raw.push('\n');
                chars += len;
                cuts.seen(i + 1, whole, LINE_CHARS);
                last = i + 1;
            }
            // the lines shown are all the model knows of the file: `write` must not take it for a whole read
            if last >= start {
                ctx.seen.lines(path, start, last, text.lines().count(), cuts.numbers());
            }
            if last < end {
                let rest = format!("read with offset {} and limit {} to continue", last + 1, end - last);
                // where the window made the cut, the fact says how much of the symbol was kept
                let whole = chars
                    + text
                        .lines()
                        .enumerate()
                        .skip(last)
                        .take(end - last)
                        .map(|(i, l)| format!("{:>6}│ {}\n", i + 1, cut_line(l, LINE_CHARS)).chars().count())
                        .sum::<usize>();
                match (cap < FILE_CAP).then(|| ctx.cut_fact(FILE_CAP, chars, whole, &rest)).flatten() {
                    Some(fact) => out.push_str(&format!("… symbol truncated at line {last} of {end}; {fact}\n")),
                    None => out.push_str(&format!("… symbol truncated at line {last} of {end}; {rest}\n")),
                }
            }
            // a line cut to LINE_CHARS says so, with its length, so the model knows the rest was not shown
            if let Some(note) = cuts.note(LINE_CHARS) {
                out.push_str(&format!("({note})\n"));
            }
            ToolOutput::ok(out).with_display(ToolDisplay::File { path: shown.into(), text: raw, start_line: start })
        }
        spans => {
            let ranges = spans.iter().take(100).map(|(a, b)| format!("{a}-{b}")).collect::<Vec<_>>().join(", ");
            ToolOutput::error(format!(
                "read: symbol {name:?} is ambiguous in {shown} ({} matches): lines {ranges}{}; use offset and limit",
                spans.len(),
                if spans.len() > 100 { ", …" } else { "" }
            ))
        }
    }
}
