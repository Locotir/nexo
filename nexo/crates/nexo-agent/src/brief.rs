//! The briefing of a sub-agent: what the conversation that sends it already
//! holds that bears on its task, picked by nexo (not written by the model).
//!
//! Without it a sub-agent starts from the task text alone and reads again what
//! the main agent has just read, runs again the test that has just failed, and
//! asks again what the person said not to do: model calls and tokens spent twice.
//! The briefing is two things within a budget of tokens (`[agent]
//! subagent_brief`, 0 turns it off):
//!
//! - a ledger of facts (at most 40% of the budget): the person's request and
//!   the constraints they gave, the files read and changed (with the lines seen
//!   and whether they still match the disk), the commands that fail and how,
//!   and the plan;
//! - excerpts: the passages of tool outputs and messages that bear on the task,
//!   chosen by the curator's selection, run in
//!   process ([`curated`]: the link model of turns, IDF-weighted paragraphs,
//!   line-level trimming, a greedy coverage), or by [`lexical`], a simpler
//!   selection of the same shape without the model.
//!
//! Both are deterministic: the same conversation and task give the same bytes.
//! The report coming back is compacted by [`compact_report`] (lines echoed from
//! the briefing dropped, a cap on its length).

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Condvar, Mutex, OnceLock, Weak};

use nexo_core::config::AgentConfig;
use nexo_core::message::{Message, Part, Role};
#[cfg(test)]
use serde_json::json;
use serde_json::Value;

mod annotate;
pub mod curated;
mod ledger;
mod lexical;
mod pystr;
mod report;
#[rustfmt::skip]
mod pytables;
#[cfg(test)]
mod tests;
mod units;
mod words;

use crate::repeat::one_line;
use annotate::*;
use ledger::*;
pub use lexical::lexical;
use lexical::*;
pub use report::compact_report;
use units::*;
use words::*;
pub use words::{names, terms};

/// A paragraph cut at blank lines holds at most this many lines.
const MAX_CHUNK_LINES: usize = 30;
/// A longer excerpt keeps only the lines around the task's words.
const LONG: usize = 14;
/// Lines kept on each side of a matching line.
const AROUND: usize = 2;
/// Share of the task's word weight an excerpt must hold (or one of its names).
const MIN_SHARE: f64 = 0.12;
const MAX_SPANS: usize = 24;
/// The report coming back is cut at this many tokens.
pub const REPORT_TOKENS: usize = 2000;

/// Where the excerpts come from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Engine {
    /// The curator's selection ([`curated::select`]).
    Auto,
    /// The same as `Auto`.
    Race,
    Lexical,
}

impl Engine {
    pub fn parse(s: &str) -> Engine {
        match s.trim().to_ascii_lowercase().as_str() {
            "race" | "curator" => Engine::Race,
            "lexical" | "rust" => Engine::Lexical,
            _ => Engine::Auto,
        }
    }
}

#[derive(Debug, Clone)]
pub struct BriefConfig {
    /// The budget in tokens; 0: no briefing.
    pub tokens: usize,
    pub engine: Engine,
    /// Compare the lines read with the files on disk.
    pub check_disk: bool,
}

impl Default for BriefConfig {
    fn default() -> BriefConfig {
        BriefConfig { tokens: 3000, engine: Engine::Auto, check_disk: true }
    }
}

impl BriefConfig {
    pub fn from_agent(cfg: &AgentConfig) -> BriefConfig {
        BriefConfig {
            tokens: cfg.subagent_brief as usize,
            engine: Engine::parse(&cfg.subagent_brief_engine),
            ..BriefConfig::default()
        }
    }
}

/// One excerpt of the conversation.
#[derive(Debug, Clone, PartialEq)]
pub struct Span {
    /// The message it comes from.
    pub msg: usize,
    /// What it is: `read src/x.rs`, `bash cargo test`, `the person`...
    pub label: String,
    pub text: String,
    pub tokens: usize,
}

/// What a sub-agent is handed with its task.
#[derive(Debug, Clone, PartialEq)]
pub struct Brief {
    pub text: String,
    pub tokens: usize,
    pub spans: usize,
    /// Lines of the ledger (files, failures, constraints, plan items).
    pub facts: usize,
    /// `curator` or `lexical`.
    pub engine: &'static str,
}

impl Brief {
    /// The line shown where the sub-agent works: `briefed: 2.1k tok, 6 spans, 4 facts · race`.
    pub fn line(&self) -> String {
        format!("briefed: {} tok, {} spans, {} facts · {}", ktok(self.tokens), self.spans, self.facts, self.engine)
    }
}

fn ktok(n: usize) -> String {
    if n < 1000 {
        n.to_string()
    } else {
        format!("{:.1}k", n as f64 / 1000.0)
    }
}

/// Tokens of a text, roughly (four bytes each).
pub fn tokens(text: &str) -> usize {
    text.len() / 4 + 1
}

/// The briefing for `task`, from `history` (the conversation that sends the
/// sub-agent); None when off or when the conversation holds nothing for it.
pub async fn build(task: &str, history: &Arc<Vec<Message>>, cwd: &Path, cfg: &BriefConfig) -> Option<Brief> {
    build_versioned(task, history, None, cwd, cfg).await
}

/// Like [`build`], carrying the append-only `version` of `history` when known so later turns extend
/// the cached briefing index incrementally instead of re-indexing the entire conversation.
pub async fn build_versioned(
    task: &str,
    history: &Arc<Vec<Message>>,
    version: Option<u64>,
    cwd: &Path,
    cfg: &BriefConfig,
) -> Option<Brief> {
    if cfg.tokens == 0 || history.is_empty() || task.trim().is_empty() {
        return None;
    }
    // Selection, indexing and disk checks are synchronous and can take time on long sessions.
    // Keep all of that off Tokio's workers, including single-worker runtimes.
    let (task, history, cwd, cfg) = (task.to_owned(), Arc::clone(history), cwd.to_owned(), cfg.clone());
    finish_briefing(tokio::task::spawn_blocking(move || build_sync(&task, &history, version, &cwd, &cfg)).await)
}

fn finish_briefing(result: Result<Option<Brief>, tokio::task::JoinError>) -> Option<Brief> {
    match result {
        Ok(brief) => brief,
        Err(error) => {
            tracing::warn!(%error, "briefing worker failed");
            None
        }
    }
}

/// Tests only (feature `test-knobs`): briefings whose task holds the needle take this long, as on a long session.
#[cfg(feature = "test-knobs")]
static TEST_SLOW: std::sync::Mutex<Vec<(String, std::time::Duration)>> = std::sync::Mutex::new(Vec::new());

/// Tests only: makes the briefing of any task that contains `needle` take `wait` more. Never built into nexo itself.
#[cfg(feature = "test-knobs")]
#[doc(hidden)]
pub fn set_test_slow_briefing(needle: &str, wait: std::time::Duration) {
    TEST_SLOW.lock().unwrap_or_else(|e| e.into_inner()).push((needle.to_owned(), wait));
}

fn build_sync(
    task: &str,
    history: &Arc<Vec<Message>>,
    version: Option<u64>,
    cwd: &Path,
    cfg: &BriefConfig,
) -> Option<Brief> {
    #[cfg(feature = "test-knobs")]
    {
        let wait = TEST_SLOW
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .iter()
            .find(|(n, _)| task.contains(n.as_str()))
            .map(|(_, w)| *w);
        if let Some(w) = wait {
            std::thread::sleep(w);
        }
    }
    let need_curated = matches!(cfg.engine, Engine::Auto | Engine::Race);
    let lease = acquire_index(history, version, need_curated);
    let ledger = lease.idx.ledger.for_task(history, cwd, cfg.check_disk, task);
    let (mut head, mut facts) = ledger.render(cfg.tokens * 2 / 5);
    let graph_budget = (cfg.tokens / 8).min(crate::dual_graph::WORKER_BUDGET_TOKENS);
    if let Some(slice) = lease.idx.graph.render_for_worker(task, graph_budget) {
        if !head.is_empty() {
            head.push('\n');
        }
        head.push_str(&slice);
        facts += slice.lines().count().saturating_sub(1);
    }
    // the latest request the ledger states whole is not an excerpt too
    let skip = ledger.request_at.filter(|_| ledger.request.as_deref().is_some_and(|r| head.contains(r)));
    let mut left = cfg.tokens.saturating_sub(tokens(&render(&head, &[])) + 10);
    // Score and trim curated candidates once across budget retries against the shared cached index.
    let prepared = lease.idx.curated.as_ref().filter(|_| need_curated).map(|idx| idx.prepare(task, history, skip));
    let mut tries = 0;
    let (spans, engine, text) = loop {
        let (mut spans, engine) = match cfg.engine {
            Engine::Lexical => (lexical_but(task, history, left, skip), "lexical"),
            Engine::Auto | Engine::Race => {
                (pick_curated_spans(prepared.as_ref().unwrap(), lease.idx.curated.as_ref().unwrap(), left), "race")
            }
        };
        for s in &mut spans {
            annotate(s, cwd, cfg.check_disk);
        }
        let mut text = render(&head, &spans);
        let over = tokens(&text).saturating_sub(cfg.tokens);
        tries += 1;
        if over == 0 || spans.is_empty() || tries == 3 {
            // still over after a few tries: the last excerpts go
            while tokens(&text) > cfg.tokens && spans.pop().is_some() {
                text = render(&head, &spans);
            }
            break (spans, engine, text);
        }
        // the excerpts' labels cost tokens the selection does not count: it gets fewer
        left = left.saturating_sub(over);
    };
    if spans.is_empty() && facts == 0 {
        return None;
    }
    Some(Brief { tokens: tokens(&text), text, spans: spans.len(), facts, engine })
}

/// Words that open a note an agent keeps for itself: its findings, plans, decisions and constraints.
const NOTE_HEADS: &[&str] = &["Finding:", "Plan:", "Decision:", "Constraint:", "Fact:"];

/// What another session (`from`, named `title`) knows that bears on `focus`, for use in this one: the
/// notes its agent wrote, its ledger (latest request, constraints, files, failing commands, plan) and
/// the excerpts with the most of `focus`'s words, within about `budget` tokens. None when it holds
/// nothing. Its tokens come with it.
pub fn recall(
    from: &str,
    title: &str,
    focus: &str,
    history: &[Message],
    cwd: &Path,
    budget: usize,
) -> Option<(String, usize)> {
    if history.is_empty() || budget < 200 {
        return None;
    }
    let focus = if focus.trim().is_empty() { title } else { focus };
    // the agent's own notes, the latest copy of each, newest last
    let mut notes: Vec<String> = Vec::new();
    for m in history.iter().filter(|m| m.role == Role::Assistant) {
        for l in m.text().lines().map(str::trim) {
            if NOTE_HEADS.iter().any(|h| l.starts_with(h)) {
                let l = one_line(l, 240);
                notes.retain(|n| *n != l);
                notes.push(l);
            }
        }
    }
    let mut note_text = String::new();
    for n in notes.iter().rev() {
        if tokens(&note_text) + tokens(n) > budget / 4 {
            break;
        }
        note_text.insert_str(0, &format!("- {n}\n"));
    }
    let ledger = Ledger::of(history, cwd, false, focus);
    let (head, facts) = ledger.render(budget / 3);
    let left = budget.saturating_sub(tokens(&note_text) + tokens(&head) + 80);
    // a note already listed is not repeated in the excerpts
    let mut spans = lexical(focus, history, left);
    for s in &mut spans {
        s.text = s
            .text
            .lines()
            .filter(|l| !notes.iter().any(|n| n == &one_line(l.trim(), 240)))
            .collect::<Vec<_>>()
            .join("\n");
    }
    spans.retain(|s| !s.text.trim().is_empty());
    if spans.is_empty() && facts == 0 && notes.is_empty() {
        return None;
    }
    let quote = |s: &str| s.replace(['"', '\n', '\r'], " ");
    let mut out = format!(
        "<memory from=\"{}\" title=\"{}\">\nShared from another session of the person, picked by its bearing on: {}. \
         It was true then; files may have changed since.\n",
        quote(from),
        quote(title),
        one_line(&quote(focus), 200)
    );
    if !note_text.is_empty() {
        out.push_str("Notes its agent wrote:\n");
        out.push_str(&note_text);
    }
    out.push_str(&head);
    if !spans.is_empty() {
        out.push_str("Excerpts:\n");
        for s in &spans {
            out.push_str(&format!("--- {} ---\n{}\n", s.label, s.text.trim_end()));
        }
    }
    out.push_str("</memory>");
    let n = tokens(&out);
    Some((out, n))
}

fn render(head: &str, spans: &[Span]) -> String {
    let mut out = String::from(
        "<briefing>\nnexo picked these from the conversation that sent you, by their bearing on your task \
         (the main agent did not write them). Excerpts are tool outputs as they were; those marked \"current\" \
         still match the file on disk, so do not read those lines again.\n",
    );
    if !head.is_empty() {
        out.push('\n');
        out.push_str(head);
    }
    if !spans.is_empty() {
        out.push_str("\nExcerpts:\n");
        for s in spans {
            out.push_str(&format!("--- {} ---\n{}\n", s.label, s.text.trim_end()));
        }
    }
    out.push_str("</briefing>");
    out
}

// ------------------------------------------------------------ shared briefing index

struct BriefIndex {
    ledger: LedgerBase,
    graph: crate::dual_graph::DualGraph,
    curated: Option<curated::CuratedIndex>,
}

#[derive(Default)]
struct BriefCache {
    weak: Weak<Vec<Message>>,
    version: Option<u64>,
    len: usize,
    has_curated: bool,
    index: Option<Arc<BriefIndex>>,
    epoch: u64,
    readers: usize,
    building: bool,
}

struct CacheHub {
    state: Mutex<BriefCache>,
    cvar: Condvar,
}

fn cache_hub() -> &'static CacheHub {
    static HUB: OnceLock<CacheHub> = OnceLock::new();
    HUB.get_or_init(|| CacheHub { state: Mutex::new(BriefCache::default()), cvar: Condvar::new() })
}

struct BriefLease {
    idx: Arc<BriefIndex>,
    epoch: u64,
}

impl Drop for BriefLease {
    fn drop(&mut self) {
        let hub = cache_hub();
        let mut guard = hub.state.lock().unwrap_or_else(|e| e.into_inner());
        if guard.epoch == self.epoch {
            guard.readers = guard.readers.saturating_sub(1);
            if guard.readers == 0 {
                hub.cvar.notify_all();
            }
        }
    }
}

/// Clears `building` and wakes waiting sibling sub-agents if the builder panics.
struct BuildGuard {
    armed: bool,
}

impl Drop for BuildGuard {
    fn drop(&mut self) {
        if self.armed {
            let hub = cache_hub();
            let mut guard = hub.state.lock().unwrap_or_else(|e| e.into_inner());
            guard.building = false;
            hub.cvar.notify_all();
        }
    }
}

/// Single-flight acquisition of the cached [`BriefIndex`].
///
/// Sibling sub-agents sharing the same immutable `Arc<Vec<Message>>` wait on `Condvar` while one
/// thread builds the index instead of duplicating indexing work concurrently. When an append-only
/// `version` matches a prior cached prefix, the existing index is extended in-place with only the
/// appended tail. Never holds a strong `Arc<Vec<Message>>`, so `History::push` does not clone.
fn acquire_index(history: &Arc<Vec<Message>>, version: Option<u64>, need_curated: bool) -> BriefLease {
    let hub = cache_hub();
    let mut guard = hub.state.lock().unwrap_or_else(|e| e.into_inner());
    loop {
        let exact_match = guard.index.is_some()
            && (!need_curated || guard.has_curated)
            && (guard.weak.upgrade().is_some_and(|s| Arc::ptr_eq(&s, history))
                || (version.is_some() && guard.version == version && guard.len == history.len()));
        if exact_match && !guard.building {
            guard.readers += 1;
            let idx = Arc::clone(guard.index.as_ref().unwrap());
            return BriefLease { idx, epoch: guard.epoch };
        }
        if guard.building {
            guard = hub.cvar.wait(guard).unwrap_or_else(|e| e.into_inner());
            continue;
        }
        let can_extend =
            guard.index.is_some() && version.is_some() && guard.version == version && history.len() >= guard.len;
        if can_extend && guard.readers > 0 {
            guard = hub.cvar.wait(guard).unwrap_or_else(|e| e.into_inner());
            continue;
        }
        let prev = if can_extend { guard.index.take() } else { None };
        let prev_len = guard.len;
        guard.building = true;
        drop(guard);

        let mut build_guard = BuildGuard { armed: true };
        let built = match prev.and_then(|arc| Arc::try_unwrap(arc).ok()) {
            Some(mut idx) => {
                if history.len() > prev_len {
                    idx.ledger.extend(history);
                    idx.graph = crate::dual_graph::DualGraph::build(history, None, None);
                }
                if need_curated {
                    idx.curated = Some(match idx.curated.take() {
                        Some(mut c) if c.indexed_len() == prev_len => {
                            if c.extend(history) {
                                c
                            } else {
                                curated::CuratedIndex::build(history)
                            }
                        }
                        _ => curated::CuratedIndex::build(history),
                    });
                } else if history.len() > prev_len {
                    idx.curated = None;
                }
                idx
            }
            None => BriefIndex {
                ledger: LedgerBase::build(history),
                graph: crate::dual_graph::DualGraph::build(history, None, None),
                curated: need_curated.then(|| curated::CuratedIndex::build(history)),
            },
        };
        let arc = Arc::new(built);

        let mut guard = hub.state.lock().unwrap_or_else(|e| e.into_inner());
        guard.epoch = guard.epoch.wrapping_add(1);
        guard.weak = Arc::downgrade(history);
        guard.version = version;
        guard.len = history.len();
        guard.has_curated = arc.curated.is_some();
        guard.index = Some(Arc::clone(&arc));
        guard.readers = 1;
        guard.building = false;
        build_guard.armed = false;
        let epoch = guard.epoch;
        hub.cvar.notify_all();
        return BriefLease { idx: arc, epoch };
    }
}

fn pick_curated_spans(
    prepared: &curated::PreparedSelection,
    index: &curated::CuratedIndex,
    budget: usize,
) -> Vec<Span> {
    let mut spans = prepared.pick(index, i64::try_from(budget).unwrap_or(i64::MAX));
    let mut total: usize = spans.iter().map(|s| tokens(&s.text)).sum();
    while total > budget {
        let Some(k) = (0..spans.len()).min_by(|&a, &b| spans[a].score.total_cmp(&spans[b].score)) else { break };
        total -= tokens(&spans.remove(k).text);
    }
    spans.into_iter().map(|s| Span { msg: s.msg, label: s.label, tokens: tokens(&s.text), text: s.text }).collect()
}

/// The messages as the curator reads them (images left out: they only weigh; a read stub is
/// emptied: it points at lines the sub-agent never saw).
#[cfg(test)]
pub(super) fn wire(history: &[Message]) -> Vec<Value> {
    history
        .iter()
        .map(|m| {
            let parts: Vec<Part> = m
                .content
                .iter()
                .filter(|p| !matches!(p, Part::Image { .. }))
                .map(|p| match p {
                    Part::ToolResult { call_id, name, content, is_error }
                        if {
                            let rt = result_text(content);
                            crate::reads::is_unchanged_note(&rt) || crate::dedup::is_dedup_note(&rt)
                        } =>
                    {
                        Part::ToolResult {
                            call_id: call_id.clone(),
                            name: name.clone(),
                            content: vec![],
                            is_error: *is_error,
                        }
                    }
                    p => p.clone(),
                })
                .collect();
            json!({"role": m.role, "content": parts})
        })
        .collect()
}

/// The curator's selection, as excerpts.
/// The selection counts a token per four characters, the briefing per four bytes: text of several bytes
/// a letter (Cyrillic, CJK) is fitted to `budget` again, the least scored excerpts going first.
#[cfg(test)]
fn curator(task: &str, history: &[Message], budget: usize) -> Vec<Span> {
    let idx = curated::CuratedIndex::build(history);
    let prepared = idx.prepare(task, history, None);
    pick_curated_spans(&prepared, &idx, budget)
}
