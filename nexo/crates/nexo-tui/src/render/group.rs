//! The line of a group of tool calls: `✓ Made 1 edit +29 −3, read 2 files, ran 3 shell commands  4.2s ▸`.
//! It is built from the calls it stands for, with the same kind classification as the turn's
//! summary (`summary::classify`). While a kind is still running its phrase is in the present
//! tense with an ellipsis; finished, in the past.

use std::time::Instant;

use nexo_core::tool::ToolDisplay;
use ratatui::style::Style;
use ratatui::text::{Line, Span};

use super::blocks::{fmt_ms, Block, ToolStatus, SPINNER};
use super::diff;
use super::summary::{classify, What};
use super::wrap::{truncate, width};
use crate::theme::Theme;

/// One phrase of the line: all the calls that do the same thing.
struct Row {
    what: What,
    /// The kind word the turn's summary counts it under (`read`, `edit`, `run`...).
    kind: &'static str,
    /// What an `Other` call is named by (the server of an MCP tool, else the tool).
    name: String,
    n: usize,
    /// Some call of the row has not finished.
    live: bool,
    added: usize,
    removed: usize,
    diffs: bool,
}

/// The name a tool is counted under: `mcp__slack__post` is `slack`.
fn call_name(tool: &str) -> String {
    match tool.strip_prefix("mcp__").and_then(|r| r.split_once("__")) {
        Some((server, t)) if !server.is_empty() && !t.is_empty() => server.to_string(),
        _ => tool.to_string(),
    }
}

thread_local! {
    /// The line totals of each edit call, by call id: a live group is drawn every tick and its
    /// diffs are not worth running again each time.
    static STATS: std::cell::RefCell<std::collections::HashMap<String, (usize, usize)>> = Default::default();
}

fn stats_of(id: &str, old: &str, new: &str) -> (usize, usize) {
    if let Some(s) = STATS.with(|m| m.borrow().get(id).copied()) {
        return s;
    }
    let s = diff::stats(old, new);
    STATS.with(|m| m.borrow_mut().insert(id.to_string(), s));
    s
}

/// The phrases of the calls in `members`, in the order each kind first appears.
fn rows(members: &[Block]) -> Vec<Row> {
    let mut out: Vec<Row> = Vec::new();
    for b in members {
        let Block::Tool { id, name, status, output, .. } = b else { continue };
        let class = classify(name);
        let what = class.what;
        let label = if what == What::Other { call_name(name) } else { String::new() };
        let at = match out.iter().position(|r| r.what == what && r.name == label) {
            Some(i) => i,
            None => {
                out.push(Row {
                    what,
                    kind: class.kind,
                    name: label,
                    n: 0,
                    live: false,
                    added: 0,
                    removed: 0,
                    diffs: false,
                });
                out.len() - 1
            }
        };
        let r = &mut out[at];
        r.n += 1;
        r.live |= matches!(status, ToolStatus::Running | ToolStatus::Pending);
        if what == What::Edit {
            if let Some(o) = output {
                // the totals come from what the tool returned, never from the disk
                match &o.display {
                    ToolDisplay::Diff { old, new, .. } => {
                        let (a, d) = stats_of(id, old, new);
                        r.added += a;
                        r.removed += d;
                        r.diffs = true;
                    }
                    _ if !o.is_error => {
                        if let Some((a, d)) = crate::app::parse_counts(&o.content) {
                            r.added += a;
                            r.removed += d;
                            r.diffs = true;
                        }
                    }
                    _ => {}
                }
            }
        }
    }
    out
}

/// One phrase, `read 2 files` or `reading 2 files…` (lower case: the first one is capitalised later).
fn phrase(r: &Row) -> String {
    phrase_with(r, true)
}

fn phrase_with(r: &Row, numbers: bool) -> String {
    let n = r.n;
    let (past, pres, object) = match r.what {
        What::File => ("read", "reading", nexo_core::count(n, "file")),
        What::Page => ("fetched", "fetching", nexo_core::count(n, "page")),
        What::Edit => ("made", "making", nexo_core::count(n, "edit")),
        What::Shell => ("ran", "running", nexo_core::count(n, "shell command")),
        What::Pattern => ("searched", "searching", nexo_core::count(n, "pattern")),
        What::Dir => ("listed", "listing", nexo_core::count(n, "directory")),
        What::Web => ("searched the web", "searching the web", nexo_core::count(n, "time")),
        What::Agent => ("ran", "running", nexo_core::count(n, "agent")),
        What::Other => ("called", "calling", format!("{} {}", r.name, nexo_core::count(n, "time"))),
    };
    let mut s = format!("{} {object}", if r.live { pres } else { past });
    if numbers && r.what == What::Edit && r.diffs {
        s.push_str(&format!(" +{} −{}", r.added, r.removed));
    }
    if r.live {
        s.push('…');
    }
    s
}

/// The sentence for `members`: phrases joined by commas, the first with a capital.
pub fn sentence(members: &[Block]) -> String {
    sentence_with(members, true)
}

fn sentence_with(members: &[Block], numbers: bool) -> String {
    let mut s = rows(members).iter().map(|r| phrase_with(r, numbers)).collect::<Vec<_>>().join(", ");
    if let Some(c) = s.chars().next() {
        let up: String = c.to_uppercase().collect();
        s.replace_range(..c.len_utf8(), &up);
    }
    s
}

/// The line totals of every edit or write in `members` and how many files they touch:
/// `(added, removed, files)`; None when no call carries a diff.
pub fn edit_totals(members: &[Block]) -> Option<(usize, usize, usize)> {
    let (mut a, mut d, mut any) = (0, 0, false);
    let mut files: Vec<String> = Vec::new();
    for b in members {
        let Block::Tool { id, name, args, output: Some(o), .. } = b else { continue };
        if classify(name).what != What::Edit {
            continue;
        }
        let path = match &o.display {
            ToolDisplay::Diff { path, old, new, .. } => {
                let (x, y) = stats_of(id, old, new);
                a += x;
                d += y;
                any = true;
                path.clone()
            }
            _ if !o.is_error => match crate::app::parse_counts(&o.content) {
                Some((x, y)) => {
                    a += x;
                    d += y;
                    any = true;
                    ["path", "file_path"].iter().find_map(|k| args.get(k)?.as_str()).unwrap_or("").to_string()
                }
                None => continue,
            },
            _ => continue,
        };
        if !files.contains(&path) {
            files.push(path);
        }
    }
    any.then(|| (a, d, files.len().max(1)))
}

/// The quiet sentence: counts only, `todo, 1 read, 1 edit +1 -1, 1 run`. Calls of one kind are one
/// count (a file and a page are both a read); a tool with no kind of its own is named, not counted.
pub fn sentence_quiet(members: &[Block]) -> String {
    sentence_quiet_with(members, true)
}

fn sentence_quiet_with(members: &[Block], numbers: bool) -> String {
    // (is a named tool, the kind word or the name, calls, lines added, lines removed, has a diff)
    let mut parts: Vec<(bool, String, usize, usize, usize, bool)> = Vec::new();
    for r in rows(members) {
        let named = r.what == What::Other;
        let word = if named { r.name.clone() } else { r.kind.to_string() };
        match parts.iter_mut().find(|p| p.0 == named && p.1 == word) {
            Some(p) => {
                p.2 += r.n;
                p.3 += r.added;
                p.4 += r.removed;
                p.5 |= r.diffs;
            }
            None => parts.push((named, word, r.n, r.added, r.removed, r.diffs)),
        }
    }
    let mut out = Vec::new();
    for (named, word, n, added, removed, diffs) in parts {
        let mut s = if named { word } else { format!("{n} {word}") };
        if diffs && numbers {
            s.push_str(&format!(" +{added} -{removed}"));
        }
        out.push(s);
    }
    out.join(", ")
}

/// The time the calls took, as the span of the wall clock they cover (parallel calls are not added
/// up): from the first start to now while one runs, to the last end when all are done. None when
/// no call carries a time (a replayed session).
pub fn elapsed_ms(members: &[Block]) -> Option<u64> {
    let mut first: Option<Instant> = None;
    let mut live = false;
    for b in members {
        if let Block::Tool { started, status, .. } = b {
            if let Some(s) = started {
                first = Some(first.map_or(*s, |f| f.min(*s)));
            }
            live |= matches!(status, ToolStatus::Running | ToolStatus::Pending);
        }
    }
    let first = first?;
    if live {
        return Some(first.elapsed().as_millis() as u64);
    }
    members
        .iter()
        .filter_map(|b| match b {
            Block::Tool { started: Some(s), elapsed_ms: Some(e), .. } => {
                Some(s.saturating_duration_since(first).as_millis() as u64 + e)
            }
            _ => None,
        })
        .max()
}

/// What the call that started last among the live ones is doing: the `description` it carries once it
/// runs, else the first line of its summary (a call still waiting for approval shows the real command).
fn live_call(members: &[Block]) -> Option<String> {
    let mut best: Option<(&Option<Instant>, &str, Option<String>)> = None;
    for b in members {
        if let Block::Tool {
            status: st @ (ToolStatus::Running | ToolStatus::Pending), started, summary, args, ..
        } = b
        {
            if best.as_ref().is_none_or(|(s, ..)| started >= *s) {
                let what = if *st == ToolStatus::Running { super::blocks::what_of(args) } else { None };
                best = Some((started, summary, what));
            }
        }
    }
    let (_, summary, what) = best?;
    if what.is_some() {
        return what;
    }
    let first = summary.lines().next().unwrap_or("").trim();
    (!first.is_empty()).then(|| first.to_string())
}

/// The newest progress line of the call running now, dim, to sit under the head of a live group:
/// what a long call (a wait on a job, a command) is doing at this moment. None when it said nothing.
pub fn live_tail(members: &[Block], w: usize, theme: &Theme) -> Option<Line<'static>> {
    let mut best: Option<(&Option<Instant>, &Vec<String>)> = None;
    for b in members {
        if let Block::Tool { status: ToolStatus::Running, started, progress, .. } = b {
            if best.is_none_or(|(s, _)| started >= s) {
                best = Some((started, progress));
            }
        }
    }
    let last = best?.1.iter().rev().map(|l| l.trim()).find(|l| !l.is_empty())?;
    let head = "  ⎿ ";
    Some(Line::from(Span::styled(
        format!("{head}{}", truncate(last, w.saturating_sub(width(head)).max(4))),
        theme.dim(),
    )))
}

/// The head line of a group of `members`, `w` cells wide.
/// The summary in grey, with an edit's `+N` in green and `-N` in red, so the size of a change reads at a glance.
fn tinted(text: &str, theme: &Theme) -> Vec<Span<'static>> {
    let mut spans: Vec<Span<'static>> = Vec::new();
    let mut grey = String::new();
    for (i, word) in text.split(' ').enumerate() {
        if i > 0 {
            grey.push(' ');
        }
        let mut chars = word.chars();
        let sign = chars.next();
        let digits: String = chars.take_while(|c| c.is_ascii_digit()).collect();
        let colour = match sign {
            Some('+') if !digits.is_empty() => Some(theme.success),
            Some('-' | '\u{2212}') if !digits.is_empty() => Some(theme.error),
            _ => None,
        };
        match colour {
            Some(c) => {
                if !grey.is_empty() {
                    spans.push(Span::styled(std::mem::take(&mut grey), theme.dim()));
                }
                let n = sign.map_or(0, char::len_utf8) + digits.len();
                spans.push(Span::styled(word[..n].to_string(), theme.style(c)));
                grey.push_str(&word[n..]);
            }
            None => grey.push_str(word),
        }
    }
    if !grey.is_empty() {
        spans.push(Span::styled(grey, theme.dim()));
    }
    spans
}

pub fn header(members: &[Block], folded: bool, spinner: usize, w: usize, theme: &Theme) -> Line<'static> {
    header_for(members, folded, spinner, w, theme, nexo_core::config::Detail::Full)
}

/// Clean single-line label for one tool call: its `description` when present (and not waiting for
/// approval), else the first line of its summary without a redundant `<tool>:` prefix.
pub(crate) fn clean_call_label(
    name: &str,
    summary: &str,
    args: &serde_json::Value,
    status: ToolStatus,
) -> Option<String> {
    if !matches!(status, ToolStatus::Pending) {
        if let Some(what) = super::blocks::what_of(args) {
            return Some(what);
        }
    }
    let first = summary.lines().next().unwrap_or("").trim();
    let stripped = first
        .strip_prefix(name)
        .and_then(|r| r.strip_prefix(':'))
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or(first);
    (!stripped.is_empty()).then(|| stripped.to_string())
}

/// The latest call's clean single-line label and status: prefers the most recently started running
/// call, falling back to the last tool call in the group while the model thinks between calls.
fn latest_call_label(members: &[Block]) -> Option<(String, ToolStatus, String)> {
    struct CallRef<'a> {
        started: &'a Option<Instant>,
        idx: usize,
        name: &'a str,
        summary: &'a str,
        args: &'a serde_json::Value,
        status: ToolStatus,
    }
    let mut running: Option<CallRef<'_>> = None;
    let mut last: Option<CallRef<'_>> = None;
    for (idx, b) in members.iter().enumerate() {
        if let Block::Tool { name, summary, args, status, started, .. } = b {
            let item = CallRef { started, idx, name, summary, args, status: *status };
            if matches!(status, ToolStatus::Running | ToolStatus::Pending)
                && running
                    .as_ref()
                    .is_none_or(|r| item.started > r.started || (item.started == r.started && item.idx > r.idx))
            {
                running = Some(CallRef { started, idx, name, summary, args, status: *status });
            }
            last = Some(item);
        }
    }
    let picked = running.or(last)?;
    clean_call_label(picked.name, picked.summary, picked.args, picked.status).map(|l| {
        (
            super::summary::headline(picked.name, picked.args)
                .filter(|_| matches!(picked.status, ToolStatus::Done) && super::blocks::what_of(picked.args).is_none())
                .unwrap_or(l),
            picked.status,
            picked.name.to_string(),
        )
    })
}

/// Compact single-line status for one folded tool call with a description during an active turn
/// (before a second call merges it into a group): `<icon> <description> ▸`.
pub fn live_single_call(label: &str, status: ToolStatus, spinner: usize, w: usize, theme: &Theme) -> Line<'static> {
    let (icon, istyle): (&str, Style) = match status {
        ToolStatus::Running | ToolStatus::Pending => (SPINNER[spinner % SPINNER.len()], theme.style(theme.accent)),
        ToolStatus::Done => ("✓", theme.style(theme.success)),
        ToolStatus::Failed => ("✗", theme.style(theme.error)),
        ToolStatus::Denied => ("⊘", theme.style(theme.warn)),
    };
    let chevron = " ▸";
    let room = w.saturating_sub(2 + width(chevron)).max(4);
    Line::from(vec![
        Span::styled(format!("{icon} "), istyle),
        Span::raw(truncate(label, room)),
        Span::styled(chevron, theme.dim()),
    ])
}

/// Beats (83 ms) in one breath of a running group: about 1.8 s.
pub const BREATH_BEATS: usize = 22;

/// A running folded group (or single card) breathes: what is dim on its line (the sentence, the call, the
/// chevron) goes to the normal colour and back over one breath. Colour only, the width never changes.
/// `spinner` is the beat count, the same clock the dots use. A mono theme keeps the line as it is.
pub fn breathe(line: &mut Line<'static>, spinner: usize, theme: &Theme) {
    if theme.mono {
        return;
    }
    let k = crate::fx::panel::breath((spinner % BREATH_BEATS) as u64 * 1000, BREATH_BEATS as u64 * 1000);
    let c = crate::motion::fade(theme, theme.dim, theme.fg, k);
    for s in &mut line.spans {
        if s.style.fg == Some(theme.dim) {
            s.style = s.style.fg(c);
        }
    }
}

/// The same line; quiet says the calls as counts (`1 read, 1 run`), not as a sentence.
pub fn header_for(
    members: &[Block],
    folded: bool,
    spinner: usize,
    w: usize,
    theme: &Theme,
    detail: nexo_core::config::Detail,
) -> Line<'static> {
    header_with(
        members,
        folded,
        spinner,
        w,
        theme,
        detail,
        HeadTail { show_call: true, live_headline: false, spend: "" },
    )
}

/// What the end of a group's head carries besides the time.
#[derive(Clone, Copy)]
pub struct HeadTail<'a> {
    /// Whether the running call is named on the head.
    pub show_call: bool,
    /// While the turn is still working (before the model replies), replace the counts/sentence
    /// with the latest call's clean description in-place without expanding vertically.
    pub live_headline: bool,
    /// What the group cost, ready to print (` · $0.0123`), or empty.
    pub spend: &'a str,
}

/// The same line; `show_call` says whether the running call is named on it. It is not when the call's
/// own row is drawn right under the head: the head then keeps the sentence, the spinner and the time.
pub fn header_with(
    members: &[Block],
    folded: bool,
    spinner: usize,
    w: usize,
    theme: &Theme,
    detail: nexo_core::config::Detail,
    tail: HeadTail,
) -> Line<'static> {
    let HeadTail { show_call, live_headline, spend } = tail;
    let quiet = detail == nexo_core::config::Detail::Quiet;
    let (mut failed, mut denied, mut live) = (0usize, 0usize, false);
    for b in members {
        if let Block::Tool { status, .. } = b {
            match status {
                ToolStatus::Failed => failed += 1,
                ToolStatus::Denied => denied += 1,
                ToolStatus::Running | ToolStatus::Pending => live = true,
                ToolStatus::Done => {}
            }
        }
    }
    // the finished calls: the icon is bad only when none of them went well
    let finished = members
        .iter()
        .filter(
            |b| matches!(b, Block::Tool { status, .. } if !matches!(status, ToolStatus::Running | ToolStatus::Pending)),
        )
        .count();
    let (icon, istyle): (&str, Style) = if live {
        (SPINNER[spinner % SPINNER.len()], theme.style(theme.accent))
    } else if finished > failed + denied {
        ("✓", theme.style(theme.success))
    } else if failed > 0 {
        ("✗", theme.style(theme.error))
    } else if denied > 0 {
        ("⊘", theme.style(theme.warn))
    } else {
        ("✓", theme.style(theme.success))
    };
    let total = members.iter().filter(|b| matches!(b, Block::Tool { .. })).count();
    let chevron = if folded { " ▸" } else { " ▾" };
    // some failed among many is a note, not an error: all failed reads as the error it is
    let all_failed = failed > 0 && failed == total;
    let long = |f: usize, d: usize| {
        (
            if f == 0 { String::new() } else { format!(" · {f} failed") },
            if d > 0 { format!(" · {d} denied") } else { String::new() },
        )
    };
    let (mut fails, mut denies) = long(failed, denied);
    // in a very narrow pane the markers shrink to a symbol and a count so the chevron still fits
    if w < 2 + width(&fails) + width(&denies) + width(chevron) + 4 {
        fails = match failed {
            0 => String::new(),
            _ => format!(" ✗{failed}"),
        };
        denies = if denied > 0 { format!(" ⊘{denied}") } else { String::new() };
    }
    // While the turn is actively working and the group is folded, replace the single line in place
    // with the latest tool call's clean description/summary rather than counts or stacked cards.
    if folded && live_headline {
        if let Some((headline, last_status, last_name)) = latest_call_label(members) {
            let (live_icon, live_style) = if live {
                (SPINNER[spinner % SPINNER.len()], theme.style(theme.accent))
            } else {
                super::summary::end_mark(&last_name, last_status, theme, false)
            };
            let fixed = |sp: &str| 2 + width(&fails) + width(&denies) + width(sp) + width(chevron);
            let sp = if w.saturating_sub(fixed(spend)) < width(&headline).min(12) { "" } else { spend };
            let room = w.saturating_sub(fixed(sp)).max(4);
            let mut spans =
                vec![Span::styled(format!("{live_icon} "), live_style), Span::raw(truncate(&headline, room))];
            if !fails.is_empty() {
                spans.push(Span::styled(fails, theme.style(if all_failed { theme.error } else { theme.warn })));
            }
            if !denies.is_empty() {
                spans.push(Span::styled(denies, theme.style(theme.warn)));
            }
            if !sp.is_empty() {
                spans.push(Span::styled(sp.to_string(), theme.dim()));
            }
            spans.push(Span::styled(chevron, theme.dim()));
            return Line::from(spans);
        }
    }
    let totals = edit_totals(members);
    let numbers = totals.is_none();
    let text = if quiet { sentence_quiet_with(members, numbers) } else { sentence_with(members, numbers) };
    let gap = if quiet { " · " } else { "  " };
    let stamp = elapsed_ms(members).map(|ms| format!("{gap}{}", fmt_ms(ms))).unwrap_or_default() + spend;
    let fixed = |stamp: &str| 2 + width(&fails) + width(&denies) + width(stamp) + width(chevron);
    // the failures and the chevron are the last to go; the time goes first when the line is tight
    let stamp = if w.saturating_sub(fixed(&stamp)) < width(&text).min(24) { String::new() } else { stamp };
    // the edit totals are the first thing to go when the line is tight
    let chip = totals
        .map(|(a, d, f)| format!(" · +{a} −{d} in {}", nexo_core::count(f, "file")))
        .filter(|c| w >= fixed(&stamp) + width(&text) + width(c))
        .unwrap_or_default();
    let (text, chip) = if chip.is_empty() && !numbers {
        // too narrow for the totals: they go, the sentence is the plain one
        (if quiet { sentence_quiet_with(members, false) } else { sentence_with(members, false) }, chip)
    } else {
        (text, chip)
    };
    let room = w.saturating_sub(fixed(&stamp) + width(&chip)).max(4);
    // the summary is secondary to the answer: grey, so the eye lands on the text; the calls open on demand
    let mut spans = vec![Span::styled(format!("{icon} "), istyle)];
    spans.extend(tinted(&truncate(&text, room), theme));
    if !chip.is_empty() {
        spans.extend(tinted(&chip, theme));
    }
    // the call running now takes what the sentence leaves, and is the first thing to go
    if live && show_call {
        if let Some(call) = live_call(members) {
            let avail = room.saturating_sub(width(&text) + 3);
            if width(&text) <= room && avail >= 8 {
                spans.push(Span::styled(format!(" · {}", truncate(&call, avail)), theme.dim()));
            }
        }
    }
    if !fails.is_empty() {
        spans.push(Span::styled(fails, theme.style(if all_failed { theme.error } else { theme.warn })));
    }
    if !denies.is_empty() {
        spans.push(Span::styled(denies, theme.style(theme.warn)));
    }
    if !stamp.is_empty() {
        spans.push(Span::styled(stamp, theme.dim()));
    }
    spans.push(Span::styled(chevron, theme.dim()));
    Line::from(spans)
}

#[cfg(test)]
mod tests {
    use super::*;
    use nexo_core::tool::ToolOutput;
    use std::time::Duration;

    fn call(name: &str, status: ToolStatus) -> Block {
        Block::Tool {
            id: "c".into(),
            name: name.into(),
            summary: name.into(),
            args: serde_json::Value::Null,
            status,
            progress: vec![],
            output: None,
            started: None,
            elapsed_ms: None,
            folded: true,
        }
    }

    fn done(name: &str) -> Block {
        call(name, ToolStatus::Done)
    }

    fn text(l: &Line<'_>) -> String {
        l.spans.iter().map(|s| s.content.as_ref()).collect()
    }

    #[test]
    fn the_summary_is_grey_and_an_edit_reads_green_and_red() {
        let theme = Theme::dark();
        let spans = tinted("1 run, 2 edit +83 -5, 1 read", &theme);
        let text: String = spans.iter().map(|s| s.content.as_ref()).collect();
        assert_eq!(text, "1 run, 2 edit +83 -5, 1 read");
        let of = |w: &str| spans.iter().find(|s| s.content == w).map(|s| s.style).unwrap();
        assert_eq!(of("+83"), theme.style(theme.success));
        assert_eq!(of("-5"), theme.style(theme.error));
        assert!(spans.iter().filter(|s| s.content != "+83" && s.content != "-5").all(|s| s.style == theme.dim()));
        let minus = tinted("Made 1 edit +1 \u{2212}2…", &theme);
        assert!(minus.iter().any(|s| s.content == "\u{2212}2" && s.style == theme.style(theme.error)));
    }

    #[test]
    fn phrases_are_plural_aware_and_ordered_by_first_use() {
        let m = [done("read"), done("edit"), done("read"), done("ls"), done("bash"), done("bash"), done("bash")];
        assert_eq!(sentence(&m), "Read 2 files, made 1 edit, listed 1 directory, ran 3 shell commands");
        let m =
            [done("ls"), done("ls"), done("grep"), done("glob"), done("web_search"), done("web_fetch"), done("task")];
        assert_eq!(
            sentence(&m),
            "Listed 2 directories, searched 2 patterns, searched the web 1 time, fetched 1 page, ran 1 agent"
        );
    }

    #[test]
    fn a_running_kind_reads_in_the_present_and_the_others_in_the_past() {
        let m = [done("read"), call("read", ToolStatus::Running), done("bash"), call("bash", ToolStatus::Pending)];
        assert_eq!(sentence(&m), "Reading 2 files…, running 2 shell commands…");
        let m = [done("read"), done("read"), call("bash", ToolStatus::Running)];
        assert_eq!(sentence(&m), "Read 2 files, running 1 shell command…");
    }

    #[test]
    fn edit_totals_come_from_the_diff_display_only() {
        let mut e = done("edit");
        if let Block::Tool { output, .. } = &mut e {
            *output = Some(ToolOutput::ok("edited a.rs").with_display(ToolDisplay::Diff {
                path: "a.rs".into(),
                old: "a\nb\nc\n".into(),
                new: "a\nx\ny\nz\n".into(),
                start_line: 1,
            }));
        }
        assert_eq!(sentence(&[e.clone(), done("read")]), "Made 1 edit +3 −2, read 1 file");
        // a call that returned no counts shows none: nothing is read from the disk
        assert_eq!(sentence(&[done("edit"), done("read")]), "Made 1 edit, read 1 file");
        // a replayed result says it in its text
        let mut r = done("write");
        if let Block::Tool { output, .. } = &mut r {
            *output = Some(ToolOutput::ok("wrote b.rs: +29 −3 lines"));
        }
        assert_eq!(sentence(&[e, r]), "Made 2 edits +32 −5");
    }

    fn edit_with(id: &str, path: &str, old: &str, new: &str) -> Block {
        let mut e = done("edit");
        if let Block::Tool { output, id: i, .. } = &mut e {
            *i = id.into();
            *output = Some(ToolOutput::ok("edited").with_display(ToolDisplay::Diff {
                path: path.into(),
                old: old.into(),
                new: new.into(),
                start_line: 1,
            }));
        }
        e
    }

    #[test]
    fn a_folded_header_shows_edit_totals_and_drops_them_first_when_narrow() {
        let theme = Theme::dark();
        let q = nexo_core::config::Detail::Full;
        let head = |m: &[Block], w| text(&header_for(m, true, 0, w, &theme, q));
        // 0 edits: no totals
        let none = [done("read"), done("read")];
        for w in [40, 80, 160] {
            assert!(!head(&none, w).contains(" in "), "{}", head(&none, w));
        }
        // 1 edit
        let one = [edit_with("t1", "a.rs", "a\n", "b\nc\n"), done("read")];
        assert!(head(&one, 80).contains(" · +2 −1 in 1 file"), "{}", head(&one, 80));
        // 3 edits in 2 files
        let three = [
            edit_with("t2", "a.rs", "a\n", "b\n"),
            edit_with("t3", "a.rs", "a\n", "b\n"),
            edit_with("t4", "b.rs", "", "x\n"),
            done("read"),
        ];
        let t80 = head(&three, 80);
        assert!(t80.contains(" · +3 −2 in 2 files") && t80.ends_with('▸'), "{t80}");
        assert!(head(&three, 160).contains("in 2 files"));
        // narrow: the totals go, the sentence's own numbers stay out, the chevron stays
        let t40 = head(&three, 40);
        assert!(!t40.contains("in 2 files") && t40.ends_with('▸'), "{t40}");
        assert!(text(&header_for(&three, true, 0, 80, &theme, nexo_core::config::Detail::Quiet)).contains(" · +3 −2 in 2 files"));
        eprintln!("{t80}\n{}\n{}", head(&one, 80), head(&none, 80));
    }

    #[test]
    fn mcp_calls_read_called_x_n_times() {
        let m = [done("mcp__slack__post"), done("mcp__slack__read"), done("mcp__slack__post"), done("todo")];
        assert_eq!(sentence(&m), "Called slack 3 times, called todo 1 time");
        let m = [done("todo"), call("todo", ToolStatus::Running)];
        assert_eq!(sentence(&m), "Calling todo 2 times…");
    }

    #[test]
    fn elapsed_is_wall_span_not_sum() {
        let t0 = Instant::now() - Duration::from_secs(60);
        let mk = |start: u64, took: u64| {
            let mut b = done("bash");
            if let Block::Tool { started, elapsed_ms, .. } = &mut b {
                *started = Some(t0 + Duration::from_secs(start));
                *elapsed_ms = Some(took * 1000);
            }
            b
        };
        // two parallel calls of 4 s that overlap, then one later: 0..4, 1..5, 6..7
        let m = [mk(0, 4), mk(1, 4), mk(6, 1)];
        assert_eq!(elapsed_ms(&m), Some(7000));
        // none timed (a replay): no clock
        assert_eq!(elapsed_ms(&[done("bash")]), None);
        // running: from the first start to now
        let mut r = mk(0, 1);
        if let Block::Tool { status, elapsed_ms, .. } = &mut r {
            *status = ToolStatus::Running;
            *elapsed_ms = None;
        }
        let e = elapsed_ms(&[mk(0, 1), r]).unwrap();
        assert!((59_000..70_000).contains(&e), "{e}");
    }

    #[test]
    fn failed_count_in_error_colour_never_cut_at_narrow_width() {
        let theme = Theme::dark();
        let m = [done("read"), call("bash", ToolStatus::Failed), done("edit"), call("bash", ToolStatus::Denied)];
        let h = header(&m, true, 0, 80, &theme);
        let t = text(&h);
        assert!(t.starts_with("✓ Read 1 file, ran 2 shell commands, made 1 edit"), "{t}");
        assert!(t.contains(" · 1 failed") && t.contains(" · 1 denied") && t.ends_with('▸'), "{t}");
        let amber = h.spans.iter().find(|s| s.content.contains("1 failed")).unwrap();
        assert_eq!(amber.style.fg, Some(theme.warn), "some failed is a note, not an error");
        for w in [30usize, 40, 50] {
            let t = text(&header(&m, true, 0, w, &theme));
            assert!(width(&t) <= w, "{w}: {t:?} is {}", width(&t));
            assert!(
                (t.contains("failed") || t.contains("✗1")) && (t.contains("1 denied") || t.contains("⊘1")),
                "{w}: {t}"
            );
        }
    }

    #[test]
    fn one_failure_among_many_keeps_the_good_icon() {
        let theme = Theme::dark();
        let mut m: Vec<Block> = (0..11).map(|_| done("read")).collect();
        m.push(call("bash", ToolStatus::Failed));
        let h = header(&m, true, 0, 80, &theme);
        let t = text(&h);
        assert!(t.starts_with("✓ ") && t.contains(" · 1 failed") && t.ends_with('▸'), "{t}");
        assert_eq!(h.spans[0].style.fg, Some(theme.success));
        let amber = h.spans.iter().find(|s| s.content.contains("1 failed")).unwrap();
        assert_eq!(amber.style.fg, Some(theme.warn));
        let t = text(&header(&m, true, 0, 24, &theme));
        assert!((t.contains(" · 1 failed") || t.contains(" ✗1")) && width(&t) <= 24, "{t}");
    }

    #[test]
    fn a_group_where_every_call_failed_is_the_error() {
        let theme = Theme::dark();
        let m = [call("bash", ToolStatus::Failed), call("read", ToolStatus::Failed)];
        let h = header(&m, true, 0, 80, &theme);
        let t = text(&h);
        assert!(t.starts_with("✗ ") && t.contains(" · 2 failed"), "{t}");
        assert_eq!(h.spans[0].style.fg, Some(theme.error));
        let red = h.spans.iter().find(|s| s.content.contains("2 failed")).unwrap();
        assert_eq!(red.style.fg, Some(theme.error));
        // all denied is the warning, and a failure beside a denial is still no success
        let t = text(&header(&[call("bash", ToolStatus::Denied)], true, 0, 80, &theme));
        assert!(t.starts_with("⊘ ") && t.contains("1 denied"), "{t}");
        let t =
            text(&header(&[call("bash", ToolStatus::Denied), call("bash", ToolStatus::Failed)], true, 0, 80, &theme));
        assert!(t.starts_with("✗ "), "{t}");
    }

    #[test]
    fn a_live_group_shows_the_description_of_the_call_running_now() {
        let theme = Theme::dark();
        let mut a = running("bash: ssh minipc docker ps", 5);
        if let Block::Tool { args, .. } = &mut a {
            *args = serde_json::json!({"command": "ssh minipc docker ps", "description": "Listing containers"});
        }
        let t = text(&header(&[done("bash"), a.clone()], true, 0, 100, &theme));
        assert!(t.contains("· Listing containers") && !t.contains("docker ps"), "{t}");
        let q = text(&header_for(&[a.clone()], true, 0, 100, &theme, nexo_core::config::Detail::Quiet));
        assert!(q.contains("· Listing containers"), "{q}");
        // not yet approved: the real command, never the description
        if let Block::Tool { status, .. } = &mut a {
            *status = ToolStatus::Pending;
        }
        let t = text(&header(&[a], true, 0, 100, &theme));
        assert!(t.contains("docker ps") && !t.contains("Listing"), "{t}");
    }

    #[test]
    fn both_markers_fit_a_very_narrow_pane() {
        let theme = Theme::dark();
        let m = [done("read"), call("bash", ToolStatus::Failed), call("bash", ToolStatus::Denied)];
        for w in [22usize, 24, 26] {
            let t = text(&header(&m, true, 0, w, &theme));
            assert!(width(&t) <= w, "{w}: {t:?}");
            assert!(t.contains("✗1") && t.contains("⊘1") && t.ends_with('▸'), "{w}: {t}");
        }
    }

    #[test]
    fn the_icon_follows_the_state_and_the_chevron_the_fold() {
        let theme = Theme::dark();
        let t = text(&header(&[done("read"), done("read")], false, 0, 60, &theme));
        assert_eq!(t, "✓ Read 2 files ▾");
        let t = text(&header(&[done("read"), call("bash", ToolStatus::Running)], true, 0, 60, &theme));
        assert!(t.starts_with(&format!("{} Read 1 file, running", SPINNER[0])), "{t}");
    }

    fn running(summary: &str, start_ago: u64) -> Block {
        let mut b = call("bash", ToolStatus::Running);
        if let Block::Tool { summary: s, started, .. } = &mut b {
            *s = summary.into();
            *started = Some(Instant::now() - Duration::from_secs(start_ago));
        }
        b
    }

    #[test]
    fn a_live_group_shows_the_call_running_now_dim() {
        let theme = Theme::dark();
        let m = [done("bash"), running("old call", 30), running("ssh minipc docker ps", 5)];
        let h = header(&m, true, 0, 100, &theme);
        let t = text(&h);
        assert!(t.contains("Running 3 shell commands… · ssh minipc docker ps  "), "{t}");
        assert!(t.ends_with('▸'), "{t}");
        let dim = h.spans.iter().find(|s| s.content.contains("docker ps")).unwrap();
        assert_eq!(dim.style, theme.dim());
        // open and quiet too
        assert!(text(&header(&m, false, 0, 100, &theme)).contains("· ssh minipc docker ps"));
        let q = text(&header_for(&m, true, 0, 100, &theme, nexo_core::config::Detail::Quiet));
        assert!(q.contains("· ssh minipc docker ps"), "{q}");
    }

    #[test]
    fn a_live_group_shows_the_newest_progress_line_dim_under_its_head() {
        let theme = Theme::dark();
        let mut a = running("jobs: waiting for shell job 46 · cargo test · up to 600 s", 5);
        if let Block::Tool { progress, .. } = &mut a {
            *progress = vec!["compiling a".into(), "".into(), "running 12 tests".into()];
        }
        let l = live_tail(&[done("bash"), a.clone()], 60, &theme).unwrap();
        assert_eq!(text(&l), "  ⎿ running 12 tests");
        assert_eq!(l.spans[0].style, theme.dim());
        assert_eq!(text(&live_tail(&[a.clone()], 12, &theme).unwrap()).chars().count(), 12);
        // nothing said yet, or nothing running: no line
        assert!(live_tail(&[running("x", 1)], 60, &theme).is_none());
        if let Block::Tool { status, .. } = &mut a {
            *status = ToolStatus::Done;
        }
        assert!(live_tail(&[a], 60, &theme).is_none());
    }

    #[test]
    fn a_head_over_the_calls_own_row_keeps_only_sentence_spinner_and_time() {
        let theme = Theme::dark();
        let mut a = running("jobs: waiting for shell job 1 · for i in 1 2 3; do echo step $i; done", 3);
        if let Block::Tool { progress, .. } = &mut a {
            *progress = vec!["step 2".into()];
        }
        let m = [a];
        let q = nexo_core::config::Detail::Quiet;
        let tail = |show_call, spend| HeadTail { show_call, live_headline: false, spend };
        let own = text(&header_with(&m, true, 0, 100, &theme, q, tail(false, "")));
        assert!(text(&header_with(&m, true, 0, 100, &theme, q, tail(false, " · $0.0391"))).contains("$0.0391 ▸"));
        assert!(!own.contains("waiting for shell job") && !own.contains("step") && own.ends_with('▸'), "{own}");
        assert!(own.contains("3.0s"), "{own}");
        // the row is not drawn (folded away): the head still names the call
        let hidden = text(&header_with(&m, true, 0, 100, &theme, q, tail(true, "")));
        assert!(hidden.contains("waiting for shell job 1"), "{hidden}");
        assert!(live_tail(&m, 60, &theme).is_some());
    }

    #[test]
    fn a_finished_group_is_unchanged() {
        let theme = Theme::dark();
        let m = [done("bash"), done("bash"), done("read")];
        assert_eq!(text(&header(&m, true, 0, 80, &theme)), "✓ Ran 2 shell commands, read 1 file ▸");
    }

    #[test]
    fn a_narrow_width_drops_the_call_before_the_time_and_the_chevron() {
        let theme = Theme::dark();
        let mut a = running("ssh minipc docker ps --format json", 400);
        if let Block::Tool { summary, .. } = &mut a {
            summary.push_str(" and more");
        }
        let m = [a];
        let full = text(&header(&m, true, 0, 200, &theme));
        let base = full.split(" · ").next().unwrap().to_string();
        for w in 20..90usize {
            let t = text(&header(&m, true, 0, w, &theme));
            assert!(width(&t) <= w, "{w}: {t:?}");
            if !t.contains(" · ") {
                assert!(t.ends_with('▸'), "{w}: {t}");
            }
            if t.contains("docker") {
                assert!(t.contains(&base) && t.contains("6m4") && t.ends_with('▸'), "{w}: {t}");
            }
        }
        // some width keeps the time and chevron with the call already gone
        let t = text(&header(&m, true, 0, 40, &theme));
        assert!(!t.contains("ssh") && t.contains("6m4") && t.ends_with('▸'), "{t}");
    }

    #[test]
    fn a_multi_line_summary_shows_its_first_line_only() {
        let theme = Theme::dark();
        let t = text(&header(&[running("echo one\necho two", 3)], true, 0, 100, &theme));
        assert!(t.contains("· echo one") && !t.contains("two"), "{t}");
    }

    fn fg_of_chevron(l: &Line<'_>) -> Option<ratatui::style::Color> {
        l.spans.last().and_then(|s| s.style.fg)
    }

    #[test]
    fn a_running_folded_group_breathes_between_dim_and_normal_and_keeps_its_width() {
        let theme = Theme::dark();
        let m = [done("read"), call("bash", ToolStatus::Running)];
        let mut seen = std::collections::BTreeSet::new();
        for w in [40usize, 80, 160] {
            let base = header(&m, true, 0, w, &theme);
            for beat in 0..BREATH_BEATS {
                let mut l = base.clone();
                breathe(&mut l, beat, &theme);
                assert_eq!(text(&l), text(&base), "{w}/{beat}: the text never moves");
                seen.insert(format!("{:?}", fg_of_chevron(&l)));
            }
        }
        assert!(seen.len() > 3, "the header colour differs across phases: {seen:?}");
        let mut a = header(&m, true, 0, 80, &theme);
        breathe(&mut a, 0, &theme);
        assert_eq!(fg_of_chevron(&a), Some(theme.dim), "at rest it is dim");
        let mut b = header(&m, true, 0, 80, &theme);
        breathe(&mut b, BREATH_BEATS / 2, &theme);
        assert_eq!(fg_of_chevron(&b), Some(theme.fg), "at the top of the breath it is normal");
    }

    #[test]
    fn a_mono_theme_does_not_breathe() {
        let mut theme = Theme::dark();
        theme.mono = true;
        let m = [call("bash", ToolStatus::Running)];
        let base = header(&m, true, 0, 80, &theme);
        let mut l = base.clone();
        breathe(&mut l, 5, &theme);
        assert_eq!(l, base);
    }

    #[test]
    fn a_finished_or_failed_folded_group_shows_its_mark_and_failures_at_every_width() {
        let theme = Theme::dark();
        let done_g = header(&[done("read"), done("bash")], true, 0, 80, &theme);
        assert!(text(&done_g).starts_with("✓ "), "{}", text(&done_g));
        let m = [done("read"), call("bash", ToolStatus::Failed)];
        for w in [40usize, 80, 160] {
            let t = text(&header(&m, true, 0, w, &theme));
            assert!(t.contains("1 failed") || t.contains("✗1"), "{w}: {t}");
            assert!(t.ends_with('▸'), "{w}: {t}");
        }
    }
}
