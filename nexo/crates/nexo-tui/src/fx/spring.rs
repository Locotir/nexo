//! A damped spring (harmonica style) as a pure function of time. `Spring::at(ms)` is the step response of
//! a mass on a spring that starts at rest at 0 and is pulled to 1: it rises quickly, may overshoot a little
//! (`zeta < 1`) and settles. It is closed form, so there is no state, no per-frame integration and no
//! allocation; the caller only keeps the instant the move began. Use it for slides, pops and size changes:
//! `from + (to - from) * spring.at(ms)`. With the motion off (`on == false`, from `App::fx_on`) every
//! helper returns the end value at once.

/// Below this distance from 1 a spring counts as settled.
#[cfg(test)]
const REST: f32 = 0.01;
/// `ln(1 / envelope)` after which the response is inside `REST` for every preset (see `settle_ms`).
const DECAY: f32 = 7.5;

/// A spring: `omega` is the angular frequency in rad/s (higher = faster), `zeta` the damping ratio
/// (< 1 overshoots and rings, 1 is the fastest without overshoot, > 1 creeps).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Spring {
    pub omega: f32,
    pub zeta: f32,
}

/// Quick and almost without overshoot: pills, markers, small slides (settles in about 0.3 s).
pub const SNAP: Spring = Spring { omega: 28.0, zeta: 0.9 };
/// No overshoot at all: panels and heights (about 0.55 s).
pub const GENTLE: Spring = Spring { omega: 14.0, zeta: 1.0 };
/// One visible overshoot (about 20 %) and a small ring: a card that lands (about 0.75 s).
pub const BOUNCY: Spring = Spring { omega: 22.0, zeta: 0.45 };

impl Spring {
    /// Position at `ms` after the start: 0 at the start, then towards 1 (may pass 1 when `zeta < 1`).
    pub fn at(self, ms: u64) -> f32 {
        let omega = self.omega.max(1.0);
        let zeta = self.zeta.clamp(0.05, 8.0);
        let t = ms as f32 / 1000.0;
        if t <= 0.0 {
            return 0.0;
        }
        if (zeta - 1.0).abs() < 1e-3 {
            let x = omega * t;
            1.0 - (-x).exp() * (1.0 + x)
        } else if zeta < 1.0 {
            let wd = omega * (1.0 - zeta * zeta).sqrt();
            let (sin, cos) = (wd * t).sin_cos();
            1.0 - (-zeta * omega * t).exp() * (cos + zeta * omega / wd * sin)
        } else {
            let root = (zeta * zeta - 1.0).sqrt();
            let r1 = -omega * (zeta - root);
            let r2 = -omega * (zeta + root);
            1.0 - (r2 * (r1 * t).exp() - r1 * (r2 * t).exp()) / (r2 - r1)
        }
    }

    /// Like `at`, but never above 1 (no overshoot), for things that must not pass their end.
    pub fn at_capped(self, ms: u64) -> f32 {
        self.at(ms).min(1.0)
    }

    /// The time after which the spring is within `REST` of 1 and stays there.
    pub fn settle_ms(self) -> u64 {
        let zeta = self.zeta.clamp(0.05, 8.0);
        let omega = self.omega.max(1.0);
        let rate = if zeta > 1.001 { omega * (zeta - (zeta * zeta - 1.0).sqrt()) } else { zeta.min(1.0) * omega };
        (DECAY / rate.max(0.1) * 1000.0).ceil() as u64
    }

    /// Whether a move that began `ms` ago is still going (drives the frame rate: ask it, do not time it).
    pub fn moving(self, ms: u64) -> bool {
        ms < self.settle_ms()
    }

    /// `from` moved towards `to` by the spring; the end value at once when the motion is off or it has settled.
    pub fn value(self, from: f32, to: f32, ms: u64, on: bool) -> f32 {
        if !on || !self.moving(ms) {
            return to;
        }
        from + (to - from) * self.at(ms)
    }

    /// Like `value`, in whole cells (rounded), for a column or a row offset.
    pub fn cells(self, from: i32, to: i32, ms: u64, on: bool) -> i32 {
        if !on || !self.moving(ms) {
            return to;
        }
        (from as f32 + (to - from) as f32 * self.at(ms)).round() as i32
    }
}

/// Cubic ease-out (fast start, soft landing) for things that must not overshoot: `t` in 0..1.
pub fn ease_out_cubic(t: f32) -> f32 {
    let u = 1.0 - t.clamp(0.0, 1.0);
    1.0 - u * u * u
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn starts_at_rest_and_ends_at_one() {
        for s in [SNAP, GENTLE, BOUNCY, Spring { omega: 20.0, zeta: 2.5 }] {
            assert_eq!(s.at(0), 0.0);
            let end = s.at(s.settle_ms());
            assert!((end - 1.0).abs() < REST, "{s:?} ends at {end}");
            assert!((s.at(s.settle_ms() + 3000) - 1.0).abs() < REST);
        }
    }

    #[test]
    fn critically_damped_never_passes_one_and_only_rises() {
        let mut last = 0.0;
        for ms in (0..1200).step_by(10) {
            let v = GENTLE.at(ms);
            assert!(v <= 1.0 && v >= last - 1e-6, "ms {ms}: {v} after {last}");
            last = v;
        }
    }

    #[test]
    fn bouncy_overshoots_about_a_fifth_then_settles() {
        let peak = (0..1500).map(|ms| BOUNCY.at(ms)).fold(0.0f32, f32::max);
        assert!(peak > 1.1 && peak < 1.3, "peak {peak}");
        assert!(BOUNCY.at_capped(300) <= 1.0);
    }

    #[test]
    fn frames_of_the_snap_spring() {
        // 0, 50, 100, 150, 200, 300 ms: a fast rise, a hair of overshoot, then flat
        let f: Vec<f32> = [0u64, 50, 100, 150, 200, 300].iter().map(|&m| SNAP.at(m)).collect();
        assert!(f[1] > 0.3 && f[1] < 0.7, "{f:?}");
        assert!(f[2] > 0.75, "{f:?}");
        assert!((f[5] - 1.0).abs() < 0.03, "{f:?}");
    }

    #[test]
    fn the_motion_off_is_the_end_value_at_once() {
        assert_eq!(SNAP.value(2.0, 9.0, 0, false), 9.0);
        assert_eq!(SNAP.cells(-5, 7, 10, false), 7);
        assert_eq!(SNAP.value(2.0, 9.0, 0, true), 2.0);
        assert_eq!(SNAP.cells(0, 10, 100_000, true), 10);
        assert!(SNAP.moving(10) && !SNAP.moving(SNAP.settle_ms()));
    }

    #[test]
    fn ease_out_is_monotonic_and_clamped() {
        assert_eq!(ease_out_cubic(-1.0), 0.0);
        assert_eq!(ease_out_cubic(2.0), 1.0);
        assert!(ease_out_cubic(0.25) > 0.25 && ease_out_cubic(0.5) < ease_out_cubic(0.75));
    }
}
