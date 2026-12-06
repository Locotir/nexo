//! Time: when the figure gathered, where its turn is, and when it rests.

use super::*;

/// What the figure remembers: when it first showed, and where its turn is (it stops when nobody is there).
#[derive(Debug, Default, Clone)]
pub struct StarsFx {
    pub(super) begun: Option<Instant>,
    /// The turn so far at `start`, in ms, and the input that last kept it going.
    pub(super) base: f64,
    pub(super) start: Option<Instant>,
    pub(super) last_input: Option<Instant>,
    /// The last draw had room for the figure (the beat is only worth asking for then).
    pub(super) shown: Cell<bool>,
    /// The visibility of the stars (0..1) when the last input came: the fade in goes on from there.
    pub(super) fade_from: f32,
}

fn ms(from: Instant, to: Instant) -> f64 {
    to.saturating_duration_since(from).as_secs_f64() * 1000.0
}

impl StarsFx {
    /// The first look: the dots gather now, once per start.
    pub fn begin(&mut self, now: Instant) {
        if self.begun.is_none() {
            *self = StarsFx {
                begun: Some(now),
                base: 0.0,
                start: Some(now),
                last_input: Some(now),
                shown: Cell::new(false),
                fade_from: 0.0,
            };
        }
    }

    /// 0..1: how far the dots have gathered.
    pub fn gather(&self, now: Instant) -> f32 {
        progress(self.begun, now, GATHER_MS) as f32
    }

    /// How far the turn has gone at `now`, in ms: it runs, then eases to a stop, then stays.
    pub fn phase(&self, now: Instant) -> f64 {
        let Some(start) = self.start else { return 0.0 };
        let e = ms(start, now);
        let run = self.last_input.map_or(0.0, |l| ms(start, l)) + REST_AFTER_MS as f64;
        if e <= run {
            return self.base + e;
        }
        // speed (1 - u)^2 over the stop: the distance is a third of its length
        let u = ((e - run) / STOP_MS as f64).min(1.0);
        self.base + run + STOP_MS as f64 / 3.0 * (1.0 - (1.0 - u).powi(3))
    }

    pub(crate) fn at_rest(&self, now: Instant) -> bool {
        let Some(start) = self.start else { return true };
        let run = self.last_input.map_or(0.0, |l| ms(start, l)) + REST_AFTER_MS as f64;
        ms(start, now) > run + STOP_MS as f64
    }

    /// The seconds on the stars' clock: it only runs on, so a star never jumps when the figure rests or wakes.
    pub(crate) fn sky_time(&self, now: Instant) -> f32 {
        self.begun.map_or(0.0, |b| now.saturating_duration_since(b).as_secs_f32())
    }

    /// How visible the stars are at `now` (0..1): they fade in from where they were at the last input over
    /// `FADE_IN_MS`, stay while someone is at the keys and fade out over `STOP_MS` once the figure rests.
    pub(crate) fn visibility(&self, now: Instant) -> f32 {
        let Some(last) = self.last_input else { return 0.0 };
        let since = ms(last, now);
        let rest = REST_AFTER_MS as f64;
        if since > rest {
            return (1.0 - (since - rest) / STOP_MS as f64).clamp(0.0, 1.0) as f32;
        }
        let k = (since / FADE_IN_MS as f64).clamp(0.0, 1.0) as f32;
        self.fade_from + (1.0 - self.fade_from) * k
    }

    /// The stars have faded out and the frame that shows the empty sky has had its time: nothing is left to
    /// ask frames for until the next input.
    pub(crate) fn settled(&self, now: Instant) -> bool {
        self.last_input.is_none_or(|last| ms(last, now) > (REST_AFTER_MS + STOP_MS + TAIL_MS) as f64)
    }

    /// A key or a mouse event: the turn goes on from where it is.
    pub fn input(&mut self, now: Instant) {
        let Some(start) = self.start else { return };
        self.fade_from = self.visibility(now);
        let running = ms(start, now) <= self.last_input.map_or(0.0, |l| ms(start, l)) + REST_AFTER_MS as f64;
        if !running {
            self.base = self.phase(now);
            self.start = Some(now);
        }
        self.last_input = Some(now);
    }

    /// The dots are still gathering.
    pub fn gathering(&self, now: Instant) -> bool {
        crate::motion::within(self.begun, now, GATHER_MS)
    }
}

impl App {
    /// A key or a mouse event wakes the figure.
    pub fn stars_input(&mut self) {
        let now = self.now();
        self.fx.stars.input(now);
        self.home_input(now);
    }

    /// The figure is on screen and turning (the beat is wanted): the welcome screen is up, the motion is
    /// on, the last draw had room for it and the person was at the keys a short while ago.
    pub fn stars_alive(&self, now: Instant) -> bool {
        self.locked && self.fx_on() && self.fx.stars.shown.get() && !self.fx.stars.settled(now)
    }

    /// For the tick: the gather moves at frame rate; with `turning`, the turn itself (a beat) counts too.
    pub fn stars_moving(&self, now: Instant, turning: bool) -> bool {
        self.locked
            && self.fx_on()
            && self.fx.stars.shown.get()
            && (self.fx.stars.gathering(now) || (turning && self.stars_alive(now)))
    }
}
