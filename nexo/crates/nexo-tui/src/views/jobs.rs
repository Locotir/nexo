//! `/jobs`, a click on `⚙ N jobs`: the background jobs in a window. The running ones come first, then the
//! ones that ended (the newest first), one row each in columns: how it stands, its number, shell or agent,
//! its command, how long it ran, its lines of output and when it ended. Under the list, the last lines of the
//! chosen job's output. Enter opens one to read all of it, `c` copies it; Esc goes back, then closes.

use std::time::{Duration, Instant};

use crossterm::event::{KeyCode, KeyEvent};
use nexo_core::agent::AgentCommand;
use nexo_core::jobs::{duration, JobInfo, JobKind, JobStatus, JobTail};
use ratatui::text::{Line, Span};

use crate::modal::ModalOut;
use crate::render::wrap::{truncate, width};
use crate::theme::Theme;

/// Lines of output each job shows in the list, at the least and at the most (a tall screen gives more).
const PREVIEW: usize = 2;
const PREVIEW_MAX: usize = 12;
/// How often the open window asks for the output again.
const REFRESH: Duration = Duration::from_millis(1000);

#[derive(Debug, Clone)]
pub struct JobsView {
    jobs: Vec<JobInfo>,
    tails: Vec<JobTail>,
    /// A read-only monitor list shares the jobs window's output navigation.
    monitors: bool,
    monitor_states: Vec<(u32, nexo_core::agent::MonitorStatus)>,
    /// The row under the cursor, in the order shown.
    pub selected: usize,
    /// Whether one job is open on its own.
    pub detail: bool,
    pub scroll: usize,
    asked: Instant,
    /// The jobs that are sub-agent runs the app can open: (job number, run id).
    runs: Vec<(u32, String)>,
}

impl JobsView {
    pub fn new(jobs: Vec<JobInfo>) -> JobsView {
        JobsView {
            jobs,
            tails: Vec::new(),
            monitors: false,
            monitor_states: Vec::new(),
            selected: 0,
            detail: false,
            scroll: 0,
            asked: Instant::now(),
            runs: Vec::new(),
        }
    }

    /// A read-only view of monitors, with the same output navigation as jobs.
    pub fn monitors(monitors: Vec<JobInfo>, tails: Vec<JobTail>) -> JobsView {
        let mut view = Self::new(monitors);
        view.monitors = true;
        view.tails = tails;
        view
    }

    pub fn set_monitor_states(&mut self, states: Vec<(u32, nexo_core::agent::MonitorStatus)>) {
        self.monitor_states = states;
    }

    fn monitor_status(&self, id: u32) -> &'static str {
        use nexo_core::agent::MonitorStatus::*;
        match self.monitor_states.iter().find(|(job, _)| *job == id).map(|(_, state)| state) {
            Some(Listening) => "listening",
            Some(Paused) => "paused",
            Some(Closing) => "closing",
            None => "unknown",
        }
    }

    pub fn is_monitors(&self) -> bool {
        self.monitors
    }

    /// The jobs in the order shown: running first, then ended, the newest first.
    pub fn order(&self) -> Vec<&JobInfo> {
        let mut v: Vec<&JobInfo> = self.jobs.iter().collect();
        v.sort_by_key(|j| (!j.status.running(), std::cmp::Reverse(j.id)));
        v
    }

    pub fn len(&self) -> usize {
        self.jobs.len()
    }

    pub fn is_empty(&self) -> bool {
        self.jobs.is_empty()
    }

    /// The job under the cursor.
    pub fn current(&self) -> Option<&JobInfo> {
        self.order().get(self.selected).copied()
    }

    /// The agent listed the jobs again. The cursor stays on the same job when it can.
    pub fn set_jobs(&mut self, jobs: Vec<JobInfo>) {
        let id = self.current().map(|j| j.id);
        self.jobs = jobs;
        let position = id.and_then(|id| self.order().iter().position(|j| j.id == id));
        if self.detail && position.is_none() {
            self.detail = false;
            self.scroll = 0;
        }
        self.selected = position.unwrap_or(0);
        self.selected = self.selected.min(self.len().saturating_sub(1));
    }

    pub fn set_runs(&mut self, runs: Vec<(u32, String)>) {
        if !self.monitors {
            self.runs = runs;
        }
    }

    /// The run the job under the cursor is, when it is a sub-agent run that can be opened.
    fn current_run(&self) -> Option<String> {
        let id = self.current()?.id;
        self.runs.iter().find(|(job, _)| *job == id).map(|(_, run)| run.clone())
    }

    pub fn set_tails(&mut self, tails: Vec<JobTail>) {
        self.tails = tails;
    }

    fn tail(&self, id: u32) -> Option<&JobTail> {
        self.tails.iter().find(|t| t.id == id)
    }

    /// The request for fresh output, when the last one is old enough.
    pub fn refresh(&mut self) -> Option<AgentCommand> {
        if self.asked.elapsed() < REFRESH {
            return None;
        }
        self.asked = Instant::now();
        Some(AgentCommand::JobTails)
    }

    pub fn key(&mut self, key: KeyEvent) -> ModalOut {
        let last = self.len().saturating_sub(1);
        match key.code {
            KeyCode::Esc | KeyCode::Backspace | KeyCode::Left | KeyCode::Char('h') if self.detail => {
                self.detail = false;
                self.scroll = 0;
            }
            KeyCode::Esc | KeyCode::Char('q') => return ModalOut::Close,
            // the whole output nexo holds of the chosen job, not the lines that fit
            KeyCode::Char('c') | KeyCode::Char('y') => {
                if let Some(t) = self.current().and_then(|j| self.tail(j.id)).filter(|t| !t.text.is_empty()) {
                    return ModalOut::Copy(t.text.clone());
                }
            }
            // a sub-agent opens its conversation; the job's own output is behind →
            KeyCode::Enter if !self.detail && self.current_run().is_some() => {
                return ModalOut::OpenSub(self.current_run().unwrap_or_default());
            }
            KeyCode::Enter | KeyCode::Right | KeyCode::Char('l') if !self.detail && !self.is_empty() => {
                self.detail = true;
                self.scroll = usize::MAX;
            }
            KeyCode::Up | KeyCode::Char('k') if self.detail => self.scroll = self.scroll.saturating_sub(1),
            KeyCode::Down | KeyCode::Char('j') if self.detail => self.scroll = self.scroll.saturating_add(1),
            KeyCode::PageUp if self.detail => self.scroll = self.scroll.saturating_sub(10),
            KeyCode::PageDown if self.detail => self.scroll = self.scroll.saturating_add(10),
            KeyCode::Up | KeyCode::Char('k') => self.selected = self.selected.saturating_sub(1),
            KeyCode::Down | KeyCode::Char('j') => self.selected = (self.selected + 1).min(last),
            KeyCode::Home => self.selected = 0,
            KeyCode::End => self.selected = last,
            KeyCode::Char('x') if !self.monitors => {
                if let Some(j) = self.current().filter(|j| j.status.running()) {
                    return ModalOut::Send(AgentCommand::KillJob { id: Some(j.id) });
                }
            }
            _ => {}
        }
        ModalOut::Nothing
    }

    /// A click on the list row `i`: it opens.
    pub fn click_row(&mut self, i: usize) -> ModalOut {
        if !self.detail && i < self.len() {
            self.selected = i;
            if let Some(run) = self.current_run() {
                return ModalOut::OpenSub(run);
            }
            self.detail = true;
            self.scroll = usize::MAX;
        }
        ModalOut::Nothing
    }

    pub fn scroll_by(&mut self, delta: i32) {
        if self.detail {
            self.scroll =
                if self.scroll == usize::MAX { usize::MAX } else { (self.scroll as i32 + delta).max(0) as usize };
        } else if !self.is_empty() {
            self.selected = (self.selected as i32 + delta).clamp(0, self.len() as i32 - 1) as usize;
        }
    }

    pub fn title(&self) -> String {
        if self.monitors {
            return if self.detail {
                " ◉ monitor ".into()
            } else {
                format!(" ◉ monitors · {} total ", self.jobs.len())
            };
        }
        if self.detail {
            return " ⚙ job ".into();
        }
        if self.jobs.is_empty() {
            return " ⚙ background jobs ".into();
        }
        let running = self.jobs.iter().filter(|j| j.status.running()).count();
        format!(" ⚙ background jobs · {running} running ")
    }

    /// The keys, in the row pinned under the body; the longest set that fits `w`.
    pub fn keys(&self, w: usize, theme: &Theme) -> Line<'static> {
        let list: &[(&str, &str)] =
            &[("↑↓", "move"), ("Enter", "open"), ("c", "copy"), ("x", "stop"), ("Esc", "close")];
        let detail: &[(&str, &str)] = &[("↑↓", "scroll"), ("c", "copy"), ("x", "stop"), ("Esc", "back")];
        let short: &[(&str, &str)] = &[("Enter", ""), ("x", ""), ("Esc", "")];
        // with nothing listed only the key that works is offered
        let monitor_list: &[(&str, &str)] = &[("↑↓", "move"), ("Enter", "open"), ("c", "copy"), ("Esc", "close")];
        let monitor_detail: &[(&str, &str)] = &[("↑↓", "scroll"), ("c", "copy"), ("Esc", "back")];
        let first = if self.monitors && self.detail {
            monitor_detail
        } else if self.monitors && !self.is_empty() {
            monitor_list
        } else if self.detail {
            detail
        } else if self.is_empty() {
            &[("Esc", "close")]
        } else {
            list
        };
        let fallback: &[(&str, &str)] = if self.monitors { &[("Enter", ""), ("Esc", "")] } else { short };
        for set in [first, fallback] {
            let mut spans: Vec<Span<'static>> = Vec::new();
            for (k, what) in set {
                if !spans.is_empty() {
                    spans.push(Span::styled(" · ", theme.dim2()));
                }
                spans.push(Span::styled((*k).to_string(), theme.style(theme.accent)));
                if !what.is_empty() {
                    spans.push(Span::styled(format!(" {what}"), theme.dim()));
                }
            }
            if spans.iter().map(|s| crate::render::wrap::width(&s.content)).sum::<usize>() <= w {
                return Line::from(spans);
            }
        }
        Line::from(Span::styled("Esc close", theme.dim()))
    }

    /// The body at `w` columns: the lines, the line each job's row starts at (the list) and the line
    /// to keep in sight.
    pub fn lines(&self, w: usize, theme: &Theme) -> (Vec<Line<'static>>, Vec<usize>, usize) {
        self.lines_in(w, 0, theme)
    }

    /// The most rows the list of jobs takes out of `rows` (all of them when `rows` is 0, no bound): the
    /// output of the chosen job keeps the rest.
    fn list_room(&self, rows: usize) -> usize {
        let n = self.len();
        if rows == 0 {
            n
        } else {
            n.min((rows / 2).max(1))
        }
    }

    /// [`Self::lines`] for a window with `rows` rows for its body: one row a job, in columns, then a rule and
    /// the last lines of the chosen job's output under it. Rows of jobs scrolled out of the list start at
    /// `usize::MAX` (nothing to click).
    fn lines_in(&self, w: usize, rows: usize, theme: &Theme) -> (Vec<Line<'static>>, Vec<usize>, usize) {
        if self.is_empty() {
            let empty = vec![
                Line::from(Span::styled("⚙", theme.dim2())).centered(),
                Line::from(Span::styled(if self.monitors { "No monitors" } else { "No background jobs" }, theme.dim()))
                    .centered(),
                Line::from(Span::styled(
                    if self.monitors {
                        "Ask the agent to monitor a background shell job."
                    } else {
                        "Ask the agent to run a command in the background."
                    },
                    theme.dim2(),
                ))
                .centered(),
            ];
            return (empty, Vec::new(), 0);
        }
        if self.detail {
            return (self.detail_lines(w, theme), Vec::new(), 0);
        }
        let order = self.order();
        let n = order.len();
        let room = self.list_room(rows);
        // the chosen row stays in the part of the list shown
        let first = self.selected.saturating_sub(room / 2).min(n - room);
        let mut lines = Vec::new();
        let mut starts = vec![usize::MAX; n];
        for (i, j) in order.iter().enumerate().skip(first).take(room) {
            starts[i] = lines.len();
            lines.push(self.head(j, w, theme, i == self.selected));
        }
        let kept = |id: u32| self.tail(id).map_or(0, |t| t.text.lines().filter(|l| !l.trim().is_empty()).count());
        // the pane keeps one height whichever job is chosen (the window does not jump); room to grow while a
        // job still runs
        let most = order.iter().map(|j| kept(j.id)).max().unwrap_or(0).max(1);
        let grows = order.iter().any(|j| j.status.running());
        let cap = if grows { most.max(PREVIEW_MAX) } else { most };
        let pane = if rows == 0 { PREVIEW_MAX } else { rows.saturating_sub(lines.len() + 1).max(PREVIEW) }.min(cap);
        if let Some(j) = order.get(self.selected) {
            lines.extend(self.pane(j, w, pane, theme));
        }
        let at = starts.get(self.selected).copied().filter(|&l| l != usize::MAX).unwrap_or(0);
        (lines, starts, at)
    }

    /// The rule that names the chosen job and the last `rows` lines of its output, padded to `rows`.
    fn pane(&self, j: &JobInfo, w: usize, rows: usize, theme: &Theme) -> Vec<Line<'static>> {
        let tail = self.tail(j.id).map(|t| t.text.as_str()).unwrap_or("");
        let all: Vec<&str> = tail.lines().filter(|l| !l.trim().is_empty()).collect();
        let shown = &all[all.len().saturating_sub(rows)..];
        let what = if shown.len() < all.len() {
            format!(" job {} · last {} of {} lines ", j.id, shown.len(), all.len())
        } else {
            format!(" job {} · output ", j.id)
        };
        let rule = format!("──{what}{}", "─".repeat(w.saturating_sub(2 + width(&what))));
        let mut out = vec![Line::from(Span::styled(truncate(&rule, w), theme.dim2()))];
        if all.is_empty() {
            out.push(Line::from(Span::styled("no output yet", theme.dim())));
        }
        for l in shown {
            out.push(Line::from(Span::raw(truncate(&l.replace('\t', "    "), w))));
        }
        while out.len() < rows + 1 {
            out.push(Line::default());
        }
        out
    }

    /// What a row says after the title, the most wanted first: how the job stands, how long it ran, its
    /// lines of output, how long ago it ended.
    fn facts(&self, j: &JobInfo) -> Vec<String> {
        let state = if self.monitors {
            self.monitor_status(j.id).to_string()
        } else {
            match &j.status {
                JobStatus::Running => "running".into(),
                JobStatus::Done { how, .. } => how.clone(),
                JobStatus::Killed => "stopped".into(),
            }
        };
        let mut v =
            vec![state, duration(j.elapsed_ms), format!("{} line{}", j.lines, if j.lines == 1 { "" } else { "s" })];
        if let Some(ago) = self.tail(j.id).and_then(|t| t.ended_ago_ms).filter(|_| !j.status.running()) {
            v.push(format!("{} ago", duration(ago / 1000 * 1000)));
        }
        v
    }

    /// `▸ ✗  9  shell  npm run build            exit 1 · 41 s · 37 lines · 12 s ago`: the columns that fit
    /// `w`, the title cut first to 16 columns, then the facts dropped from the end and the kind.
    fn head(&self, j: &JobInfo, w: usize, theme: &Theme, sel: bool) -> Line<'static> {
        let idw = self.jobs.iter().map(|j| j.id.to_string().len()).max().unwrap_or(1);
        let (glyph, tone) = mark(&j.status, theme);
        let kind = match j.kind {
            JobKind::Shell => "shell  ",
            JobKind::Agent => "agent  ",
        };
        let title = j.label.lines().next().unwrap_or("").replace('\t', " ");
        let lead = if sel { "▸ " } else { "  " };
        let id = format!(" {:>idw$}  ", j.id);
        // the same columns on every row: each fact padded to the widest of its kind in the window, and as many
        // of them as fit `w` with 16 columns left for the title (the last ones dropped first, then the kind)
        let all: Vec<Vec<String>> = self.jobs.iter().map(|o| self.facts(o)).collect();
        let cols: Vec<usize> =
            (0..4).map(|k| all.iter().filter_map(|f| f.get(k).map(|f| width(f))).max().unwrap_or(0)).collect();
        let span =
            |keep: usize| cols[..keep].iter().filter(|&&c| c > 0).map(|c| c + 3).sum::<usize>().saturating_sub(3);
        let fixed = |with_kind: bool| width(lead) + width(glyph) + width(&id) + if with_kind { width(kind) } else { 0 };
        let mut keep = 4;
        let mut with_kind = true;
        while w.saturating_sub(fixed(with_kind) + span(keep) + 2) < 16 && (keep > 1 || with_kind) {
            if keep > 2 {
                keep -= 1;
            } else if with_kind {
                with_kind = false;
            } else {
                keep -= 1;
            }
        }
        let mine = self.facts(j);
        let facts = (0..keep)
            .filter(|&k| cols[k] > 0)
            .map(|k| {
                let f = mine.get(k).map(String::as_str).unwrap_or("");
                let gap = cols[k].saturating_sub(width(f));
                // words left, numbers right
                if k == 0 || f.ends_with(" ago") || f.is_empty() {
                    format!("{f}{}", " ".repeat(gap))
                } else {
                    format!("{}{f}", " ".repeat(gap))
                }
            })
            .collect::<Vec<_>>();
        // no dot before an empty column
        let mut joined = String::new();
        for (k, f) in facts.iter().enumerate() {
            if k > 0 {
                joined.push_str(if f.trim().is_empty() { "   " } else { " · " });
            }
            joined.push_str(f);
        }
        let facts = joined;
        let kind = if with_kind { kind } else { "" };
        let used = width(lead) + width(glyph) + width(&id) + width(kind) + width(&facts);
        let base =
            if sel { theme.selection().add_modifier(ratatui::style::Modifier::BOLD) } else { Default::default() };
        if used + 3 > w {
            // too narrow for the columns: the row as one cut line
            let row = truncate(&format!("{lead}{glyph} {} {title} {facts}", j.id), w);
            let pad = w.saturating_sub(width(&row));
            return Line::from(vec![Span::styled(row, base), Span::styled(" ".repeat(pad), base)]);
        }
        let label = truncate(&title, w.saturating_sub(used + 2));
        let pad = w.saturating_sub(used + width(&label));
        Line::from(vec![
            Span::styled(lead, base),
            Span::styled(glyph, base.patch(tone)),
            Span::styled(id, if sel { base } else { theme.dim() }),
            Span::styled(kind, if sel { base } else { theme.dim2() }),
            Span::styled(label, base),
            Span::styled(" ".repeat(pad), base),
            Span::styled(facts, if sel { base } else { theme.dim() }),
        ])
    }

    fn detail_lines(&self, w: usize, theme: &Theme) -> Vec<Line<'static>> {
        let Some(j) = self.current() else { return Vec::new() };
        let mut lines = Vec::new();
        let lead = format!("{} {:<3} ", if self.monitors { "monitor" } else { "job" }, j.id);
        let rest = vec![Span::raw(" ".repeat(width(&lead)))];
        let wrapped = crate::render::wrap::wrap_runs(
            &[(j.label.clone(), theme.bold(theme.fg))],
            w,
            &[Span::styled(lead, theme.dim())],
            &rest,
        );
        lines.extend(wrapped);
        if self.monitors {
            lines.push(Line::from(Span::styled(format!("monitor: {}", self.monitor_status(j.id)), theme.dim())));
        }
        lines.push(Line::from(Span::styled(
            format!(
                "{}{} · {} lines of output",
                if self.monitors { "job: " } else { "" },
                status_text(j, self.tail(j.id)),
                j.lines
            ),
            theme.dim(),
        )));
        lines.push(Line::from(Span::styled("─".repeat(w), theme.dim2())));
        let tail = self.tail(j.id).map(|t| t.text.as_str()).unwrap_or("");
        if tail.is_empty() {
            lines.push(Line::from(Span::styled("no output yet", theme.dim())));
        }
        for l in tail.lines() {
            if self.monitors {
                // The list is a preview, but the detail must not hide the end of
                // a retained output line: there is no horizontal scrolling here.
                lines.extend(crate::render::wrap::wrap_runs(
                    &[(l.replace('\t', "    "), Default::default())],
                    w,
                    &[],
                    &[],
                ));
            } else {
                lines.push(Line::from(Span::raw(truncate(&l.replace('\t', "    "), w))));
            }
        }
        lines
    }
}

/// The glyph a job's row leads with, in the colour of how it stands.
fn mark(status: &JobStatus, theme: &Theme) -> (&'static str, ratatui::style::Style) {
    match status {
        JobStatus::Running => ("◐", theme.style(theme.accent)),
        JobStatus::Done { ok: true, .. } => ("✓", theme.style(theme.success)),
        JobStatus::Done { .. } => ("✗", theme.style(theme.error)),
        JobStatus::Killed => ("■", theme.style(theme.warn)),
    }
}

/// `running 12 s`, `done (exit 0) 3 s, 4 min ago`.
fn status_text(j: &JobInfo, tail: Option<&JobTail>) -> String {
    let ran = duration(j.elapsed_ms);
    match (&j.status, tail.and_then(|t| t.ended_ago_ms)) {
        (JobStatus::Running, _) => format!("running {ran}"),
        (s, Some(ago)) => format!("{} after {ran}, {} ago", s.word(), duration(ago / 1000 * 1000)),
        (s, None) => format!("{} after {ran}", s.word()),
    }
}

impl JobsView {
    /// What the dialog draws for this view: title, body lines, the rows pinned under it, the line
    /// each job starts at and the one to keep in sight. `rows`: the most the body can take on this screen.
    pub(crate) fn modal_body(
        &self,
        inner_w: usize,
        rows: usize,
        theme: &Theme,
    ) -> (String, Vec<Line<'static>>, Vec<Line<'static>>, Vec<usize>, usize) {
        let (lines, starts, at) = self.lines_in(inner_w, rows, theme);
        let job_rows = starts;
        let job_at = at;
        let pinned = vec![Line::default(), self.keys(inner_w, theme)];
        (self.title(), lines, pinned, job_rows, job_at)
    }

    /// The scroll offset of the dialog's body of `body_len` lines shown in `body_h` rows.
    pub(crate) fn modal_scroll(&mut self, _job_at: usize, body_h: usize, body_len: usize) -> usize {
        if !self.detail {
            // the list keeps the chosen row in sight by itself: the body starts at its top
            self.scroll = 0;
        }
        self.scroll = self.scroll.min(body_len.saturating_sub(body_h));
        self.scroll
    }

    /// What makes this dialog the same dialog from frame to frame.
    pub(crate) fn size_hash(&self, h: &mut impl std::hash::Hasher) {
        // the output comes in after the window opens, and an opened job reads its own: each takes its height
        std::hash::Hash::hash(&(7u8, self.is_empty(), self.detail, self.tails.is_empty()), h)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn removed_monitor_closes_detail_instead_of_showing_another() {
        let job = |id| JobInfo {
            id,
            kind: JobKind::Shell,
            label: format!("job {id}"),
            status: JobStatus::Running,
            elapsed_ms: 0,
            lines: 0,
            held: false,
        };
        let mut view = JobsView::monitors(vec![job(1), job(2)], vec![]);
        view.key(KeyEvent::from(KeyCode::Enter));
        assert_eq!(view.current().unwrap().id, 2);
        assert!(view.detail);
        view.set_jobs(vec![job(1), job(2), job(3)]);
        assert!(view.detail);
        assert_eq!(view.current().unwrap().id, 2);
        view.set_jobs(vec![job(1), job(3)]);
        assert!(!view.detail);
        assert_eq!(view.scroll, 0);
    }

    #[test]
    fn job_detail_wraps_and_preserves_the_full_command() {
        let command = "cargo test --workspace --all-features -- --nocapture";
        let job = JobInfo {
            id: 12,
            kind: JobKind::Shell,
            label: command.into(),
            status: JobStatus::Running,
            elapsed_ms: 0,
            lines: 0,
            held: false,
        };
        let view = JobsView::new(vec![job]);
        let lines = view.detail_lines(22, &Theme::dark());
        // Ratatui spans include leading/continuation padding; assert the rendered
        // command by concatenating only non-whitespace content from each row.
        let shown = lines
            .iter()
            .map(|line| line.spans.iter().map(|span| span.content.as_ref()).collect::<String>())
            .collect::<Vec<_>>();
        let expected = command.chars().filter(|c| !c.is_whitespace()).collect::<String>();
        let first_command_row = shown[0].split_once("  ").map(|(_, text)| text).unwrap_or(&shown[0]);
        let actual = std::iter::once(first_command_row)
            .chain(shown.iter().skip(1).take_while(|line| line.starts_with("        ")).map(String::as_str))
            .flat_map(str::chars)
            .filter(|c| !c.is_whitespace())
            .collect::<String>();
        assert_eq!(actual, expected, "{shown:?}");
        assert!(lines.len() > 2, "command should wrap across rows");
    }

    #[test]
    fn monitor_detail_preserves_long_output_and_blank_lines() {
        let job = JobInfo {
            id: 7,
            kind: JobKind::Shell,
            label: "watch.sh".into(),
            status: JobStatus::Running,
            elapsed_ms: 0,
            lines: 3,
            held: false,
        };
        let output = format!("{}END\n\n构建完成", "x".repeat(90));
        let mut view = JobsView::monitors(vec![job], vec![JobTail { id: 7, ended_ago_ms: None, text: output.clone() }]);
        view.key(KeyEvent::from(KeyCode::Enter));
        let theme = Theme::dark();
        for w in [20, 40, 80] {
            let lines = view.detail_lines(w, &theme);
            let body = &lines[lines.iter().position(|l| l.to_string() == "─".repeat(w)).unwrap() + 1..];
            assert!(body.iter().all(|line| width(&line.to_string()) <= w));
            assert_eq!(body.iter().map(|line| line.to_string()).collect::<String>(), output.replace('\n', ""));
            assert!(body.iter().any(|line| line.to_string().is_empty()), "blank line must survive");
        }
        // Reading the retained output must not expose a destructive stop key.
        assert!(matches!(view.key(KeyEvent::from(KeyCode::Char('x'))), ModalOut::Nothing));
    }

    #[test]
    fn a_wide_label_pads_by_cells_so_the_status_stays_inside_the_row() {
        let job = JobInfo {
            id: 3,
            kind: JobKind::Shell,
            label: "echo 构建完成 构建完成 🎉🎉".into(),
            status: JobStatus::Running,
            elapsed_ms: 12_000,
            lines: 0,
            held: false,
        };
        let theme = Theme::dark();
        for w in [30, 40, 60] {
            let line = JobsView::new(vec![job.clone()]).head(&job, w, &theme, false);
            let cells: usize = line.spans.iter().map(|s| width(&s.content)).sum();
            assert_eq!(cells, w, "width {w}");
        }
    }
}
