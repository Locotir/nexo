//! Prompt-cache breaks: when a model request rebuilt most of what the previous one had cached, the status bar
//! plays a short animation and `/context` says why. Nothing here reaches the model.

use super::*;
use crate::render::blocks::fmt_k;
use ratatui::style::{Color, Modifier, Style};

/// How long a cache entry lives; a rebuild after this long is an expiry, not a break.
pub const CACHE_TTL_SECS: u64 = 300;
/// A break needs less than `1 / REUSE_DEN` of the previous cacheable prompt reused ...
pub const REUSE_DEN: u64 = 2;
/// ... and at least this many tokens lost.
pub const MIN_LOST: u64 = 4_000;
/// The animation: the sweep fills in `SWEEP_MS`, the label stays until `ANIM_MS`.
pub const SWEEP_MS: u64 = 700;
pub const ANIM_MS: u64 = 1_800;
/// Breaks `/context` remembers.
pub const KEEP: usize = 4;
/// Rebuilt tokens from which the animation is strong / strongest.
pub const STRONG: u64 = 16_000;
pub const STRONGEST: u64 = 64_000;

/// What nexo knows about why the cache let go.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CacheCause {
    /// prompt.md, AGENTS.md, skills or rules changed.
    Prompt,
    /// The tool list changed (an MCP server came or went).
    Tools,
    /// Another provider or model took over.
    Model,
    /// The curator, RACE or a compaction rewrote the history.
    History,
    Rewind,
    /// The entry outlived its time to live.
    Expiry,
    Unknown,
}

impl CacheCause {
    pub fn word(self) -> &'static str {
        match self {
            Self::Prompt => "prompt",
            Self::Tools => "tools",
            Self::Model => "model",
            Self::History => "history",
            Self::Rewind => "rewind",
            Self::Expiry => "expired",
            Self::Unknown => "unknown",
        }
    }
}

/// One break: when, why, how much was rebuilt and how much was kept.
#[derive(Clone, Debug)]
pub struct CacheBreak {
    pub at: Instant,
    pub cause: CacheCause,
    pub rebuilt: u64,
    pub kept: u64,
    pub cost: Option<f64>,
}

impl CacheBreak {
    pub fn expiry(&self) -> bool {
        self.cause == CacheCause::Expiry
    }

    /// 0 calm (expiry), 1 light, 2 strong, 3 strongest.
    pub fn strength(&self) -> u8 {
        match self.rebuilt {
            _ if self.expiry() => 0,
            n if n >= STRONGEST => 3,
            n if n >= STRONG => 2,
            _ => 1,
        }
    }

    /// `cache rebuilt 38k · prompt`
    pub fn label(&self) -> String {
        let k = fmt_k(self.rebuilt).replace(".0k", "k");
        if self.expiry() {
            format!("cache expired · {k} rebuilt")
        } else {
            format!("cache rebuilt {k} · {}", self.cause.word())
        }
    }
}

/// What the watch keeps between requests.
#[derive(Default)]
pub struct CacheWatch {
    /// Previous request: (provider/model, input, had cached tokens, when).
    prev: Option<(String, u64, bool, Instant)>,
    /// What the events since then say changed.
    pending: Option<CacheCause>,
    pub breaks: Vec<CacheBreak>,
    /// Hit rate of the last request, in percent; None until a request reported its input.
    pub last_rate: Option<u64>,
    /// Whether any request so far was served from the cache.
    pub any_cached: bool,
}

/// The rule: `Some((kept, rebuilt))` when less than half of the previous cacheable prompt was reused and at
/// least `MIN_LOST` tokens were lost.
pub fn judge(prev_input: u64, input: u64, cached: u64) -> Option<(u64, u64)> {
    let cacheable = prev_input.min(input);
    let kept = cached.min(cacheable);
    let lost = cacheable - kept;
    (kept * REUSE_DEN < cacheable && lost >= MIN_LOST).then_some((kept, lost))
}

impl CacheWatch {
    /// A cause the events report; the next request takes it (the first one set wins over `Unknown` only).
    pub fn note(&mut self, cause: CacheCause) {
        self.pending = Some(cause);
    }

    /// Takes one request's usage; the break it makes, if any.
    pub fn record(&mut self, key: &str, input: u64, cached: u64, now: Instant) -> Option<CacheBreak> {
        let cached = cached.min(input);
        self.last_rate = Some(cached * 100 / input.max(1));
        self.any_cached |= cached > 0;
        let prev = self.prev.replace((key.to_string(), input, cached > 0, now));
        let cause = self.pending.take();
        let (pkey, pinput, pcached, at) = prev?;
        if !pcached {
            return None;
        }
        let elapsed = now.saturating_duration_since(at).as_secs();
        let (kept, rebuilt) = judge(pinput, input, cached)?;
        let cause = if pkey != key {
            CacheCause::Model
        } else if elapsed > CACHE_TTL_SECS {
            CacheCause::Expiry
        } else {
            cause.unwrap_or(CacheCause::Unknown)
        };
        let b = CacheBreak { at: now, cause, rebuilt, kept, cost: None };
        self.breaks.push(b.clone());
        if self.breaks.len() > KEEP {
            self.breaks.remove(0);
        }
        Some(b)
    }

    /// Forget the previous request (a new session).
    pub fn reset(&mut self) {
        *self = Self::default();
    }

    /// The break still playing at `now`.
    pub fn playing(&self, now: Instant) -> Option<(&CacheBreak, u64)> {
        let b = self.breaks.last()?;
        let ms = now.saturating_duration_since(b.at).as_millis() as u64;
        (ms < ANIM_MS && now >= b.at).then_some((b, ms))
    }
}

/// Cells of the sweep.
pub const CELLS: usize = 8;

/// Cells of the sweep filled at `ms`, eased out (fast start, soft landing): whole cells and whether a partial
/// one leads.
fn eased(ms: u64, cells: usize) -> (usize, bool) {
    let t = (ms.min(SWEEP_MS) as f32 / SWEEP_MS as f32).clamp(0.0, 1.0);
    let fill = crate::fx::spring::ease_out_cubic(t) * cells as f32;
    let whole = (fill.floor() as usize).min(cells);
    (whole, ms < SWEEP_MS && whole < cells && fill.fract() > 0.0)
}

/// One cell of the sweep at `ms`: its glyph and colour. Empty `░` in `dim2`; the leading partial cell `▌` in
/// `strong`; filled `█` that cools `warn2` -> `warn` -> `dim` over the time after the sweep.
pub fn cell_style(ms: u64, i: usize, cells: usize, th: &Theme) -> (char, Color) {
    let (whole, head) = eased(ms, cells);
    if i == whole && head {
        return ('▌', th.strong);
    }
    if i >= whole {
        return ('░', th.dim2);
    }
    let cool = ms.saturating_sub(SWEEP_MS) as f32 / (ANIM_MS - SWEEP_MS) as f32;
    (
        '█',
        if cool < 0.5 {
            th.warn2
        } else if cool < 0.85 {
            th.warn
        } else {
            th.dim
        },
    )
}

/// The sweep as coloured spans, one per cell run. A weak break (`strength() == 0`) uses half the cells and no
/// `strong` head. Empty without motion.
pub fn bar_spans(b: &CacheBreak, ms: u64, motion: bool, th: &Theme) -> Vec<Span<'static>> {
    if !motion {
        return Vec::new();
    }
    let cells = if b.strength() == 0 { CELLS / 2 } else { CELLS };
    (0..cells)
        .map(|i| {
            let (g, c) = cell_style(ms, i, cells, th);
            let c = if g == '▌' && b.strength() == 0 { th.warn2 } else { c };
            let st = Style::default().fg(c);
            Span::styled(g.to_string(), if g == '▌' { st.add_modifier(Modifier::BOLD) } else { st })
        })
        .collect()
}

/// Whether the break needs 60 fps frames (the sweep); after it the beat is enough until `ANIM_MS`.
pub fn sweeping(ms: u64) -> bool {
    ms < SWEEP_MS
}

/// The status bar's text for a break `ms` after it happened: a sweep of blocks filling left to right (eased,
/// with a `▌` head), then the label with the sweep full. With `motion` off, the label alone.
pub fn bar_text(b: &CacheBreak, ms: u64, motion: bool) -> String {
    if !motion {
        return b.label();
    }
    let cells = if b.strength() == 0 { CELLS / 2 } else { CELLS };
    let (whole, head) = eased(ms, cells);
    let sweep: String = (0..cells)
        .map(|i| {
            if i < whole {
                '█'
            } else if i == whole && head && b.strength() > 0 {
                '▌'
            } else {
                '░'
            }
        })
        .collect();
    if ms < SWEEP_MS {
        format!("{sweep} cache rebuilding")
    } else {
        format!("{sweep} {}", b.label())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(s: u64, base: Instant) -> Instant {
        base + Duration::from_secs(s)
    }

    #[test]
    fn thresholds() {
        assert_eq!(judge(40_000, 40_000, 5_000), Some((5_000, 35_000)));
        // half reused is not a break
        assert_eq!(judge(40_000, 40_000, 20_000), None);
        // a small miss
        assert_eq!(judge(5_000, 5_000, 0), None);
    }

    #[test]
    fn causes_and_expiry() {
        let t0 = Instant::now();
        let mut w = CacheWatch::default();
        assert!(w.record("a/m", 40_000, 30_000, t0).is_none());
        w.note(CacheCause::Prompt);
        let b = w.record("a/m", 42_000, 2_000, at(10, t0)).unwrap();
        assert_eq!((b.cause, b.rebuilt), (CacheCause::Prompt, 38_000));
        assert_eq!(b.label(), "cache rebuilt 38k · prompt");
        // no cause known
        w.record("a/m", 42_000, 40_000, at(20, t0));
        assert_eq!(w.record("a/m", 42_000, 0, at(30, t0)).unwrap().cause, CacheCause::Unknown);
        // another model
        w.record("a/m", 42_000, 40_000, at(40, t0));
        assert_eq!(w.record("b/n", 42_000, 0, at(50, t0)).unwrap().cause, CacheCause::Model);
        // after the time to live
        w.record("b/n", 42_000, 40_000, at(60, t0));
        let late = at(60 + CACHE_TTL_SECS + 1, t0);
        let b = w.record("b/n", 42_000, 0, late).unwrap();
        assert!(b.expiry() && b.strength() == 0);
        assert!(w.breaks.len() <= KEEP);
    }

    #[test]
    fn frames_progress_then_settle() {
        let b = CacheBreak { at: Instant::now(), cause: CacheCause::Tools, rebuilt: 38_000, kept: 0, cost: None };
        assert_eq!(bar_text(&b, 0, true), "░░░░░░░░ cache rebuilding");
        // eased out: most cells are in by 300 ms of 700, the head leads
        assert!(bar_text(&b, 300, true).starts_with("██████▌░"), "{}", bar_text(&b, 300, true));
        assert_eq!(bar_text(&b, 1_000, true), "████████ cache rebuilt 38k · tools");
        assert_eq!(bar_text(&b, 100, false), "cache rebuilt 38k · tools");
    }

    #[test]
    fn cells_cool_and_weak_breaks_have_no_head() {
        let th = Theme::nexo();
        assert_eq!(cell_style(0, 0, CELLS, &th), ('░', th.dim2));
        assert_eq!(cell_style(SWEEP_MS, 0, CELLS, &th).0, '█');
        assert_eq!(cell_style(SWEEP_MS + 10, 0, CELLS, &th).1, th.warn2);
        assert_eq!(cell_style(SWEEP_MS + 700, 0, CELLS, &th).1, th.warn);
        assert_eq!(cell_style(ANIM_MS - 1, 0, CELLS, &th).1, th.dim);
        let weak = CacheBreak { at: Instant::now(), cause: CacheCause::Expiry, rebuilt: 5_000, kept: 0, cost: None };
        assert!(!bar_text(&weak, 100, true).contains('▌'));
        assert_eq!(bar_spans(&weak, 100, true, &th).len(), CELLS / 2);
        assert!(bar_spans(&weak, 100, false, &th).is_empty());
        assert!(sweeping(SWEEP_MS - 1) && !sweeping(SWEEP_MS));
    }

    #[test]
    fn playing_ends() {
        let t0 = Instant::now();
        let mut w = CacheWatch::default();
        w.record("a/m", 40_000, 30_000, t0);
        w.record("a/m", 40_000, 0, t0);
        assert!(w.playing(t0 + Duration::from_millis(ANIM_MS - 1)).is_some());
        assert!(w.playing(t0 + Duration::from_millis(ANIM_MS)).is_none());
    }
}

#[cfg(test)]
mod context_tests {
    use super::*;

    fn app() -> App {
        let (tx, _) = tokio::sync::mpsc::unbounded_channel();
        App::new(crate::TuiOptions { provider: "one".into(), model: "model".into(), ..Default::default() }, tx)
    }

    fn text(lines: Vec<ratatui::text::Line<'static>>) -> String {
        lines
            .iter()
            .map(|l| l.spans.iter().map(|s| s.content.as_ref()).collect::<String>())
            .collect::<Vec<_>>()
            .join("\n")
    }

    #[test]
    fn context_block_needs_a_cached_request() {
        let mut a = app();
        assert!(crate::overlay::cache_block(&a, 80).is_empty());
        let t = Instant::now();
        a.cache_watch.record("one/model", 40_000, 30_000, t);
        assert!(text(crate::overlay::cache_block(&a, 80)).contains("75% served from cache"));
        a.cache_watch.note(CacheCause::Tools);
        a.cache_watch.record("one/model", 40_000, 0, t);
        let s = text(crate::overlay::cache_block(&a, 80));
        assert!(s.contains("tools") && s.contains("40k rebuilt"), "{s}");
    }
}
