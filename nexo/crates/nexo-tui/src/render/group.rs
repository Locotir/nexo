//! The line of a group of tool calls: `✓ Made 1 edit +29 −3, read 2 files, ran 3 shell commands  4.2s ▸`.
//! It is built from the calls it stands for, with the same kind classification as the turn's
//! summary (`summary::classify`). While a kind is still running its phrase is in the present
//! tense with an ellipsis; finished, in the past.

use std::time::Instant;

use nexo_core::tool::ToolDisplay;
use ratatui::style::Style;
use ratatui::text::{Line, Span};

use super::blocks::{fmt_ms, Block, ToolStatus};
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

/// The line totals of every edit or write in `members` and the files they touch, in order:
/// `(added, removed, paths)` (a path is empty when the call did not say it); None when no call carries a diff.
pub fn edit_totals(members: &[Block]) -> Option<(usize, usize, Vec<String>)> {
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
    any.then_some((a, d, files))
}

/// The edit chip of a folded head, at most `room` cells: ` · +3 −2 parser.rs, lexer.rs`, the names cut
/// to fit; ` · +3 −2 in 2 files` when a name is unknown or too little room is left for one. Empty when not even that fits.
fn edit_chip(a: usize, d: usize, files: &[String], room: usize) -> String {
    let counts = format!(" · +{a} −{d}");
    let names: Vec<&str> = files.iter().map(|p| p.rsplit(['/', '\\']).next().unwrap_or(p)).collect();
    let left = room.saturating_sub(width(&counts) + 1);
    if !names.is_empty() && names.iter().all(|n| !n.is_empty()) && left >= 8.min(width(&names.join(", "))) {
        return format!("{counts} {}", truncate(&names.join(", "), left));
    }
    let plain = format!("{counts} in {}", nexo_core::count(files.len().max(1), "file"));
    if width(&plain) <= room {
        plain
    } else {
        String::new()
    }
}

/// The label of the first failed call: `cargo test -p parser`. None when no call failed.
fn failed_label(members: &[Block]) -> Option<String> {
    members.iter().find_map(|b| match b {
        Block::Tool { name, summary, args, status: ToolStatus::Failed, .. } => {
            clean_call_label(name, summary, args, ToolStatus::Failed)
        }
        _ => None,
    })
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
/// call, falling back to the last tool call in the group while the model thinks between calls. The
/// last item says whether the label is a shell command as written (no description in front of it).
fn latest_call_label(members: &[Block]) -> Option<(String, ToolStatus, String, bool)> {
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
            picked.name == "bash" && super::blocks::what_of(picked.args).is_none(),
        )
    })
}

/// Compact single-line status for one folded tool call with a description during an active turn
/// (before a second call merges it into a group): `<icon> <description> ▸`.
pub fn live_single_call(label: &str, status: ToolStatus, spinner: usize, w: usize, theme: &Theme) -> Line<'static> {
    let (icon, istyle): (&str, Style) = match status {
        ToolStatus::Running | ToolStatus::Pending => {
            (crate::fx::spinner::CALL.on_beat(spinner, crate::ascii::wanted()), theme.style(theme.accent))
        }
        ToolStatus::Done => ("✓", theme.style(theme.success)),
        ToolStatus::Failed => ("✗", theme.style(theme.error)),
        ToolStatus::Denied => ("⊘", theme.style(theme.warn)),
        ToolStatus::Skipped => ("–", theme.dim()),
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
        HeadTail { show_call: true, live_headline: false, spend: "", icons: crate::icons::mode() },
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
    /// The icon mode of the folded rows, for the live headline's finished call.
    pub icons: nexo_core::config::IconMode,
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
    header_swaps(members, folded, spinner, w, theme, detail, tail).0
}

/// [`header_with`] and what a copy of the line takes instead of the screen: when the live headline
/// leads with a finished call's icon, the swaps of [`super::summary::lead_swaps`] give back the call's
/// words (`python3 tool.py`), never the glyph; otherwise none.
pub fn header_swaps(
    members: &[Block],
    folded: bool,
    spinner: usize,
    w: usize,
    theme: &Theme,
    detail: nexo_core::config::Detail,
    tail: HeadTail,
) -> (Line<'static>, Vec<crate::regions::Swap>) {
    let HeadTail { show_call, live_headline, spend, icons } = tail;
    let quiet = detail == nexo_core::config::Detail::Quiet;
    let (mut failed, mut denied, mut skipped, mut live) = (0usize, 0usize, 0usize, false);
    for b in members {
        if let Block::Tool { status, .. } = b {
            match status {
                ToolStatus::Failed => failed += 1,
                ToolStatus::Denied => denied += 1,
                ToolStatus::Skipped => skipped += 1,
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
        (crate::fx::spinner::CALL.on_beat(spinner, crate::ascii::wanted()), theme.style(theme.accent))
    } else if finished > failed + denied + skipped {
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
        if let Some((headline, last_status, last_name, is_command)) = latest_call_label(members) {
            // a finished call leads with the same icon and text as its own folded row
            let original = headline.clone();
            let mut led = false;
            let (live_icon, live_style, headline) = if live {
                (crate::fx::spinner::CALL.on_beat(spinner, crate::ascii::wanted()), theme.style(theme.accent), headline)
            } else {
                let (mark, style) = super::summary::end_mark(&last_name, last_status, theme, false);
                let lead = matches!(last_status, ToolStatus::Done)
                    .then(|| super::summary::folded_lead(&last_name, mark, &headline, is_command, icons))
                    .flatten();
                led = lead.is_some();
                match lead {
                    Some((glyph, text)) => (glyph, style, text),
                    None => (mark, style, headline),
                }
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
            let line = Line::from(spans);
            // a copy of the head gets the call's words, as from the call's own folded row
            let swaps = if led { super::summary::lead_swaps(&line, &original, is_command) } else { Vec::new() };
            return (line, swaps);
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
        .map(|(a, d, files)| edit_chip(a, d, &files, w.saturating_sub(fixed(&stamp) + width(&text))))
        .unwrap_or_default();
    let (text, chip) = if chip.is_empty() && !numbers {
        // too narrow for the totals: they go, the sentence is the plain one
        (if quiet { sentence_quiet_with(members, false) } else { sentence_with(members, false) }, chip)
    } else {
        (text, chip)
    };
    let room = w.saturating_sub(fixed(&stamp) + width(&chip)).max(4);
    // a failure names its call when the line has room left: which run went wrong, not only how many
    if fails.starts_with(" · ") && !(live && show_call) {
        let spare = room.saturating_sub(width(&text) + 2);
        if let Some(label) = failed_label(members).filter(|_| spare >= 8) {
            fails.push_str(": ");
            fails.push_str(&truncate(&label, spare));
        }
    }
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
    (Line::from(spans), Vec::new())
}

#[cfg(test)]
mod tests;
