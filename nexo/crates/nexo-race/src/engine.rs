//! The goal engine: what of the conversation the next model call sees.

use std::sync::Arc;

use crate::sorted::{FxHashMap, FxHashSet};
use indexmap::IndexMap;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::goal::Threads;
use crate::hindsight::{Interner, Set, Sym, Tracer};
use crate::index::Index;
use crate::learn::Featurizer;
use crate::ledger::Names;
use crate::rules::Rules;
use crate::standing::Standing;

use self::cache::{Pocket, Probe};
use self::cells::Cells;
use self::dump::Dump;
use self::dups::Dup;
use self::files::Wrote;
use self::recall::ReadMade;
use self::steps::Step;
use self::view::{Built, Visible};
use self::window::Sticky;

mod added;
mod anchor;
mod cache;
mod cap;
mod cells;
mod decide;
mod dump;
mod dups;
mod edit_index;
mod files;
mod fixes;
mod frontier;
mod idle;
mod ingest;
mod named;
mod need;
mod notes;
mod own;
mod params;
mod recall;
mod relations;
mod snapshot;
mod stale;
mod steps;
mod tail;
mod view;
mod window;

pub use added::{keywords, label, Added, AddedKind, AddedState};
pub use params::Params;
pub(crate) use tail::FACTS_HEAD;

/// The name of the tool whose input is a note (`Finding:`/`Plan:`/`Rule:` lines kept by the curator).
pub const NOTE_TOOL: &str = "note";

/// The tool the host may offer to bring a message back exactly, by the `m#####` name the curator gives it.
pub const RECALL_TOOL: &str = "recall";

/// What a silent agent is asked for (`Params.nudge`), at the end of the last tool result: a `note` call,
/// since a model that only calls tools answers a tool, not a request for text.
pub const NUDGE: &str = "[curator] Before the next step, keep what these results settled with the `note` tool: one line beginning with \"Finding:\" for each fact (values, formulas, formats, causes) and one line beginning with \"Plan:\" with what is left; then go on with what you were doing (a note records what you read, it does not stand in for reading the rest). The older results will leave this context; the notes stay.";

/// The same request for a host that offers no `note` tool: the lines go at the start of the reply, where
/// the curator reads them as well.
pub const NUDGE_SAID: &str = "[curator] Before the next step, keep what these results settled: start your next reply with one line beginning with \"Finding:\" for each fact (values, formulas, formats, causes) and one line beginning with \"Plan:\" with what is left; then go on with what you were doing (a note records what you read, it does not stand in for reading the rest). The older results will leave this context; the lines stay.";

/// Where each window of three lines starts in the tool results (`Engine::runs_at`).
type RunsAt = FxHashMap<[u32; 3], Vec<(usize, usize)>>;

/// A part of the engine that the copy a landing is tried on shares with it (`Engine::decide`): read in place, and
/// copied only when one of the two changes it while the other still lives.
#[derive(Clone, Default, Serialize, Deserialize)]
#[serde(transparent)]
pub(crate) struct Shared<T>(Arc<T>);

impl<T> std::ops::Deref for Shared<T> {
    type Target = T;
    fn deref(&self) -> &T {
        &self.0
    }
}

impl<T: Clone> Shared<T> {
    /// The part, to change it.
    pub(crate) fn mt(&mut self) -> &mut T {
        Arc::make_mut(&mut self.0)
    }
}

/// Every field is saved with a session (`snapshot.rs`) but the ones marked: a file, caches that fill again as
/// they are read, and the engine's copy of the history, which is taken from the history again.
#[derive(Clone, Serialize, Deserialize)]
pub struct Engine {
    p: Params,
    /// Tokens the view may take in the model's window, after the system prompt, the tools and the reply
    /// (0: no limit). The host gives it with each call ([`Engine::set_budget`]).
    budget: i64,
    /// The model calls this view and the ones after it are sent for, when the host knows them (a sub-agent's
    /// rounds left, a session's steps left): no cut is priced over more calls than there are ([`Engine::set_left`]).
    /// `None`: not known, and the calls to come are estimated (`Params.ahead`).
    left: Option<f64>,
    int: Interner,
    tr: Shared<Tracer>,
    fz: Shared<Featurizer>,
    goal: Shared<Threads>,
    sizes: Vec<i64>,
    /// The messages after the person's latest with the tokens of the opaque reasoning in them, which a request
    /// sends back with the calls of the turn: `sizes` holds them, and drops them when the person writes again.
    sent_think: Vec<(usize, i64)>,
    raw_tokens: i64,
    dropped: FxHashMap<usize, FxHashSet<usize>>,
    /// For measurement: where the features of what the view holds, and what each unit came to be used
    /// by, are written (`Engine::dump_to`).
    #[serde(skip)]
    dump: Option<Dump>,
    own: own::Own,
    /// The outputs of the request still open that no later agent message drew on, and since when
    /// (`Params.live`).
    live_since: FxHashMap<usize, usize>,
    /// The outputs `live_drop` took out, whole or down to their leads.
    led: FxHashSet<usize>,
    /// The lines an output taken out by `live_drop` keeps: its leads.
    lead_lines: FxHashMap<usize, Vec<String>>,
    /// The parts left out because a later output in the view sends every line of them (result, part).
    copied: FxHashSet<(usize, usize)>,
    /// The parts that send the lines of a part left out as a copy (`copied`): they stay while it is out, or
    /// the stub that says a later output sends them would point to nothing.
    carrying: FxHashSet<(usize, usize)>,
    start: usize,
    map_text: String,
    map_ver: u64,
    gone: IndexMap<String, i64>,
    gone_tokens: i64,
    gone_commands: i64,
    checked: i64,
    checked_at: usize,
    /// The tokens of the view (head included) as the last epoch left it (`Params.epoch`): the next epoch waits
    /// for the view to grow past it by the room the cost rule gives.
    landed: i64,
    /// The tokens of the view (head included) at the last epoch, whether or not it changed anything: the next
    /// look also waits for `Params.check` tokens of growth past it.
    looked: i64,
    /// The person's requests `epoch_due` has seen: a new one may make an epoch due (`Engine::turn_due`).
    turn_seen: usize,
    /// Whether the epoch of this request is due only by the person's new request (`Engine::turn_due`), not by the
    /// size of the view: it is tried on a copy and lands only when it pays (`Engine::decide`), and it makes no
    /// window cut.
    turn_only: bool,
    /// The idle steps the person's latest request draws on (`Engine::turn_due`): they stay at its epoch.
    turn_keep: Vec<usize>,
    /// Whether the last epoch that was due was refused (`Params.kept` 3 and 4): until one lands, the view is held
    /// to the working-set bound at every request (`Engine::past_working_set`).
    refused: bool,
    /// With `Params.kept`: the first message this request already reads again without the cache, by a landing
    /// that paid (`usize::MAX`: none yet).
    resent_from: usize,
    /// The messages whose repeated runs would go as pointers but do not pay for the cache that change breaks yet:
    /// they keep going as they were sent until a request rewrites the view from one of them or earlier.
    fresh_wait: FxHashSet<usize>,
    /// What the frontier trim took (`Params.trim`): the lines that stand for its parts, and their names.
    trimmed: frontier::Trimmed,
    /// The names-kept rule (`Params.need`): the places that hold each name, and the parts that wait to leave.
    need: need::Need,
    cap: i64,
    /// Where the cut the cap drives fires (`decide`): the room a view has to grow in is measured to here, not to
    /// the target the cut lands on.
    fire: i64,
    floor: f64,
    /// The sticky set of the working window, as of the last cut (`window.rs`).
    stk: Sticky,
    /// The steps the latest request names that `named_keep` kept in the view (`leave` moves them, not drops them).
    named_now: FxHashSet<usize>,
    /// The tokens of the system prompt and tools the host sends with the view: the working window counts them.
    pub(crate) head: i64,
    /// Whether a part the model only guesses unlikely to be needed may leave in this decision.
    guess: bool,
    built: FxHashMap<usize, Built>,
    born: Vec<usize>,
    held: FxHashMap<(usize, usize), f64>,
    held_at: usize,
    #[serde(deserialize_with = "crate::snapshot::names_map")]
    pub stats: IndexMap<&'static str, i64>,
    names: Option<Names>,
    pool: Vec<(usize, String, Set, f64)>,
    // what the anchor keeps of the messages that left the view, in their own words (`harvest`)
    findings: Vec<(usize, String)>,
    plan: Option<(usize, String)>,
    /// The person's standing instructions: session state, kept for as long as the session lasts.
    rules: Rules,
    /// State inherited from the last explicit compaction, and the history prefix it depends on.
    compact_base: Option<(usize, Rules, Standing)>,
    /// The next synchronization is the result of an explicit compaction.
    compact_pending: bool,
    /// Length of the replacement prefix; None retains the legacy whole-history contract.
    compact_summary_len: Option<usize>,
    /// The facts that override a default, kept by target (`standing.rs`), and the tokens of the tail that carries
    /// the due ones in the last view.
    standing: Standing,
    /// Where every line of the history is, by the keys it holds (`index.rs`): what the tail brings back.
    index: Shared<Index>,
    pub(crate) tail_tokens: i64,
    /// Cache write cost as a multiple of uncached input (`1.0` when writes cost input, `1.25` for 5m
    /// Anthropic writes, `2.0` for 1h writes). Set by the host via `Race::cache_pricing`.
    write_ratio: f64,
    /// Estimated-token prompt threshold above which the provider applies a higher `LongTier` rate to
    /// the entire prompt (0: no tier cliff known). Set by the host via `Race::cache_pricing`.
    long_above: i64,
    /// The anchor without the rules block (the map, the findings, the pinned files and the ledger).
    base_map: String,
    /// The rules block as the anchor has it now.
    rules_shown: String,
    /// file path (`file_key`) -> (read in message, path, text)
    pins: IndexMap<String, (usize, String, String, String)>,
    /// (file, message) of each change the agent made to a file, for the standing facts printed from it
    file_edits: Vec<(String, usize)>,
    /// file path (`file_key`) -> last message that wrote it (a tool or a shell command)
    written: FxHashMap<String, usize>,
    /// file path (`file_key`) -> the agent's last whole write of it, oldest first
    wrote: IndexMap<String, Wrote>,
    /// call id -> the whole writes its write replaced, until its result says whether it wrote the file
    replaced: FxHashMap<String, Vec<Wrote>>,
    /// call id -> what a write tool's call changes (each file, its message, the size of a partial edit), until
    /// its result says whether it changed anything: a failed edit leaves the file as it was
    pending_writes: FxHashMap<String, Vec<(String, usize, Option<usize>)>>,
    /// Agent steps since the last one with a note line, and since the last nudge.
    since_note: usize,
    since_nudge: usize,
    /// The messages whose last tool result carries the nudge (kept there, so the history stays as sent).
    nudged: FxHashSet<usize>,
    /// The oldest message a note put back to how it was sent before the request was nudged: the view changed
    /// from there, outside `decide`, which counts it.
    unnudged: Option<usize>,
    /// The messages of the thread the latest request is on, as ranges, as `need_context` set them last: what the
    /// feature vectors ask (`Featurizer::vector`).
    active: Vec<(usize, usize)>,
    /// The messages of the view last decided, in order: what the provider cached.
    sent_vis: Arc<Vec<usize>>,
    /// The same view as it went out, message by message (`prints`): what a landing tried on a copy is measured
    /// against (`Params.kept` 3 and 4).
    sent_fp: Arc<Vec<(usize, u64)>>,
    asked: FxHashSet<Sym>,
    /// The words of the person's own messages that opened the requests so far (and the first message), and
    /// how many requests they cover: kept as the requests come, not read again from the history at each one.
    user_words: Arc<FxHashSet<Sym>>,
    user_turns: usize,
    kept_tokens: i64,
    frozen: FxHashMap<usize, String>,
    vis: Option<Visible>,
    /// The memory map as last given, kept so that the next one costs what changed.
    cells: Cells,
    /// Whether the other topics leave the view: decided once for each request (`split_now`), and kept until the
    /// next change of topic.
    split: bool,
    /// The turn the decision was made for.
    split_turn: usize,
    /// Recalls of messages of the topics left out since the split was decided (`asked_back`).
    hidden_recalls: u32,
    /// The turn whose split two such recalls undid: no new decision until the next change of topic.
    unsplit_turn: usize,
    /// The first `now` the host gave and the steps there were then: how long a step takes.
    t0: Option<(f64, usize)>,
    /// The last message taken in, as it came (`take_history` sets it again).
    #[serde(skip)]
    last_raw: Arc<Value>,
    /// Original normalized messages, including those shortened on ingestion. Shared by speculative clones and rebuilt on restore.
    #[serde(skip)]
    raw_history: Vec<Arc<Value>>,
    /// Transient host-supplied per-message admission overhead (e.g. historical signed thinking blocks
    /// echoed by Anthropic and 1-byte/token opaque reserves), indexed by `tr.msgs`. Skipped in snapshots.
    #[serde(skip)]
    extra_msg_tokens: Vec<i64>,
    /// Whether the host offers a `note` tool: the request for notes names it, or asks for the lines in the reply.
    note_tool: bool,
    /// Whether the host offers the `recall` tool, which brings a message back as it was by its `m#####` name.
    recall_tool: bool,
    /// The calls that read files, each with its message and its files (kept as the units come, so that
    /// `named_results` does not parse every call again on each request), how many units are in it, and how
    /// many distinct files hold each part of a name.
    calls_raw: Vec<(usize, Vec<Vec<String>>)>,
    sf: crate::flat::StepFiles,
    lead_ix: crate::flat::LeadIndex,
    calls_seen: usize,
    files_known: FxHashSet<Vec<String>>,
    part_files: FxHashMap<String, usize>,
    /// Every distinct line of the tool outputs, as a number (`Params.dedup`).
    line_ids: Shared<FxHashMap<String, u32>>,
    /// The lines of each tool result as sent: `None` for the ones the result itself sends as a pointer.
    shown: FxHashMap<usize, Vec<Option<u32>>>,
    /// Where each window of lines starts in the tool results (result, line), latest last.
    runs_at: Shared<RunsAt>,
    /// The lines already sent as a pointer to an earlier output (`asked=2`).
    pointed_lines: FxHashSet<u32>,
    /// The runs of each message's tool results that an earlier output holds too.
    dups: FxHashMap<usize, Vec<Dup>>,
    /// The runs that point to each tool result, as (message, index in `dups`), in the order they came.
    copies: FxHashMap<usize, Vec<(usize, usize)>>,
    /// The lines each message carries for the steps (`Params.close`): which left, and which came back.
    shut: FxHashMap<usize, Vec<String>>,
    /// The calls and outputs of closed requests: out of the view.
    shut_out: FxHashSet<usize>,
    /// The requests looked at for closing so far.
    shut_done: usize,
    /// The steps of the answered requests, in the view or out of it.
    steps: Vec<Step>,
    /// The words of each request, and in how many requests and how many steps each word is: a word in
    /// most of them names nothing in particular.
    requests: Vec<FxHashSet<Sym>>,
    requests_df: FxHashMap<Sym, usize>,
    /// The parts of the files each closed request names, with the message the request starts at (`Engine::named_keep`):
    /// a request's text never changes once the next one has begun, so each is split once, not again at every decision.
    /// Not in a snapshot: the next decision rebuilds it.
    #[serde(skip)]
    turn_names: Vec<(usize, Arc<FxHashSet<String>>)>,
    step_df: FxHashMap<Sym, usize>,
    /// The step each message of the answered requests belongs to (an index into `steps`).
    step_at: FxHashMap<usize, usize>,
    /// The calls that read a file, by the file (`file_key`), and the commands that print files, by the
    /// command: each call's unit and the lines it asked for, oldest first. A call that asks again for what an
    /// earlier one gave, while that output is out of the view, is the agent bringing it back (`asked_back`).
    reads_made: FxHashMap<String, Vec<ReadMade>>,
    /// The edits and writes of files, by a tool or a shell command: (path, message, call id), and whether
    /// each call's result came back without an error (`Params.stale`).
    edits: Vec<(String, usize, String)>,
    edit_ok: FxHashMap<String, bool>,
    /// The call ids of `edits` (the first `.0` of them), so that «does this id name an edit» is one lookup. Not in a
    /// snapshot: `sync_edit_caches` fills it again from `edits`. Shared, so that the copy an epoch try takes
    /// shares them (it never ingests, so it never copies them).
    #[serde(skip)]
    edit_ids: Shared<(usize, FxHashSet<String>)>,
    /// `edits` by file (`edit_index`). Not in a snapshot either.
    #[serde(skip)]
    edit_index: Shared<edit_index::EditIndex>,
    /// The files a shell command that only prints files read (`cat`, `sed -n`): by call id while it waits for
    /// its result, then by result unit, so a later edit of one makes the output out of date as a read's.
    shell_read: FxHashMap<String, Vec<String>>,
    shell_reads: FxHashMap<usize, Vec<String>>,
    /// The files a call prints or reads and what part of each (empty: whole), by call id and then by result unit.
    shell_part: FxHashMap<String, Vec<(String, String)>>,
    shell_parts: FxHashMap<usize, Vec<(String, String)>>,
    /// Debugger calls that look at the program's state (by call id), and their results (by unit): out of date once
    /// a later call moves the program.
    dbg_look: FxHashMap<String, String>,
    dbg_looks: FxHashMap<usize, String>,
    /// The reads that left the view while a later edit had made them out of date: (path, message of the edit).
    stale_gone: FxHashMap<usize, (String, usize)>,
    /// Seconds, as the host gives them with each view (`Params.pockets`).
    pub now: f64,
    /// The last view sent on each topic, message by message as [`Engine::prints`] gives it, and when.
    pockets: FxHashMap<usize, Pocket>,
    /// The first message of the view the cache no longer holds, while `decide` weighs it (`usize::MAX`: all
    /// of it is held, or new).
    warm: usize,
    /// How long the provider keeps a view, as learned (`learn`): at least `life_lo`, less than `life_hi`
    /// seconds; and whether it ever said it read from its cache.
    life_lo: f64,
    life_hi: f64,
    read_seen: bool,
    /// What the cache gives the view last decided, by how long it keeps views (`learn`).
    probe: Option<Probe>,
    /// The hash of each message as it came (`prints`; 0: not taken yet).
    raw_fp: Vec<u64>,
    /// The first unit of each message (`unit_range`), and how many units it has looked at.
    unit_first: Vec<usize>,
    unit_seen: usize,
    /// The name of each tool result as the list of what was left out gives it (`added`).
    out_names: FxHashMap<usize, Arc<str>>,
    /// The labels of texts already named (`added`): the same findings and requests come back at every request.
    /// Not saved with the state (`crate::snapshot`): it only spares naming a text again, and holds the texts.
    #[serde(skip)]
    label_memo: added::LabelMemo,
    /// What the outputs before the view hold, kept between requests (`added`).
    below: added::Below,
    /// What the test runs' outputs said, read once each (`fixes`).
    #[serde(skip)]
    run_memo: fixes::RunMemo,
}

impl Engine {
    pub fn new(p: Params) -> Engine {
        let mut goal = Threads::default();
        goal.link = p.link;
        Engine {
            cap: p.target,
            fire: 2 * p.target,
            floor: p.floor,
            stk: Sticky::default(),
            named_now: FxHashSet::default(),
            head: 0,
            guess: true,
            p,
            int: Interner::default(),
            tr: Shared::default(),
            fz: Shared::default(),
            goal: Shared(Arc::new(goal)),
            sizes: Vec::new(),
            sent_think: Vec::new(),
            raw_tokens: 0,
            dropped: FxHashMap::default(),
            dump: None,
            own: own::Own::default(),
            live_since: FxHashMap::default(),
            led: FxHashSet::default(),
            lead_lines: FxHashMap::default(),
            copied: FxHashSet::default(),
            carrying: FxHashSet::default(),
            start: 1,
            map_text: String::new(),
            map_ver: 0,
            gone: IndexMap::new(),
            gone_tokens: 0,
            gone_commands: 0,
            budget: 0,
            left: None,
            checked: 0,
            checked_at: 0,
            landed: 0,
            looked: 0,
            turn_seen: 0,
            turn_only: false,
            turn_keep: Vec::new(),
            refused: false,
            resent_from: usize::MAX,
            fresh_wait: FxHashSet::default(),
            trimmed: frontier::Trimmed::default(),
            need: need::Need::default(),
            built: FxHashMap::default(),
            born: Vec::new(),
            held: FxHashMap::default(),
            held_at: 0,
            stats: IndexMap::new(),
            names: None,
            pool: Vec::new(),
            findings: Vec::new(),
            plan: None,
            rules: Rules::default(),
            compact_base: None,
            compact_pending: false,
            compact_summary_len: None,
            standing: Standing::default(),
            index: Shared::default(),
            tail_tokens: 0,
            write_ratio: 1.0,
            long_above: 0,
            base_map: String::new(),
            rules_shown: String::new(),
            pins: IndexMap::new(),
            written: FxHashMap::default(),
            wrote: IndexMap::new(),
            replaced: FxHashMap::default(),
            pending_writes: FxHashMap::default(),
            file_edits: Vec::new(),
            since_note: 0,
            since_nudge: usize::MAX,
            nudged: FxHashSet::default(),
            unnudged: None,
            sent_vis: Arc::default(),
            active: Vec::new(),
            sent_fp: Arc::default(),
            asked: FxHashSet::default(),
            user_words: Arc::default(),
            user_turns: 0,
            kept_tokens: 0,
            frozen: FxHashMap::default(),
            vis: None,
            cells: Cells::default(),
            split: false,
            split_turn: usize::MAX,
            hidden_recalls: 0,
            unsplit_turn: usize::MAX,
            t0: None,
            last_raw: Arc::new(Value::Null),
            raw_history: Vec::new(),
            extra_msg_tokens: Vec::new(),
            note_tool: true,
            recall_tool: false,
            calls_raw: Vec::new(),
            sf: crate::flat::StepFiles::default(),
            lead_ix: crate::flat::LeadIndex::default(),
            calls_seen: 0,
            unit_first: Vec::new(),
            unit_seen: 0,
            out_names: FxHashMap::default(),
            label_memo: added::LabelMemo::default(),
            below: added::Below::default(),
            run_memo: fixes::RunMemo::default(),
            files_known: FxHashSet::default(),
            part_files: FxHashMap::default(),
            line_ids: Shared::default(),
            shown: FxHashMap::default(),
            runs_at: Shared::default(),
            pointed_lines: FxHashSet::default(),
            dups: FxHashMap::default(),
            copies: FxHashMap::default(),
            shut: FxHashMap::default(),
            shut_out: FxHashSet::default(),
            shut_done: 0,
            steps: Vec::new(),
            requests: Vec::new(),
            requests_df: FxHashMap::default(),
            turn_names: Vec::new(),
            step_df: FxHashMap::default(),
            step_at: FxHashMap::default(),
            reads_made: FxHashMap::default(),
            edits: Vec::new(),
            edit_ok: FxHashMap::default(),
            edit_ids: Default::default(),
            edit_index: Default::default(),
            shell_read: FxHashMap::default(),
            shell_reads: FxHashMap::default(),
            shell_part: FxHashMap::default(),
            shell_parts: FxHashMap::default(),
            dbg_look: Default::default(),
            dbg_looks: Default::default(),
            stale_gone: FxHashMap::default(),
            now: 0.0,
            pockets: FxHashMap::default(),
            warm: usize::MAX,
            life_lo: 0.0,
            life_hi: f64::INFINITY,
            read_seen: false,
            probe: None,
            raw_fp: Vec::new(),
        }
    }

    /// The tools the host offers the model (their names). Without a `note` tool, the request for notes asks
    /// for the lines in the reply instead: a request for a tool that is not there is never answered, and
    /// in a measured run it stayed in view for nineteen requests.
    pub fn tools(&mut self, names: &[String]) {
        self.note_tool = names.iter().any(|n| n == NOTE_TOOL);
        self.recall_tool = names.iter().any(|n| n == RECALL_TOOL);
    }

    pub(crate) fn set_msg_overhead(&mut self, extra: &[i64]) {
        if self.extra_msg_tokens == extra {
            return;
        }
        let prev = std::mem::take(&mut self.extra_msg_tokens);
        self.extra_msg_tokens.extend_from_slice(extra);
        let prev_active = !prev.is_empty();
        let next_active = !self.extra_msg_tokens.is_empty();
        if prev_active != next_active {
            self.built.clear();
        } else {
            self.built.retain(|&mi, _| {
                prev.get(mi).copied().unwrap_or(0) == self.extra_msg_tokens.get(mi).copied().unwrap_or(0)
            });
        }
    }

    fn bump(&mut self, k: &'static str, v: i64) {
        *self.stats.entry(k).or_insert(0) += v;
    }
}

#[cfg(test)]
mod tests;
