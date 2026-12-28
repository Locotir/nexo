//! The context policies: everything, compaction, and the curator.

use super::*;
use async_trait::async_trait;
use nexo_core::config::ContextConfig;
use nexo_core::message::{estimate_tokens, Message, Role};

/// Everything. `why`: the reason `auto` came to it (said once, then shown by `/context`).
#[derive(Default)]
pub struct Plain {
    pub why: Option<String>,
    told: bool,
}

impl Plain {
    pub fn because(why: String) -> Plain {
        tracing::warn!("context policy auto: {why}");
        Plain { why: Some(why), told: false }
    }
}

#[async_trait]
impl ContextPolicy for Plain {
    fn name(&self) -> &str {
        "plain"
    }

    async fn view(&mut self, _system_tokens: u64, history: &[Message]) -> anyhow::Result<View> {
        let note = match &self.why {
            Some(w) if !self.told => {
                self.told = true;
                Some(w.clone())
            }
            _ => None,
        };
        Ok(View {
            messages: history.to_vec(),
            tokens: estimate_tokens(history),
            note,
            memory: None,
            trailing_ephemeral: 0,
        })
    }

    fn reset(&mut self) {}

    fn detail(&self) -> Option<String> {
        self.why.clone()
    }
}

/// Everything, and the loop compacts the history when it passes `compact_at`.
pub struct Compact {
    pub compact_at: u64,
}

#[async_trait]
impl ContextPolicy for Compact {
    fn name(&self) -> &str {
        "compact"
    }

    async fn view(&mut self, _system_tokens: u64, history: &[Message]) -> anyhow::Result<View> {
        Ok(View {
            messages: history.to_vec(),
            tokens: estimate_tokens(history),
            note: None,
            memory: None,
            trailing_ephemeral: 0,
        })
    }

    fn reset(&mut self) {}

    fn compact_at(&self) -> Option<u64> {
        Some(self.compact_at)
    }
}

/// Each intermediate view walks its whole prefix, including messages already in a snapshot.
/// Limit those repeated visits; the final view always takes the whole history.
const REPLAY_WORK: usize = 32_768;

pub(super) fn replay_points(history: &[Message], covered: usize) -> Vec<usize> {
    let mut left = REPLAY_WORK;
    let mut points = Vec::new();
    for p in (covered.saturating_add(1)..history.len()).rev() {
        if history[p].role != Role::Assistant {
            continue;
        }
        let Some(rest) = left.checked_sub(p) else { break };
        left = rest;
        points.push(p);
    }
    points.reverse();
    points
}

/// Mutable curator engine state kept behind an `Arc<Mutex<_>>` so `BuiltIn::view` can move all
/// synchronous RACE curation, hashing, serialization and deserialization onto `spawn_blocking`
/// without blocking Tokio async worker threads (while remaining cancel-safe if the future drops).
#[derive(Clone)]
struct BuiltInInner {
    cur: nexo_race::Race,
    /// The settings it was built with, as `Race::new` took them.
    spec: String,
    seen: Vec<Message>,
    /// The same messages as the curator reads them, the first `light` of them without the data of their pictures.
    values: Vec<serde_json::Value>,
    light: usize,
    /// The version the caller said the next history has, and the one `seen` was taken at.
    hint: Option<u64>,
    seen_version: Option<u64>,
    /// A hash of each message of `values` (`nexo_race::snapshot::message_hash`), so that saving the state
    /// never goes over the history again.
    hashes: Vec<u64>,
    /// The views asked of the curator, and the messages its state covered when it was last saved.
    views: u64,
    saved_at: usize,
    /// A state saved with the session, for the first view of a resumed one (`ContextPolicy::restore`).
    pending: Option<Vec<u8>>,
    compact_pending: bool,
}

impl BuiltInInner {
    /// Keeps the data of the pictures in the values the curator still has to read it from: every message it takes in,
    /// and all of them when it does not trust that the first `verified` are the ones it covers and compares them again.
    fn settle_pictures(&mut self, verified: usize) {
        let light = if self.cur.is_masking() && verified == self.cur.covered() { verified } else { 0 };
        for i in light..self.light {
            pictures::put_back(&mut self.values[i], &self.seen[i]);
        }
        for i in self.light..light {
            pictures::take_out(&mut self.values[i], i);
        }
        self.light = light;
    }

    /// Takes in the next message. `v` is its value; its hash is of the whole of it.
    fn push(&mut self, m: Message, mut v: serde_json::Value) {
        self.hashes.push(nexo_race::snapshot::message_hash(&v));
        // a saved state may already cover it; without one the curator is about to read all of it. The previous engine
        // keeps its own copy of what it is given, so it is always given the whole of it
        if self.pending.is_some() && self.cur.is_masking() && self.light == self.seen.len() {
            pictures::take_out(&mut v, self.light);
            self.light += 1;
        }
        self.values.push(v);
        self.seen.push(m);
    }

    /// Keeps the first `len` messages.
    fn keep(&mut self, len: usize) {
        self.seen.truncate(len);
        self.values.truncate(len);
        self.hashes.truncate(len);
        self.light = self.light.min(len);
    }

    /// Restores the state saved with the session over `old`, when a compaction comes before the first view.
    fn restore_over(&mut self, old: &[Message]) -> serde_json::Result<()> {
        if self.pending.is_some() {
            self.values = old.iter().map(serde_json::to_value).collect::<Result<_, _>>()?;
            self.light = 0;
            self.hashes = self.values.iter().map(nexo_race::snapshot::message_hash).collect();
            self.take_saved();
        }
        Ok(())
    }

    /// The values of `old`, for a compaction that replaces its first `from`. The curator reads the words of those and
    /// compares only the first `compared` again, so the pictures of the others stay out.
    fn replaced(&self, old: &[Message], from: usize) -> serde_json::Result<Vec<serde_json::Value>> {
        let light = self.cur.compared()..from;
        let value = |(at, m): (usize, &Message)| {
            let mut v = serde_json::to_value(m)?;
            if light.contains(&at) {
                pictures::take_out(&mut v, at);
            }
            Ok::<_, serde_json::Error>(v)
        };
        old.iter().enumerate().map(value).collect()
    }

    // Only the masking engine evicts a contiguous prefix after the anchor. Unlike masked
    // outputs these messages cannot return on append. Never trust a rewritten prefix.
    fn meter_start(&self, verified: usize) -> usize {
        if verified <= 1 || !self.cur.is_masking() {
            return 0;
        }
        let (mut lo, mut hi) = (1, verified);
        while lo < hi {
            let mid = lo + (hi - lo) / 2;
            if matches!(self.cur.fate(mid, ""), Some((_, "evict"))) {
                lo = mid + 1;
            } else {
                hi = mid;
            }
        }
        lo
    }

    fn take_saved(&mut self) -> usize {
        let Some(bytes) = self.pending.take() else { return 0 };
        let t = std::time::Instant::now();
        match nexo_race::Race::restore(self.cur.spec(), &bytes, &self.values, &self.hashes) {
            Ok((cur, head)) => {
                // what the host said of this run went to the new curator before this view (tools, window, prices,
                // calls left, or nothing of them); the saved one has the last run's, so it takes this one's
                let fresh = std::mem::replace(&mut self.cur, cur);
                self.cur.take_host_settings(&fresh);
                self.views = head.views;
                self.saved_at = self.cur.covered();
                tracing::debug!(
                    "context: the saved curator covers {} of {} messages, read in {} ms",
                    head.covered,
                    self.values.len(),
                    t.elapsed().as_millis()
                );
                self.cur.covered()
            }
            Err(e) => {
                tracing::info!("context: the saved curator is not used ({e}); the history is replayed");
                0
            }
        }
    }
}

/// The context curator built into nexo, run in process. It keeps the history
/// it was last given, so each call converts only the messages that changed.
pub struct BuiltIn {
    inner: std::sync::Arc<std::sync::Mutex<BuiltInInner>>,
    /// Messages the last view put in and took out.
    pub(super) moved: (usize, usize),
    /// The settings asked for that it runs without, and whether the transcript was told.
    caveat: Option<String>,
    told: bool,
}

impl Clone for BuiltIn {
    fn clone(&self) -> Self {
        let copy = self.inner.lock().unwrap_or_else(|e| e.into_inner()).clone();
        Self {
            inner: std::sync::Arc::new(std::sync::Mutex::new(copy)),
            moved: self.moved,
            caveat: self.caveat.clone(),
            told: self.told,
        }
    }
}

impl BuiltIn {
    /// The curator with the settings of `spec` (`key=value;...`), or why they cannot run here.
    pub fn new(spec: &str) -> Result<BuiltIn, String> {
        let mut cur = nexo_race::Race::new(spec.trim())?;
        // The agent loop enforces its own fail-closed media admission (`window_fit`);
        // leave media blocks intact during RACE tight-window paging.
        cur.preserve_media(true);
        let inner = BuiltInInner {
            cur,
            spec: spec.trim().to_string(),
            seen: Vec::new(),
            values: Vec::new(),
            light: 0,
            hint: None,
            seen_version: None,
            hashes: Vec::new(),
            views: 0,
            saved_at: 0,
            pending: None,
            compact_pending: false,
        };
        Ok(BuiltIn {
            inner: std::sync::Arc::new(std::sync::Mutex::new(inner)),
            moved: (0, 0),
            caveat: None,
            told: false,
        })
    }

    /// The messages whose value still has the data of its pictures.
    #[cfg(test)]
    pub(super) fn whole_values(&self) -> usize {
        let g = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        g.values.len() - g.light
    }

    /// Prepare snapshot bytes for a prospective compaction without mutating the active policy.
    /// The caller must commit these bytes atomically with the replacement history, or discard them.
    pub(crate) fn prepare_compaction_snapshot(
        &self,
        old: &[Message],
        from: usize,
        replacement: &[Message],
    ) -> anyhow::Result<Vec<u8>> {
        let replacement_values: Vec<_> = replacement.iter().map(serde_json::to_value).collect::<Result<_, _>>()?;
        let g = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        let mut restored = None;
        if g.pending.is_some() {
            restored.insert(g.clone()).restore_over(old)?;
        }
        let g = restored.as_ref().unwrap_or(&g);
        let old_values = g.replaced(old, from)?;
        let prepared = g.cur.prepare_compaction(&old_values, from, &replacement_values).map_err(anyhow::Error::msg)?;
        let hashes: Vec<_> = replacement_values.iter().map(nexo_race::snapshot::message_hash).collect();
        let covered = prepared.covered();
        if covered > hashes.len() {
            anyhow::bail!("prepared curator covers more than the replacement history");
        }
        Ok(prepared.save(g.views, nexo_race::snapshot::history_hash(&hashes[..covered])).encode())
    }

    /// The curator with what of `spec` it can run: a `key=value` it cannot run alone is left out, the
    /// rest still applies, and the caveat says which and why. Only when the rest together cannot run
    /// either does it run on its defaults (and says so).
    pub fn lenient(spec: &str) -> BuiltIn {
        if let Ok(b) = BuiltIn::new(spec) {
            return b;
        }
        let mut kept = Vec::new();
        let mut dropped = Vec::new();
        for item in spec.split(';').map(str::trim).filter(|s| !s.is_empty()) {
            match nexo_race::Race::new(item) {
                Ok(_) => kept.push(item),
                Err(e) => dropped.push(format!("{item} ({e})")),
            }
        }
        let (mut b, dropped) = match BuiltIn::new(&kept.join(";")) {
            Ok(b) if !dropped.is_empty() => (b, dropped.join(", ")),
            // each setting runs alone but not together: the defaults, and the whole spec named
            other => {
                let why = other.err().unwrap_or_else(|| "its settings cannot run together".into());
                (BuiltIn::new("").expect("the defaults run"), format!("{} ({why})", spec.trim()))
            }
        };
        b.caveat = Some(format!("context: the curator runs without [context] curator_spec {dropped}"));
        b
    }
}

#[async_trait]
impl ContextPolicy for BuiltIn {
    fn name(&self) -> &str {
        "curator"
    }

    fn directives(&self, tools: &[&str]) -> Option<&'static str> {
        if !self.inner.lock().unwrap_or_else(|e| e.into_inner()).cur.directives() {
            return None;
        }
        Some(if tools.contains(&"note") { CURATOR_DIRECTIVES } else { CURATOR_DIRECTIVES_SAID })
    }

    fn history_version(&mut self, version: u64) {
        self.inner.lock().unwrap_or_else(|e| e.into_inner()).hint = Some(version);
    }

    fn race_events(&mut self) -> Vec<nexo_race::events::MaskEvent> {
        self.inner.lock().unwrap_or_else(|e| e.into_inner()).cur.take_events()
    }

    fn race_snapshot(&self) -> Vec<nexo_core::agent::RaceItem> {
        let g = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        g.cur
            .explore(&g.values)
            .into_iter()
            .map(|item| nexo_core::agent::RaceItem {
                id: item.id,
                kind: item.kind,
                stub: item.stub,
                in_view: item.in_view,
                related: item.related,
            })
            .collect()
    }

    fn recall(&self) -> bool {
        self.inner.lock().unwrap_or_else(|e| e.into_inner()).cur.recall()
    }

    fn tools(&mut self, names: &[String]) {
        self.inner.lock().unwrap_or_else(|e| e.into_inner()).cur.tools(names);
    }

    fn pin_tails(&mut self, on: bool) {
        self.inner.lock().unwrap_or_else(|e| e.into_inner()).cur.pin_tails(on);
    }

    fn host_tail(&mut self, tail: Option<String>) {
        self.inner.lock().unwrap_or_else(|e| e.into_inner()).cur.host_tail(tail);
    }

    fn window(&mut self, tokens: u64) {
        self.inner.lock().unwrap_or_else(|e| e.into_inner()).cur.window(tokens);
    }

    fn msg_overhead(&mut self, extra: Vec<u64>) {
        self.inner.lock().unwrap_or_else(|e| e.into_inner()).cur.msg_overhead(extra);
    }

    fn prices(&mut self, input: f64, cache_read: f64) {
        self.inner.lock().unwrap_or_else(|e| e.into_inner()).cur.prices(input, cache_read);
    }

    fn cache_pricing(&mut self, input: f64, cache_read: f64, cache_write: f64, long_above: Option<u64>) {
        self.inner.lock().unwrap_or_else(|e| e.into_inner()).cur.cache_pricing(
            input,
            cache_read,
            cache_write,
            long_above,
        );
    }

    fn cache_ttl(&mut self, secs: f64) {
        self.inner.lock().unwrap_or_else(|e| e.into_inner()).cur.cache_ttl(secs);
    }

    fn usage(&mut self, read: u64, input: u64) {
        self.inner.lock().unwrap_or_else(|e| e.into_inner()).cur.cached(read, input);
    }

    fn calls_left(&mut self, calls: Option<u64>) {
        self.inner.lock().unwrap_or_else(|e| e.into_inner()).cur.calls_left(calls);
    }

    fn fits_window(&self) -> bool {
        true
    }

    fn activity(&self) -> Option<(usize, usize)> {
        Some(self.moved)
    }

    fn caveat(&self) -> Option<String> {
        self.caveat.clone()
    }

    fn spec(&self) -> Option<String> {
        Some(self.inner.lock().unwrap_or_else(|e| e.into_inner()).spec.clone())
    }

    fn uses_values(&self) -> bool {
        true
    }

    fn fresh_tail<'a>(&self, history: &'a [Message]) -> &'a [Message] {
        let g = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        // The same version and no fewer messages: only appends happened, so what was seen still holds.
        let same = match (g.hint, g.seen_version) {
            (Some(v), Some(s)) if v == s && history.len() >= g.seen.len() => g.seen.len(),
            _ => g.seen.iter().zip(history).take_while(|(a, b)| a == b).count(),
        };
        &history[same..]
    }

    async fn view_with(
        &mut self,
        system_tokens: u64,
        history: &[Message],
        values: Vec<serde_json::Value>,
    ) -> anyhow::Result<View> {
        self.view_prepared(system_tokens, history, Some(values), None).await
    }

    async fn view(&mut self, system_tokens: u64, history: &[Message]) -> anyhow::Result<View> {
        self.view_prepared(system_tokens, history, None, None).await
    }

    async fn view_metered(&mut self, system_tokens: u64, history: &[Message], meter: Overhead) -> anyhow::Result<View> {
        self.view_prepared(system_tokens, history, None, Some(meter)).await
    }

    fn can_cut(&self) -> bool {
        self.inner.lock().unwrap_or_else(|e| e.into_inner()).cur.can_cut()
    }

    async fn force_trim(
        &mut self,
        history: &[Message],
        goal: nexo_race::TrimGoal,
    ) -> anyhow::Result<Option<nexo_race::TrimReport>> {
        let (same, tail) = {
            let g = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            let same = match (g.hint, g.seen_version) {
                (Some(v), Some(s)) if v == s && history.len() >= g.seen.len() => g.seen.len(),
                _ => g.seen.iter().zip(history).take_while(|(a, b)| a == b).count(),
            };
            (same, history[same..].to_vec())
        };
        let inner = std::sync::Arc::clone(&self.inner);
        tokio::task::spawn_blocking(move || {
            let mut guard = inner.lock().unwrap_or_else(|e| e.into_inner());
            let g = &mut *guard;
            let hint = g.hint.take();
            let prev_len = g.seen.len();
            let was_compacted = g.compact_pending;
            let replay = g.seen.is_empty() && !was_compacted;
            g.compact_pending = false;
            g.seen_version = None;
            if same < g.seen.len() {
                g.saved_at = 0;
            }
            g.keep(same);
            for m in tail {
                let v = serde_json::to_value(&m)?;
                g.push(m, v);
            }
            g.seen_version = hint;
            // as for a view: after appends alone, what the curator covers is not compared again
            let mut verified = if replay {
                g.take_saved()
            } else if !was_compacted && same == prev_len && prev_len == g.cur.covered() {
                prev_len
            } else {
                0
            };
            g.settle_pictures(verified);
            if replay {
                let now =
                    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0.0, |d| d.as_secs_f64());
                for p in replay_points(&g.seen, verified) {
                    if g.cur.view_with_prefix(0, &g.values[..p], verified, now).is_ok() {
                        verified = p;
                    }
                }
            }
            let report = g.cur.force_trim_with_prefix(&g.values, verified, goal);
            g.settle_pictures(g.seen.len());
            if report.is_some_and(|r| r.masked_outputs > 0 || r.hidden_messages > 0) {
                g.saved_at = 0;
            }
            Ok(report)
        })
        .await
        .map_err(|e| anyhow::anyhow!("context trim worker panicked: {e}"))?
    }

    fn pinned_ledger_block(&self, max_tokens: i64) -> Option<String> {
        self.inner.lock().unwrap_or_else(|e| e.into_inner()).cur.pinned_ledger_block(max_tokens)
    }

    fn reset(&mut self) {
        let mut g = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        g.cur.reset();
        g.keep(0);
        g.seen_version = None;
        g.hint = None;
        g.saved_at = 0;
        g.pending = None;
        g.compact_pending = false;
        self.moved = (0, 0);
    }

    fn save(&mut self) -> Option<super::SaveJob> {
        let mut g = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        let covered = g.cur.covered();
        if covered == 0 || covered == g.saved_at || covered > g.hashes.len() {
            return None;
        }
        g.saved_at = covered;
        let saved = g.cur.save(g.views, nexo_race::snapshot::history_hash(&g.hashes[..covered]));
        Some(Box::new(move || saved.encode()))
    }

    fn restore(&mut self, saved: Vec<u8>) {
        self.inner.lock().unwrap_or_else(|e| e.into_inner()).pending = Some(saved);
    }

    fn save_failed(&mut self) {
        self.inner.lock().unwrap_or_else(|e| e.into_inner()).saved_at = 0;
    }

    fn compacted(&mut self) {
        let mut g = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        g.saved_at = 0;
        g.cur.compacted();
        g.compact_pending = true;
    }

    fn prepare_compaction_snapshot(
        &self,
        old: &[Message],
        from: usize,
        replacement: &[Message],
    ) -> anyhow::Result<Option<Vec<u8>>> {
        BuiltIn::prepare_compaction_snapshot(self, old, from, replacement).map(Some)
    }

    fn accepts_snapshot(&self, bytes: &[u8], history: &[Message]) -> bool {
        let values: Vec<_> = match history.iter().map(serde_json::to_value).collect::<Result<_, _>>() {
            Ok(values) => values,
            Err(_) => return false,
        };
        let hashes: Vec<_> = values.iter().map(nexo_race::snapshot::message_hash).collect();
        let g = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        nexo_race::Race::restore(g.cur.spec(), bytes, &values, &hashes).is_ok()
    }

    fn compacted_prefix(&mut self, old_history: &[Message], from: usize, summary_len: usize) {
        let old_prefix = &old_history[..from.min(old_history.len())];
        let mut g = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        match g.restore_over(old_history).and_then(|()| g.replaced(old_prefix, from)) {
            Ok(values) => {
                g.cur.compacted_prefix(&values, summary_len);
                g.saved_at = 0;
                g.compact_pending = true;
            }
            Err(e) => {
                tracing::warn!("context: could not read compacted prefix: {e}");
                drop(g);
                self.reset();
            }
        }
    }
}

impl BuiltIn {
    async fn view_prepared(
        &mut self,
        system_tokens: u64,
        history: &[Message],
        prepared: Option<Vec<serde_json::Value>>,
        meter: Option<Overhead>,
    ) -> anyhow::Result<View> {
        let (same, tail) = {
            let g = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            let same = match (g.hint, g.seen_version) {
                (Some(v), Some(s)) if v == s && history.len() >= g.seen.len() => g.seen.len(),
                _ => g.seen.iter().zip(history).take_while(|(a, b)| a == b).count(),
            };
            (same, history[same..].to_vec())
        };
        let inner = std::sync::Arc::clone(&self.inner);
        let (moved, messages, tokens, memory, trailing_ephemeral) = tokio::task::spawn_blocking(move || {
            let mut guard = inner.lock().unwrap_or_else(|e| e.into_inner());
            let g = &mut *guard;
            let hint = g.hint.take();
            // the time the view is sent, which tells what the provider's cache still keeps
            let now =
                std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0.0, |d| d.as_secs_f64());
            let prev_len = g.seen.len();
            // A new curator replays a resumed session. A rewind is synchronized directly: replaying
            // intermediate prefixes could discard the explicitly compacted base before the final view.
            let was_compacted = g.compact_pending;
            let replay = g.seen.is_empty() && !was_compacted;
            g.compact_pending = false;
            g.seen_version = None;
            // A rewrite may cover the same number of messages as the last snapshot.
            // Length alone does not identify the state that was saved.
            if same < g.seen.len() {
                g.saved_at = 0;
            }
            g.keep(same);
            // `prepared` is that tail, serialized off the runtime. It must cover the tail exactly.
            let mut prepared = prepared.filter(|v| v.len() == tail.len()).into_iter().flatten();
            for m in tail {
                let v = match prepared.next() {
                    Some(v) => v,
                    None => serde_json::to_value(&m)?,
                };
                g.push(m, v);
            }
            g.seen_version = hint;
            // A matching snapshot supplies the prior cuts. Replay only replies after it.
            let mut verified = if replay {
                g.take_saved()
            } else if !was_compacted && same == prev_len && prev_len == g.cur.covered() {
                prev_len
            } else {
                0
            };
            if let Some(meter) = meter {
                let start = g.meter_start(verified);
                g.cur.msg_overhead(meter(&g.seen, start));
            }
            g.settle_pictures(verified);
            if replay {
                // Rebuild recent decisions one reply at a time. The older replies that do not fit
                // the work budget are ingested together, so the cuts can differ from an open session.
                let points = replay_points(&g.seen, verified);
                for p in points {
                    g.views += 1;
                    let BuiltInInner { cur, values, .. } = &mut *g;
                    if let Err(e) = cur.view_with_prefix(system_tokens, &values[..p], verified, now) {
                        anyhow::bail!("the built-in curator failed: {e}");
                    }
                    verified = p;
                }
            }
            g.views += 1;
            let r = {
                let BuiltInInner { cur, values, .. } = &mut *g;
                match cur.view_with_prefix(system_tokens, values, verified, now) {
                    Ok(r) => r,
                    Err(e) => anyhow::bail!("the built-in curator failed: {e}"),
                }
            };
            let given = pictures::given(&g.seen[g.light..]);
            g.settle_pictures(g.seen.len());
            let view = r.view.into_iter().map(|v| pictures::message(v, &g.seen, &given));
            let messages = view.collect::<anyhow::Result<Vec<Message>>>()?;
            let moved = (r.back, r.removed);
            let zone = |z: &nexo_race::Zone| nexo_core::ContextZone {
                label: z.label.to_string(),
                active: z.active,
                card: z.card,
            };
            let cell = |c: &nexo_race::Cell| MemoryCell {
                zone: u32::try_from(c.zone).unwrap_or(u32::MAX),
                tokens: u64::try_from(c.tokens).unwrap_or(0),
                state: c.state.as_str().to_string(),
            };
            let memory = Some(Memory {
                zones: r.memory.zones.iter().map(zone).collect(),
                cells: r.memory.cells.iter().map(cell).collect(),
                curated: curated_items(&r.curated),
                relation_quotes: r.relation_quotes,
                meter: meter_of(r.stats.iter().map(|(k, v)| (*k, *v))),
            });
            Ok::<_, anyhow::Error>((moved, messages, r.tokens.max(0) as u64, memory, r.tail_blocks))
        })
        .await
        .map_err(|e| anyhow::anyhow!("context curator worker failed: {e}"))??;
        self.moved = moved;
        let note = match &self.caveat {
            Some(c) if !self.told => {
                self.told = true;
                Some(c.clone())
            }
            _ => None,
        };
        Ok(View { messages, tokens, note, memory, trailing_ephemeral })
    }
}

/// The masking meter in `stats`; `None` while nothing is masked.
pub(super) fn meter_of<'a>(stats: impl IntoIterator<Item = (&'a str, i64)>) -> Option<nexo_core::CuratorMeter> {
    const KINDS: [&str; 5] = ["read", "write", "exec", "search", "other"];
    let mut m = nexo_core::CuratorMeter::default();
    for (key, n) in stats {
        let n = n.max(0) as u64;
        if key == "reread_masked" {
            m.reread = n;
        } else if let Some(i) = key.strip_prefix("masked_").and_then(|k| KINDS.iter().position(|x| *x == k)) {
            m.masked[i] = n;
        } else if let Some(i) = key.strip_prefix("recalled_").and_then(|k| KINDS.iter().position(|x| *x == k)) {
            m.recalled[i] = n;
        }
    }
    (m.masked.iter().sum::<u64>() > 0).then_some(m)
}

/// The curator's items for the interface.
pub(super) fn curated_items(items: &[nexo_race::Added]) -> Vec<nexo_core::CuratedItem> {
    use nexo_core::{CuratedKind, CuratedState};
    items
        .iter()
        .map(|a| nexo_core::CuratedItem {
            kind: match a.kind {
                nexo_race::AddedKind::Recalled => CuratedKind::Recalled,
                nexo_race::AddedKind::Start => CuratedKind::Start,
                nexo_race::AddedKind::Rule => CuratedKind::Rule,
                nexo_race::AddedKind::Thread => CuratedKind::Thread,
                nexo_race::AddedKind::Goal => CuratedKind::Goal,
                nexo_race::AddedKind::Memory => CuratedKind::Memory,
            },
            label: a.label.clone(),
            tokens: a.tokens.max(0) as u64,
            state: match a.state {
                nexo_race::AddedState::In => CuratedState::In,
                nexo_race::AddedState::Trimmed => CuratedState::Trimmed,
                nexo_race::AddedState::Out => CuratedState::Out,
            },
        })
        .collect()
}

/// `spec` with the working window of `[context] working_set` (`target/cap/hard`, in tokens) over its
/// `target`, `cap` and `hard`; `spec` as it is when `working_set` is empty.
pub fn working_set_spec(spec: &str, working_set: &str) -> Result<String, String> {
    let ws = working_set.trim();
    if ws.is_empty() {
        return Ok(spec.to_string());
    }
    let nums: Vec<u64> = ws.split('/').filter_map(|n| n.trim().replace('_', "").parse().ok()).collect();
    if nums.len() != 3 || ws.split('/').count() != 3 {
        return Err(format!(
            "context: [context] working_set {ws:?} is not target/cap/hard in tokens, e.g. 20000/40000/80000"
        ));
    }
    let given = format!("target={};cap={};hard={}", nums[0], nums[1], nums[2]);
    Ok(if spec.trim().is_empty() { given } else { format!("{};{given}", spec.trim()) })
}

/// The names a context policy is asked for by, in the order they are listed to the person.
pub const POLICY_NAMES: [&str; 5] = ["auto", "plain", "race", "curator", "compact"];

/// The engine selected by a context setting, independent of how the setting was supplied.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum PolicyKind {
    Race,
    Plain,
    Compact,
}

impl PolicyKind {
    pub fn parse(name: &str) -> Option<Self> {
        match name.trim().to_ascii_lowercase().as_str() {
            "" | "auto" | "race" | "curator" => Some(Self::Race),
            "plain" => Some(Self::Plain),
            "compact" => Some(Self::Compact),
            _ => None,
        }
    }
}

/// The policy `cfg.policy` names (`auto`, `plain`, `compact`, `race`, `curator`; anything else: plain).
/// `auto`, `race` and its old name `curator` are the built-in RACE engine.
pub fn from_config(cfg: &ContextConfig) -> Box<dyn ContextPolicy> {
    match PolicyKind::parse(&cfg.policy) {
        Some(PolicyKind::Compact) => Box::new(Compact { compact_at: cfg.compact_at }),
        Some(PolicyKind::Plain) => Box::new(Plain::default()),
        // a setting the curator cannot run leaves out that setting, never the curator
        Some(PolicyKind::Race) => match working_set_spec(&cfg.curator_spec, &cfg.working_set) {
            Ok(spec) => {
                if !cfg.working_set.trim().is_empty() && nexo_race::masking::uses_legacy_spec(&spec) {
                    tracing::info!(
                        "context: [context] working_set runs the previous curator engine, not the default one"
                    );
                }
                Box::new(BuiltIn::lenient(&spec))
            }
            Err(why) => {
                let mut b = BuiltIn::lenient(&cfg.curator_spec);
                b.caveat = Some(match b.caveat.take() {
                    Some(c) => format!("{c}; {why}"),
                    None => why,
                });
                Box::new(b)
            }
        },
        None => Box::new(Plain::because(format!(
            "context: plain, since [context] policy = {:?} is not one of {}",
            cfg.policy.trim(),
            POLICY_NAMES.join(", ")
        ))),
    }
}

#[cfg(test)]
mod meter_tests {
    use super::meter_of;

    #[test]
    fn the_meter_reads_the_curators_stats_by_kind_and_is_absent_before_a_mask() {
        assert_eq!(meter_of([("miss", 4), ("recalled_exec", 1)]), None);
        let m = meter_of([
            ("masked_read", 12),
            ("masked_exec", 18),
            ("recalled_exec", 2),
            ("reread_masked", 3),
            ("cal_calls", 9),
        ])
        .unwrap();
        assert_eq!((m.masked, m.recalled, m.reread), ([12, 0, 18, 0, 0], [0, 0, 2, 0, 0], 3));
    }
}
