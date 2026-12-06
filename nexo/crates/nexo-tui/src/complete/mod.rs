//! Word completion for the draft: every word of the session (what was typed, said, run and
//! printed) goes into a sorted index once, and the word being typed is finished from it as grey
//! ghost text.
//!
//! The index is fed block by block when a block is final, never per keystroke. A lookup is a
//! range walk over a `BTreeMap` from the typed prefix, bounded by `SCAN_CAP`, so it costs
//! microseconds however long the session is. Big blocks, and every block of a recorded
//! conversation being loaded (`defer`), are queued and indexed a slice per frame by `pump`, so a
//! resume shows its history at once and completions fill in behind it.
//!
//! The tokenizer keeps whole units (a path, a URL, a hash, a `--flag`, `file:line`, an identifier
//! with `_ . - ::`) and also their pieces. Secrets are filtered with a heuristic: the value after a
//! key/token/password word, well-known key prefixes, query values with such keys and long mixed
//! tokens never enter. A secret with no hint before it can still get in.
//!
//! It lives in nexo-tui and not on the curator's word extractors: those sit on the curator's own
//! pattern engine and keep only distinctive names, and this needs ordinary words too, in any
//! language, without a new crate dependency.

use std::cell::Cell;
use std::cmp::Reverse;
use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::ops::Bound;

/// Shortest word indexed: a completion of it always adds at least two characters.
pub const MIN_LEN: usize = 5;
/// Fewest typed characters that get a suggestion.
pub const MIN_TYPED: usize = 3;
/// Words kept; past a tenth over it the oldest tenth goes.
pub const CAP: usize = 200_000;
/// Entries a lookup looks at at most.
pub const SCAN_CAP: usize = 2048;
/// A word seen in the last this many blocks ranks like one the person wrote.
pub const RECENT: u32 = 64;
/// Longest unit kept; longer ones are blobs.
pub const MAX_UNIT: usize = 120;
/// Most of a block that is indexed.
pub const MAX_FEED: usize = 1 << 20;
/// Texts up to this size are indexed on the spot.
pub const INLINE: usize = 64 * 1024;
/// Bytes `pump_for` indexes between two looks at the clock: about 2 ms of work.
pub const STEP: usize = 16 * 1024;
/// Time one frame gives the index while keys are coming in, so a key waits for it a few milliseconds at most.
pub const BUSY_BUDGET: std::time::Duration = std::time::Duration::from_millis(8);
/// Time one frame gives the index when no key came lately: nothing waits for the frame, so it goes faster.
pub const IDLE_BUDGET: std::time::Duration = std::time::Duration::from_millis(24);
/// A key this recent makes the person count as typing.
pub const TYPING: std::time::Duration = std::time::Duration::from_millis(100);
/// A word the person wrote outlives others this many blocks when making room.
const USER_GRACE: u32 = 4096;
/// Units after a key/token/password word that are never indexed (same line).
const SKIP_UNITS: u8 = 3;
/// Newest words kept in the set a lookup walks first, so the scan cap cannot hide them.
const FRESH: usize = 1024;

/// Exact case, the person's or recent, frequency, shorter, newer: higher is better.
type Rank = (u8, u8, u16, Reverse<usize>, u32);

const JOIN: &str = "_-./\\:@~+%#=?&";

/// Where a text came from.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Src {
    /// The person's own messages.
    User,
    /// Replies, tool arguments and tool output.
    Other,
}

struct Entry {
    /// The commonest spelling.
    form: Box<str>,
    alt: Option<Box<str>>,
    n_form: u16,
    n_alt: u16,
    /// Block number it was last seen in.
    last: u32,
    /// Block number it was last written by the person in (0: never).
    user: u32,
}

/// What the index has done, for the tests.
#[derive(Default)]
pub struct Stats {
    pub bytes_scanned: u64,
    pub lookups: Cell<u64>,
    pub lookups_scanned: Cell<u64>,
}

pub struct WordIndex {
    enabled: bool,
    map: BTreeMap<Box<str>, Entry>,
    /// Keys of the words the person wrote: always looked at first, whatever `SCAN_CAP` cuts.
    hot: BTreeSet<Box<str>>,
    /// Keys of the newest words (about `FRESH`): looked at right after `hot`.
    fresh: BTreeSet<Box<str>>,
    seq: u32,
    pending: VecDeque<(String, Src, u32)>,
    /// A recorded conversation is arriving: every text is queued for `pump`, however small, so the
    /// history is shown and the input answers while the index fills in behind.
    bulk: bool,
    buf: String,
    pub stats: Stats,
}

impl WordIndex {
    pub fn new(enabled: bool) -> WordIndex {
        WordIndex {
            enabled,
            map: BTreeMap::new(),
            hot: BTreeSet::new(),
            fresh: BTreeSet::new(),
            seq: 0,
            pending: VecDeque::new(),
            bulk: false,
            buf: String::new(),
            stats: Stats::default(),
        }
    }

    pub fn len(&self) -> usize {
        self.map.len()
    }

    pub fn is_empty(&self) -> bool {
        self.map.is_empty()
    }

    /// Texts waiting for `pump`.
    pub fn pending(&self) -> usize {
        self.pending.len()
    }

    /// Queues every text from now on (`true`) or indexes the small ones on the spot again. What is
    /// queued stays queued, in order, until `pump` has done it.
    pub fn defer(&mut self, on: bool) {
        self.bulk = on;
    }

    pub fn clear(&mut self) {
        self.map.clear();
        self.hot.clear();
        self.fresh.clear();
        self.pending.clear();
        self.seq = 0;
    }

    /// Indexes the text of a block that is final.
    pub fn feed(&mut self, text: &str, src: Src) {
        if !self.enabled || text.len() < MIN_LEN {
            return;
        }
        let mut end = text.len().min(MAX_FEED);
        while !text.is_char_boundary(end) {
            end -= 1;
        }
        let text = &text[..end];
        self.seq = self.seq.saturating_add(1);
        if text.len() <= INLINE && !self.bulk && self.pending.is_empty() {
            self.index(text, src, self.seq);
        } else {
            self.pending.push_back((text.to_string(), src, self.seq));
        }
    }

    /// Indexes the strings of a JSON value (tool arguments); the keys are not words of the person.
    pub fn feed_json(&mut self, v: &serde_json::Value, src: Src) {
        if !self.enabled {
            return;
        }
        fn walk(v: &serde_json::Value, out: &mut String) {
            match v {
                serde_json::Value::String(s) => {
                    out.push_str(s);
                    out.push('\n');
                }
                serde_json::Value::Array(a) => a.iter().for_each(|x| walk(x, out)),
                serde_json::Value::Object(o) => o.values().for_each(|x| walk(x, out)),
                _ => {}
            }
        }
        let mut s = String::new();
        walk(v, &mut s);
        self.feed(&s, src);
    }

    /// Indexes up to `budget` bytes of what is queued; returns the bytes done.
    pub fn pump(&mut self, budget: usize) -> usize {
        let mut done = 0;
        while done < budget {
            let Some((text, src, seq)) = self.pending.pop_front() else { break };
            let room = budget - done;
            if text.len() <= room {
                done += text.len();
                self.index(&text, src, seq);
                continue;
            }
            // cut at a blank so no word is split; the rest waits
            let mut cut = room;
            while !text.is_char_boundary(cut) {
                cut -= 1;
            }
            // no blank inside the slice: run on to the next one rather than split the word
            let cut = match text[..cut].rfind(char::is_whitespace) {
                Some(i) => i + text[i..].chars().next().map_or(1, char::len_utf8),
                None => text[cut..].find(char::is_whitespace).map_or(text.len(), |i| cut + i),
            };
            if cut == 0 {
                self.pending.push_front((text, src, seq));
                break;
            }
            if cut >= text.len() {
                done += text.len();
                self.index(&text, src, seq);
                break;
            }
            done += cut;
            self.index(&text[..cut], src, seq);
            self.pending.push_front((text[cut..].to_string(), src, seq));
            break;
        }
        done
    }

    /// Indexes what is queued for up to `limit` of wall time, in steps of `STEP` bytes, so the slice a frame
    /// does follows the speed of the machine and not a size guessed once; returns the bytes done. It overshoots
    /// by one step at most, and always does one step so the index moves on a slow machine.
    pub fn pump_for(&mut self, limit: std::time::Duration) -> usize {
        let start = std::time::Instant::now();
        let mut total = 0;
        loop {
            let done = self.pump(STEP);
            total += done;
            if done == 0 || start.elapsed() >= limit {
                return total;
            }
        }
    }

    /// Everything queued, at once.
    pub fn flush(&mut self) {
        while self.pump(usize::MAX / 2) > 0 {}
    }

    fn index(&mut self, text: &str, src: Src, seq: u32) {
        self.stats.bytes_scanned += text.len() as u64;
        let mut found: Vec<String> = Vec::new();
        tokens(text, |w| found.push(w.to_string()));
        for w in &found {
            self.insert(w, src, seq);
        }
        if self.map.len() > CAP + CAP / 10 {
            self.evict();
        }
    }

    fn insert(&mut self, word: &str, src: Src, seq: u32) {
        let n = word.chars().count();
        self.buf.clear();
        self.buf.extend(word.chars().flat_map(char::to_lowercase));
        // a fold that changes the length (a few odd letters) would break the prefix arithmetic
        if self.buf.chars().count() != n {
            return;
        }
        if let Some(e) = self.map.get_mut(self.buf.as_str()) {
            if *e.form == *word {
                e.n_form = e.n_form.saturating_add(1);
            } else if e.alt.as_deref() == Some(word) {
                e.n_alt = e.n_alt.saturating_add(1);
            } else {
                e.alt = Some(word.into());
                e.n_alt = 1;
            }
            if e.n_alt > e.n_form {
                if let Some(a) = e.alt.take() {
                    e.alt = Some(std::mem::replace(&mut e.form, a));
                    std::mem::swap(&mut e.n_form, &mut e.n_alt);
                }
            }
            e.last = e.last.max(seq);
            if src == Src::User {
                e.user = seq;
                if !self.hot.contains(self.buf.as_str()) {
                    self.hot.insert(self.buf.as_str().into());
                }
            } else {
                self.touch();
            }
            return;
        }
        let key: Box<str> = self.buf.as_str().into();
        if src == Src::User {
            self.hot.insert(key.clone());
        } else {
            self.fresh.insert(key.clone());
            self.prune_fresh();
        }
        self.map.insert(
            key,
            Entry {
                form: word.into(),
                alt: None,
                n_form: 1,
                n_alt: 0,
                last: seq,
                user: if src == Src::User { seq } else { 0 },
            },
        );
    }

    /// Notes a word of the session as new.
    fn touch(&mut self) {
        if !self.fresh.contains(self.buf.as_str()) {
            self.fresh.insert(self.buf.as_str().into());
            self.prune_fresh();
        }
    }

    /// Keeps the newest `FRESH` keys once the set is twice that.
    fn prune_fresh(&mut self) {
        if self.fresh.len() <= 2 * FRESH {
            return;
        }
        let mut v: Vec<(u32, Box<str>)> =
            self.fresh.iter().map(|k| (self.map.get(k).map_or(0, |e| e.last), k.clone())).collect();
        v.sort_unstable_by_key(|x| Reverse(x.0));
        v.truncate(FRESH);
        self.fresh = v.into_iter().map(|x| x.1).collect();
    }

    /// Drops the oldest words (the person's last longer) down to nine tenths of `CAP`.
    fn evict(&mut self) {
        let keep = CAP - CAP / 10;
        let drop_n = self.map.len().saturating_sub(keep);
        if drop_n == 0 {
            return;
        }
        let mut v: Vec<(u32, Box<str>)> = self
            .map
            .iter()
            .map(|(k, e)| (if e.user > 0 { e.user.saturating_add(USER_GRACE) } else { e.last }, k.clone()))
            .collect();
        v.select_nth_unstable_by_key(drop_n - 1, |x| x.0);
        for (_, k) in v.into_iter().take(drop_n) {
            self.map.remove(&k);
            self.hot.remove(&k);
            self.fresh.remove(&k);
        }
    }

    /// What follows the typed text to finish a word of the session: the whole typed unit first,
    /// then what is left after each joiner (`src/configu` falls back to `configu`).
    pub fn suggest(&self, typed: &str) -> Option<String> {
        if !self.enabled || self.map.is_empty() {
            return None;
        }
        if let Some(s) = self.lookup(typed) {
            return Some(s);
        }
        for (i, c) in typed.char_indices() {
            if JOIN.contains(c) {
                let tail = &typed[i + c.len_utf8()..];
                if let Some(s) = self.lookup(tail) {
                    return Some(s);
                }
            }
        }
        None
    }

    fn lookup(&self, typed: &str) -> Option<String> {
        let tn = typed.chars().count();
        if tn < MIN_TYPED {
            return None;
        }
        let key: String = typed.chars().flat_map(char::to_lowercase).collect();
        if key.chars().count() != tn {
            return None;
        }
        self.stats.lookups.set(self.stats.lookups.get() + 1);
        let upper_inside = typed.chars().skip(1).any(char::is_uppercase);
        let seq = self.seq;
        let mut scanned = 0u64;
        let mut best: Option<(Rank, String)> = None;
        let mut see = |k: &str, e: &Entry| {
            let klen = if k.is_ascii() { k.len() } else { k.chars().count() };
            // never a suggestion that adds nothing
            if klen <= tn {
                return;
            }
            let exact = [Some(&*e.form), e.alt.as_deref()].into_iter().flatten().find(|f| f.starts_with(typed));
            if upper_inside && exact.is_none() {
                return;
            }
            let chosen = exact.unwrap_or(&e.form);
            let tier = u8::from(e.user > 0 || e.last.saturating_add(RECENT) >= seq);
            let freq = e.n_form.saturating_add(e.n_alt);
            let rank = (u8::from(exact.is_some()), tier, freq, Reverse(klen), e.last);
            if best.as_ref().is_none_or(|(b, _)| rank > *b) {
                best = Some((rank, chosen.to_string()));
            }
        };
        let from = (Bound::Included(key.as_str()), Bound::Unbounded);
        let mut hot_n = 0usize;
        for k in self.hot.range::<str, _>(from).take_while(|k| k.starts_with(&key)).take(SCAN_CAP) {
            hot_n += 1;
            if let Some(e) = self.map.get(k) {
                see(k, e);
            }
        }
        scanned += hot_n as u64;
        for k in self.fresh.range::<str, _>(from).take_while(|k| k.starts_with(&key)).take(SCAN_CAP) {
            scanned += 1;
            if let Some(e) = self.map.get(k) {
                see(k, e);
            }
        }
        // the person's words were all seen above unless that scan was cut
        let seen_hot = hot_n < SCAN_CAP;
        for (k, e) in self.map.range::<str, _>(from).take_while(|(k, _)| k.starts_with(&key)).take(SCAN_CAP) {
            scanned += 1;
            if !(seen_hot && e.user > 0) {
                see(k, e);
            }
        }
        self.stats.lookups_scanned.set(self.stats.lookups_scanned.get() + scanned);
        let (_, chosen) = best?;
        Some(chosen.chars().skip(tn).collect())
    }
}

mod tokenize;
pub use tokenize::tokens;

#[cfg(test)]
mod tests;
