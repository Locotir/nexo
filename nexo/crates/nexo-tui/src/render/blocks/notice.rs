//! One-line notices: what each one is about, and the line it becomes.
//!
//! The agent's words are never changed (saved sessions and its own tests hold them): the table below reads a
//! notice by how it starts and gives its line an icon, a label and a colour, and says which of its words the
//! label already tells. A notice the table does not know keeps a plain line.

use super::*;

/// The colour of a notice's icon and label.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Tone {
    /// No colour of its own: the dim of the chrome.
    Quiet,
    Accent,
    Accent2,
    Success,
}

/// What a notice is about: the icon and the label that open its line, and their colour.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Topic {
    pub icon: &'static str,
    pub label: &'static str,
    pub tone: Tone,
}

const fn topic(icon: &'static str, label: &'static str, tone: Tone) -> Topic {
    Topic { icon, label, tone }
}

pub const COMPACTING: Topic = topic("⟳", "compact", Tone::Accent);
pub const COMPACTED: Topic = topic("✓", "compact", Tone::Success);
pub const COMPACT: Topic = topic("◇", "compact", Tone::Quiet);
pub const COMPACT_STOPPED: Topic = topic("■", "compact", Tone::Quiet);
pub const GOAL: Topic = topic("◎", "goal", Tone::Accent);
pub const LOOP: Topic = topic("↻", "loop", Tone::Accent2);
pub const CHECKPOINT: Topic = topic("⚑", "checkpoint", Tone::Accent2);
pub const WORK: Topic = topic("▣", "work", Tone::Accent2);
pub const JOB: Topic = topic("⚙", "job", Tone::Accent2);
pub const SUPERVISOR: Topic = topic("◉", "supervisor", Tone::Accent2);
pub const SESSION: Topic = topic("◈", "session", Tone::Quiet);
pub const MCP: Topic = topic("◇", "mcp", Tone::Quiet);
/// The answer of a command: the command is the label.
pub const COMMAND: Topic = topic("◇", "", Tone::Quiet);
/// A note with no label that only says where the run stands.
pub const NOTE: Topic = topic("·", "", Tone::Quiet);

/// What the agent says when a compaction starts.
pub const COMPACTING_TEXT: &str = "compacting the history…";
/// How the agent starts the line that tells what a compaction did.
const COMPACTED_PREFIX: &str = "history compacted: ";
/// How the agent starts the line that tells what an on-demand RACE trim did.
const TRIMMED_PREFIX: &str = "context trimmed: ";
/// What the agent says when there is nothing to summarise.
const NOTHING_TO_COMPACT: &str = "nothing to compact";
/// What the screen puts where a compaction's line was when it ended with no result.
pub const COMPACTION_STOPPED: &str = "compaction stopped";

/// Which of a notice's words come after the label.
#[derive(Clone, Copy)]
enum Take {
    /// All of them: the label only says what they are about.
    All,
    /// What follows the pattern: the label says the rest.
    Rest,
    /// What follows the pattern and its number, which joins the label (`loop #3`).
    Numbered,
    /// What follows the first word, a command (`/doctor: ...`), which is the label.
    Command,
    /// These words: the agent's own only repeat the label.
    Words(&'static str),
    /// What a function makes of what follows the pattern (None: what follows, as it is).
    Made(fn(&str) -> Option<String>),
}

struct Rule {
    /// How the notice starts.
    pat: &'static str,
    /// The pattern is the whole notice.
    whole: bool,
    topic: Topic,
    take: Take,
    /// It only says where the run stands: its words are dim.
    quiet: bool,
}

const fn rule(pat: &'static str, topic: Topic, take: Take) -> Rule {
    Rule { pat, whole: false, topic, take, quiet: false }
}

impl Rule {
    const fn whole(mut self) -> Rule {
        self.whole = true;
        self
    }

    const fn quiet(mut self) -> Rule {
        self.quiet = true;
        self
    }
}

/// The notices the screen knows, by how they start; the first rule that fits is the one used. The patterns are
/// the agent's words (and a few of the screen's own): a text that changes there falls back to the plain line.
const RULES: &[Rule] = &[
    rule(COMPACTING_TEXT, COMPACTING, Take::Words("summarising the history")).whole(),
    rule(COMPACTED_PREFIX, COMPACTED, Take::Made(compacted)),
    rule(TRIMMED_PREFIX, COMPACTED, Take::Made(trimmed)),
    rule(NOTHING_TO_COMPACT, COMPACT, Take::Words("nothing to do")).whole(),
    rule(COMPACTION_STOPPED, COMPACT_STOPPED, Take::Words("stopped")).whole().quiet(),
    rule("compaction ", COMPACT, Take::Rest),
    rule("earlier conversation summarised", COMPACT, Take::All),
    rule("goal ", GOAL, Take::Rest).quiet(),
    rule("goal:", GOAL, Take::Rest).quiet(),
    rule("the goal is ", GOAL, Take::Rest).quiet(),
    rule("◎ goal ", GOAL, Take::Rest),
    rule("no goal ", GOAL, Take::All),
    rule("loop #", LOOP, Take::Numbered),
    rule("loop: ", LOOP, Take::Rest),
    rule("⟳ checkpoint ", CHECKPOINT, Take::Rest),
    rule("work: ", WORK, Take::Rest),
    rule("work ", WORK, Take::Rest),
    rule("job ", JOB, Take::Numbered),
    rule("supervisor: ", SUPERVISOR, Take::Rest),
    rule("session ", SESSION, Take::Rest),
    rule("the session is ", SESSION, Take::Rest),
    rule("this session ", SESSION, Take::Rest),
    rule("mcp: ", MCP, Take::Rest),
    rule("running the ", NOTE, Take::All).quiet(),
    rule("/", COMMAND, Take::Command),
];

/// A notice the table knows: its topic, the label on its line and the words after it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Labelled {
    pub topic: Topic,
    /// The topic's label, or the one the text gives (`loop #3`, `/doctor`).
    pub label: String,
    pub message: String,
    /// It only says where the run stands: the message is dim.
    pub quiet: bool,
}

/// What the table makes of a notice; None for one it does not know, and for one of several lines (a list keeps
/// its first line as it is written).
pub fn read(text: &str) -> Option<Labelled> {
    if text.contains('\n') {
        return None;
    }
    RULES.iter().find_map(|r| r.read(text))
}

impl Rule {
    fn read(&self, text: &str) -> Option<Labelled> {
        let rest = if self.whole { (text == self.pat).then_some("")? } else { text.strip_prefix(self.pat)? };
        let after = |s: &str| s.trim_start_matches([':', ' ']).to_string();
        let own = || self.topic.label.to_string();
        let (label, message) = match self.take {
            Take::All => (own(), text.to_string()),
            Take::Rest => (own(), after(rest)),
            Take::Words(said) => (own(), said.to_string()),
            Take::Made(make) => (own(), make(rest).unwrap_or_else(|| after(rest))),
            Take::Numbered => {
                let digits = rest.len() - rest.trim_start_matches(|c: char| c.is_ascii_digit()).len();
                if digits == 0 {
                    return None;
                }
                (format!("{}{}", self.pat, &rest[..digits]), after(&rest[digits..]))
            }
            Take::Command => {
                let (head, said) = text.split_once(": ")?;
                let name = head.strip_prefix('/')?;
                let is_name = !name.is_empty()
                    && name.len() <= 24
                    && name.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '-'));
                if !is_name {
                    return None;
                }
                (head.to_string(), said.trim_start().to_string())
            }
        };
        Some(Labelled { topic: self.topic, label, message, quiet: self.quiet })
    }
}

/// A count of tokens as short as it reads: `940`, `7.4k`, `38k`, `412k`, `1.2M`.
fn short(n: u64) -> String {
    let tenths = |x: f64| format!("{x:.1}").trim_end_matches('0').trim_end_matches('.').to_string();
    match n {
        0..=999 => n.to_string(),
        1_000..=9_949 => format!("{}k", tenths(n as f64 / 1e3)),
        9_950..=999_499 => format!("{}k", (n + 500) / 1000),
        _ => format!("{}M", tenths(n as f64 / 1e6)),
    }
}

/// One side of the agent's result line: `214 messages, ~412000 tokens`, or the sizes alone (`~412000 tokens`).
fn compacted_side(side: &str) -> Option<(Option<u64>, u64)> {
    let (messages, tokens) = match side.split_once(", ") {
        Some((m, t)) => (Some(m.trim().strip_suffix(" messages")?.parse().ok()?), t),
        None => (None, side),
    };
    let tokens = tokens.trim().strip_suffix(" tokens")?;
    Some((messages, tokens.strip_prefix('~').unwrap_or(tokens).parse().ok()?))
}

/// `214 messages, ~412000 tokens → 12 messages, ~38000 tokens` as `412k → 38k tokens · 214 → 12 messages`.
fn compacted(rest: &str) -> Option<String> {
    let (before, after) = rest.split_once(" → ")?;
    let ((m0, t0), (m1, t1)) = (compacted_side(before)?, compacted_side(after)?);
    let mut said = format!("{} → {} tokens", short(t0), short(t1));
    if let (Some(a), Some(b)) = (m0, m1) {
        said.push_str(&format!(" · {a} → {b} messages"));
    }
    Some(said)
}

/// `~300000 tokens → ~48000 tokens · 42 outputs masked (recallable)` as `300k → 48k tokens · 42 outputs masked (recallable)`.
fn trimmed(rest: &str) -> Option<String> {
    let (sizes, detail) = match rest.split_once(" · ") {
        Some((s, d)) => (s, Some(d)),
        None => (rest, None),
    };
    let mut said = compacted(sizes)?;
    if let Some(d) = detail {
        said.push_str(&format!(" · {d}"));
    }
    Some(said)
}

/// What a notice tells of a compaction.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Step {
    Started,
    Done,
    /// There was nothing to summarise.
    Nothing,
}

pub fn compaction_step(text: &str) -> Option<Step> {
    if text == COMPACTING_TEXT {
        Some(Step::Started)
    } else if text.starts_with(COMPACTED_PREFIX) || text.starts_with(TRIMMED_PREFIX) {
        Some(Step::Done)
    } else if text == NOTHING_TO_COMPACT {
        Some(Step::Nothing)
    } else {
        None
    }
}

/// Whether a failure card with this title says a compaction ended with nothing done. (The card that says the
/// compacted conversation was saved but not reopened is not one: the result follows it.)
pub fn compaction_failed(title: &str) -> bool {
    ["Could not compact the conversation", "Could not save the compacted conversation"]
        .iter()
        .any(|t| title.starts_with(t))
}

/// The result of a compaction in the words of the agent's line, from the sizes alone: what the screen shows
/// between the event that says it is done and the agent's own line, which also counts the messages.
pub fn compacted_stub(before_tokens: u64, after_tokens: u64) -> String {
    format!("{COMPACTED_PREFIX}~{before_tokens} tokens → ~{after_tokens} tokens")
}

/// The stub that the agent's result line `text` takes the place of.
pub fn stub_of(text: &str) -> Option<String> {
    let rest = text
        .strip_prefix(COMPACTED_PREFIX)
        .or_else(|| text.strip_prefix(TRIMMED_PREFIX).map(|s| s.split_once(" · ").map_or(s, |(a, _)| a)))?;
    let (before, after) = rest.split_once(" → ")?;
    Some(compacted_stub(compacted_side(before)?.1, compacted_side(after)?.1))
}

/// The widest label that keeps the shared column: a longer one pushes its message to the right.
const LABEL_W: usize = 10;
/// From this width on the messages start in one column; narrower, each follows its own label.
const COLUMN_FROM: usize = 48;
/// The least room a message keeps beside its label; with less, the line is the notice as it is written.
const MESSAGE_ROOM: usize = 8;

/// What moves on a line while the work it reports runs: the spinner's frame, and when the work began.
#[derive(Debug, Clone, Copy)]
pub(super) struct Live {
    pub frame: usize,
    pub started: Option<Instant>,
}

fn tone_style(tone: Tone, theme: &Theme) -> Style {
    match tone {
        Tone::Quiet => theme.dim(),
        Tone::Accent => theme.style(theme.accent),
        Tone::Accent2 => theme.style(theme.accent2),
        Tone::Success => theme.style(theme.success),
    }
}

/// The figure in `word`, if it is one: a count, a size, a price, a share (`214`, `~38k`, `$1.23`, `85%`, `3/10`,
/// `#3`), without the brackets and the punctuation around it. An id, a date, a path or a name with a digit in
/// it is not a figure.
fn figure_of(word: &str) -> Option<std::ops::Range<usize>> {
    let start = word.len() - word.trim_start_matches(['(', '[']).len();
    let end = word.trim_end_matches([')', ']', ',', '.', ';', ':', '!', '?']).len();
    let core = word.get(start..end)?;
    let body = core.trim_start_matches(['~', '$', '#', '+', '-']);
    let digits =
        body.len() - body.trim_start_matches(|c: char| c.is_ascii_digit() || matches!(c, '.' | ',' | '/')).len();
    let (number, unit) = body.split_at(digits);
    let is_figure = core.len() - body.len() <= 1
        && number.starts_with(|c: char| c.is_ascii_digit())
        && number.ends_with(|c: char| c.is_ascii_digit())
        && unit.len() <= 2
        && unit.chars().all(|c| c.is_ascii_alphabetic() || c == '%');
    is_figure.then_some(start..end)
}

/// `runs` with the figures in the accent colour and the `·` between facts dim. Only plain text is read: what
/// the marks of the text styled (code, bold) stays as it is.
fn figures(runs: Vec<(String, Style)>, base: Style, theme: &Theme) -> Vec<(String, Style)> {
    let (figure, dot) = (theme.style(theme.accent), theme.dim2());
    let mut out: Vec<(String, Style)> = Vec::new();
    let mut put = |text: &str, style: Style| match out.last_mut() {
        _ if text.is_empty() => {}
        Some((last, s)) if *s == style => last.push_str(text),
        _ => out.push((text.to_string(), style)),
    };
    for (text, style) in &runs {
        if *style != base {
            put(text, *style);
            continue;
        }
        for piece in text.split_inclusive(' ') {
            let word = piece.trim_end_matches(' ');
            match figure_of(word) {
                _ if word == "·" => put(word, dot),
                Some(at) => {
                    put(&word[..at.start], base);
                    put(&word[at.clone()], figure);
                    put(&word[at.end..], base);
                }
                None => put(word, base),
            }
            put(&piece[word.len()..], base);
        }
    }
    out
}

/// The first line of a notice: its icon, its label when the table knows it, and its words.
fn head_line(level: Level, head: &str, alone: bool, live: Option<Live>, w: usize, theme: &Theme) -> Vec<Line<'static>> {
    let known = if alone { read(head) } else { None };
    // a warning and an error keep their colour on the icon and the label only: the words stay easy to read
    let (icon, mark) = match (level, &known) {
        (Level::Warn, _) => ("▲", theme.style(theme.warn)),
        (Level::Error, _) => ("✗", theme.style(theme.error)),
        (Level::Info, Some(k)) => (k.topic.icon, tone_style(k.topic.tone, theme)),
        (Level::Info, None) => ("◇", theme.dim()),
    };
    let quiet = level == Level::Info && known.as_ref().is_some_and(|k| k.quiet);
    let base = if quiet { theme.dim() } else { Style::default().fg(theme.fg) };
    // a label needs room for the words beside it: on a very narrow screen the notice keeps all its own words
    let (label, message) = match &known {
        Some(k) if 2 + width(&k.label) + 2 + MESSAGE_ROOM <= w => (k.label.as_str(), k.message.as_str()),
        _ => ("", head),
    };
    let mut first = vec![Span::styled(format!("{icon} "), mark)];
    // a long line wraps under its words, not under the icon or the label
    let mut hang = 2;
    if !label.is_empty() {
        let column = w >= COLUMN_FROM;
        let pad = 2 + if column { LABEL_W.saturating_sub(width(label)) } else { 0 };
        if column {
            hang += width(label) + pad;
        }
        first.push(Span::styled(label.to_string(), mark.add_modifier(Modifier::BOLD)));
        first.push(Span::raw(" ".repeat(pad)));
    }
    let mut runs = markdown::inline_runs(message, theme, base);
    // the first line of a list stays plain like the lines under it, and a dim note stays all dim
    if alone && !quiet {
        runs = figures(runs, base, theme);
    }
    if let Some(live) = live {
        if let Some(t) = live.started {
            runs.push((" · ".to_string(), theme.dim2()));
            runs.push((fmt_secs(t.elapsed().as_secs()), theme.style(theme.accent)));
        }
        runs.push((
            format!("  {}", crate::fx::spinner::THOUGHT.on_beat(live.frame, crate::ascii::wanted())),
            theme.style(theme.accent),
        ));
    }
    crate::render::wrap::wrap_runs(&runs, w, &first, &[Span::raw(" ".repeat(hang))])
}

/// The lines of a notice at width `w`. One of several lines (`/status`, `/tools`) has its icon on the first and
/// the rest indented under it, in the text colour, so the facts read as a list.
pub(super) fn lines(level: Level, text: &str, live: Option<Live>, w: usize, theme: &Theme) -> Vec<Line<'static>> {
    let text = user_notice(text);
    let mut parts = text.split('\n');
    let head = parts.next().unwrap_or("");
    let rest: Vec<&str> = parts.collect();
    // the task the main agent gave a sub-agent: its lines are drawn as written, so a `*`, a backtick or a `**`
    // in it stays on the screen
    let task = head == TASK_HEAD;
    let fg = Style::default().fg(theme.fg);
    let mut lines = head_line(level, head, rest.is_empty(), live, w, theme);
    for line in rest {
        let runs = if task { vec![(line.to_string(), fg)] } else { markdown::inline_runs(line, theme, fg) };
        lines.extend(crate::render::wrap::wrap_runs(&runs, w, &[Span::raw("  ")], &[Span::raw("  ")]));
    }
    lines
}
