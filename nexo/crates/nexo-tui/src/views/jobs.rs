//! `/jobs`, a click on `⚙ N jobs`: the background jobs in a window. The running ones come first, then the
//! ones that ended (the newest first), one row each: how it stands, its number, what it does and its times.
//! Under the list, the chosen job's kind, state and command and the last lines of its output. Enter opens one
//! to read all of it, `c` copies its command and `y` its output; Esc goes back, then closes.

use std::collections::HashMap;
use std::time::{Duration, Instant};

use crossterm::event::{KeyCode, KeyEvent};
use nexo_core::agent::AgentCommand;
use nexo_core::jobs::{duration, JobInfo, JobKind, JobStatus, JobTail};
use nexo_core::subs::SubItem;
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};
use serde_json::Value;

use crate::insights::cut_middle;
use crate::modal::ModalOut;
use crate::render::blocks::what_of;
use crate::render::summary::INTERPRETERS;
use crate::render::wrap::{format_age, one_line, truncate, width, wrap_runs};
use crate::theme::Theme;

/// Lines of output each job shows in the list, at the least and at the most (a tall screen gives more).
const PREVIEW: usize = 2;
const PREVIEW_MAX: usize = 12;
/// The rows a long list leaves to the chosen job: the rule, its command, why it ended and six lines of output.
const PANE: usize = 9;
/// How often the open window asks for the output again.
const REFRESH: Duration = Duration::from_millis(1000);
/// The cells a title keeps before the times beside it give way.
const TITLE_MIN: usize = 24;

/// What the call that started a shell job says it does, by the job's number, with the command it ran. Only the
/// screen has it: the registry, the model and the saved session keep the command. A number is not used twice
/// while nexo runs, so a name outlives a rewind; a replayed call, whose numbers are of another run, gives none.
#[derive(Debug, Default)]
pub(crate) struct JobNames {
    names: HashMap<u32, (String, String)>,
    /// The shell calls of sub-agents still without a result, by run and call.
    asked: HashMap<(String, String), Value>,
}

impl JobNames {
    /// Learns from the result of a live `bash` call: the job it started, or the one it left running.
    pub(crate) fn note(&mut self, args: &Value, result: &str) {
        let (Some(command), Some(what)) = (command_of(args), what_of(args)) else { return };
        let name = (command.to_string(), what);
        if args.get("background").and_then(Value::as_bool) == Some(true) {
            if let Some(id) = started_job(result) {
                self.names.insert(id, name);
            }
        } else if let Some(id) = result
            .rsplit_once("it now runs as background job ")
            .and_then(|(_, s)| s.split_once(':'))
            .and_then(|(id, _)| id.parse().ok())
        {
            // a command can print those words: they never replace the name of a job that has one
            self.names.entry(id).or_insert(name);
        }
    }

    /// The same from a sub-agent's conversation: its shell jobs are in the same list.
    pub(crate) fn note_sub(&mut self, run: &str, item: &SubItem) {
        match item {
            SubItem::Call { id, name, args, .. } if name == "bash" => {
                if let Ok(args) = serde_json::from_str(args) {
                    self.asked.insert((run.to_string(), id.clone()), args);
                }
            }
            SubItem::Result { id, output, .. } if !self.asked.is_empty() => {
                if let Some(args) = self.asked.remove(&(run.to_string(), id.clone())) {
                    self.note(&args, output);
                }
            }
            _ => {}
        }
    }

    /// Run `run` ended: a call of it with no result will not get one.
    pub(crate) fn run_ended(&mut self, run: &str) {
        self.asked.retain(|(r, _), _| r != run);
    }

    pub(crate) fn of(&self, j: &JobInfo) -> Option<&str> {
        let (command, what) = self.names.get(&j.id)?;
        (j.kind == JobKind::Shell && *command == j.label).then_some(what.as_str())
    }
}

/// The job a background launch started, from the launcher's receipt.
pub(crate) fn started_job(receipt: &str) -> Option<u32> {
    receipt.strip_prefix("Started background job ")?.split_once(": `")?.0.parse().ok()
}

/// The command of a shell call.
pub(crate) fn command_of(args: &Value) -> Option<&str> {
    ["command", "cmd", "script"].iter().find_map(|k| args.get(*k)?.as_str()).map(str::trim)
}

#[derive(Debug, Clone)]
pub struct JobsView {
    jobs: Vec<JobInfo>,
    tails: Vec<JobTail>,
    /// The most lines with text any of `tails` holds.
    longest: usize,
    /// How long ago the agent listed `jobs`: what a running one has run since.
    pub(crate) since_ms: u64,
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
            longest: 0,
            since_ms: 0,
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
        view.set_tails(tails);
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
        self.longest = tails.iter().map(|t| t.text.lines().filter(|l| !l.trim().is_empty()).count()).max().unwrap_or(0);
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
            // the list shows the command, so it is what `c` takes there, whole
            KeyCode::Char('c') if !self.detail && self.current().is_some_and(|j| j.kind == JobKind::Shell) => {
                return ModalOut::Copy(self.current().map(|j| j.label.clone()).unwrap_or_default());
            }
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
            KeyCode::Home if self.detail => self.scroll = 0,
            KeyCode::End if self.detail => self.scroll = usize::MAX,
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
        // on a shell job `c` takes the command and `y` the output: the list says so where it fits
        let shell: &[(&str, &str)] = if self.monitors {
            &[("↑↓", "move"), ("Enter", "open"), ("c", "command"), ("y", "output"), ("Esc", "close")]
        } else {
            &[("↑↓", "move"), ("Enter", "open"), ("c", "command"), ("y", "output"), ("x", "stop"), ("Esc", "close")]
        };
        let on_shell = !self.detail && self.current().is_some_and(|j| j.kind == JobKind::Shell);
        let fallback: &[(&str, &str)] = if self.monitors { &[("Enter", ""), ("Esc", "")] } else { short };
        for set in [if on_shell { shell } else { first }, first, fallback] {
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
        self.lines_in(w, 0, theme, &JobNames::default())
    }

    /// The most rows the list of jobs takes out of `rows` (all of them when `rows` is 0, no bound): what the
    /// chosen job leaves, which needs `below` and keeps [`PANE`] of them at the most, and half on a low screen.
    fn list_room(&self, rows: usize, below: usize) -> usize {
        let n = self.len();
        if rows == 0 {
            n
        } else {
            n.min(rows.saturating_sub(below.min(PANE)).max(rows / 2).max(1))
        }
    }

    /// [`Self::lines`] for a window with `rows` rows for its body: one row a job, then a rule and what the
    /// chosen job is and printed under it. Rows of jobs scrolled out of the list start at `usize::MAX` (nothing
    /// to click).
    fn lines_in(
        &self,
        w: usize,
        rows: usize,
        theme: &Theme,
        names: &JobNames,
    ) -> (Vec<Line<'static>>, Vec<usize>, usize) {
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
            return (self.detail_lines(w, theme, names), Vec::new(), 0);
        }
        let order = self.order();
        let n = order.len();
        // the pane keeps one height whichever job is chosen (the window does not jump); room to grow while a
        // job still runs
        let grows = order.iter().any(|j| j.status.running());
        let output = if grows { self.longest.max(PREVIEW_MAX) } else { self.longest.max(1) };
        // over the output: the rule, the command and, when one ended for a longer reason, that reason
        let above = 2 + usize::from(self.jobs.iter().any(|j| reason(j).is_some()));
        let room = self.list_room(rows, output + above);
        // the chosen row stays in the part of the list shown
        let first = self.selected.saturating_sub(room / 2).min(n - room);
        let cols = self.columns(w, theme);
        let mut lines = Vec::new();
        let mut starts = vec![usize::MAX; n];
        for (i, j) in order.iter().enumerate().skip(first).take(room) {
            starts[i] = lines.len();
            let title = match (names.of(j), j.kind) {
                (Some(what), _) => what.to_string(),
                (None, JobKind::Shell) => shell_title(&j.label),
                (None, JobKind::Agent) => one_line(&j.label),
            };
            lines.push(self.head(j, &title, &cols, w, theme, i == self.selected));
        }
        let pane = if rows == 0 { PREVIEW_MAX + above } else { rows.saturating_sub(lines.len()).max(PREVIEW + 2) };
        if let Some(j) = order.get(self.selected) {
            let out = (first, n - first - room);
            lines.extend(self.pane(j, out, w, pane.min(output + above), theme));
        }
        let at = starts.get(self.selected).copied().filter(|&l| l != usize::MAX).unwrap_or(0);
        (lines, starts, at)
    }

    /// The chosen job in `rows` rows: a rule with its kind and state and, at its end, how many jobs the list
    /// leaves `out` above and below, its command, why it ended when that takes more than a word, and the last
    /// lines of its output.
    fn pane(&self, j: &JobInfo, out: (usize, usize), w: usize, rows: usize, theme: &Theme) -> Vec<Line<'static>> {
        let state = match &j.status {
            _ if self.monitors => self.monitor_status(j.id),
            JobStatus::Running => "running",
            JobStatus::Done { how, .. } if reason(j).is_none() => how.as_str(),
            JobStatus::Done { ok: true, .. } if !j.held => "done",
            _ => look(j, theme).2,
        };
        let (kind, prompt) = if j.kind == JobKind::Shell { ("shell", "$ ") } else { ("agent", "") };
        let mut what = format!("── {} · {kind} · {state} ", j.id);
        let room = w.saturating_sub(width(&what));
        let (mark, word) = match out {
            (0, 0) => (String::new(), ""),
            (0, below) => (format!(" ↓ {below}"), " more"),
            (above, 0) => (format!(" ↑ {above}"), " above"),
            (above, below) => (format!(" ↑ {above} ↓ {below}"), ""),
        };
        // on a narrow window the word goes before the state is cut
        let more = match width(&mark) + word.len() {
            _ if mark.is_empty() => mark,
            n if n + 3 <= room => format!("{mark}{word} ──"),
            n if n <= room => format!("{mark}{word}"),
            _ => mark,
        };
        let lines = format!("· {} ", nexo_core::count(j.lines, "line"));
        if j.lines > 0 && width(&lines) + width(&more) <= room {
            what.push_str(&lines);
        }
        if width(&what) + width(&more) > w {
            what = truncate(what.trim_end(), w.saturating_sub(width(&more)));
        }
        let fill = "─".repeat(w.saturating_sub(width(&what) + width(&more)));
        let mut out = vec![Line::from(vec![
            Span::styled(format!("{what}{fill}"), theme.dim2()),
            Span::styled(truncate(&more, w), theme.dim()),
        ])];
        out.push(Line::from(vec![
            Span::styled(prompt, theme.dim()),
            Span::raw(cut_middle(&one_line(&j.label), w.saturating_sub(prompt.len()))),
        ]));
        if let Some(why) = reason(j) {
            let room = rows.saturating_sub(out.len() + 1);
            out.extend(wrap_runs(&[(one_line(why), theme.dim())], w, &[], &[]).into_iter().take(room));
        }
        let tail = self.tail(j.id).map(|t| t.text.as_str());
        let start = out.len();
        let last = tail.unwrap_or("").lines().rev().filter(|l| !l.trim().is_empty());
        out.extend(last.take(rows.saturating_sub(start)).map(|l| Line::from(truncate(&l.replace('\t', "    "), w))));
        out[start..].reverse();
        if out.len() == start && tail.is_some() {
            out.push(Line::from(Span::styled(no_output(j), theme.dim())));
        }
        out.resize(rows, Line::default());
        out
    }

    /// How long `j` ran, or has run by now.
    fn ran_ms(&self, j: &JobInfo) -> u64 {
        j.elapsed_ms + if j.status.running() { self.since_ms } else { 0 }
    }

    /// The word a row says about its job: a monitor's state, or what the mark leaves out. The narrowest rows
    /// keep the mark alone, and the pane says the rest.
    fn word<'a>(&self, j: &'a JobInfo, times: Times, theme: &Theme) -> (&'a str, Style) {
        if self.monitors {
            return (self.monitor_status(j.id), theme.dim());
        }
        let (_, tone, word) = look(j, theme);
        (if times == Times::Short { "" } else { word }, tone)
    }

    /// The times at the right end of a row: how long it ran and, with room, how long ago it ended.
    fn times(&self, j: &JobInfo, cols: &Cols) -> String {
        let ran = self.ran_ms(j);
        if cols.times == Times::Short {
            return format_age(ran / 1000);
        }
        let ended = self.tail(j.id).and_then(|t| t.ended_ago_ms).filter(|_| cols.times == Times::Both);
        match ended.filter(|_| !j.status.running()) {
            Some(ms) => format!("{} · {:>2$}", time(ran), ago(ms), cols.ago),
            None => time(ran),
        }
    }

    /// The columns of the list at `w` columns. All they hold is short, so no job takes the room of the titles.
    fn columns(&self, w: usize, theme: &Theme) -> Cols {
        let id = self.jobs.iter().map(|j| j.id).max().unwrap_or(0).to_string().len();
        // the widest `59 min 59 s` and ` · 59 min ago`, not the ones there now: a job that grows older does not
        // change what the rows show
        let room = w.saturating_sub(id + 8);
        let times = if room >= TITLE_MIN + 24 {
            Times::Both
        } else if room >= TITLE_MIN + 11 {
            Times::Ran
        } else {
            Times::Short
        };
        let ends = self.tails.iter().filter_map(|t| t.ended_ago_ms);
        let mut cols = Cols { id, times, ago: ends.map(|ms| ago(ms).len()).max().unwrap_or(0), word: 0, beside: 0 };
        for j in &self.jobs {
            let word = self.word(j, times, theme).0;
            if !word.is_empty() {
                cols.word = cols.word.max(word.len());
                cols.beside = cols.beside.max(width(&self.times(j, &cols)));
            }
        }
        cols
    }

    /// `▸ ✗ 26  Push the branch when CI is green    exit 1  4 min 11 s · 25 min ago`: the title takes what the
    /// word and the times of its own row leave.
    fn head(&self, j: &JobInfo, title: &str, cols: &Cols, w: usize, theme: &Theme, sel: bool) -> Line<'static> {
        let (glyph, tone, _) = look(j, theme);
        let (word, word_tone) = self.word(j, cols.times, theme);
        let lead = if sel { "▸ " } else { "  " };
        let id = format!(" {:>1$}  ", j.id, cols.id);
        let mut times = self.times(j, cols);
        let mut said = String::new();
        if !word.is_empty() {
            said = format!("{word:<0$}  ", cols.word);
            times = format!("{times:>0$}", cols.beside);
        }
        let base = if sel { theme.selection().add_modifier(Modifier::BOLD) } else { Style::default() };
        let used = width(lead) + width(glyph) + id.len() + said.len() + width(&times) + 2;
        if used + 4 > w {
            // too narrow for the columns: the row as one cut line
            let row = truncate(&format!("{lead}{glyph}{id}{title}"), w);
            let pad = w.saturating_sub(width(&row));
            return Line::from(Span::styled(format!("{row}{}", " ".repeat(pad)), base));
        }
        let label = truncate(title, w - used);
        let pad = w - used + 2 - width(&label);
        let quiet = if sel { base } else { theme.dim() };
        Line::from(vec![
            Span::styled(lead, base),
            Span::styled(glyph, base.patch(tone)),
            Span::styled(id, quiet),
            Span::styled(label, if j.status.running() { base.add_modifier(Modifier::BOLD) } else { base }),
            Span::styled(" ".repeat(pad), base),
            Span::styled(said, base.patch(word_tone)),
            Span::styled(times, quiet),
        ])
    }

    fn detail_lines(&self, w: usize, theme: &Theme, names: &JobNames) -> Vec<Line<'static>> {
        let Some(j) = self.current() else { return Vec::new() };
        let mut lines = Vec::new();
        let lead = format!("{} {:<3} ", if self.monitors { "monitor" } else { "job" }, j.id);
        let rest = vec![Span::raw(" ".repeat(width(&lead)))];
        let name = names.of(j);
        lines.extend(wrap_runs(
            &[(name.unwrap_or(&j.label).to_string(), theme.bold(theme.fg))],
            w,
            &[Span::styled(lead, theme.dim())],
            &rest,
        ));
        if name.is_some() {
            let prompt = [Span::styled("$ ", theme.dim())];
            lines.extend(wrap_runs(&[(j.label.clone(), Style::default())], w, &prompt, &[Span::raw("  ")]));
        }
        if self.monitors {
            lines.push(Line::from(Span::styled(format!("monitor: {}", self.monitor_status(j.id)), theme.dim())));
        }
        let ended = self.tail(j.id).and_then(|t| t.ended_ago_ms);
        let state = format!(
            "{}{} · {} of output",
            if self.monitors { "job: " } else { "" },
            status_text(j, self.ran_ms(j), ended),
            nexo_core::count(j.lines, "line")
        );
        // the reason a job ended with can be longer than the window
        lines.extend(wrap_runs(&[(state, theme.dim())], w, &[], &[]));
        lines.push(Line::from(Span::styled("─".repeat(w), theme.dim2())));
        let tail = self.tail(j.id).map(|t| t.text.as_str()).unwrap_or("");
        if tail.is_empty() {
            lines.push(Line::from(Span::styled(no_output(j), theme.dim())));
        }
        for l in tail.lines() {
            if self.monitors {
                // The list is a preview, but the detail must not hide the end of
                // a retained output line: there is no horizontal scrolling here.
                lines.extend(wrap_runs(&[(l.replace('\t', "    "), Style::default())], w, &[], &[]));
            } else {
                lines.push(Line::from(Span::raw(truncate(&l.replace('\t', "    "), w))));
            }
        }
        lines
    }
}

/// Which times the rows show: all of them the same ones, by the width of the window.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Times {
    /// `4 min 11 s · 25 min ago`
    Both,
    /// `4 min 11 s`
    Ran,
    /// `4m`
    Short,
}

/// The columns the rows of the list share.
struct Cols {
    id: usize,
    times: Times,
    /// The widest `5 min ago`.
    ago: usize,
    /// The widest word, and the widest times beside one.
    word: usize,
    beside: usize,
}

/// How a job stands: its mark, the colour of it, and a word where the mark does not say it all.
fn look<'a>(j: &'a JobInfo, theme: &Theme) -> (&'static str, Style, &'a str) {
    match &j.status {
        JobStatus::Running => ("◐", theme.style(theme.accent), ""),
        JobStatus::Killed => ("■", theme.style(theme.warn), "stopped"),
        // the shell was gone before what it left running ended: no one saw how
        JobStatus::Done { ok: true, .. } if j.held => ("?", theme.dim(), "exit unknown"),
        JobStatus::Done { ok: true, .. } => ("✓", theme.style(theme.success), ""),
        JobStatus::Done { how, .. } if how.starts_with("stopped") => ("■", theme.style(theme.warn), "stopped"),
        JobStatus::Done { how, .. } => {
            let code = how.strip_prefix("exit ").is_some_and(|c| c.parse::<i64>().is_ok());
            let word = match how.as_str() {
                how if code => how,
                _ if how.starts_with("killed") => "killed",
                _ => "failed",
            };
            ("✗", theme.style(theme.error), word)
        }
    }
}

/// Why a job ended, when its row and the rule do not say it whole.
fn reason(j: &JobInfo) -> Option<&str> {
    let JobStatus::Done { how, .. } = &j.status else { return None };
    let short = matches!(how.as_str(), "reported" | "stopped" | "failed" | "killed") || how.starts_with("exit ");
    (!short && !how.is_empty()).then(|| how.strip_prefix("stopped: ").unwrap_or(how))
}

fn no_output(j: &JobInfo) -> &'static str {
    if j.status.running() {
        "no output yet"
    } else {
        "no output"
    }
}

/// `850 ms`, `12 s`, `3 min 5 s`, `2 h 4 min`, `3 d 1 h`: two units at most.
fn time(ms: u64) -> String {
    match ms / 1000 {
        0..=3599 => duration(ms),
        s @ 3600..=86_399 => format!("{} h {} min", s / 3600, s % 3600 / 60),
        s => format!("{} d {} h", s / 86_400, s % 86_400 / 3600),
    }
}

/// `40 s ago`, `5 min ago`: one unit, rounded down.
fn ago(ms: u64) -> String {
    match ms / 1000 {
        s @ 0..=59 => format!("{s} s ago"),
        s @ 60..=3599 => format!("{} min ago", s / 60),
        s @ 3600..=86_399 => format!("{} h ago", s / 3600),
        s => format!("{} d ago", s / 86_400),
    }
}

/// The part of a command that says what it does: what only prepares it left out (`cd … &&`, assignments), and a
/// script by its file name.
fn shell_title(command: &str) -> String {
    let mut rest = command.trim();
    loop {
        let (word, after) = cut_shell(rest, true);
        let after = match word {
            "cd" | "set" | "export" => cut_shell(rest, false).1,
            "exec" | "nohup" | "env" | "time" if !after.trim_start().starts_with('-') => after,
            _ if is_assignment(word) => after,
            _ if word.starts_with('#') => rest.split_once('\n').map_or("", |(_, next)| next),
            _ => break,
        };
        rest = after.trim_start_matches([' ', '\t', '\r', '\n', ';', '&']);
    }
    let (mut program, _) = cut_shell(rest, true);
    if program.is_empty() {
        return one_line(command.trim());
    }
    let mut args = &rest[program.len()..];
    if INTERPRETERS.contains(&file_name(program)) {
        let (script, _) = cut_shell(args.trim_start(), true);
        if script.contains(['/', '.']) && !script.starts_with(['-', '<']) {
            args = &args.trim_start()[script.len()..];
            program = script;
        }
    }
    one_line(&format!("{}{args}", file_name(program)))
}

/// `tools/run.sh` is `run.sh`. A program that is itself a command (`$(which x)`) stays whole.
fn file_name(program: &str) -> &str {
    let name = program.trim_matches(['"', '\'']).rsplit('/').next().unwrap_or("");
    if name.is_empty() || program.contains('(') {
        program
    } else {
        name
    }
}

fn is_assignment(word: &str) -> bool {
    word.split_once('=').is_some_and(|(name, _)| {
        !name.is_empty()
            && !name.starts_with(|c: char| c.is_ascii_digit())
            && name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
    })
}

/// `s` up to the end of its first command, or of its first word, and what comes after the separator. Quotes,
/// parentheses and backslashes keep what they hold together.
fn cut_shell(s: &str, word: bool) -> (&str, &str) {
    let (mut quote, mut depth, mut escaped) = (None, 0usize, false);
    for (i, c) in s.char_indices() {
        if std::mem::take(&mut escaped) {
            continue;
        }
        match (quote, c) {
            (Some(q), _) if q == c => quote = None,
            (Some('\''), _) => {}
            (_, '\\') => escaped = true,
            (Some(_), _) => {}
            (None, '\'' | '"' | '`') => quote = Some(c),
            (None, '(') => depth += 1,
            (None, ')') => depth = depth.saturating_sub(1),
            _ if depth > 0 => {}
            (None, ';' | '\n') => return (&s[..i], &s[i + 1..]),
            (None, '&') if s[i..].starts_with("&&") => return (&s[..i], &s[i + 2..]),
            (None, ' ' | '\t' | '\r') if word => return (&s[..i], &s[i + 1..]),
            _ => {}
        }
    }
    (s, "")
}

/// `running 12 s`, `done (exit 0) after 3 s, 4 min ago`.
fn status_text(j: &JobInfo, ran_ms: u64, ended_ago_ms: Option<u64>) -> String {
    let ran = time(ran_ms);
    match (&j.status, ended_ago_ms) {
        (JobStatus::Running, _) => format!("running {ran}"),
        (s, Some(ms)) => format!("{} after {ran}, {}", s.word(), ago(ms)),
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
        names: &JobNames,
    ) -> (String, Vec<Line<'static>>, Vec<Line<'static>>, Vec<usize>, usize) {
        let (lines, starts, at) = self.lines_in(inner_w, rows, theme, names);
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
        let lines = view.detail_lines(22, &Theme::dark(), &JobNames::default());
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
            let lines = view.detail_lines(w, &theme, &JobNames::default());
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
            let view = JobsView::new(vec![job.clone()]);
            let line = view.head(&job, &job.label, &view.columns(w, &theme), w, &theme, false);
            let cells: usize = line.spans.iter().map(|s| width(&s.content)).sum();
            assert_eq!(cells, w, "width {w}");
        }
    }
    fn job(id: u32, status: JobStatus, label: &str) -> JobInfo {
        JobInfo { id, kind: JobKind::Shell, label: label.into(), status, elapsed_ms: 251_000, lines: 3, held: false }
    }

    fn done(ok: bool, how: &str) -> JobStatus {
        JobStatus::Done { ok, how: how.into() }
    }

    #[test]
    fn the_list_says_what_c_and_y_copy() {
        let theme = Theme::dark();
        let view = JobsView::new(vec![job(1, JobStatus::Running, "make")]);
        assert!(view.keys(64, &theme).to_string().contains("c command · y output"));
        assert!(view.keys(63, &theme).to_string().contains("c copy"));
    }

    #[test]
    fn home_and_end_stay_in_the_open_job() {
        let jobs = vec![job(1, JobStatus::Running, "make"), job(2, JobStatus::Running, "make check")];
        for selected in [0, 1] {
            let mut view = JobsView::new(jobs.clone());
            view.selected = selected;
            view.key(KeyEvent::from(KeyCode::Enter));
            for (key, scroll) in [(KeyCode::Home, 0), (KeyCode::End, usize::MAX)] {
                view.key(KeyEvent::from(key));
                assert_eq!((view.selected, view.scroll), (selected, scroll));
            }
        }
    }

    #[test]
    fn a_command_without_a_description_shows_the_part_that_does_the_work() {
        for (command, title) in [
            ("cargo test -p nexo-tui", "cargo test -p nexo-tui"),
            ("cd ~/project/app && ./tools/watch.sh --once", "watch.sh --once"),
            ("cd '/a dir; b' && make && make check", "make && make check"),
            ("cd app || exit 1; make", "make"),
            ("set -e\ncd app\n# build it\nmake all", "make all"),
            ("export A=1; B=\"x y\" C=$(date +%s; true) ~/bin/run.sh 5", "run.sh 5"),
            ("exec /tmp/watch-ci.sh main", "watch-ci.sh main"),
            ("nohup env RUST_LOG=debug tools/serve", "serve"),
            ("env -i make", "env -i make"),
            ("python3 -u tools/x.py", "python3 -u tools/x.py"),
            ("python3 'tools/check all.py' --fix", "check all.py --fix"),
            ("bash -c 'cd x && make'", "bash -c 'cd x && make'"),
            ("for i in $(seq 1 200); do date; done", "for i in $(seq 1 200); do date; done"),
            ("$(which make) all", "$(which make) all"),
            ("cd /only/this", "cd /only/this"),
            ("A=1", "A=1"),
            ("构建/运行.sh 'é", "运行.sh 'é"),
            ("", ""),
        ] {
            assert_eq!(shell_title(command), title, "{command}");
        }
    }

    #[test]
    fn a_row_keeps_its_cells_and_adds_a_word_only_where_the_mark_is_not_enough() {
        let mut held = job(5, done(true, "its output closed; the exit status is not known"), "serve &");
        held.held = true;
        let long = "stopped: a review judged it no longer worth waiting for";
        let jobs = vec![
            job(1, JobStatus::Running, "构建完成 构建完成 构建完成 🎉🎉 构建完成 构建完成 构建完成"),
            job(2, done(true, "exit 0"), "make"),
            job(3, done(false, "exit 101"), "make test"),
            job(4, done(false, long), "make watch"),
            held,
            job(26, JobStatus::Killed, "make serve"),
        ];
        let tails = jobs.iter().filter(|j| !j.status.running());
        let tails = tails.map(|j| JobTail { id: j.id, ended_ago_ms: Some(61_000 * u64::from(j.id)), text: "x".into() });
        let mut view = JobsView::new(jobs.clone());
        view.set_tails(tails.collect());
        let theme = Theme::dark();
        for w in [20, 36, 40, 56, 76, 106] {
            let (first, starts, _) = view.lines(w, &theme);
            assert!(first.iter().all(|l| width(&l.to_string()) <= w), "{w}");
            assert!(starts.iter().all(|&s| width(&first[s].to_string()) == w), "{w}");
            for at in 0..jobs.len() {
                view.selected = at;
                let (lines, again, _) = view.lines(w, &theme);
                assert_eq!((lines.len(), &again), (first.len(), &starts), "{w}: the window does not jump");
                for (row, &s) in starts.iter().enumerate() {
                    let text = lines[s].to_string();
                    assert_eq!(text.starts_with('▸'), row == at);
                    assert_eq!(text.replacen('▸', " ", 1), first[s].to_string().replacen('▸', " ", 1), "{w}");
                }
            }
            view.selected = 0;
        }
        let rows = view.lines(106, &theme).0.iter().map(ToString::to_string).collect::<Vec<_>>();
        let starts = |r: &str| r.chars().take(8).collect::<String>();
        let row = |id: u32| rows.iter().find(|r| starts(r).contains(&format!(" {id} "))).unwrap();
        assert!(!row(1).contains("running") && !row(2).contains("exit"), "{rows:#?}");
        assert!(row(3).contains("exit 101 ") && row(26).contains("stopped "), "{rows:#?}");
        assert!(row(4).contains("■") && row(4).contains("stopped ") && !row(4).contains("review"), "{rows:#?}");
        assert!(row(5).contains("?") && row(5).contains("exit unknown "), "{rows:#?}");
        // the whole reason is under the list
        view.selected = view.order().iter().position(|j| j.id == 4).unwrap();
        let text = view.lines(106, &theme).0.iter().map(|l| format!("{l}\n")).collect::<String>();
        assert!(text.contains("── 4 · shell · stopped · 3 lines ─"), "{text}");
        assert!(text.contains("\n$ make watch") && text.contains("\na review judged it no longer"), "{text}");
    }

    #[test]
    fn a_long_list_takes_the_rows_the_output_leaves_and_says_how_many_are_out() {
        let jobs = (1..=25).map(|id| job(id, done(false, "exit 101"), "make")).collect::<Vec<_>>();
        let mut view = JobsView::new(jobs);
        let theme = Theme::dark();
        let sizes = [20, 36, 76, 106].into_iter().flat_map(|w| [1, 4, 12, 20, 30, 34, 50].map(|rows| (w, rows)));
        for (w, rows) in sizes {
            for printed in [1, 8] {
                let text = "x\n".repeat(printed);
                view.set_tails((1..=25).map(|id| JobTail { id, ended_ago_ms: None, text: text.clone() }).collect());
                let below = printed + 2;
                for at in [0, 12, 24] {
                    view.selected = at;
                    let (lines, starts, _) = view.lines_in(w, rows, &theme, &JobNames::default());
                    assert!(lines.iter().all(|l| width(&l.to_string()) <= w), "{w}x{rows}");
                    let shown = starts.iter().filter(|&&s| s != usize::MAX).count();
                    assert!(starts[at] != usize::MAX && (rows < 34 || shown == 25), "{w}x{rows}: {shown}");
                    assert!(rows < 20 || lines.len() == rows.min(25 + below), "{w}x{rows}: no row is wasted");
                    assert!(rows < 20 || lines.len() - shown >= below.min(PANE), "{w}x{rows}: the output has its own");
                    // the numbers after the arrows and the rows shown are all the jobs
                    let rule = lines[shown].to_string();
                    let out = rule.split(['↑', '↓']).skip(1);
                    let out = out.map(|s| s.split_whitespace().next().unwrap().parse::<usize>().unwrap());
                    assert!(w < 36 || shown + out.sum::<usize>() == 25, "{w}x{rows}: {rule}");
                    assert!(w < 36 || rule.contains(" · exit 101 "), "{w}x{rows}: {rule}");
                }
            }
        }
    }

    #[test]
    fn times_say_two_units_and_a_running_job_counts_on() {
        let times = [850, 9_000, 121_000, 3_599_000, 3_600_000, 90_061_000].map(time);
        assert_eq!(times, ["850 ms", "9 s", "2 min 1 s", "59 min 59 s", "1 h 0 min", "1 d 1 h"]);
        assert_eq!([0, 61_000, 7_200_000, 172_800_000].map(ago), ["0 s ago", "1 min ago", "2 h ago", "2 d ago"]);
        let mut view = JobsView::new(vec![job(1, JobStatus::Running, "a"), job(2, done(true, "exit 0"), "b")]);
        view.since_ms = 10_000;
        let rows = view.lines(80, &Theme::dark()).0;
        assert!(rows[0].to_string().ends_with(" 4 min 21 s") && rows[1].to_string().ends_with(" 4 min 11 s"));
    }

    #[test]
    fn c_copies_the_command_in_the_list_and_both_keys_the_output_once_open() {
        let mut agent = job(2, JobStatus::Running, "Review the parser");
        agent.kind = JobKind::Agent;
        let mut view = JobsView::new(vec![job(1, JobStatus::Running, "cd /project && make"), agent]);
        view.set_tails([1, 2].map(|id| JobTail { id, ended_ago_ms: None, text: format!("output {id}") }).into());
        let copied = |view: &mut JobsView, c| match view.key(KeyEvent::from(KeyCode::Char(c))) {
            ModalOut::Copy(text) => text,
            _ => String::new(),
        };
        assert_eq!([copied(&mut view, 'c'), copied(&mut view, 'y')], ["output 2", "output 2"]);
        view.selected = 1;
        assert_eq!([copied(&mut view, 'c'), copied(&mut view, 'y')], ["cd /project && make", "output 1"]);
        view.key(KeyEvent::from(KeyCode::Enter));
        assert_eq!([copied(&mut view, 'c'), copied(&mut view, 'y')], ["output 1", "output 1"]);
    }
}
