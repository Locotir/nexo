//! The state of the interface and what the agent's events do to it.

use std::collections::{HashSet, VecDeque};
use std::path::PathBuf;
use std::time::{Duration, Instant};

use nexo_core::agent::{
    AgentCommand, AgentEvent, Attachment, CallMark, CommandTx, ContextCell, ContextZone, GoalState, Level, SessionRow,
    TurnEnd,
};
use nexo_core::message::{result_text, Message, Part, Role};
use nexo_core::permission::{PermissionDecision, PermissionMode, PermissionRequest};
use nexo_core::pricing::Pricing;
use nexo_core::stream::Usage;
use nexo_core::tool::{TodoItem, ToolDisplay, ToolOutput};
use ratatui::layout::Rect;
use ratatui::text::{Line, Span};

use crate::anim::{self, Tween};
use crate::app_fx::Fx;
use crate::commands::{self, Command, GoalArg};
use crate::input::Input;
use crate::modal::{Modal, ModalOut, PickItem, PickKind, Picker, Setup};
use crate::palette::{self, Palette, PaletteKind};
use crate::render::blocks::{Block, RenderOpts, ToolStatus};
use crate::render::diff;
use crate::scrollbar::{self, Bar, Hit};
use crate::select::{LineInfo, Pos, RegionRef, Selection};
use crate::theme::Theme;
use crate::TuiOptions;

mod blocks;
pub mod cache_break;
mod cmd_support;
mod dispatch;
mod events;
mod explore;
mod gauge;
mod keys;
mod lifecycle;
mod lines;
mod palette_ui;
mod pointer;
pub(crate) mod resume_load;
mod status_and_call_text;
pub(crate) mod sub;
mod submit;
mod task_rows;
#[cfg(test)]
mod tests;
mod types;
mod voice;
mod welcome;
mod work_state;
mod work_view;
mod worktree;

use cmd_support::{custom_origin, sign_out};
pub(crate) use dispatch::kill_tree;
use lines::{folds_alone, indent_of, is_step, mark_head};
pub use status_and_call_text::*;
use task_rows::TaskRows;
pub use types::*;

pub const WHEEL_LINES: usize = 3;
/// How long after an Esc that closed a window or a view further Esc presses are swallowed.
pub const STEP_BACK_WAIT: std::time::Duration = std::time::Duration::from_millis(600);
const MAX_PROGRESS: usize = 500;
/// Columns of the changed-files panel, and the narrowest terminal that gets one.
pub const FILES_PANEL_W: u16 = 30;
pub const FILES_PANEL_MIN_W: u16 = 100;
/// How long a cell of the context map that changed stays lit.
pub const MAP_FLASH_MS: u64 = 900;
/// The window the gauge measures against when the model never said its own.
pub const GUESS_WINDOW: u64 = 128_000;

/// A block's render: the width, the line count (kept), and the lines (dropped when far from the view).
type Rendered = (usize, usize, Option<Vec<Line<'static>>>, crate::regions::Meta);

/// The end of the transcript as the last layout held it while a reply streamed (see `App::held`): the width,
/// the height, and the live block whose start must not have moved. `hidden` is how many blocks of the turn
/// were left out then: when it changes, a group folded or opened its calls and the old end is void.
#[derive(Clone, Copy)]
pub(super) struct HeldEnd {
    pub width: usize,
    pub total: usize,
    pub anchor: usize,
    pub anchor_off: usize,
    pub hidden: usize,
}

/// The width, scroll line and block count a layout chose the blocks near the view for.
type NearKey = (usize, usize, usize);

/// Reads the custom command files found under a project folder.
pub(crate) type CommandLoader = Box<dyn Fn(&std::path::Path) -> Vec<crate::custom::CustomCommand> + Send>;

type LayoutKey = (usize, u64, usize, usize, Option<usize>, bool, bool, usize, u16, bool, u8);

pub struct App {
    pub opts: TuiOptions,
    pub theme: Theme,
    pub commands: CommandTx,
    pub blocks: Vec<Block>,
    cache: Vec<Option<Rendered>>,
    tasks: TaskRows,
    /// Beside each block: its fold when it has none of its own, and its animations.
    looks: Vec<Look>,
    pub offsets: Vec<usize>,
    pub total_lines: usize,
    seen_blocks: usize,
    /// No reply block before this one is streaming: `close_streaming` looks for them from here on. It runs at
    /// every call the agent makes, and a resumed history comes as its calls one by one, so going over every block
    /// each time made the history take time that grew with the square of its length. Blocks are only added at the
    /// end or put in before others, which keeps it a lower bound; taking the first one off moves it to the top.
    live_reply_from: usize,
    /// A reasoning block was added since `close_reasoning` last ran, which only then looks for the latest one: it
    /// runs at every piece of a reply that streams in, and with no reasoning block it went over the whole transcript.
    live_reasoning: bool,
    /// Monotonic counter bumped when cached block layouts/renders change; skips redundant pointer hit-testing.
    pub(crate) layout_ver: u64,
    /// Cached `(x, y, scroll, total_lines, blocks_len, layout_ver)` of the last transcript hover check.
    pub(crate) last_pointer_key: Option<(u16, u16, usize, usize, usize, u64)>,
    /// Cached key for O(1) `layout(width)` short-circuit when no block heights or visibility changed.
    last_layout_key: Option<LayoutKey>,
    /// True while any block has an active fold-opening height animation (`looks[i].opened.is_some()`).
    has_opening: bool,
    /// Lower bound for `tick_frame` live/settling scans (blocks strictly before this have neither active
    /// animations nor live state, avoiding repeated `O(B)` full-history walks at 12–60 Hz).
    pub(crate) live_scan_from: usize,
    /// A fold the person made: the next layout must not count its rows as new.
    pub scroll: usize,
    pub follow: bool,
    pub selected: Option<usize>,
    /// The side diff panel is open (only its key opens it).
    /// A block being kept in sight while it opens.
    reveal: Option<usize>,
    pub search: Option<Search>,
    pub input: Input,
    /// Every word of the session, for the ghost text of the draft.
    pub words: crate::complete::WordIndex,
    /// The next message the agent suggests, dim in the empty draft; Tab or → takes it, any edit drops it.
    pub suggestion: Option<String>,
    /// Which key tips were shown and used (the empty draft's hint); kept in the data folder while the interface runs.
    pub hint_state: crate::hints::HintState,
    pub palette: Option<Palette>,
    /// The draft set aside while the commands window opened by its key has the box.
    pub kept_draft: Option<crate::input::Draft>,
    pub modal: Option<Modal>,
    explore_state: Option<explore::ExploreState>,
    race_items: Vec<nexo_core::agent::RaceItem>,
    race_request: u64,
    history_blocks: std::collections::HashMap<usize, usize>,
    /// Message keys added since the last tool group header was inserted.
    ungrouped_history: std::collections::HashSet<usize>,
    /// `/diff`: the full-screen change viewer, when open.
    pub diffview: Option<crate::diffview::DiffView>,
    pending_permissions: VecDeque<PermissionRequest>,
    /// Questions from the model waiting behind the open modal.
    pending_questions: VecDeque<nexo_core::permission::Question>,
    pub busy: bool,
    /// What the agent said it is doing before the reply's first word (`AgentEvent::Preparing`).
    pub prep: Option<String>,
    /// A `/loop` prompt whose submit hooks run (`AgentEvent::Loop` Preparing): said on the work line while no
    /// turn runs, gone at admission or drop; never a transcript line.
    pub loop_prep: Option<u64>,
    /// The `/loop` prompt just admitted: the person-role message the agent echoes next is the loop's.
    pub(crate) loop_next: Option<u64>,
    pub turn_started: Option<Instant>,
    /// When the request of the reply now streaming was sent: what a reasoning block's time counts from.
    pub(crate) reply_started: Option<Instant>,
    /// When the interface opened (the banner's mark lights up for a moment).
    pub opened: Instant,
    /// The cost as the bar shows it: it rolls up to `cost` like a meter.
    pub cost_shown: f64,
    /// Billed tokens as the bar shows them: they roll like the cost.
    pub tok_shown: u64,
    /// Counters, the turn-end glow and the toasts (see `motion` and `toast`).
    pub fx: Fx,
    pub toasts: crate::toast::Toasts,
    pub streamed_chars: usize,
    pub queued: usize,
    /// The text of each queued request, oldest first (the agent keeps the same order); may hold
    /// fewer than `queued` when the count came from the agent alone.
    pub queued_msgs: Vec<String>,
    /// When the Enter that queued a request came, renewed by a held Enter's repeats (see `ENTER_AGAIN_WAIT`).
    pub queued_at: Option<Instant>,
    /// When the last Enter on an empty draft with a request queued (or the queueing one) came, to tell a held key.
    pub enter_at: Option<Instant>,
    /// The queued rows of the last frame, with the index of the request each one shows.
    pub queue_rows: Vec<(Rect, usize)>,
    /// The pieces of the keys row a click opens something from.
    pub hint_hits: Vec<(Rect, HintHit)>,
    /// The background jobs, as the agent last listed them.
    pub jobs: Vec<nexo_core::jobs::JobInfo>,
    /// What the calls that started them say they do.
    pub(crate) job_names: crate::jobs_view::JobNames,
    /// The latest monitor snapshot and its bounded output tails.
    pub monitor_ids: Vec<u32>,
    pub monitor_states: Vec<(u32, nexo_core::agent::MonitorStatus)>,
    pub monitors: Vec<nexo_core::jobs::JobInfo>,
    pub monitor_tails: Vec<nexo_core::jobs::JobTail>,
    /// The MCP servers, as the agent last listed them (their prompts are commands, their resources complete after `@`).
    pub mcp: Vec<nexo_core::agent::McpServerInfo>,
    /// The sessions that can be written to, as the mailbox last listed them (for `/msg`).
    pub peers: Vec<nexo_core::mail::PeerInfo>,
    mail_polled: Option<Instant>,
    /// When the last key came in: the index of a resumed history fills in smaller bites right after one.
    pub(crate) last_key: Option<Instant>,
    /// What this session does, told to the `/panel` supervisor.
    pub nexo_src: nexo_supervise::NexoSource,
    /// The `/panel` poller, started the first time the panel opens.
    pub panel: Option<std::sync::Arc<nexo_supervise::Panel>>,
    /// Which sessions `/panel` lists (all, nexo only, external only); kept while this session runs.
    pub panel_filter: std::sync::Arc<std::sync::atomic::AtomicU8>,
    /// The status bar's fleet chip (lanes on, sub-agents, other sessions, rows that need the person), when any.
    pub fleet: Option<crate::agents_view::FleetCount>,
    /// When the fleet chip was last counted.
    pub fleet_at: Option<std::time::Instant>,
    /// Whether the panel's poller was completed with what only `/panel` needs, and the notes and judge model it
    /// was started with.
    pub(super) panel_full: bool,
    pub(super) panel_notes: Vec<String>,
    /// Messages sent from a remote view that was left before they were answered, by session id: they go on,
    /// and the panel row of that session says where they stand.
    #[cfg(any(unix, test))]
    remote_left: Vec<(String, sub::RemoteDelivery)>,
    pub(super) panel_policy: Option<nexo_supervise::Policy>,
    pub spinner: usize,
    /// A conversation was loaded and the curator has not yet said what it keeps: the footer shows a spinner.
    pub context_wait: bool,
    pub session_usage: Usage,
    pub turn_usage: Usage,
    pub cost: f64,
    /// Input of each model call this session, for the usage window's sparkline.
    pub call_inputs: Vec<u64>,
    /// Cache evidence from main calls in the current provider/model segment only.
    cache_baseline: Option<(String, String, u64, bool)>,
    cache_miss_fresh: Option<u64>,
    /// Cache breaks: what `/context` lists and the status bar plays.
    pub cache_watch: cache_break::CacheWatch,
    pub context: Option<ContextInfo>,
    /// History-only estimate until the first authoritative context event.
    pub replay_history_tokens: Option<u64>,
    /// Remaining messages in the current ordered replay (not tool events).
    pub(crate) replay_remaining: usize,
    /// Only the transcript renderer sees this tail, never commands or hit testing.
    preview: Option<Box<App>>,
    preview_scroll: usize,
    /// Nothing can be asked until a model works: the home shows a card to set one up (see `ui::draw_lock`).
    pub locked: bool,
    /// What the last scan for local servers found; `None` until one has answered.
    pub scan: Option<Vec<(String, String)>>,
    pub provider: String,
    pub model: String,
    pub permission_mode: PermissionMode,
    pub session_id: Option<String>,
    pub cwd: PathBuf,
    pub should_quit: bool,
    /// The answer to the trust question, once given (`ask_trust`).
    pub trust_answer: Option<bool>,
    pub dirty: bool,
    pub force_clear: bool,
    /// Something glides, fades or pulses: the loop draws at ~60 fps while true.
    pub moving: bool,
    last_ctrl_c: Option<Instant>,
    /// The last Ctrl+D pressed while a turn ran: a second one within two seconds quits.
    last_ctrl_d: Option<Instant>,
    last_esc: Option<Instant>,
    /// The last Esc interrupted a turn: a quick second one belongs to it, it is not a rewind.
    esc_interrupted: bool,
    pub status: Option<(String, Instant)>,
    /// How serious the flash message is: it picks the colour and how long it stays.
    pub status_level: Level,
    /// The flash was clipped by the bar and its whole text already went to a toast.
    pub status_toasted: bool,
    pub transcript_area: Rect,
    pub show_reasoning: bool,
    /// A dim `HH:MM` on each message and reply (`/timestamps`).
    pub timestamps: bool,
    /// Code and files shown for what they mean (Markdown rendered, JSON indented, tables).
    pub interpreted: bool,
    pub fold_after: usize,
    pub keymap: crate::keymap::Keymap,
    files: Option<Vec<String>>,
    pub last_width: usize,
    /// The transcript's height at the last draw: an opened tool card shows about this many rows.
    pub last_height: usize,
    /// Some block still has the height estimated from another width, not the one wrapped for real.
    pub(super) estimated: bool,
    /// The width, scroll line and block count of the layout that last chose the blocks to wrap for real,
    /// and the range it chose: while the estimate stands and none of them moved, a frame reuses the range.
    near: Option<(NearKey, (usize, usize))>,
    /// How many times a layout searched the whole history for the blocks near the view.
    #[cfg(test)]
    pub(super) near_runs: usize,
    /// A block was wrapped since `evict_far` last ran.
    wrapped: bool,
    /// The window `evict_far` last swept: lines first, last and the block count.
    swept: Option<(usize, usize, usize)>,
    /// The height the transcript had at the last layout while a reply streamed in follow mode, and how many
    /// blocks made it: what is live may shrink (a wrapped line, a closed thinking card), but the text above it
    /// must not move down, so the space it gave up stays as blank lines until new text takes it.
    pub(super) held: Option<HeldEnd>,
    /// Inline mode: the blocks before this index are already in the terminal's scrollback and take no room here.
    pub inline_flushed: usize,
    /// Picker rows of the last draw, for clicks: (rect, index in the ranked list).
    pub picker_rows: Vec<(Rect, usize)>,
    /// Palette rows of the last draw, for clicks.
    pub palette_rows: Vec<(Rect, usize)>,
    pub session_title: String,
    /// Sessions deleted from here, the last at the end: `/undelete` brings them back.
    pub trashed: Vec<String>,
    /// `/resume` asked the agent for the session list and opens its picker when the list arrives (the list from the
    /// start had nothing to show).
    pub sessions_asked: bool,
    /// Memory of other sessions waiting to go with the next message: `(id, title, tokens)`.
    pub shared: Vec<(String, String, usize)>,
    /// Detached project slugs currently mounted on this session (`/project`).
    pub mounted_projects: Vec<String>,
    /// Work runs the agent reported as live or resumable (the status-line chip).
    pub work_runs: Vec<work_state::WorkRun>,
    work_inbox: work_state::WorkInbox,
    /// The person's messages so far, `(index in the history, text)`, for the rewind picker.
    pub user_messages: Vec<(usize, String)>,
    pub selection: Option<Selection>,
    /// Where the left button went down (screen column, row), until it comes up.
    press: Option<(u16, u16)>,
    /// The last mouse position while dragging, so wheel scrolling can extend the selection.
    drag_pos: Option<(u16, u16)>,
    /// Files changed this session, newest first.
    pub changed: Vec<ChangedFile>,
    pub show_files: bool,
    /// `/context-live`: the map of the context in the side panel.
    pub show_live: bool,
    /// Each message of the history and how much of it the last call carried.
    pub map: Vec<ContextCell>,
    /// Local estimates for the last fitted request, absent on older sessions:
    /// `[system, tools, mcp, skills, user, assistant, calls, results]`.
    pub request_composition: Option<[u64; 9]>,
    /// The curator's zones the cells are in (empty without the curator).
    pub map_zones: Vec<ContextZone>,
    /// The topic line above a message of the person that opens or goes back to a topic, by block index:
    /// the topic's label and whether the conversation comes back to it.
    pub topic_heads: std::collections::HashMap<usize, String>,
    /// Which cells changed with the last map, and when it came.
    pub map_changed: Vec<bool>,
    /// Where the output of each tool call stands for the last model call, by call id: the word at the
    /// right of its card.
    pub marks: std::collections::HashMap<String, CallMark>,
    /// The tokens of each tool call's output, by call id, to price the card's word.
    pub call_tokens: std::collections::HashMap<String, u64>,
    pub map_at: Option<Instant>,
    /// What the curator added to the last model calls and held back, newest first (empty until a call
    /// comes with the curator).
    pub curated: Vec<Vec<nexo_core::CuratedItem>>,
    /// `/context-live`: the call (0 the latest) whose curator rows the panel lists in place of the map.
    pub live_rows: Option<usize>,
    /// Historical quotes carried by the last call, when relational retrieval ran.
    pub relation_quotes: Option<usize>,
    pub quote_heat: Option<nexo_core::agent::QuoteHeat>,
    /// What the curator masked and the model recalled (`/context`); `None` until something is masked.
    pub curator_meter: Option<nexo_core::CuratorMeter>,
    pub files_area: Rect,
    /// The "panel hidden" note was shown for the current shrink.
    pub panel_hint_shown: bool,
    /// The text cells of the editor at the last draw, and whether a drag started inside it.
    pub editor_area: Rect,
    pub editor_drag: bool,
    /// The first row of the draft shown in the box.
    pub editor_top: usize,
    /// The last click in the editor: when, where and how many in a row (a double click selects a word).
    editor_click: Option<(Instant, (usize, usize), u8)>,
    /// The last click in the transcript: when, where, and how many in a row.
    tclick: Option<(Instant, Pos, u8)>,
    /// The button went down with Alt or Ctrl: the drag selects without box limits.
    pub press_free: bool,
    /// The screen row of the status bar at the last draw (a click there opens the context window).
    pub status_row: u16,
    /// The terminal's width at the last draw.
    pub term_width: u16,
    pub limits: Option<Limits>,
    /// The reasoning level of the model in use and the levels it takes.
    pub effort: Option<String>,
    pub effort_levels: Vec<String>,
    /// The model in use runs fast (`/fast`): a mark on the status bar.
    pub fast: bool,
    /// The spend limits and what was spent: (this session, today, session limit, day limit).
    pub budget: Option<(f64, f64, Option<f64>, Option<f64>)>,
    /// Input tokens of the last model call (the gauge's numerator).
    pub last_call_input: u64,
    /// Of that input, what the provider served from its cache.
    pub last_call_cached: u64,
    /// Model calls and tool calls by kind of the running turn, for the summary line.
    pub turn_tally: crate::render::summary::TurnTally,
    /// The session's cost when the turn started, so the usage line can show the turn's share.
    turn_cost_start: f64,
    pub branch: Option<String>,
    /// nexo runs as root: the title bar says so.
    pub root: bool,
    /// Commits `main` is ahead of this build, once the check found a newer nexo.
    pub update_behind: Option<u32>,
    /// What is left of the subscription plan the current provider is signed in with (None: it is on a
    /// key, or nothing has been read yet).
    pub plan_usage: Option<nexo_providers::usage::PlanUsage>,
    /// When the plan quota is read again and how the last attempt went.
    pub quota: crate::quota_refresh::Quota,
    branch_read: Option<Instant>,
    /// The system prompt as last shown (`/prompt`), the seed of the prompt file.
    pub system_prompt: Option<String>,
    /// The run loop opens `$EDITOR` on this file when set.
    pub edit_request: Option<PathBuf>,
    /// Ctrl+G: the draft goes to `$EDITOR` and comes back.
    pub draft_edit_request: bool,
    /// Ctrl+V: ask the run loop to read the clipboard off the UI thread.
    pub paste_request: bool,
    /// The dictation under way (`/voice`), and what it works with.
    pub voice: Option<crate::voice::Voice>,
    pub voice_setup: crate::voice::Setup,
    /// Commands of one's own (`.nexo/commands/*.md`).
    pub custom_commands: Vec<crate::custom::CustomCommand>,
    /// Where the command files are read from; a test points it at a temporary project.
    pub(crate) command_loader: CommandLoader,
    /// The Agent Skills found at start (`SKILL.md` folders); each also answers to `/name` as a command.
    pub skills: Vec<nexo_core::skills::Skill>,
    /// A notification for the terminal (the bell), when a long turn ended.
    pub focus: crate::away::Focus,
    /// Where notifications go (tests put a recorder here).
    pub notifier: Box<dyn crate::notify::Notifier>,
    pub mouse_on: bool,
    /// The run loop turns mouse capture on or off when set.
    pub mouse_request: Option<bool>,
    /// The theme before the picker started previewing (restored on Esc).
    theme_before_preview: Option<Theme>,
    /// Texts sent from this interface whose echo has not arrived yet (for the timestamps).
    pending_stamps: VecDeque<String>,
    /// Texts shown dim as sent, with when and whether the "agent has not taken it" notice was said.
    unechoed: Vec<(String, Instant, bool)>,
    /// The history index and the block index of the folded line `history()` read back for the newest user message:
    /// the live parts of that same message take its place instead of a second line.
    read_back: Option<(usize, usize)>,
    /// The task list the model keeps (the latest `todo` output).
    pub todo: Vec<TodoItem>,
    /// A finished list stays in the strip as `✓` until its turn ends.
    pub todo_done_live: bool,
    /// Where the to-do strip was drawn last frame (a click on it opens the list).
    pub todo_area: Rect,
    /// The to-do list is on screen this frame (the strip or the side panel): the status bar does not repeat its count.
    pub todo_shown: bool,
    /// Sessions in which we already told the person how to reload their browser extension.
    old_extension_told: HashSet<Option<String>>,
    /// The goal in force: its text, rounds and state.
    pub goal: Option<Goal>,
    /// What the goal has done so far (both wordings, stops, steps, spend), for its window.
    pub goal_log: nexo_core::agent::GoalLog,
    /// The goal waited after a failure since the last turn ended: the same failure again is not shown as a new one.
    goal_waited: bool,
    /// The round a goal continuation just began, for the line that marks it in the transcript.
    goal_round_said: Option<(u32, u32)>,
    /// The scrollbars of the last frame: the transcript's, and the one of the dialog on top.
    pub transcript_bar: Option<Bar>,
    pub modal_bar: Option<Bar>,
    /// The body line a dragged list (picker, setup) starts at, for [`Modal::set_scroll`].
    pub modal_list_first: usize,
    /// A scrollbar's thumb held by the mouse: dragging it scrolls, never selects.
    pub bar_drag: Option<scrollbar::Drag>,
    /// What is under the pointer (the last move), lit while it is there.
    pub hover: Hover,
    /// Last position used for hover hit testing, including wheel events.
    pub pointer_pos: Option<(u16, u16)>,
    /// The first transcript line shown glides to `scroll` over a few frames.
    pub scroll_fx: Tween,
    /// When lines last arrived out of sight: the thumb and the pill beat a moment.
    pub unseen_at: Option<Instant>,
    /// A copy just made: its lines glow warm for `COPY_GLOW_MS`, then fade out.
    pub copy_glow: Option<(crate::select::Selection, Instant)>,
    /// When the "↓ new" pill began to slide in.
    pub pill_in: Option<Instant>,
    unseen_before: usize,
    /// The last scroll came from the reader (wheel, keys, the bar), so it glides even
    /// when it is long.
    wished: bool,
    /// The "↓ new" pill of the last frame (a click on it goes to the end).
    pub pill: Rect,
    /// The pieces of the status bar a click opens something from.
    pub status_hits: Vec<(Rect, StatusHit)>,
    /// `[ui] status_command`: the script that draws the bar, its last good line, when it runs.
    pub status_cmd: Option<crate::status_cmd::StatusCommand>,
    /// The sessions read for the usage window's insights.
    pub insights: crate::insights::Scanner,
    /// `/doctor` while it runs on its thread: the answer, when it comes.
    pub doctor: Option<std::sync::mpsc::Receiver<(bool, String)>>,
    /// `/worktree` while its git job runs on a thread: the answer, when it comes.
    pub worktree_job: Option<std::sync::mpsc::Receiver<worktree::Done>>,
    /// Turns ended this run: the bar's script runs again after each.
    pub turns_ended: u64,
    /// When the last turn failed (the tab's progress shows an error for a moment).
    pub failed_at: Option<Instant>,
    /// When the palette and the dialog on top opened: they pop in.
    pub palette_at: Option<Instant>,
    pub modal_at: Option<Instant>,
    /// Where Esc goes back to, one entry per level opened from another, the newest last.
    pub back: Vec<Back>,
    /// When an Esc last closed a window or a view: quick Esc presses after it are swallowed.
    pub stepped_back_at: Option<Instant>,
    /// When the permission card on show appeared: its answer keys wait a moment.
    pub permission_at: Option<Instant>,
    /// Whether a text being written or the open card has the keys.
    pub(crate) card_keys: CardKeys,
    /// Whether the last frame had a palette, a dialog: what is new this frame pops.
    pub palette_was: bool,
    pub modal_was: bool,
    /// The size each dialog took when it opened, and the rectangle it was drawn at.
    pub dialog_size: crate::dialog_size::DialogSize,
    /// The sub-agent runs of the session as the agent last told them, and the one whose conversation is open.
    pub sub_runs: Vec<sub::RunRec>,
    pub sub_view: Option<sub::SubView>,
    /// A resumed history still arriving; it ends with the replay's usage summary.
    pub(crate) resume_load: Option<resume_load::ResumeLoad>,
    /// The transcript came from a resume: a block never shown keeps an estimated height until the view reaches it.
    pub(crate) lazy_history: bool,
    /// A clear just happened: the history that follows is a replay.
    resume_arm: resume_load::ResumeArm,
}

/// How long a block takes to fade in, and to open.
const FADE_MS: u64 = crate::motion::ARRIVE.ms;
const OPEN_MS: u64 = 160;

/// What the interface keeps about a block besides the block itself.
#[derive(Debug, Clone, Copy, Default)]
struct Look {
    /// Folded to its first line (blocks with no fold of their own).
    folded: bool,
    /// Old job numbers can be reused. Only compact rows of this run can retire a live alert.
    replayed: bool,
    job_rows: bool,
    /// When it arrived, for the fade.
    born: Option<Instant>,
    /// When it last opened, and how many lines it had before.
    opened: Option<(Instant, usize)>,
    /// When a tool card or agent stopped running, and whether it was running at the last tick.
    done_at: Option<Instant>,
    was_live: bool,
    /// Wrapped rows known to contain no link, relative to this cached render (end exclusive).
    no_link_rows: Option<(usize, usize)>,
    /// When the thinking of a reasoning block closed (its header settles), and when a turn was interrupted
    /// at this block (its rail warms).
    ended: Option<Instant>,
    stopped: Option<Instant>,
    /// How far back the group block of a call is (None: not in a group).
    group_back: Option<u32>,
    /// How far back an agent row's task card is, when the card arrived first.
    task_back: Option<u32>,
    /// A group's share of the session cost (dollars, or the API value on a plan).
    spent: f64,
    /// Billing basis captured when charged; None for unknown or mixed actual/API value.
    spent_plan: Option<bool>,
    /// An opened tool card shows its whole body, not the bounded view (a second →).
    whole: bool,
}
