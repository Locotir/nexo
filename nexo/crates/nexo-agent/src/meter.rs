//! What a request takes of the model's window, measured on the body that goes out (`nexo_providers::compiled`) rather
//! than estimated from the history it was built from. What a protocol leaves out of the body (reasoning it is not
//! sent, foreign thinking) is not there to count; what it adds (framing, tool schemas) is.
//!
//! Three things make the count:
//! - the provider's own counts. A response says how many input tokens its request took, and the request is kept as
//!   a chain of hashes of its conversation items: a later request that starts the same way takes that count exactly
//!   for what they share. In a run of tool rounds each request is the one before and a little more, so all of it but
//!   the newest round has been counted by the provider.
//! - a BPE count (o200k) of the rest, string by string as the body carries them, with images at a fixed size (their
//!   base64 is never tokenized). It follows the density of what is there (code, logs, hex, CJK), which a count of
//!   characters does not.
//! - a calibration of that BPE count against the provider's counts of what was new in each request: the factor they
//!   run at (`k_mean`) and an envelope above it (`k_upper`) that rises at once and falls slowly. A request is
//!   admitted at its upper count: the provider's counts where they reach, `k_upper` beyond them.

use std::collections::{HashMap, HashSet, VecDeque};
use std::hash::{DefaultHasher, Hash, Hasher};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock};

use nexo_core::message::{Message, Part};
use nexo_providers::compiled::Compiled;
use serde_json::Value;

#[cfg(test)]
mod tests;

/// The calibration before the provider has counted anything: o200k counts modern tokenizers' text within a few
/// percent, and some count up to about a third more.
const K_MEAN0: f64 = 1.0;
const K_UPPER0: f64 = 1.35;
/// The headroom of the upper envelope over the largest factor seen, and how fast it falls back.
const HEADROOM: f64 = 1.03;
const FALL: f64 = 0.05;
/// A request or a run of new items smaller than this in BPE tokens says little of the factor: mostly framing.
const MIN_SAMPLE: u64 = 400;
/// The range a factor is believed in. o200k is among the densest tokenizers in use: none counts text at half its BPE
/// tokens, and a count that low is a usage report that left something out (a cache, a part), not a tokenizer.
const K_MIN: f64 = 0.5;
const K_MAX: f64 = 4.0;
/// An image (or other media part) before the provider has counted one: about what most count at the sizes sent, and
/// a third more. The provider's counts of requests that brought new media replace both (`Meter::sample_media`).
const MEDIA_MEAN0: f64 = nexo_core::message::MEDIA_TOKENS as f64;
const MEDIA_UPPER0: f64 = MEDIA_MEAN0 * 4.0 / 3.0;
/// The range a media part's count is believed in.
const MEDIA_MIN: f64 = 16.0;
const MEDIA_MAX: f64 = 20_000.0;
/// Requests whose counts are kept, per model: enough for a long session's every view.
const ANCHORS: usize = 4096;
/// Strings whose BPE counts are kept before the cache starts over.
const LEAVES: usize = 400_000;
/// The longest piece tokenized at once: BPE merges in a long run of one kind of character take time that grows with
/// its square; cutting it costs at most a token a piece.
const PIECE: usize = 1024;
/// Tokens of framing each conversation item takes beyond its strings (role, separators), before calibration.
const ITEM_FRAMING: u64 = 3;

/// A count of a request: `best` is the likeliest, `upper` the one to admit it by.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(crate) struct Count {
    pub best: u64,
    pub upper: u64,
    /// Conversation items the provider has counted (the start this request shares with one it answered).
    pub counted: usize,
    /// Conversation items in the request.
    pub items: usize,
    /// The provider counted this very request.
    pub exact: bool,
}

/// What the provider counted for a request of `items` conversation items whose chain ends at the key it is kept by.
#[derive(Debug, Clone, Copy)]
struct Anchor {
    items: usize,
    fixed: u64,
    fixed_bpe: u64,
    total: u64,
}

/// A compiled request taken apart for counting.
struct Shape {
    /// Hash and BPE count of everything outside the conversation (system, tools, settings).
    fixed: u64,
    fixed_bpe: u64,
    fixed_media: u64,
    /// `chain[j]`: hash of the conversation's first `j + 1` items.
    chain: Vec<u64>,
    bpe: Vec<u64>,
    media: Vec<u64>,
}

/// The counts of one model: its calibration, the requests the provider counted, and the BPE counts of strings.
#[derive(Debug)]
pub(crate) struct Meter {
    k_mean: f64,
    k_upper: f64,
    samples: u32,
    media_mean: f64,
    media_upper: f64,
    media_samples: u32,
    anchors: HashMap<u64, Anchor>,
    order: VecDeque<u64>,
    leaves: HashMap<u64, u64>,
    /// Whether the endpoint counts a request before it is sent: `None` until it was asked once and answered.
    pub count_endpoint: Option<bool>,
}

impl Default for Meter {
    fn default() -> Self {
        Meter {
            k_mean: K_MEAN0,
            k_upper: K_UPPER0,
            samples: 0,
            media_mean: MEDIA_MEAN0,
            media_upper: MEDIA_UPPER0,
            media_samples: 0,
            anchors: HashMap::new(),
            order: VecDeque::new(),
            leaves: HashMap::new(),
            count_endpoint: None,
        }
    }
}

/// The meters of a session's models, shared by its turns and side calls.
#[derive(Debug, Clone, Default)]
pub(crate) struct Meters(Arc<Mutex<HashMap<String, Meter>>>);

impl Meters {
    /// Runs `f` with the meter of `model` at the endpoint `cfg` describes (its protocol and address: the same model
    /// behind another gateway may be counted otherwise). A meter starts from the calibration kept from earlier runs
    /// (`keep_calibration_in`), and what it learns is kept for the next.
    pub fn with<R>(&self, cfg: &nexo_core::ProviderConfig, model: &str, f: impl FnOnce(&mut Meter) -> R) -> R {
        let key = format!("{}\u{1f}{}\u{1f}{model}", cfg.protocol, cfg.base_url);
        let mut all = self.0.lock().unwrap_or_else(|e| e.into_inner());
        let meter = all.entry(key.clone()).or_insert_with(|| {
            let mut m = Meter::default();
            if let Some(c) = STORE.get().and_then(|p| stored(p, &key)) {
                c.apply(&mut m);
            }
            m
        });
        let before = (meter.samples, meter.media_samples);
        let r = f(meter);
        if (meter.samples, meter.media_samples) != before {
            if let Some(p) = STORE.get() {
                store(p, &key, Calibration::of(meter));
            }
        }
        r
    }
}

/// The file the calibrations of every endpoint and model are kept in between runs. Unset (tests, tools), they live
/// as long as the process.
static STORE: OnceLock<PathBuf> = OnceLock::new();

/// Keeps the calibrations in `path` from now on: a model's tokenizer is the same from one session to the next, so a
/// resumed session is counted as the last one was, before the provider has counted anything of it.
pub fn keep_calibration_in(path: PathBuf) {
    let _ = STORE.set(path);
}

/// What a meter learned that holds beyond one session: its factors. Its anchors are of one conversation.
#[derive(Debug, Clone, Copy, PartialEq, serde::Serialize, serde::Deserialize)]
struct Calibration {
    k_mean: f64,
    k_upper: f64,
    samples: u32,
    media_mean: f64,
    media_upper: f64,
    media_samples: u32,
}

impl Calibration {
    fn of(m: &Meter) -> Self {
        Calibration {
            k_mean: m.k_mean,
            k_upper: m.k_upper,
            samples: m.samples,
            media_mean: m.media_mean,
            media_upper: m.media_upper,
            media_samples: m.media_samples,
        }
    }

    /// Takes the factors into `m`, each within the range a factor is believed in.
    fn apply(self, m: &mut Meter) {
        if self.samples > 0 && self.k_mean.is_finite() && self.k_upper.is_finite() {
            m.k_mean = self.k_mean.clamp(K_MIN, K_MAX);
            m.k_upper = self.k_upper.clamp(m.k_mean, K_MAX * HEADROOM);
            m.samples = self.samples;
        }
        if self.media_samples > 0 && self.media_mean.is_finite() && self.media_upper.is_finite() {
            m.media_mean = self.media_mean.clamp(MEDIA_MIN, MEDIA_MAX);
            m.media_upper = self.media_upper.clamp(m.media_mean, MEDIA_MAX * HEADROOM);
            m.media_samples = self.media_samples;
        }
    }
}

fn stored_all(path: &Path) -> HashMap<String, Calibration> {
    std::fs::read(path).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default()
}

fn stored(path: &Path, key: &str) -> Option<Calibration> {
    stored_all(path).get(key).copied()
}

/// Writes `c` as the calibration of `key`, keeping the others the file holds (another run's included). A file that
/// cannot be written leaves the calibration in memory only.
fn store(path: &Path, key: &str, c: Calibration) {
    let mut all = stored_all(path);
    all.insert(key.to_string(), c);
    let Ok(bytes) = serde_json::to_vec_pretty(&all) else { return };
    let tmp = path.with_extension(format!("tmp{}", std::process::id()));
    if std::fs::write(&tmp, bytes).is_ok() && std::fs::rename(&tmp, path).is_err() {
        let _ = std::fs::remove_file(&tmp);
    }
}

/// The count of `req` as `cfg` sends it with nothing learned: its strings in o200k BPE tokens, media at their
/// usual size. What a request is checked against where no provider has counted anything (tests, tools).
#[doc(hidden)]
pub fn measure(cfg: &nexo_core::ProviderConfig, req: &nexo_core::ModelRequest) -> u64 {
    Meter::default().count(&nexo_providers::compiled::compile(cfg, req)).best
}

/// The hash the empty conversation's chain starts from.
const CHAIN0: u64 = 0x6e65_786f_6d65_7472;

fn hash_str(s: &str) -> u64 {
    let mut h = DefaultHasher::new();
    s.hash(&mut h);
    h.finish()
}

/// Whether an object is a media part: an image, document, audio or file block, inline data with a mime type, or a
/// file named by its address (Gemini's `fileData`).
fn is_media(o: &serde_json::Map<String, Value>) -> bool {
    let typed = o.get("type").and_then(Value::as_str).is_some_and(|t| {
        matches!(
            t,
            "image" | "image_url" | "input_image" | "document" | "input_file" | "file" | "input_audio" | "audio"
        )
    });
    typed
        || (["mimeType", "mime_type", "media_type"].iter().any(|k| o.contains_key(*k)) && o.contains_key("data"))
        || ["fileUri", "file_uri"].iter().any(|k| o.contains_key(*k))
}

/// A string that is media in itself: a data URL.
fn is_data_url(s: &str) -> bool {
    s.starts_with("data:") && s[..s.len().min(200)].contains(";base64,")
}

impl Meter {
    /// BPE tokens of `s`, from the cache when it was counted before.
    fn bpe(&mut self, s: &str) -> u64 {
        if s.is_empty() {
            return 0;
        }
        let key = hash_str(s);
        if let Some(n) = self.leaves.get(&key) {
            return *n;
        }
        let n = bpe_count(s);
        if self.leaves.len() >= LEAVES {
            self.leaves.clear();
        }
        self.leaves.insert(key, n);
        n
    }

    /// Feeds `v` into `h` and counts its strings (`bpe`) and media parts (`media`). Cache markers are left out:
    /// they move from one request to the next and are not tokens.
    fn walk(&mut self, v: &Value, h: &mut DefaultHasher, bpe: &mut u64, media: &mut u64) {
        match v {
            Value::String(s) if is_data_url(s) => {
                s.hash(h);
                *media += 1;
            }
            Value::String(s) => {
                s.hash(h);
                *bpe += self.bpe(s);
            }
            Value::Array(a) => {
                0xa5u8.hash(h);
                for x in a {
                    self.walk(x, h, bpe, media);
                }
            }
            Value::Object(o) if is_media(o) => {
                // its data is hashed (another picture is another request) but never tokenized
                serde_json::to_string(o).unwrap_or_default().hash(h);
                *media += 1;
            }
            Value::Object(o) => {
                0x5au8.hash(h);
                for (k, x) in o {
                    if k == "cache_control" {
                        continue;
                    }
                    k.hash(h);
                    *bpe += 1;
                    self.walk(x, h, bpe, media);
                }
            }
            // numbers and switches (the reply's room, a temperature) change from request to request and are not
            // part of the prompt
            _ => {}
        }
    }

    fn shape(&mut self, c: &Compiled) -> Shape {
        let items = c.turns();
        let mut h = DefaultHasher::new();
        let (mut fixed_bpe, mut fixed_media) = (0, 0);
        // everything but the conversation, which every protocol keeps at the top of its body
        match (&c.body, c.turns.and_then(|p| p.strip_prefix('/'))) {
            (Value::Object(o), Some(turns)) => {
                for (k, x) in o {
                    if k == turns || k == "cache_control" {
                        continue;
                    }
                    k.hash(&mut h);
                    fixed_bpe += 1;
                    self.walk(x, &mut h, &mut fixed_bpe, &mut fixed_media);
                }
            }
            _ => self.walk(&c.body, &mut h, &mut fixed_bpe, &mut fixed_media),
        }
        let fixed = h.finish();
        let mut chain = Vec::with_capacity(items.len());
        let mut bpe = Vec::with_capacity(items.len());
        let mut media = Vec::with_capacity(items.len());
        let mut prev = CHAIN0;
        for item in items {
            let mut h = DefaultHasher::new();
            prev.hash(&mut h);
            let (mut b, mut m) = (ITEM_FRAMING, 0);
            self.walk(item, &mut h, &mut b, &mut m);
            prev = h.finish();
            chain.push(prev);
            bpe.push(b);
            media.push(m);
        }
        Shape { fixed, fixed_bpe, fixed_media, chain, bpe, media }
    }

    /// The longest start of `s` the provider counted, as (items, anchor). The full request is skipped when `shorter`.
    fn anchor(&self, s: &Shape, shorter: bool) -> Option<(usize, Anchor)> {
        let top = if shorter { s.chain.len().saturating_sub(1) } else { s.chain.len() };
        (0..=top).rev().find_map(|j| {
            let key = if j == 0 { CHAIN0 } else { s.chain[j - 1] };
            self.anchors.get(&key).filter(|a| a.items == j).map(|a| (j, *a))
        })
    }

    /// The count of the request `c`.
    pub fn count(&mut self, c: &Compiled) -> Count {
        let s = self.shape(c);
        let items = s.chain.len();
        let rest = |from: usize| -> (u64, u64) { (s.bpe[from..].iter().sum(), s.media[from..].iter().sum()) };
        let (km, ku) = (self.k_mean, self.k_upper);
        let scale = |n: u64, k: f64| (n as f64 * k).ceil() as u64;
        let (mm, mu) = (self.media_mean, self.media_upper);
        match self.anchor(&s, false) {
            Some((j, a)) => {
                let (bpe, media) = rest(j);
                // the settings outside the conversation changed (a skill loaded its tools, the system prompt grew):
                // what they gained is counted as new, what they lost is taken off at the lower factor
                let (fixed_best, fixed_upper) = if a.fixed == s.fixed {
                    (0i64, 0i64)
                } else {
                    let d = s.fixed_bpe as i64 - a.fixed_bpe as i64;
                    if d >= 0 {
                        (scale(d as u64, km) as i64, scale(d as u64, ku) as i64)
                    } else {
                        let off = scale(d.unsigned_abs(), km * 0.9) as i64;
                        (-off, -off)
                    }
                };
                let best = (a.total as i64 + fixed_best).max(0) as u64 + scale(bpe, km) + scale(media, mm);
                let upper = (a.total as i64 + fixed_upper).max(0) as u64 + scale(bpe, ku) + scale(media, mu);
                Count { best, upper, counted: j, items, exact: j == items && a.fixed == s.fixed }
            }
            None => {
                let (bpe, media) = rest(0);
                let (bpe, media) = (bpe + s.fixed_bpe, media + s.fixed_media);
                Count {
                    best: scale(bpe, km) + scale(media, mm),
                    upper: scale(bpe, ku) + scale(media, mu),
                    counted: 0,
                    items,
                    exact: false,
                }
            }
        }
    }

    /// The provider counted `total` input tokens for the request `c`: kept as an anchor for the requests that start
    /// the same way, and, for what was new since the last request it counted, a sample of the calibration.
    pub fn learn(&mut self, c: &Compiled, total: u64) {
        if total == 0 {
            return;
        }
        let s = self.shape(c);
        // a count outside what the body can take, its text at the lowest and the highest factor and its media at
        // the most one is counted at, is a usage report of something else (a cache left out, a sum of calls)
        let text = s.fixed_bpe + s.bpe.iter().sum::<u64>();
        let media = s.fixed_media + s.media.iter().sum::<u64>();
        let most = text as f64 * K_MAX + media as f64 * MEDIA_MAX + (ITEM_FRAMING * s.chain.len() as u64) as f64;
        if (total as f64) < text as f64 * K_MIN || total as f64 > most {
            return;
        }
        let items = s.chain.len();
        // what was new since the start the provider counted, and what it took
        let new = match self.anchor(&s, true) {
            Some((j, a)) if a.fixed == s.fixed && total > a.total => {
                Some((s.bpe[j..].iter().sum::<u64>(), s.media[j..].iter().sum::<u64>(), total - a.total))
            }
            Some(_) => None,
            None => Some((s.fixed_bpe + s.bpe.iter().sum::<u64>(), s.fixed_media + s.media.iter().sum::<u64>(), total)),
        };
        match new {
            Some((bpe, 0, took)) if bpe >= MIN_SAMPLE => self.sample(took as f64 / bpe as f64),
            // new media: what the text took at the factor known, the rest is the media's
            Some((bpe, media, took)) if media > 0 => {
                let text = bpe as f64 * self.k_mean;
                if took as f64 > text {
                    self.sample_media((took as f64 - text) / media as f64);
                }
            }
            _ => {}
        }
        let key = s.chain.last().copied().unwrap_or(CHAIN0);
        if self.anchors.insert(key, Anchor { items, fixed: s.fixed, fixed_bpe: s.fixed_bpe, total }).is_none() {
            self.order.push_back(key);
            while self.order.len() > ANCHORS {
                if let Some(old) = self.order.pop_front() {
                    self.anchors.remove(&old);
                }
            }
        }
    }

    /// The provider refused `c` as too long without counting it: its count is at least `floor`. Where the meter
    /// counts it for less, the factor of what the provider has not counted rises to make up the difference.
    pub fn at_least(&mut self, c: &Compiled, floor: u64) {
        let s = self.shape(c);
        let (base, bpe, media) = match self.anchor(&s, false) {
            Some((j, a)) if a.fixed == s.fixed => {
                (a.total, s.bpe[j..].iter().sum::<u64>(), s.media[j..].iter().sum::<u64>())
            }
            _ => (0, s.fixed_bpe + s.bpe.iter().sum::<u64>(), s.fixed_media + s.media.iter().sum::<u64>()),
        };
        let fixed = base as f64 + media as f64 * self.media_upper;
        if bpe == 0 || fixed + bpe as f64 * self.k_upper >= floor as f64 {
            return;
        }
        let k = ((floor as f64 - fixed) / bpe as f64).clamp(K_MIN, K_MAX);
        self.k_mean = self.k_mean.max(k / HEADROOM);
        self.k_upper = self.k_upper.max(k);
    }

    /// One more factor of provider tokens to BPE tokens: the mean follows it, the envelope jumps to it at once
    /// when it is above and falls back slowly when it is below.
    fn sample(&mut self, r: f64) {
        let r = r.clamp(K_MIN, K_MAX);
        let top = r * HEADROOM;
        if self.samples == 0 {
            self.k_mean = r;
            self.k_upper = top;
        } else {
            self.k_mean = 0.8 * self.k_mean + 0.2 * r;
            self.k_upper = if top > self.k_upper { top } else { (1.0 - FALL) * self.k_upper + FALL * top };
        }
        self.k_upper = self.k_upper.max(self.k_mean * HEADROOM);
        self.samples += 1;
    }

    /// One more count of a media part in provider tokens: followed as the factor is.
    fn sample_media(&mut self, t: f64) {
        let t = t.clamp(MEDIA_MIN, MEDIA_MAX);
        let top = t * HEADROOM;
        if self.media_samples == 0 {
            self.media_mean = t;
            self.media_upper = top;
        } else {
            self.media_mean = 0.8 * self.media_mean + 0.2 * t;
            self.media_upper = if top > self.media_upper { top } else { (1.0 - FALL) * self.media_upper + FALL * top };
        }
        self.media_upper = self.media_upper.max(self.media_mean * HEADROOM);
        self.media_samples += 1;
    }

    /// Provider tokens of `text` at the mean factor: a part of a request for the person, not an admission.
    pub fn tokens(&mut self, text: &str) -> u64 {
        (self.bpe(text) as f64 * self.k_mean).ceil() as u64
    }

    /// Provider tokens (at the mean factor) of what `m` sends whatever the protocol: its text, tool calls and tool
    /// results, images at their usual size. Its reasoning is [`Self::sent_reasoning`]'s.
    pub fn message_tokens(&mut self, m: &Message) -> u64 {
        let (text, media) = self.visible(&m.content);
        ((text + ITEM_FRAMING) as f64 * self.k_mean + media as f64 * self.media_mean).ceil() as u64
    }

    fn visible(&mut self, parts: &[Part]) -> (u64, u64) {
        let (mut text, mut media) = (0, 0);
        for p in parts {
            match p {
                Part::Text { text: t } => text += self.bpe(t),
                Part::ToolCall { name, args, .. } => {
                    text += self.bpe(name) + self.bpe(&args.to_string()) + ITEM_FRAMING
                }
                Part::ToolResult { content, .. } => {
                    let (t, m) = self.visible(content);
                    text += t + ITEM_FRAMING;
                    media += m;
                }
                Part::Image { .. } => media += 1,
                Part::Reasoning { .. } | Part::RedactedReasoning { .. } => {}
            }
        }
        (text, media)
    }

    /// Provider tokens (at the mean factor) of the reasoning of each of `messages` that `c`, the request they were
    /// compiled into, carries: its text, signature, encrypted or withheld data, wherever the protocol puts them.
    /// What the body does not carry (reasoning the protocol drops) is not counted: no rule of any protocol is
    /// assumed, the body is looked at.
    pub fn sent_reasoning(&mut self, c: &Compiled, messages: &[Message]) -> Vec<u64> {
        let mut sent = HashSet::new();
        strings(&c.body, &mut |s| {
            sent.insert(hash_str(s));
        });
        let k = self.k_mean;
        messages
            .iter()
            .map(|m| {
                if !has_reasoning(&m.content) {
                    return 0;
                }
                // a protocol may send a message's reasoning texts joined in one field
                let joined = sent.contains(&hash_str(&m.reasoning()));
                let n = self.reasoning_in(&m.content, &sent, joined);
                (n as f64 * k).ceil() as u64
            })
            .collect()
    }

    fn reasoning_in(&mut self, parts: &[Part], sent: &HashSet<u64>, joined: bool) -> u64 {
        let mut n = 0;
        for p in parts {
            match p {
                Part::Reasoning { text, signature, encrypted, .. } => {
                    if joined || sent.contains(&hash_str(text)) {
                        n += self.bpe(text);
                    }
                    for s in [signature, encrypted].into_iter().flatten() {
                        if sent.contains(&hash_str(s)) {
                            n += self.bpe(s);
                        }
                    }
                }
                Part::RedactedReasoning { data, .. } if sent.contains(&hash_str(data)) => n += self.bpe(data),
                Part::ToolResult { content, .. } => n += self.reasoning_in(content, sent, false),
                _ => {}
            }
        }
        n
    }
}

fn has_reasoning(parts: &[Part]) -> bool {
    parts.iter().any(|p| match p {
        Part::Reasoning { .. } | Part::RedactedReasoning { .. } => true,
        Part::ToolResult { content, .. } => has_reasoning(content),
        _ => false,
    })
}

/// Calls `f` with every string in `v`.
fn strings(v: &Value, f: &mut impl FnMut(&str)) {
    match v {
        Value::String(s) => f(s),
        Value::Array(a) => a.iter().for_each(|x| strings(x, f)),
        Value::Object(o) => o.values().for_each(|x| strings(x, f)),
        _ => {}
    }
}

/// The o200k BPE count of `s`, in pieces of at most [`PIECE`] bytes cut at character boundaries.
fn bpe_count(s: &str) -> u64 {
    let bpe = tiktoken_rs::o200k_base_singleton();
    let mut n = 0u64;
    let mut rest = s;
    while !rest.is_empty() {
        let mut cut = rest.len().min(PIECE);
        while !rest.is_char_boundary(cut) {
            cut -= 1;
        }
        let (piece, tail) = rest.split_at(cut);
        n += bpe.encode_ordinary(piece).len() as u64;
        rest = tail;
    }
    n
}
