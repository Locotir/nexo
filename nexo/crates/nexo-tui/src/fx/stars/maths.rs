//! Maths without libm (`sin`, `cos`, hashing) and the easing of the faint stars, from IEEE operations only.

pub(crate) const PI: f32 = std::f32::consts::PI;
pub(crate) const TAU: f32 = std::f32::consts::TAU;

/// `sin` from IEEE operations only (a Taylor polynomial on [-pi/2, pi/2]).
pub(crate) fn sin(x: f32) -> f32 {
    let mut a = x - TAU * (x / TAU + 0.5).floor();
    if a > PI / 2.0 {
        a = PI - a;
    } else if a < -PI / 2.0 {
        a = -PI - a;
    }
    let a2 = a * a;
    a * (1.0 + a2 * (-1.0 / 6.0 + a2 * (1.0 / 120.0 + a2 * (-1.0 / 5040.0 + a2 * (1.0 / 362_880.0)))))
}

pub(crate) fn cos(x: f32) -> f32 {
    sin(x + PI / 2.0)
}

pub(crate) fn mix(mut x: u32) -> u32 {
    x ^= x >> 16;
    x = x.wrapping_mul(0x7feb_352d);
    x ^= x >> 15;
    x = x.wrapping_mul(0x846c_a68b);
    x ^ (x >> 16)
}

/// 0..1 from a seed.
pub(crate) fn unit(seed: u32) -> f32 {
    (mix(seed) >> 8) as f32 / 16_777_216.0
}

/// 0 below `lo`, 1 above `hi`, a smooth step between.
pub(crate) fn smooth(lo: f32, hi: f32, x: f32) -> f32 {
    let t = ((x - lo) / (hi - lo)).clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

/// The colour weight (0..1) of a soft dot of brightness `level`: about the level itself, and exactly 0 at 0.
pub(crate) fn soft_k(level: f32) -> f32 {
    let l = level.clamp(0.0, 1.0);
    l * (1.5 - 0.5 * l)
}
