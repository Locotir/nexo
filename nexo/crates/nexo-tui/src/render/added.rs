//! The line under a message of the person that says what nexo added to it: `+ nexo added · 1.2k tokens
//! (start note, 2 files, hook)`. Open, it shows each added text as it went to the model, long ones cut. A request
//! nexo started when background jobs ended shows the jobs as rows, folded or open, and their reports.

use nexo_core::agent::{AddedKind, AddedPart};
use ratatui::text::{Line, Span};

use super::blocks::fmt_k;
use super::wrap::{truncate, width, wrap_plain};
use crate::theme::Theme;

/// Lines of one added text shown before `… N more lines`.
pub const SHOWN_LINES: usize = 12;

/// The name of a kind, in the plural when `n` is more than one.
fn word(kind: AddedKind, n: usize) -> String {
    let (one, many) = match kind {
        AddedKind::Mention => ("mention", "mentions"),
        AddedKind::File => ("file", "files"),
        AddedKind::Jobs => ("jobs note", "jobs notes"),
        AddedKind::Hook => ("hook", "hooks"),
        AddedKind::Memory => ("shared memory", "shared memories"),
        AddedKind::StartNote => ("start note", "start notes"),
        AddedKind::Supervisor => ("supervisor note", "supervisor notes"),
        AddedKind::Stopped => ("stop note", "stop notes"),
    };
    if n == 1 {
        one.to_string()
    } else {
        format!("{n} {many}")
    }
}

/// `start note, 2 files, hook`: each kind once, in the order it came.
pub fn what(parts: &[AddedPart]) -> String {
    let mut kinds: Vec<(AddedKind, usize)> = Vec::new();
    for p in parts {
        match kinds.iter_mut().find(|(k, _)| *k == p.kind) {
            Some((_, n)) => *n += 1,
            None => kinds.push((p.kind, 1)),
        }
    }
    kinds.into_iter().map(|(k, n)| word(k, n)).collect::<Vec<_>>().join(", ")
}

/// The head line: `+ nexo added · 340 tokens (start note, hook)`; `-` when open. Cut to `w` columns.
pub fn head(parts: &[AddedPart], folded: bool, w: usize) -> String {
    let tokens: u64 = parts.iter().map(AddedPart::tokens).sum();
    let only = if parts.iter().all(|p| p.request_only) { " · this request only" } else { "" };
    let text =
        format!("{} nexo added · {} tokens ({}){only}", if folded { "+" } else { "-" }, fmt_k(tokens), what(parts));
    truncate(&text, w)
}

/// The block at `w` columns.
pub fn lines(parts: &[AddedPart], folded: bool, w: usize, theme: &Theme) -> Vec<Line<'static>> {
    with_head(head(parts, folded, w), parts, folded, w, theme)
}

/// A request nexo started: `+ background jobs ended · 340 tokens`, open the same texts as `lines`.
pub fn started_lines(why: &str, parts: &[AddedPart], folded: bool, w: usize, theme: &Theme) -> Vec<Line<'static>> {
    let tokens: u64 = parts.iter().map(AddedPart::tokens).sum();
    let sign = if folded { "+" } else { "-" };
    let text =
        if parts.is_empty() { format!("{sign} {why}") } else { format!("{sign} {why} · {} tokens", fmt_k(tokens)) };
    let head = truncate(&text, w);
    if parts.iter().any(is_jobs_note) {
        return jobs_started(head, parts, folded, w, theme);
    }
    with_head(head, parts, folded, w, theme)
}

/// Report lines a folded jobs line shows under its rows.
pub const REPORT_PREVIEW: usize = 2;

fn is_jobs_note(p: &AddedPart) -> bool {
    p.kind == AddedKind::Jobs && crate::render::blocks::is_job_note(&p.text)
}

/// A request nexo started because jobs ended: under the head one row a job (how it ended, its number, shell or
/// agent, what ran and the facts), then the reports. Folded, two lines of the reports and how many more; open,
/// all of them, and the other texts nexo added as [`lines`] shows them.
fn jobs_started(head: String, parts: &[AddedPart], folded: bool, w: usize, theme: &Theme) -> Vec<Line<'static>> {
    let mut out = vec![Line::from(Span::styled(head, theme.dim()))];
    let inner = w.saturating_sub(2).max(8);
    let guide = || Span::styled("│ ", theme.dim2());
    let push = |out: &mut Vec<Line<'static>>, mut l: Line<'static>| {
        l.spans.insert(0, guide());
        out.push(l);
    };
    let (notes, others): (Vec<&AddedPart>, Vec<&AddedPart>) = parts.iter().partition(|p| is_jobs_note(p));
    for p in &notes {
        let note = crate::render::blocks::job_note(&p.text, inner, theme);
        for l in note.rows {
            push(&mut out, l);
        }
        if folded {
            let report = note.preview;
            let n = report.len();
            for l in report.into_iter().take(REPORT_PREVIEW) {
                push(&mut out, l);
            }
            if n > REPORT_PREVIEW {
                let more = format!("… {} more lines of report", n - REPORT_PREVIEW);
                push(&mut out, Line::from(Span::styled(truncate(&more, inner), theme.dim2())));
            }
        } else {
            if !note.report.is_empty() {
                push(&mut out, Line::default());
                for l in note.report {
                    push(&mut out, l);
                }
            }
            if note.missing {
                push(&mut out, Line::default());
                for l in crate::render::blocks::missing_output_lines(inner, theme) {
                    push(&mut out, l);
                }
            }
        }
    }
    if !folded && !others.is_empty() {
        let rest: Vec<AddedPart> = others.into_iter().cloned().collect();
        out.extend(with_head(String::new(), &rest, false, w, theme).into_iter().skip(1));
    } else if folded && !others.is_empty() {
        let more = format!("… and {}", what(&others.into_iter().cloned().collect::<Vec<_>>()));
        push(&mut out, Line::from(Span::styled(truncate(&more, inner), theme.dim2())));
    }
    if let Some(first) = out.last_mut().and_then(|l| l.spans.first_mut()) {
        if first.content == "│ " {
            first.content = "└ ".into();
        }
    }
    out
}

fn with_head(head: String, parts: &[AddedPart], folded: bool, w: usize, theme: &Theme) -> Vec<Line<'static>> {
    let mut out = vec![Line::from(Span::styled(head, theme.dim()))];
    if folded {
        return out;
    }
    let guide = [Span::styled("│ ", theme.dim2())];
    let inner = w.saturating_sub(2).max(1);
    for p in parts {
        let mut label = format!("{} · {}", p.label, word(p.kind, 1));
        label.push_str(&format!(" · {} tokens", fmt_k(p.tokens())));
        if p.request_only {
            label.push_str(" · this request only");
        }
        out.push(Line::from(vec![
            Span::styled("│ ", theme.dim2()),
            Span::styled(truncate(&label, inner), theme.style(theme.accent)),
        ]));
        let all: Vec<&str> = p.text.lines().collect();
        let shown = all[..all.len().min(SHOWN_LINES)].join("\n");
        out.extend(wrap_plain(&shown, w, theme.dim(), &guide));
        if all.len() > SHOWN_LINES {
            let more = format!("… {} more lines", all.len() - SHOWN_LINES);
            debug_assert!(width(&more) <= w || w < 16);
            out.push(Line::from(vec![Span::styled("│ ", theme.dim2()), Span::styled(more, theme.dim2())]));
        }
    }
    if let Some(first) = out.last_mut().and_then(|l| l.spans.first_mut()) {
        if first.content == "│ " {
            first.content = "└ ".into();
        }
    }
    out
}
