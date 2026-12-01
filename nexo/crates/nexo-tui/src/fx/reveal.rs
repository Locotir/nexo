//! Typewriter reveal for streamed text. Provider deltas arrive in lumps; shown as they come the text jumps.
//! `Reveal` keeps one float (how many chars are shown) and eases it towards how many have arrived: a steady
//! pace, jumping ahead only when the backlog is longer than `MAX_LAG_MS` of typing (so the shown text is
//! never more than that behind the real stream), and everything at once when the stream ends or the motion is off. `fresh` gives
//! the tint of the newest chars (they start in the accent and settle into the text colour). State is two
//! numbers; no allocation, no timer: the caller passes the elapsed milliseconds since the last frame.
//! The layout never depends on it: reveal chars of text that is already wrapped, or clip the last line.

use ratatui::style::Color;

use crate::motion::fade;
use crate::theme::Theme;

/// Calm pace while the backlog is small, in chars per second (about 40 words a second feels instant yet alive).
pub const BASE_CPS: f32 = 240.0;
/// The shown text never lags the stream by more than this.
pub const MAX_LAG_MS: f32 = 350.0;
/// How many of the newest chars carry the settling tint.
pub const FRESH: usize = 6;

/// How much of a text is shown.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct Reveal {
    shown: f32,
}

impl Reveal {
    pub const fn new() -> Reveal {
        Reveal { shown: 0.0 }
    }

    /// One frame: `arrived` chars exist, `dt_ms` passed since the last call. Returns how many chars to show.
    /// With the motion off (`on == false`) or `done` (the stream ended) all of them.
    pub fn step(&mut self, arrived: usize, dt_ms: u64, on: bool, done: bool) -> usize {
        let target = arrived as f32;
        if !on || done || self.shown > target {
            self.shown = target;
            return arrived;
        }
        // the calm pace, but never more than MAX_LAG_MS of typing behind the stream
        let lag = BASE_CPS * MAX_LAG_MS / 1000.0;
        let paced = self.shown + BASE_CPS * dt_ms.min(250) as f32 / 1000.0;
        self.shown = paced.max(target - lag).min(target);
        self.shown as usize
    }

    /// Whether chars are still waiting to be shown (keeps the frame clock running; false at rest).
    pub fn pending(&self, arrived: usize) -> bool {
        (arrived as f32 - self.shown) >= 1.0
    }

    /// Forget everything (a new message starts).
    pub fn reset(&mut self) {
        self.shown = 0.0;
    }
}

/// The text colour of the char at `index` when `shown` chars are visible: the newest `FRESH` ones are
/// `accent` fading into `text`; older ones are `text`. Mono and the motion off give `text`.
pub fn fresh(theme: &Theme, text: Color, accent: Color, index: usize, shown: usize, on: bool) -> Color {
    if !on || theme.mono || index >= shown {
        return text;
    }
    let age = shown - 1 - index;
    if age >= FRESH {
        return text;
    }
    fade(theme, accent, text, (age as f32 + 1.0) / (FRESH as f32 + 1.0))
}

/// The first `shown` chars of `s` as a slice (char boundary safe), allocation free.
pub fn prefix(s: &str, shown: usize) -> &str {
    match s.char_indices().nth(shown) {
        Some((i, _)) => &s[..i],
        None => s,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_small_lump_types_out_at_the_calm_pace() {
        let mut r = Reveal::new();
        let mut seen = Vec::new();
        for _ in 0..6 {
            seen.push(r.step(24, 16, true, false));
        }
        // 240 cps * 16 ms = 3.84 chars per frame: 3, 7, 11, 15, 19, 23
        assert_eq!(seen, vec![3, 7, 11, 15, 19, 23]);
        assert_eq!(r.step(24, 16, true, false), 24);
        assert!(!r.pending(24));
    }

    #[test]
    fn a_big_backlog_is_never_more_than_the_lag_behind() {
        let mut r = Reveal::new();
        let lag = (BASE_CPS * MAX_LAG_MS / 1000.0) as usize;
        for arrived in [500usize, 2000, 2400] {
            let shown = r.step(arrived, 16, true, false);
            assert!(arrived - shown <= lag + 1, "{arrived}: shown {shown}");
        }
    }

    #[test]
    fn done_or_motion_off_shows_everything_at_once() {
        let mut r = Reveal::new();
        assert_eq!(r.step(500, 16, false, false), 500);
        let mut r = Reveal::new();
        assert_eq!(r.step(500, 16, true, true), 500);
        r.reset();
        assert_eq!(r.step(10, 16, true, false), 3);
    }

    #[test]
    fn a_long_pause_between_frames_is_capped() {
        let mut r = Reveal::new();
        // a 5 s stall counts as 250 ms of pace (60 chars); only the lag limit may jump ahead
        assert_eq!(r.step(40, 5000, true, false), 40);
        let mut r = Reveal::new();
        assert_eq!(r.step(200, 5000, true, false), 116);
    }

    #[test]
    fn the_newest_chars_settle_into_the_text_colour() {
        let theme = Theme::nexo();
        let (text, accent) = (Color::Rgb(200, 200, 200), Color::Rgb(0, 200, 255));
        let c: Vec<Color> = (0..10).map(|i| fresh(&theme, text, accent, i, 10, true)).collect();
        assert_eq!(c[0], text);
        assert_eq!(c[3], text);
        assert_ne!(c[9], text);
        assert_ne!(c[9], c[8]);
        assert_eq!(fresh(&theme, text, accent, 10, 10, true), text);
        assert_eq!(fresh(&theme, text, accent, 9, 10, false), text);
        assert_eq!(fresh(&Theme::mono(), text, accent, 9, 10, true), text);
    }

    #[test]
    fn prefix_respects_char_boundaries() {
        assert_eq!(prefix("añb€c", 3), "añb");
        assert_eq!(prefix("añb€c", 4), "añb€");
        assert_eq!(prefix("ab", 9), "ab");
        assert_eq!(prefix("ab", 0), "");
    }
}
