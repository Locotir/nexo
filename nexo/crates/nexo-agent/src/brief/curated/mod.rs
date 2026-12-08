//! The curator's selection of a briefing.
//!
//! From the conversation that sends a sub-agent, the passages that bear on its
//! task, within a budget of tokens:
//!
//! - turns and threads: the task is taken in as a new request, and the link
//!   model (the curator's learnt model) gives, for every earlier turn, the
//!   probability that this request draws on it;
//! - paragraphs (tool outputs cut at blank lines, the person's and the agent's
//!   words) scored by the IDF-weighted words of the task they hold, times the
//!   relevance of their turn;
//! - file reads that a later write made stale are skipped;
//! - a long paragraph keeps only the lines around the task's words;
//! - a weighted coverage, picked greedily: a paragraph is worth the task words
//!   it adds that those taken before do not already cover, per square root of
//!   its tokens.
//!
//! `tests/brief_golden.rs` replays recorded selections and asserts the same
//! spans. Words, lengths and case follow the Unicode tables of
//! [`super::pystr`]; sums run in a fixed order, so scores agree with the
//! recorded ones to rounding.

use std::borrow::Cow;
use std::collections::{HashMap, HashSet};
use std::sync::OnceLock;

use serde_json::{Map, Value};

use super::pystr as py;

mod index;
mod messages;
#[cfg(test)]
mod tests;
mod turns_and_links;

pub(crate) use index::{CuratedIndex, PreparedSelection};
use messages::*;
use turns_and_links::*;
mod lex;
use lex::*;
mod trace;
use trace::*;

/// A longer paragraph keeps only the lines around the task's words.
const LONG: usize = 14;
/// Lines kept on each side of a matching line.
const AROUND: usize = 2;
/// Share of the task's word weight a paragraph must hold (or one of its names).
const MIN_SHARE: f64 = 0.12;
const MAX_SPANS: usize = 24;
/// A paragraph of a tool output holds at most this many lines.
const MAX_CHUNK_LINES: usize = 30;
/// A request joins the thread of the turn it most probably draws on from this probability.
const LINK: f64 = 0.15;
const CARD_ASK: usize = 160;
/// Nominal tokens of an image or document block.
const MEDIA_TOKENS: usize = 1500;

/// One excerpt: `text` is lines `start..end` of block `block` of message `msg`
/// (trimmed around the task's words when long).
#[derive(Debug, Clone, PartialEq)]
pub struct CuratedSpan {
    pub msg: usize,
    pub block: usize,
    pub start: usize,
    pub end: usize,
    /// `read src/x.rs`, `bash cargo test`, `the person`, `the main agent`...
    pub label: String,
    pub text: String,
    pub score: f64,
    /// Characters / 4 + 1.
    pub tokens: usize,
}

/// An earlier request of the person that the task draws on.
#[derive(Debug, Clone, PartialEq)]
pub struct Ask {
    pub turn: usize,
    pub ask: String,
    pub relevance: f64,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Reply {
    /// In conversation order.
    pub spans: Vec<CuratedSpan>,
    pub asks: Vec<Ask>,
}

// ------------------------------------------------------------ words

const FILE_EXT: &[&str] = &[
    "py", "js", "mjs", "ts", "tsx", "jsx", "md", "json", "jsonl", "toml", "yaml", "yml", "txt", "cfg", "ini", "sh",
    "rs", "go", "java", "c", "h", "cc", "cpp", "hpp", "cs", "css", "scss", "html", "sql", "lock", "log", "csv", "xml",
    "env", "db", "rb", "php", "swift", "kt", "conf", "docx", "pdf", "lua", "vue", "svelte", "ipynb", "proto", "tf",
    "gradle", "mod", "sum", "zig", "ex", "exs", "dart",
];

const TLD: &[&str] = &[
    "com",
    "net",
    "org",
    "io",
    "dev",
    "ai",
    "co",
    "app",
    "cloud",
    "internal",
    "local",
    "localhost",
    "lan",
    "edu",
    "gov",
    "info",
    "xyz",
    "tech",
    "sh",
    "es",
    "uk",
    "de",
    "fr",
    "eu",
    "us",
    "corp",
    "test",
    "example",
];

const STOP: &str = "
the and for with that this from have has are was were not but you your can will would should could there their
they them then than what when where which while into onto about after before also just only some such each other
more most very here these those been being does did done its our out over under please now let use using need
needs want like make sure okay yes all any how why who
que los las del por con para una uno unos unas como pero más mas esto esta este eso esa ese hay muy son ser está
están estan fue han has hace hacer puede puedes tiene tienen todo toda todos todas cuando donde porque sobre entre
sin también tambien solo sólo nos les ella ellos algo bien así asi luego qué cómo mis tus sus
";

/// Names any model knows without reading them here (the curator's list).
const GENERAL: &str = nexo_race::GENERAL_WORDS;
/// The curator's model; only its link head is used here.
const MODEL: &str = nexo_race::MODEL_JSON;

fn stop() -> &'static FxHashSet<&'static str> {
    static S: OnceLock<FxHashSet<&'static str>> = OnceLock::new();
    S.get_or_init(|| py::split_ws(STOP).collect())
}

fn general() -> &'static FxHashSet<&'static str> {
    static S: OnceLock<FxHashSet<&'static str>> = OnceLock::new();
    S.get_or_init(|| py::split_ws(GENERAL).collect())
}

struct Scored {
    unit: usize,
    msg: usize,
    block: usize,
    start: usize,
    end: usize,
    hold: Set,
    factor: f64,
    text: String,
    tokens: usize,
}

/// The spans of `msgs` (Messages API shape: `{role, content}`) that bear on
/// `task`, within `budget` tokens, and the earlier requests it draws on.
pub fn select(task: &str, msgs: &[Value], budget: i64) -> Reply {
    select_but(task, msgs, budget, None)
}

/// Like [`select`], with the person's words of message `skip` left out of the excerpts (the briefing
/// already states them).
pub fn select_but(task: &str, msgs: &[Value], budget: i64, skip: Option<usize>) -> Reply {
    let mut lex = Lex::default();
    let mut all: Vec<Cow<Value>> = msgs
        .iter()
        .map(|m| if has_cache_control(m) { Cow::Owned(strip_cache_control(m)) } else { Cow::Borrowed(m) })
        .collect();
    let upto = all.len();
    all.push(Cow::Owned(serde_json::json!({"role": "user", "content": [{"type": "text", "text": task}]})));
    let tr = Trace::new(all, &mut lex);
    let th = Threads::build(&tr);
    let n = th.turns.len().saturating_sub(1);
    let rel: Vec<f64> = (0..n).map(|j| th.relevance(j)).collect();
    let mut turn_of = vec![0usize; upto];
    for j in 0..n {
        let (a, b) = th.span(j, tr.msgs.len());
        for t in turn_of.iter_mut().take(b.min(upto)).skip(a) {
            *t = j;
        }
    }

    let (q_terms, q_names) = lex.analyze(task);
    // candidates: tool outputs (by paragraph), the person's and the agent's words, long inputs
    let mut cands: Vec<(usize, usize)> = vec![]; // (unit, chunk)
    let mut df: HashMap<u32, usize> = HashMap::new();
    for (i, u) in tr.units.iter().enumerate() {
        if u.msg >= upto
            || u.kind == Kind::Thinking
            || (u.kind == Kind::User && Some(u.msg) == skip)
            || (u.kind == Kind::Call && (u.tool == "task" || u.tokens < 40))
        {
            continue;
        }
        if let (Kind::Result, Some(Info { kind: ToolKind::Read, path: Some(p), .. })) = (u.kind, &u.info) {
            if tr.writes.get(p).is_some_and(|w| w.iter().any(|&m| m > u.msg)) {
                continue; // a later write made it stale
            }
        }
        for (k, c) in u.chunks.iter().enumerate() {
            for &w in &q_terms {
                if has(&c.terms, w) {
                    *df.entry(w).or_default() += 1;
                }
            }
            cands.push((i, k));
        }
    }
    if cands.is_empty() || q_terms.is_empty() {
        return Reply::default();
    }
    let big_n = cands.len() as f64;
    // a name of the task (path, identifier) weighs double
    let mut idf: Vec<(u32, f64)> = q_terms
        .iter()
        .map(|&w| {
            let x = (1.0 + big_n / (1 + df.get(&w).copied().unwrap_or(0)) as f64).ln();
            (w, if has(&q_names, w) { x * 2.0 } else { x })
        })
        .collect();
    // sums run over the words in order (as the reference's do), so a sum does not depend on how they were met
    idf.sort_by(|a, b| lex.strs[a.0 as usize].cmp(&lex.strs[b.0 as usize]));
    let idf_of: HashMap<u32, f64> = idf.iter().copied().collect();
    let total = idf.iter().map(|x| x.1).sum::<f64>();
    let total = if total == 0.0 { 1.0 } else { total };

    let mut scored = vec![];
    for &(i, k) in &cands {
        let u = &tr.units[i];
        let c = &u.chunks[k];
        let hold: Set = idf.iter().map(|x| x.0).filter(|&w| has(&c.terms, w) || has(&c.words, w)).collect();
        if hold.is_empty() {
            continue;
        }
        let weight: f64 = hold.iter().map(|w| idf_of[w]).sum();
        let named = q_names.iter().any(|&w| has(&c.words, w));
        if weight / total < MIN_SHARE && !named {
            continue;
        }
        let all_lines: Vec<&str> = u.text.split('\n').collect();
        let (a, b) = c.lines.unwrap_or((0, all_lines.len()));
        let mut lines = all_lines[a.min(all_lines.len())..b.min(all_lines.len())].to_vec();
        if lines.len() > LONG {
            lines = trim(&lines, &idf, &mut lex);
        }
        let text = lines.join("\n").trim_matches('\n').to_string();
        if py::strip(&text).is_empty() {
            continue;
        }
        let r = if rel.is_empty() { 1.0 } else { rel[turn_of[u.msg]] };
        let factor = (0.35 + 0.65 * r) * if c.error { 1.15 } else { 1.0 };
        let tokens = py::len(&text) / 4 + 1;
        scored.push(Scored { unit: i, msg: u.msg, block: u.block, start: a, end: b, hold, factor, text, tokens });
    }

    // weighted coverage, greedy by worth per square root of tokens
    let mut picked: Vec<(Scored, f64)> = vec![];
    let mut covered: HashSet<u32> = HashSet::new();
    let mut seen: HashSet<String> = HashSet::new();
    let mut left = budget;
    while !scored.is_empty() && picked.len() < MAX_SPANS {
        let mut best: Option<(f64, usize, usize, usize, usize)> = None; // (worth, msg, block, start, k)
        for (k, s) in scored.iter().enumerate() {
            if s.tokens as i64 > left {
                continue;
            }
            let (mut new, mut again) = (0.0, 0.0);
            for w in &s.hold {
                if covered.contains(w) {
                    again += idf_of[w];
                } else {
                    new += idf_of[w];
                }
            }
            let worth = (new + 0.25 * again) * s.factor / (s.tokens as f64).sqrt();
            // ties: the later message, then the earlier block and line
            let better = match best {
                None => true,
                Some((bw, bm, bb, bs, _)) => {
                    worth > bw
                        || (worth == bw
                            && (s.msg > bm || (s.msg == bm && (s.block < bb || (s.block == bb && s.start < bs)))))
                }
            };
            if better {
                best = Some((worth, s.msg, s.block, s.start, k));
            }
        }
        let Some((worth, _, _, _, k)) = best else { break };
        if worth <= 0.0 {
            break;
        }
        let s = scored.remove(k);
        if !seen.insert(s.text.clone()) {
            continue;
        }
        covered.extend(&s.hold);
        left -= s.tokens as i64;
        picked.push((s, py::round(worth, 4)));
    }
    picked.sort_by_key(|(s, _)| (s.msg, s.block, s.start));
    let spans = picked
        .into_iter()
        .map(|(s, score)| CuratedSpan {
            msg: s.msg,
            block: s.block,
            start: s.start,
            end: s.end,
            label: tr.label(s.unit),
            text: s.text,
            score,
            tokens: s.tokens,
        })
        .collect();

    let current = n.checked_sub(1);
    let mut asks: Vec<(f64, usize)> =
        (1..n).filter(|&j| Some(j) != current && rel[j] >= 0.3).map(|j| (rel[j], j)).collect();
    asks.sort_by(|a, b| b.0.total_cmp(&a.0).then(b.1.cmp(&a.1)));
    asks.truncate(3);
    asks.sort_by_key(|x| x.1);
    let asks =
        asks.into_iter().map(|(p, j)| Ask { turn: j, ask: th.ask(&tr, j), relevance: py::round(p, 3) }).collect();
    Reply { spans, asks }
}
