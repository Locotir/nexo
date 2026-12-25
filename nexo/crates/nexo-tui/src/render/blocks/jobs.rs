//! The card for background jobs that ended.

use super::super::wrap::wrap_runs;
use super::*;

pub(super) const JOB_NOTE: &str = "[background jobs ended]\n";

/// Whether a user-role message is the note nexo-core sends when background jobs end.
pub fn is_job_note(text: &str) -> bool {
    text.starts_with(JOB_NOTE)
}

/// One ended job from the note: its id, what ran, whether it went well, and the facts.
pub(super) struct JobRow<'a> {
    id: &'a str,
    what: &'a str,
    ok: bool,
    stopped: bool,
    how: String,
    facts: String,
    unknown: bool,
    brief: bool,
    shell: bool,
}

pub(super) fn parse_job_row(line: &str) -> Option<JobRow<'_>> {
    let rest = line.strip_prefix("- job ")?;
    let (id, rest) = rest.split_once(' ')?;
    let (rest, lines) = rest.rsplit_once(", ")?;
    let n = lines.strip_suffix(" lines of output").or_else(|| lines.strip_suffix(" line of output"))?;
    let (rest, dur) = rest.rsplit_once(" after ")?;
    let stopped = rest.ends_with(" killed");
    let (what, how, ok) = if let Some(w) = rest.strip_suffix(" killed") {
        (w, "stopped".to_string(), false)
    } else if let Some(w) = rest.strip_suffix(" failed") {
        (w, "failed".to_string(), false)
    } else if let Some(w) = rest.strip_suffix(&format!(" ended ({})", nexo_core::jobs::END_UNKNOWN)) {
        (w, nexo_core::jobs::END_UNKNOWN.to_string(), false)
    } else {
        let (d, f) = (rest.rfind(" done ("), rest.rfind(" failed ("));
        if f > d {
            let i = f?;
            (&rest[..i], rest[i + 9..].strip_suffix(')')?.to_string(), false)
        } else {
            let i = d?;
            let how = rest[i + 7..].strip_suffix(')')?;
            (&rest[..i], how.to_string(), how == "exit 0" || how.starts_with("exit 0; ") || how == "reported")
        }
    };
    let shell = what.starts_with('`') && what.ends_with('`');
    let brief = shell
        && ok
        && how == "exit 0"
        && n == "0"
        && dur.strip_suffix(" ms").and_then(|n| n.parse::<u64>().ok()).is_some_and(|ms| ms < 1000);
    // A held command's pipes closed. Neither the old nor the new status says the command failed.
    let unknown = how == nexo_core::jobs::END_UNKNOWN;
    let what = what.strip_prefix('`').and_then(|w| w.strip_suffix('`')).unwrap_or(what);
    let unit = if n == "1" { "line" } else { "lines" };
    let how = if ok || unknown || how == "stopped" || how == "failed" || how.starts_with("exit ") {
        how
    } else {
        format!("failed: {how}")
    };
    Some(JobRow { id, what, ok, stopped, unknown, brief, shell, facts: format!("{how} · {dur} · {n} {unit}"), how })
}

/// Keep the producer's delimiters authoritative: even a command named `sub-agent` is a shell.
fn kind_and_title<'a>(row: &JobRow<'a>) -> (&'static str, &'a str) {
    match row.what.strip_prefix("sub-agent ").filter(|_| !row.shell) {
        Some(t) => ("agent", t.strip_prefix('"').and_then(|t| t.strip_suffix('"')).unwrap_or(t)),
        None => ("shell", row.what),
    }
}

/// Keep other kinds on the original layout. A start note can follow the jobs.
fn receipt(parts: &[nexo_core::agent::AddedPart]) -> Option<&str> {
    use nexo_core::agent::AddedKind;
    let (note, rest) = parts.split_first()?;
    if note.kind != AddedKind::Jobs || !rest.iter().all(|p| p.kind == AddedKind::StartNote) {
        return None;
    }
    note.text.strip_prefix(JOB_NOTE)
}

/// A batch can be taller than the screen. Only acknowledge alerts whose own rows made it.
pub(crate) fn show_receipt(block: &Block, visible: std::ops::Range<usize>, toasts: &mut crate::toast::Toasts) {
    let Block::Started { why, parts, folded: true } = block else { return };
    if why != "background jobs ended" {
        return;
    }
    let Some(body) = receipt(parts) else { return };
    let rows = body.lines().take_while(|s| s.starts_with("- job "));
    for row in rows.skip(visible.start).take(visible.len()) {
        if let Some(id) = row.strip_prefix("- job ").and_then(|s| s.split_once(' ')?.0.parse().ok()) {
            toasts.received(id);
        }
    }
}

/// Quiet, folded: the outcome first, one row per job. Don't lay out the reports until opened.
/// Unknown envelopes fall back to the full renderer; a report body is never parsed as more jobs.
pub(crate) fn job_heads(
    parts: &[nexo_core::agent::AddedPart],
    w: usize,
    theme: &Theme,
    describe: impl Fn(u32, &str) -> Option<String>,
) -> Option<Vec<Line<'static>>> {
    let mut body = receipt(parts)?;
    let mut rows = Vec::new();
    while body.starts_with("- job ") {
        let (line, rest) = body.split_once('\n').unwrap_or((body, ""));
        let r = parse_job_row(line)?;
        let id = r.id.parse::<u32>().ok()?;
        if !(r.shell || r.what.starts_with("sub-agent \"") && r.what.ends_with('"')) {
            return None;
        }
        let (mark, tone, state) = if r.stopped {
            ("■", theme.dim(), "stopped")
        } else if r.unknown {
            ("?", theme.dim(), "exit unknown")
        } else if !r.ok {
            let exit = r.how.strip_prefix("exit ").and_then(|s| s.parse::<u32>().ok());
            ("✗", theme.style(theme.error), if exit.is_some_and(|code| code > 0) { r.how.as_str() } else { "failed" })
        } else if r.shell {
            ("✓", theme.style(theme.success), "done")
        } else {
            ("✓", theme.style(theme.success), "report")
        };
        let title = if r.shell {
            describe(id, r.what).unwrap_or_else(|| crate::render::summary::shell_name(r.what))
        } else {
            kind_and_title(&r).1.to_string()
        };
        let head = truncate(&format!("▸ {mark} #{id} {state} · "), w);
        let name = truncate(&crate::render::wrap::clean(&title), w.saturating_sub(width(&head)));
        rows.push(Line::from(vec![Span::styled(head, tone), Span::raw(name)]));
        body = rest;
        if rows.len() == 1 && r.brief && parts.len() == 1 && body.trim() == INSTRUCTION {
            return Some(Vec::new());
        }
    }
    let rest = body.trim();
    let known = rest.is_empty() || rest == INSTRUCTION || rest.starts_with("--- report of job ");
    if !known || rows.is_empty() {
        return None;
    }
    if parts.len() > 1 {
        let more = format!("… and {}", crate::render::added::what(&parts[1..]));
        rows.push(Line::from(Span::styled(truncate(&more, w), theme.dim2())));
    }
    Some(rows)
}

const INSTRUCTION: &str = "Read the output with the `jobs` tool (action \"output\", the job's id).";

/// The parts of a jobs note as drawn: one row a job, the reports in Markdown, and whether some output is left
/// out (the producer then closes the note with an instruction for the agent, not for the person).
pub struct JobNote {
    pub rows: Vec<Line<'static>>,
    pub report: Vec<Line<'static>>,
    /// The reports' rows with text, without their headings: what a folded line previews.
    pub preview: Vec<Line<'static>>,
    pub missing: bool,
}

/// [`JobNote`] of `text` at `w` columns. Each row is `✓ 7  agent  title   reported · 4 min 12 s · 86 lines`,
/// the facts at the right edge when the row fits; a longer title wraps under itself, never cut.
pub fn job_note(text: &str, w: usize, theme: &Theme) -> JobNote {
    let dim = theme.dim();
    let body = text.strip_prefix(JOB_NOTE).unwrap_or(text);
    let parsed: Vec<(usize, Option<JobRow<'_>>)> = {
        let mut v = Vec::new();
        let mut offset = 0;
        for raw in body.split_inclusive('\n') {
            let row = raw.trim_end_matches('\n');
            let r = parse_job_row(row);
            if r.is_none() && !row.trim().is_empty() {
                break;
            }
            offset += raw.len();
            v.push((offset, r));
        }
        v
    };
    let offset = parsed.last().map_or(0, |(o, _)| *o);
    let idw = parsed.iter().filter_map(|(_, r)| r.as_ref()).map(|r| r.id.len()).max().unwrap_or(1);
    let mut rows = Vec::new();
    for r in parsed.iter().filter_map(|(_, r)| r.as_ref()) {
        let mark = if r.ok {
            "✓"
        } else if r.unknown {
            "?"
        } else if r.stopped {
            "■"
        } else {
            "✗"
        };
        let tone = if r.ok {
            theme.style(theme.success)
        } else if r.stopped || r.unknown {
            dim
        } else {
            theme.style(theme.error)
        };
        let (kind, title) = kind_and_title(r);
        let lead = vec![
            Span::styled(format!("{mark} "), tone),
            Span::styled(format!("{:>idw$}  ", r.id), dim),
            Span::styled(format!("{kind}  "), theme.dim2()),
        ];
        let lead_w: usize = lead.iter().map(|s| width(&s.content)).sum();
        let facts_style = if r.ok || r.stopped || r.unknown { dim } else { tone };
        let one = lead_w + width(title) + 2 + width(&r.facts);
        if one <= w {
            let mut spans = lead;
            spans.push(Span::raw(title.to_string()));
            spans.push(Span::raw(" ".repeat(w - one + 2)));
            spans.push(Span::styled(r.facts.clone(), facts_style));
            rows.push(Line::from(spans));
        } else {
            // the title wraps under itself, never cut; the facts take their own row under it
            let indent = [Span::raw(" ".repeat(lead_w.min(w / 2)))];
            rows.extend(wrap_runs(&[(title.to_string(), Style::default())], w, &lead, &indent));
            rows.extend(wrap_runs(&[(r.facts.clone(), facts_style)], w, &indent, &indent));
        }
    }
    let report = body[offset..].trim();
    // The producer appends this instruction when at least one output is missing.
    let (report, missing) = match report.strip_suffix(INSTRUCTION) {
        Some(report) => (report.trim_end(), true),
        None => (report, false),
    };
    // `--- report of job 7 ---` opens each report: a small heading open, nothing in the two lines of a preview
    fn marker(l: &str) -> Option<&str> {
        l.strip_prefix("--- report of job ").and_then(|r| r.strip_suffix(" ---")).filter(|n| n.parse::<u32>().is_ok())
    }
    let headed: String = report
        .lines()
        .map(|l| marker(l).map_or_else(|| l.to_string(), |n| format!("##### report of job {n}")))
        .collect::<Vec<_>>()
        .join("\n");
    let bare: String = report.lines().filter(|l| marker(l).is_none()).collect::<Vec<_>>().join("\n");
    let render = |md: &str| if md.trim().is_empty() { Vec::new() } else { markdown::render(md, w, theme) };
    let preview = render(&bare).into_iter().filter(|l| !markdown::text_of(l).trim().is_empty()).collect();
    JobNote { rows, report: render(&headed), preview, missing }
}

/// The line that says some output is not in the note, and where it is.
pub fn missing_output_lines(w: usize, theme: &Theme) -> Vec<Line<'static>> {
    markdown::render("Some output is left out: `/jobs` shows it.", w, theme)
}

/// A quiet card for rows followed by full Markdown reports. The model keeps the original text.
pub(super) fn job_card(text: &str, w: usize, theme: &Theme) -> Vec<Line<'static>> {
    let title = " jobs ended ";
    let rule = format!("──{title}{}", "─".repeat(w.saturating_sub(2 + width(title))));
    let mut lines = vec![Line::from(Span::styled(truncate(&rule, w), theme.style(theme.dim2)))];
    let note = job_note(text, w, theme);
    lines.extend(note.rows);
    if !note.report.is_empty() {
        lines.push(Line::default());
        lines.extend(note.report);
    }
    if note.missing {
        lines.push(Line::default());
        lines.extend(missing_output_lines(w, theme));
    }
    lines
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_job_that_left_a_process_running_went_well_and_says_so() {
        let row =
            "- job 1 `serve & echo up` done (exit 0; what it started runs on as job 2) after 10 ms, 1 lines of output";
        let r = parse_job_row(row).unwrap();
        assert!(r.ok && !r.brief && r.facts.contains("runs on as job 2") && !r.facts.contains("failed"), "{}", r.facts);
    }

    #[test]
    fn stopped_job_is_dim_not_failed() {
        let theme = Theme::dark();
        let note = "[background jobs ended]\n- job 1 `sleep` killed after 1 s, 0 lines of output";
        let lines = job_card(note, 80, &theme);
        let span = lines.iter().flat_map(|line| &line.spans).find(|span| span.content.contains("stopped")).unwrap();
        assert!(lines.iter().flat_map(|line| &line.spans).any(|s| s.content.contains('■') && s.style == theme.dim()));
        assert_eq!(span.style, theme.dim());
    }
}
