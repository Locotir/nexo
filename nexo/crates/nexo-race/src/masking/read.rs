//! What a message says by itself: the part of taking it in that needs nothing of the engine but the calls its results
//! answer. It is most of the work (each line goes through several patterns), so other threads read a long history
//! ahead of the engine. The engine takes the messages in one by one, in their order, so its state does not depend on
//! how many threads read them.

use std::sync::mpsc::{self, Receiver, SendError, Sender};
use std::sync::{Arc, Mutex};
use std::thread::{self, Scope};

use serde_json::Value;

use super::evidence;
use super::state::{extract_error_headline, looks_like_failure, Authority, EntityStateLedger, Fact};
use super::stub::{self, Preview, ShellFail, SymbolicFacts};
use super::{tool_result_body, tool_result_text, CallInfo};
use crate::index::Lines;
use crate::json::{est, est_str};
use crate::mechanical;
use crate::msg::get_str;
use crate::snapshot::text_hash;
use crate::tools::{self, Kind};

/// Messages a thread takes at a time: few, because what one costs varies widely.
pub(super) const SHARE: usize = 8;
/// Shares read ahead of the engine at most, so that what waits to be taken in stays small.
pub(super) const AHEAD: usize = 64;
const MAX_THREADS: usize = 8;

/// The call each block of a message answers, by the place of the block.
pub(super) type Calls = Vec<Option<CallInfo>>;

/// What was read of one message; each list goes by the place of the block, a text alone being block 0.
#[derive(Default)]
pub(super) struct Read {
    /// The facts for the ledger in what the assistant wrote.
    pub(super) said: Vec<Vec<Fact>>,
    pub(super) results: Vec<Option<ResultRead>>,
    pub(super) lines: Vec<Option<Lines>>,
}

/// What was read of one tool result.
pub(super) struct ResultRead {
    pub(super) call: Option<CallInfo>,
    pub(super) is_error: bool,
    pub(super) has_media: bool,
    pub(super) tokens: i64,
    /// The output without its repeats and its tokens, when that saves enough.
    pub(super) squeezed: Option<(String, i64)>,
    /// 0 for an empty output.
    pub(super) body_hash: u64,
    pub(super) shell_fail: Option<ShellFail>,
    pub(super) preview: Option<Preview>,
    pub(super) symbolic: Option<SymbolicFacts>,
    /// The files its shell command writes.
    pub(super) writes: Vec<String>,
    /// The line that names the failure, when the output looks like one.
    pub(super) failure: Option<String>,
    pub(super) facts: Vec<Fact>,
}

/// Messages to read, the calls their blocks answer, and where what was read goes.
type Share<'m> = (&'m [Value], Vec<Calls>, Sender<Vec<Read>>);

/// The threads that read a history. They live as long as it is taken in: threads that come and go leave the
/// allocator holding what each one freed.
pub(super) struct Readers<'m> {
    shares: Sender<Share<'m>>,
    squeeze: bool,
}

impl<'m> Readers<'m> {
    /// As many as `messages` are worth, which can be none. `squeeze`: shell outputs lose their repeats.
    pub(super) fn start<'s>(s: &'s Scope<'s, '_>, messages: usize, squeeze: bool) -> Readers<'m>
    where
        'm: 's,
    {
        let threads = match messages / (4 * SHARE) {
            0 | 1 => 1,
            n => thread::available_parallelism().map_or(1, |p| p.get()).min(MAX_THREADS).min(n),
        };
        let (shares, todo) = mpsc::channel();
        let todo = Arc::new(Mutex::new(todo));
        // one less: this thread takes in what the others read
        for _ in 1..threads {
            let todo: Arc<Mutex<Receiver<Share<'m>>>> = Arc::clone(&todo);
            let work = move || loop {
                let next = todo.lock().unwrap_or_else(|e| e.into_inner()).recv();
                let Ok(share) = next else { break };
                read_share(share, squeeze);
            };
            // a system that gives no more threads leaves the work to those there are
            let _ = thread::Builder::new().name("race-read".into()).spawn_scoped(s, work);
        }
        Readers { shares, squeeze }
    }

    /// Reads `msgs`, whose blocks answer `calls`: on this thread and before it returns when there is no other.
    pub(super) fn read(&self, msgs: &'m [Value], calls: Vec<Calls>) -> Receiver<Vec<Read>> {
        let (done, read) = mpsc::channel();
        if let Err(SendError(share)) = self.shares.send((msgs, calls, done)) {
            read_share(share, self.squeeze);
        }
        read
    }
}

fn read_share((msgs, calls, done): Share, squeeze: bool) {
    let _ = done.send(msgs.iter().zip(calls).map(|(m, c)| Read::of(m, c, squeeze)).collect());
}

impl Read {
    fn of(m: &Value, calls: Calls, squeeze: bool) -> Read {
        let mut read = Read { lines: evidence::read_lines(m), ..Read::default() };
        let blocks = m.get("content").and_then(Value::as_array);
        match get_str(m, "role") {
            "assistant" => {
                let facts =
                    |t: Option<&str>| t.map_or(Vec::new(), |t| EntityStateLedger::facts(Authority::Assistant, t));
                read.said = match blocks {
                    Some(arr) => arr
                        .iter()
                        .map(|b| facts((get_str(b, "type") == "text").then(|| b.get("text")?.as_str()).flatten()))
                        .collect(),
                    None => vec![facts(m.get("content").and_then(Value::as_str))],
                };
            }
            "user" => {
                let answered = blocks.into_iter().flatten().zip(calls);
                read.results = answered
                    .map(|(b, call)| (get_str(b, "type") == "tool_result").then(|| ResultRead::of(b, call, squeeze)))
                    .collect();
            }
            _ => {}
        }
        read
    }
}

impl ResultRead {
    fn of(b: &Value, call: Option<CallInfo>, squeeze: bool) -> ResultRead {
        let is_error = b.get("is_error").and_then(Value::as_bool).unwrap_or(false);
        let has_media = crate::race::has_media(b);
        let single_text = tool_result_text(b).is_some();
        let body = tool_result_body(b);
        let body = body.as_ref();
        let (kind, command) = call.as_ref().map_or((Kind::Other, None), |c| (c.kind, c.command.as_deref()));
        // Measure multi-block and media tool results via `est(b)` so large array results
        // are never miscounted as 8 tokens and skipped by observation masking.
        let tokens = if has_media || !single_text { est(b) } else { est_str(body) + 8 };
        // Lossless birth squeeze for non-error Exec logs (zero cache invalidation because
        // the squeezed form is sent on the very first call that includes this message).
        let squeezed = (squeeze && kind == Kind::Exec && !is_error && !has_media && single_text && body.len() > 400)
            .then(|| {
                let sq = mechanical::squeeze(body, false);
                let sq = if body.contains("\r\n") && !sq.contains("\r\n") {
                    sq.replace('\n', "\r\n")
                } else {
                    sq.into_owned()
                };
                let sq_tok = est_str(&sq) + 8;
                (sq, sq_tok)
            })
            .filter(|(_, sq_tok)| tokens - sq_tok >= 64);
        ResultRead {
            is_error,
            has_media,
            tokens,
            squeezed,
            body_hash: if body.is_empty() { 0 } else { text_hash(body) },
            shell_fail: stub::shell_fail(kind, is_error, body),
            preview: stub::preview(body),
            symbolic: stub::symbolic_facts(body),
            writes: command.filter(|_| kind == Kind::Exec && !is_error).map(tools::shell_writes).unwrap_or_default(),
            failure: looks_like_failure(kind, is_error, body).then(|| extract_error_headline(body)),
            facts: if is_error { Vec::new() } else { EntityStateLedger::facts(Authority::Tool, body) },
            call,
        }
    }
}
