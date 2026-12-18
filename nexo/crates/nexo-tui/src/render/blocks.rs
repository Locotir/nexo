//! The transcript's blocks and how each one becomes lines.

use std::time::Instant;

use nexo_core::agent::Level;
use nexo_core::pricing::Pricing;
use nexo_core::stream::Usage;
use nexo_core::tool::{TodoItem, TodoStatus, ToolDisplay, ToolOutput};
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use serde_json::Value;

use crate::theme::{mix, Theme};

use super::code;
use super::diff;
use super::markdown;
use super::wrap::{truncate, width, wrap_plain, wrap_plain_ex};
use crate::regions::{Kind, Meta, Region};

/// A reply without its closing `GOAL DONE` / `GOAL WAIT` line, and which one it was. While the reply
/// streams in, a last line that is still on its way to one of them (`GOAL`, `GOAL W`) is held back too,
/// so the bare words never flash on screen.
///
/// Models no longer write `GOAL WAIT` (a goal waits when the model calls the `goal` tool), but saved transcripts
/// of older sessions hold the line, so it is still hidden here.
pub fn goal_signal(text: &str, streaming: bool) -> (String, Option<nexo_core::agent::GoalSignal<'_>>) {
    if let Some(signal) = nexo_core::agent::parse_goal_signal(text, None) {
        let before = text[..signal.line.start].trim_end();
        let after = text[signal.line.end..].trim_start_matches(['\r', '\n']);
        let body = if before.is_empty() {
            after.to_string()
        } else if after.is_empty() {
            before.to_string()
        } else {
            format!("{before}\n{after}")
        };
        return (body, Some(signal));
    }
    let body = text.trim_end();
    let cut = body.rfind('\n').map_or(0, |i| i + 1);
    let last = body[cut..].trim().trim_end_matches(['.', '!', '*', '`', '_']).trim_start_matches(['*', '`', '_']);
    let up = last.to_ascii_uppercase();
    let partial = streaming && !up.is_empty() && ("GOAL DONE".starts_with(&up) || "GOAL WAIT".starts_with(&up));
    if partial {
        (body[..cut].trim_end().to_string(), None)
    } else {
        (text.to_string(), None)
    }
}

pub const SPINNER: &[&str] = crate::fx::spinner::BEAT.frames;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ToolStatus {
    Pending,
    Running,
    Done,
    Failed,
    Denied,
    /// Not run: the engine skipped it because an earlier call of the same message failed.
    Skipped,
}

/// A sub-agent's run as its line in the main transcript shows it.
#[derive(Debug, Clone)]
pub struct AgentRun {
    pub id: String,
    pub profile: String,
    /// `provider/model`.
    pub model: String,
    pub effort: Option<String>,
    pub title: String,
    pub running: bool,
    pub state: nexo_core::subs::SubState,
    pub started_ms: u64,
    pub ended_ms: Option<u64>,
    pub last_call: Option<String>,
}

#[derive(Debug, Clone)]
#[allow(clippy::large_enum_variant)]
pub enum Block {
    User {
        text: String,
        /// `HH:MM` when the message was sent from this interface (None on a replay).
        at: Option<String>,
        /// The `/loop` prompt that sent it (`AgentEvent::Loop`), not the person: the loop's colour and number,
        /// not the person's bar. None on a replay, which keeps no such mark.
        looped: Option<u64>,
    },
    /// A message just sent, shown dim until the agent echoes it back (which turns it into a `User`).
    Pending {
        text: String,
    },
    Assistant {
        text: String,
        streaming: bool,
        /// `HH:MM` when the reply began in this interface (None on a replay).
        at: Option<String>,
        /// When it began, to time it.
        started: Option<Instant>,
        /// How long the reply took, once finished.
        took_ms: Option<u64>,
    },
    Reasoning {
        text: String,
        streaming: bool,
        started: Option<Instant>,
        elapsed_ms: Option<u64>,
        folded: bool,
    },
    Tool {
        id: String,
        name: String,
        summary: String,
        args: Value,
        status: ToolStatus,
        progress: Vec<String>,
        output: Option<ToolOutput>,
        started: Option<Instant>,
        elapsed_ms: Option<u64>,
        folded: bool,
    },
    /// The summary line of a run of tool calls: the `len` blocks after it (cards, and the thinking
    /// between them) belong to it. It is built from them when drawn, so it has no text of its own.
    Group {
        folded: bool,
        len: usize,
    },
    Notice {
        level: Level,
        text: String,
    },
    /// Work the agent reports with a line of its own while it runs (a compaction): the line turns and counts
    /// the seconds, and a notice with the outcome takes its place when the work ends.
    Progress {
        text: String,
        started: Option<Instant>,
    },
    /// A failure as a card of three rows: what failed, the likely cause, what to do first. The rest
    /// (other steps, the provider's own text) opens on demand; `count` is how often it came in a turn.
    Problem {
        problem: Box<nexo_core::Problem>,
        count: u32,
        folded: bool,
    },
    /// A message between sessions, as the person sees it: `✉ -> name: text` with how far it got.
    Mail {
        id: String,
        outgoing: bool,
        peer: String,
        text: String,
        stage: nexo_core::mail::Stage,
    },
    /// What nexo added to a message of the person beyond their words: one dim line, the texts when open.
    Added {
        parts: Vec<nexo_core::agent::AddedPart>,
        folded: bool,
    },
    /// A request nexo started by itself (jobs ended, a check-in, a goal round, mail): one dim line that says
    /// why, its notes behind it. Never drawn as the person's message.
    Started {
        why: String,
        parts: Vec<nexo_core::agent::AddedPart>,
        folded: bool,
    },
    /// A newer nexo is waiting on `main`: a framed card that is hard to miss.
    Update {
        behind: u32,
    },
    /// A sub-agent's run: its profile as a badge, the model in a stable hue, the reasoning level
    /// in the colour of its weight, the task; all dim once it is over.
    Agent(AgentRun),
    Usage {
        usage: Usage,
        cost_usd: f64,
        elapsed_ms: u64,
        tally: super::summary::TurnTally,
        /// The provider is a subscription: the cost is API value, not money spent.
        plan: bool,
        /// `[ui] detail = "quiet"`: only the time and the cost show; open, the whole line does.
        folded: bool,
    },
    Shell {
        command: String,
        output: String,
        exit_code: Option<i32>,
    },
    /// What is known of the model in use.
    Model {
        provider: String,
        model: String,
        pricing: Option<Pricing>,
        context_window: Option<u32>,
        max_output: Option<u32>,
        source: String,
    },
    /// The banner of an empty session; it leaves at the first message.
    Welcome {
        provider: String,
        model: String,
        cwd: String,
        branch: Option<String>,
        permission_mode: String,
        /// The newest earlier session: its title and how long ago it was written (`3h`).
        last: Option<(String, String)>,
    },
}

/// How far a message got, in the words of the transcript line.
pub fn mail_tail(outgoing: bool, stage: nexo_core::mail::Stage) -> String {
    use nexo_core::mail::Stage;
    match (stage, outgoing) {
        (Stage::Sent, true) => "sent".into(),
        (Stage::Sent, false) => "waiting".into(),
        (Stage::Delivered, _) => "✓ delivered".into(),
        (Stage::Read, _) => "✓✓ read".into(),
        (s, _) => s.label().into(),
    }
}

/// What the renderer needs to know besides the block.
#[derive(Debug, Clone, Copy)]
pub struct RenderOpts {
    pub show_reasoning: bool,
    pub fold_after: usize,
    pub spinner: usize,
    /// Milliseconds since the interface opened while the banner's mark is still lighting up.
    pub intro_ms: Option<u64>,
    /// Code and files shown for what they mean: Markdown rendered, JSON indented, tables.
    pub interpreted: bool,
    /// The `HH:MM` (and a reply's duration) at the right of a head line, when the block has them.
    pub timestamps: bool,
    /// Colour motion is on: the caret breathes and the thinking header is in its active colour.
    pub fx: bool,
    /// `[ui] detail`: `quiet` leaves the sentence of commands out of the welcome box.
    pub detail: nexo_core::config::Detail,
    /// About how many rows an opened tool card shows before it leaves the middle out (0: all of it).
    pub open_cap: usize,
    /// `[ui] icons`, resolved: the glyph a folded, finished tool card leads with.
    pub icons: nexo_core::config::IconMode,
}

impl Block {
    pub fn is_foldable(&self) -> bool {
        matches!(
            self,
            Block::Tool { .. }
                | Block::Reasoning { .. }
                | Block::Group { .. }
                | Block::Added { .. }
                | Block::Started { .. }
        ) || matches!(self, Block::Problem { problem, .. } if problem.detail.is_some() || problem.steps.len() > 1)
    }

    pub fn toggle_fold(&mut self) -> bool {
        match self {
            Block::Tool { folded, .. }
            | Block::Reasoning { folded, .. }
            | Block::Group { folded, .. }
            | Block::Added { folded, .. }
            | Block::Started { folded, .. }
            | Block::Usage { folded, .. }
            | Block::Problem { folded, .. } => {
                *folded = !*folded;
                true
            }
            _ => false,
        }
    }

    pub fn set_fold(&mut self, v: bool) {
        if let Block::Tool { folded, .. }
        | Block::Reasoning { folded, .. }
        | Block::Group { folded, .. }
        | Block::Added { folded, .. }
        | Block::Started { folded, .. }
        | Block::Problem { folded, .. } = self
        {
            *folded = v;
        }
    }

    /// Whether a new request begins here: the person's message, or one nexo started by itself. Turn
    /// boundaries use this; the person's words, /undo, repeat and the pickers use `Block::User` alone.
    pub fn starts_request(&self) -> bool {
        matches!(self, Block::User { .. } | Block::Started { .. })
    }

    /// Whether this block changes between frames by itself (a spinner or a running clock).
    pub fn is_live(&self) -> bool {
        match self {
            Block::Tool { status, .. } => matches!(status, ToolStatus::Running | ToolStatus::Pending),
            Block::Reasoning { streaming, .. } | Block::Assistant { streaming, .. } => *streaming,
            Block::Agent(r) => r.running,
            Block::Progress { .. } => true,
            _ => false,
        }
    }

    /// The plain text a person would want to copy.
    pub fn copy_text(&self) -> Option<String> {
        match self {
            Block::Assistant { text, .. } => Some(text.clone()),
            Block::User { text, .. } | Block::Pending { text } => Some(text.clone()),
            Block::Tool { output: Some(o), .. } => Some(o.content.clone()),
            Block::Shell { output, .. } => Some(output.clone()),
            Block::Problem { problem, .. } => Some(problem.plain()),
            // what nexo added, whole, as it went to the model (the screen folds and cuts it)
            Block::Started { parts, .. } | Block::Added { parts, .. } if !parts.is_empty() => {
                Some(parts.iter().map(|p| p.text.as_str()).collect::<Vec<_>>().join("\n\n"))
            }
            _ => None,
        }
    }
}

/// The guide down the left of a body, under its head.
const GUIDE: &str = "│ ";

/// The guide of a body ends in a corner on its last line, so the eye sees where the
/// result stops and the next thing starts.
fn close_guide(lines: &mut [Line<'static>]) {
    if lines.len() < 2 {
        return;
    }
    if let Some(first) = lines.last_mut().and_then(|l| l.spans.first_mut()) {
        if first.content == GUIDE {
            first.content = "└ ".into();
        }
    }
}

/// The glyph and style of one task of the todo list: `○` pending, `◐` in
/// progress (accent), `●` done (dim, struck through where the terminal can).
pub fn todo_style(status: TodoStatus, theme: &Theme) -> (&'static str, Style) {
    match status {
        TodoStatus::Pending => ("○", theme.todo_pending()),
        TodoStatus::InProgress => ("◐", theme.todo_running()),
        TodoStatus::Done => ("●", theme.todo_done()),
    }
}

/// `(done, total)` of a todo list.
pub fn todo_counts(items: &[TodoItem]) -> (usize, usize) {
    (items.iter().filter(|i| i.status == TodoStatus::Done).count(), items.len())
}

/// A price per million tokens, as short as it reads.
pub fn fmt_price(p: f64) -> String {
    if p >= 10.0 {
        format!("{p:.0}")
    } else if p >= 1.0 {
        format!("{p:.2}")
    } else {
        let s = format!("{p:.4}");
        s.trim_end_matches('0').trim_end_matches('.').to_string()
    }
}

pub fn fmt_k(n: u64) -> String {
    if n < 1000 {
        n.to_string()
    } else if n < 100_000 {
        format!("{:.1}k", n as f64 / 1000.0)
    } else if n < 1_000_000 {
        format!("{}k", n / 1000)
    } else if n < 1_000_000_000 {
        format!("{:.2}M", n as f64 / 1_000_000.0)
    } else {
        format!("{:.2}B", n as f64 / 1_000_000_000.0)
    }
}

mod banner;
mod jobs;
mod live_marks;
pub mod notice;
mod notice_cards;
mod output;
mod render;
mod skill;
mod tool_card;

pub use banner::*;
pub use jobs::*;
pub use live_marks::*;
pub use notice_cards::*;
use output::*;

/// What a call says it does, for the person: its `description` argument, first line, when it has one.
/// Shown on the screen only; the model, the transcript and every permission question keep the call's
/// own summary, since a description is the model's word and the command is what runs.
pub(crate) fn what_of(args: &Value) -> Option<String> {
    let d = args.get("description")?.as_str()?.lines().next()?.trim();
    let clean = crate::render::wrap::clean(d);
    (!clean.trim().is_empty()).then(|| clean.trim().to_string())
}

#[cfg(test)]
mod tests;
