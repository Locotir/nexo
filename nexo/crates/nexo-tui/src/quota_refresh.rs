//! When the subscription quota is read again, and what `/usage` says about how fresh it is.
//!
//! The reading itself is `nexo_providers::usage::fetch`; this module only decides *when* to ask (so
//! `/usage`, the end of a turn and a five-minute tick can all want a fresh figure without hammering the
//! provider) and keeps what the last attempt did, for one short line in the usage window.
//!
//! Rules: never twice within 30 s for the same provider, a request in flight blocks another, a 429
//! backs off (the server's `retry-after`, or 60 s doubling up to 30 min). A turn end asks only when the
//! last read is older than 60 s, the tick when it is older than 5 minutes, `/usage` always (inside the
//! 30 s floor). Nothing here reaches the model.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// Least time between two requests to one provider.
pub const MIN_GAP: Duration = Duration::from_secs(30);
/// A turn end reads again when the last read is older than this.
pub const AFTER_TURN: Duration = Duration::from_secs(60);
/// While a session is open the quota is read again at this pace.
pub const TICK: Duration = Duration::from_secs(300);
const BACKOFF_FIRST: Duration = Duration::from_secs(60);
const BACKOFF_MAX: Duration = Duration::from_secs(30 * 60);

/// Why a fresh reading is wanted.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Why {
    /// The person opened `/usage` or `/cost`.
    Manual,
    /// A turn ended.
    TurnEnd,
    /// The five-minute clock.
    Tick,
}

/// A request that failed.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Failure {
    pub message: String,
    pub rate_limited: bool,
    pub retry_after: Option<Duration>,
}

/// What a finished request hands back: whether a figure came, or why not.
pub type Outcome = Result<bool, Failure>;
/// Finished requests waiting for the app to take them: provider and outcome.
pub type Inbox = Arc<Mutex<Vec<(String, Outcome)>>>;

#[derive(Debug)]
pub struct Quota {
    /// Explicit or adopted providers before setup adds its unused presets. None: all were configured.
    pub(crate) configured: Option<std::collections::BTreeSet<String>>,
    /// Provider observations, copied only on a store notification (never by the renderer).
    pub readings: nexo_providers::usage::Readings,
    /// Offset on the reset date, not today's offset across a DST change.
    reset_offsets: std::collections::BTreeMap<i64, Option<time::UtcOffset>>,
    /// Minute last shown in the usage window, for reset and observation ages.
    pub(crate) shown_minute: Option<i64>,
    /// Set by `/usage` and the turn end; taken by the next sync.
    pub want: Option<Why>,
    /// A request is in flight.
    pub refreshing: bool,
    /// When a figure was last read (seconds since the epoch).
    pub read_at: Option<i64>,
    /// The last failure and when it happened (seconds since the epoch).
    pub error: Option<(String, i64)>,
    status_provider: String,
    last_try: HashMap<String, Instant>,
    hold: HashMap<String, (Instant, u32)>,
    last_ok: Instant,
    ticker: bool,
    inbox: Inbox,
}

impl Quota {
    /// `now` counts as the last good read: the run loop reads once at start by itself.
    pub fn new(now: Instant) -> Quota {
        Quota {
            configured: None,
            readings: Default::default(),
            reset_offsets: Default::default(),
            shown_minute: None,
            want: None,
            refreshing: false,
            read_at: None,
            error: None,
            status_provider: String::new(),
            last_try: HashMap::new(),
            hold: HashMap::new(),
            last_ok: now,
            ticker: false,
            inbox: Arc::default(),
        }
    }

    pub fn observe(&mut self) {
        let readings = nexo_providers::usage::snapshot();
        let mut offsets = std::collections::BTreeMap::new();
        for ts in readings.reset_times() {
            offsets.entry(ts).or_insert_with(|| {
                self.reset_offsets.get(&ts).copied().unwrap_or_else(|| {
                    let utc = time::OffsetDateTime::from_unix_timestamp(ts).ok()?;
                    time::UtcOffset::local_offset_at(utc).ok()
                })
            });
        }
        self.reset_offsets = offsets;
        self.readings = readings;
    }

    pub fn reset_offset(&self, ts: i64) -> Option<time::UtcOffset> {
        self.reset_offsets.get(&ts).copied().flatten()
    }

    pub fn inbox(&self) -> Inbox {
        self.inbox.clone()
    }

    /// True once: the caller starts the five-minute clock.
    pub fn take_ticker(&mut self) -> bool {
        !std::mem::replace(&mut self.ticker, true)
    }

    /// The reason to read now, if there is one: what was asked, else the tick.
    pub fn due_why(&mut self, now: Instant) -> Option<Why> {
        self.want.take().or_else(|| (now.saturating_duration_since(self.last_ok) >= TICK).then_some(Why::Tick))
    }

    /// Decides a request for `provider`; when it returns true the request is counted as started.
    pub fn begin(&mut self, now: Instant, provider: &str, why: Why) -> bool {
        if self.refreshing {
            return false;
        }
        if self.hold.get(provider).is_some_and(|(until, _)| now < *until) {
            return false;
        }
        if self.last_try.get(provider).is_some_and(|t| now.saturating_duration_since(*t) < MIN_GAP) {
            return false;
        }
        let age = now.saturating_duration_since(self.last_ok);
        let ok = match why {
            Why::Manual => true,
            Why::TurnEnd => age >= AFTER_TURN,
            Why::Tick => age >= TICK,
        };
        if ok {
            self.select_status(provider);
            self.last_try.insert(provider.to_string(), now);
            self.refreshing = true;
        }
        ok
    }

    /// Takes what a request came back with. `now_epoch` stamps the reading or the failure.
    pub fn finish(&mut self, now: Instant, now_epoch: i64, provider: &str, out: Outcome) {
        self.select_status(provider);
        self.refreshing = false;
        match out {
            Ok(got) => {
                self.last_ok = now;
                self.hold.remove(provider);
                self.error = None;
                if got {
                    self.read_at = Some(now_epoch);
                }
            }
            Err(f) => {
                if f.rate_limited {
                    let strikes = self.hold.get(provider).map_or(0, |h| h.1) + 1;
                    let own = BACKOFF_FIRST.saturating_mul(1 << (strikes - 1).min(10)).min(BACKOFF_MAX);
                    let wait = f.retry_after.map_or(own, |r| r.max(own.min(BACKOFF_FIRST))).min(BACKOFF_MAX);
                    self.hold.insert(provider.to_string(), (now + wait, strikes));
                }
                self.error = Some((f.message, now_epoch));
            }
        }
    }

    fn select_status(&mut self, provider: &str) {
        if self.status_provider != provider {
            self.status_provider = provider.into();
            self.read_at = None;
            self.error = None;
        }
    }

    pub fn status_for(&self, provider: &str, now: i64) -> Option<String> {
        (self.status_provider == provider).then(|| self.status_line(now)).flatten()
    }

    /// One short line for the usage window, or nothing before any attempt.
    pub fn status_line(&self, now_epoch: i64) -> Option<String> {
        let ago = |at: i64| {
            let s = (now_epoch - at).max(0);
            if s < 5 {
                "just now".to_string()
            } else {
                format!("{} ago", nexo_providers::usage::short_span(s))
            }
        };
        let read = self.read_at.map(|t| format!("read {}", ago(t)));
        if self.refreshing {
            return Some(match read {
                Some(r) => format!("refreshing… (last {r})"),
                None => "refreshing…".to_string(),
            });
        }
        match (&self.error, read) {
            (Some((e, _)), Some(r)) => Some(format!("{r} · refresh failed: {e}")),
            (Some((e, _)), None) => Some(format!("refresh failed: {e}")),
            (None, r) => r,
        }
    }
}

/// First line of an error text, cut to something that fits one row.
pub fn short_error(text: &str) -> String {
    let line = text.lines().next().unwrap_or("").trim();
    let mut s: String = line.chars().take(80).collect();
    if line.chars().count() > 80 {
        s.push('…');
    }
    s
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fail(rate: bool, retry: Option<u64>) -> Outcome {
        Err(Failure { message: "boom".into(), rate_limited: rate, retry_after: retry.map(Duration::from_secs) })
    }

    #[test]
    fn a_provider_is_not_asked_twice_within_thirty_seconds() {
        let t0 = Instant::now();
        let mut q = Quota::new(t0);
        assert!(q.begin(t0 + Duration::from_secs(1), "p", Why::Manual));
        q.finish(t0 + Duration::from_secs(2), 100, "p", Ok(true));
        assert!(!q.begin(t0 + Duration::from_secs(20), "p", Why::Manual));
        assert!(q.begin(t0 + Duration::from_secs(32), "p", Why::Manual));
        // another provider has its own floor
        q.finish(t0 + Duration::from_secs(33), 101, "p", Ok(true));
        assert!(q.begin(t0 + Duration::from_secs(34), "other", Why::Manual));
    }

    #[test]
    fn a_request_in_flight_blocks_another() {
        let t0 = Instant::now();
        let mut q = Quota::new(t0);
        assert!(q.begin(t0 + Duration::from_secs(100), "p", Why::Manual));
        assert!(q.refreshing);
        assert!(!q.begin(t0 + Duration::from_secs(200), "q", Why::Manual));
    }

    #[test]
    fn a_turn_end_reads_only_when_the_last_read_is_older_than_a_minute() {
        let t0 = Instant::now();
        let mut q = Quota::new(t0);
        assert!(!q.begin(t0 + Duration::from_secs(40), "p", Why::TurnEnd));
        assert!(q.begin(t0 + Duration::from_secs(61), "p", Why::TurnEnd));
    }

    #[test]
    fn the_tick_waits_five_minutes_from_the_last_good_read() {
        let t0 = Instant::now();
        let mut q = Quota::new(t0);
        assert_eq!(q.due_why(t0 + Duration::from_secs(299)), None);
        assert_eq!(q.due_why(t0 + Duration::from_secs(300)), Some(Why::Tick));
        q.want = Some(Why::Manual);
        assert_eq!(q.due_why(t0), Some(Why::Manual));
        assert_eq!(q.want, None);
    }

    #[test]
    fn a_429_backs_off_and_doubles() {
        let t0 = Instant::now();
        let mut q = Quota::new(t0);
        let mut t = t0 + Duration::from_secs(100);
        assert!(q.begin(t, "p", Why::Manual));
        q.finish(t, 1, "p", fail(true, None));
        assert!(!q.begin(t + Duration::from_secs(59), "p", Why::Manual));
        t += Duration::from_secs(61);
        assert!(q.begin(t, "p", Why::Manual));
        q.finish(t, 2, "p", fail(true, None));
        assert!(!q.begin(t + Duration::from_secs(119), "p", Why::Manual));
        assert!(q.begin(t + Duration::from_secs(121), "p", Why::Manual));
    }

    #[test]
    fn a_retry_after_longer_than_the_backoff_is_obeyed() {
        let t0 = Instant::now();
        let mut q = Quota::new(t0);
        let t = t0 + Duration::from_secs(100);
        assert!(q.begin(t, "p", Why::Manual));
        q.finish(t, 1, "p", fail(true, Some(600)));
        assert!(!q.begin(t + Duration::from_secs(599), "p", Why::Manual));
        assert!(q.begin(t + Duration::from_secs(601), "p", Why::Manual));
    }

    #[test]
    fn the_status_line_follows_the_state() {
        let t0 = Instant::now();
        let mut q = Quota::new(t0);
        assert_eq!(q.status_line(1000), None);
        q.begin(t0 + Duration::from_secs(100), "p", Why::Manual);
        assert_eq!(q.status_line(1000).unwrap(), "refreshing…");
        q.finish(t0, 1000, "p", Ok(true));
        assert_eq!(q.status_line(1002).unwrap(), "read just now");
        assert_eq!(q.status_line(1000 + 120).unwrap(), "read 2m ago");
        q.finish(t0, 1200, "p", fail(false, None));
        assert_eq!(q.status_line(1200).unwrap(), "read 3m ago · refresh failed: boom");
        q.refreshing = true;
        assert_eq!(q.status_line(1200).unwrap(), "refreshing… (last read 3m ago)");
    }

    #[test]
    fn errors_are_one_short_line() {
        assert_eq!(short_error("a\nb"), "a");
        assert!(short_error(&"x".repeat(200)).chars().count() <= 81);
    }
}
