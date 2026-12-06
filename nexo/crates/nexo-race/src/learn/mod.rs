//! Features of a chunk at a step and the learned heads that score them.
//!
//! Ablation on the 20 replay fixtures (total input cost): shipped heads 0.9057 $, no heads (constant
//! score, no link, no need heads) 0.9854 $ (+8.8 %, and lower efficiency on the long fixtures: marathon-D
//! 0.093 to 0.122, g5 0.087 to 0.104), need heads refit with the strict hindsight labels on the 656-session
//! corpus 0.9259 $ (+2.2 %, marathon4 0.061 to 0.081). Blind and denied are equal in all three arms; the
//! no-heads arm forgets fewer words (g5 21 to 0, marathon-D 9 to 1) but costs more. The heads stay as shipped.
//!
//! The keep and turn heads only weigh the guess cut (`threshold`) once the need heads are there. On the test
//! third of the corpus (204 sessions, Unicode words), view cost, forgotten words, replies with a forget:
//! shipped 17.4874 $, 4373, 1661; refit on the dev sessions (`needfit --keepturn 16`, turn = used within 16
//! steps) 17.4881 $, 4365, 1661; with 4 steps 17.4750 $, 4435, 1661; without them (`threshold=0`) 17.4834 $,
//! 4369, 1670. None is cheaper without forgetting more, so they stay as shipped.

use std::sync::{LazyLock, Mutex};

use crate::sorted::{FxHashMap, FxHashSet};
use serde_json::Value;

use crate::hindsight::{set_of, words, Interner, Set, Sym, Tracer, UKind};
use crate::mechanical::LINENO;
use crate::msg::{get_str, key_of};
use crate::textops::{self, bisect_left, bisect_right, Re};
use crate::tools::{classify, Kind};

mod features;
mod model;
#[cfg(test)]
mod request_tests;

pub use model::*;

const DECAY: f64 = 0.5;
const ACTR_FLOOR: f64 = -4.0;
const MAX_MENTIONS: usize = 30;
const RECENT: usize = 2;
const MAX_CHUNK_LINES: usize = 30;
pub const RARE_IDF: f64 = 1.5;
/// Words of a unit looked up for `latest_share` (the first of its sorted set).
const MAX_LATEST: usize = 64;
/// The features the shipped `keep`, `turn` and `link` heads were trained on come first.
pub const K_OLD: usize = 31;
/// One name per feature of `Featurizer::vector`, in order.
pub const NAMES: [&str; 43] = [
    "result",
    "call",
    "thinking",
    "read",
    "write",
    "exec",
    "search",
    "other",
    "err",
    "tokens",
    "created",
    "npast",
    "since",
    "stale",
    "superseded",
    "reqs_since",
    "lines",
    "words",
    "position",
    "share",
    "used",
    "cerror",
    "in_request",
    "in_recent",
    "in_answer",
    "rarest",
    "echo",
    "since_echo",
    "novelty",
    "actr",
    "assoc",
    "user",
    "text",
    "steps",
    "latest_share",
    "latest_n",
    "same_key_n",
    "err_resolved",
    "since_key",
    "key_in_request",
    "key_in_talk",
    "active",
    "last_result",
];
/// What a word the current step does not ask about is worth, next to 1 for one it asks about (of the same
/// rarity): what tells nothing of the step is kept only for what is left of the room.
pub const UNASKED: f64 = 0.02;

static ERROR: LazyLock<Re> =
    LazyLock::new(|| Re::new(r"(error|exception|traceback|failed|failure|fatal|panic|denied|not found)", textops::I));
static TOKEN: LazyLock<Re> = LazyLock::new(|| Re::new(r"[^\W_]+", 0));

static STOP: LazyLock<FxHashSet<&'static str>> = LazyLock::new(|| {
    "the and for with that this from have has are was were not but you your can will would should could there their \
     they them then than what when where which while into onto about after before also just only some such each other \
     more most very here these those been being does did done its our out over under please now let use using need \
     needs want like make sure okay yes all any how why who \
     que los las del por con para una uno unos unas como pero más mas esto esta este eso esa ese hay muy son ser está \
     están estan fue han has hace hacer puede puedes tiene tienen todo toda todos todas cuando donde porque sobre entre \
     sin también tambien solo sólo nos les ella ellos algo bien así asi luego qué cómo mis tus sus"
        .split_whitespace()
        .collect()
});

fn hump_split(tok: &str) -> Vec<&str> {
    let mut out = Vec::new();
    let mut start = 0;
    let mut prev: Option<char> = None;
    for (i, c) in tok.char_indices() {
        if let Some(p) = prev {
            if p.is_lowercase() && c.is_uppercase() {
                out.push(&tok[start..i]);
                start = i;
            }
        }
        prev = Some(c);
    }
    out.push(&tok[start..]);
    out
}

/// Topic words of a text (``learn.terms``). A script written without spaces gives the pairs of characters
/// of each run (`textops::bigrams`): a run there is a whole clause, not a word.
pub fn terms(text: &str, int: &mut Interner) -> Set {
    let mut out = Vec::new();
    for run in TOKEN.findall(text) {
        for (tok, unspaced) in textops::script_pieces(run) {
            if unspaced {
                out.extend(textops::bigrams(tok).into_iter().map(|b| int.intern(b)));
                continue;
            }
            let parts = if textops::str_islower(tok) { vec![tok] } else { hump_split(tok) };
            for part in parts {
                if textops::len(part) < 3 || textops::str_isdigit(part) {
                    continue;
                }
                let low = textops::lower(part);
                if !STOP.contains(low.as_ref()) {
                    out.push(int.intern(textops::head(&low, 5)));
                }
            }
        }
    }
    out.extend(words(text, int));
    set_of(out)
}

/// What nexo (or the host) writes as a whole user message that the person did not type: system reminders, command
/// echoes, the note of ended background jobs (`nexo_core::jobs::ended_note`) and mail from another session
/// (`nexo_core::mail`).
pub const NOT_REQUEST: [&str; 7] = [
    "<system-reminder>",
    "<local-command",
    "<command-",
    "Caveat:",
    "[Request interrupted",
    "[background jobs ended]",
    "<session-message",
];

/// User text written by the person. A message with a `PERSON_MARK` line carries their words, whatever
/// nexo put before it.
pub fn is_request(text: &str) -> bool {
    if textops::strip(text).is_empty() {
        return false;
    }
    let t = textops::lstrip(text);
    let marked = crate::msg::person_words(t).len() < t.len();
    // the line that says a goal is not running comes first in a request nexo started by itself: what follows it is
    // judged as it is without it
    let t = if marked { t } else { crate::msg::without_goal_line(t) };
    marked || (!t.is_empty() && !NOT_REQUEST.iter().any(|p| t.starts_with(p)))
}

pub fn split_paragraphs(text: &str) -> Vec<(usize, usize)> {
    let lines: Vec<&str> = text.split('\n').collect();
    let mut out: Vec<(usize, usize)> = Vec::new();
    let mut start = 0;
    for (i, line) in lines.iter().enumerate() {
        let blank = textops::strip(&LINENO.sub_n(line, "", 1)).is_empty();
        let n = i + 1 - start;
        if (blank && n >= 4) || n >= MAX_CHUNK_LINES {
            out.push((start, i + 1));
            start = i + 1;
        }
    }
    if start < lines.len() {
        if !out.is_empty() && lines.len() - start < 3 {
            let l = out.len() - 1;
            out[l].1 = lines.len();
        } else {
            out.push((start, lines.len()));
        }
    }
    out
}

#[derive(Clone, serde::Serialize, serde::Deserialize)]
pub struct Chunk {
    pub start: i64,
    pub end: i64,
    pub words: Set,
    pub tokens: i64,
    pub position: f64,
    pub error: bool,
    pub terms: Set,
}

/// What the person asks now in unit `i`, when it is a request message nexo marked (a stop line before it, or joined
/// parts): [`crate::msg::request_words`]. None for any other unit, whose words are all its own.
pub fn marked_request(tr: &Tracer, i: usize) -> Option<String> {
    if tr.units[i].kind != UKind::User {
        return None;
    }
    let text = tr.unit_text(i);
    (is_request(&text) && crate::msg::is_marked(&text)).then(|| crate::msg::request_words(&text).into_owned())
}

fn unit_chunks(tr: &Tracer, i: usize, int: &mut Interner) -> Vec<Chunk> {
    let u = &tr.units[i];
    let text = tr.unit_text(i);
    if u.kind != UKind::Result {
        return vec![Chunk {
            start: -1,
            end: -1,
            words: u.words.clone(),
            tokens: u.saving,
            position: 0.0,
            error: false,
            terms: terms(&text, int),
        }];
    }
    let lines: Vec<&str> = text.split('\n').collect();
    let ranges = split_paragraphs(&text);
    let n = ranges.len();
    ranges
        .iter()
        .enumerate()
        .map(|(k, &(a, b))| {
            let part = lines[a..b].join("\n");
            Chunk {
                start: a as i64,
                end: b as i64,
                words: words(&part, int),
                tokens: (textops::len(&part) / 4 + 1) as i64,
                position: k as f64 / (n.max(2) - 1) as f64,
                error: ERROR.is_match(&part),
                terms: terms(&part, int),
            }
        })
        .collect()
}

/// A call's or result's tool category and path, and whether the result is an error.
#[derive(Clone, serde::Serialize, serde::Deserialize)]
pub struct Info {
    pub kind: Kind,
    pub path: Option<String>,
    pub error: bool,
    /// What the call is keyed by: its path and the file's name, or the program a command runs. A request
    /// or a reply that names one of them is about this call.
    pub keys: Vec<Sym>,
    /// The key the outcomes of the same thing are listed under (`Featurizer::outcomes`).
    pub key: Option<String>,
}

/// The first program a shell command runs (`cargo` of `cd x && cargo build`), without the variables set
/// in front of it.
fn program_of(command: &str) -> Option<String> {
    let mut after_cd = false;
    for tok in command.split_whitespace() {
        if tok.contains('=') && !tok.starts_with('-') {
            continue;
        }
        if matches!(tok, "&&" | "||" | ";" | "|") {
            after_cd = false;
            continue;
        }
        if after_cd {
            continue;
        }
        if tok == "cd" {
            after_cd = true;
            continue;
        }
        if matches!(tok, "sudo" | "nice" | "time" | "env" | "command" | "exec" | "timeout") {
            continue;
        }
        let name = tok.rsplit('/').next().unwrap_or(tok);
        return (!name.is_empty()).then(|| name.to_string());
    }
    None
}

#[derive(Clone, serde::Serialize, serde::Deserialize)]
pub struct Ctx {
    pub t: usize,
    /// Steps (replies) so far.
    k: usize,
    recent: FxHashSet<Sym>,
    request: FxHashSet<Sym>,
    answer: FxHashSet<Sym>,
    n: f64,
    novelty: f64,
}

#[derive(Clone)]
struct Act {
    t: usize,
    k: usize,
    base: FxHashMap<Sym, Option<f64>>,
    spread: FxHashMap<Sym, f64>,
}

/// A write that names a file, with the names written next to it.
type CoWrite = (usize, std::sync::Arc<Vec<Sym>>);

/// The results on one thing in the order they came: the message of each, and how many of the first `k` went
/// well (`good[k]`, one more entry than there are results), so a stretch of them is counted without a walk.
#[derive(Clone, Default, serde::Serialize, serde::Deserialize)]
struct Outcomes {
    at: Vec<usize>,
    good: Vec<usize>,
}

impl Outcomes {
    fn push(&mut self, msg: usize, error: bool) {
        let before = self.good.last().copied().unwrap_or(0);
        if self.good.is_empty() {
            self.good.push(0);
        }
        self.at.push(msg);
        self.good.push(before + usize::from(!error));
    }
}

#[derive(Clone, Default, serde::Serialize, serde::Deserialize)]
pub struct Featurizer {
    pub info: FxHashMap<usize, Info>,
    calls: FxHashMap<String, Info>,
    pub chunks: Vec<Vec<Chunk>>,
    /// Each unit as one chunk: its words, all its terms, its tokens.
    pub whole: Vec<Chunk>,
    pub terms: Vec<Set>,
    pub by_msg: Vec<Vec<usize>>,
    /// Every message where the person typed a request, a line typed inside a results message included; the view
    /// keeps whole only the person's own messages (`json::is_person`, `live_asks_before`).
    pub requests: Vec<usize>,
    answers: Vec<usize>,
    novelty: FxHashMap<usize, f64>,
    echoed: FxHashMap<Sym, Vec<usize>>,
    mentions: FxHashMap<Sym, Vec<usize>>,
    cowrites: FxHashMap<Sym, Vec<CoWrite>>,
    amsg: Option<(usize, Vec<Sym>)>,
    reads: FxHashMap<String, Vec<usize>>,
    writes: FxHashMap<String, Vec<usize>>,
    /// The results on one thing (a path, a program), in order.
    outcomes: FxHashMap<(u8, String), Outcomes>,
    /// Per request (as `requests` lists them), the last message with an output of its work.
    req_last_result: Vec<usize>,
    seen: FxHashSet<Sym>,
    df: FxHashMap<Sym, u32>,
    df_pos: usize,
    pub ctx: Option<Ctx>,
    /// Filled in again by the first reader after a restore, as after a new step.
    #[serde(skip)]
    act: Memo<Option<Act>>,
}

/// What a reader fills in as it goes (the activation of one step): behind a lock, so the featurizer can be
/// shared between the engine and the copy a landing is tried on.
#[derive(Default)]
struct Memo<T>(Mutex<T>);

impl<T: Clone> Clone for Memo<T> {
    fn clone(&self) -> Self {
        Memo(Mutex::new(self.0.lock().unwrap_or_else(|e| e.into_inner()).clone()))
    }
}

pub static NO_UNITS: Vec<usize> = Vec::new();
