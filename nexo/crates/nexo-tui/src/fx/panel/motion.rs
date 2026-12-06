use super::*;

/// Where a letter is in its timeline.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Leg {
    /// Bright at the sender.
    Lift,
    /// On its way; 0..1 along the path.
    Fly(f32),
    /// On the receiver's card; 0..1 of the landing.
    Land(f32),
    Gone,
}

pub fn leg(ms: u64) -> Leg {
    if ms < LIFT_MS {
        Leg::Lift
    } else if ms < LIFT_MS + FLY_MS {
        Leg::Fly(ease_in_out((ms - LIFT_MS) as f64 / FLY_MS as f64) as f32)
    } else if ms < LETTER_MS {
        Leg::Land((ms - LIFT_MS - FLY_MS) as f32 / LAND_MS as f32)
    } else {
        Leg::Gone
    }
}

/// How far along the path a letter is `ms` after it was born (0 while lifting, 1 once landed).
pub fn path_p(ms: u64) -> f32 {
    match leg(ms) {
        Leg::Lift => 0.0,
        Leg::Fly(p) => p,
        Leg::Land(_) | Leg::Gone => 1.0,
    }
}

/// How far a bounced letter is out along the way: 0 to 0.5 and back to 0 over [`BOUNCE_MS`].
pub fn bounce_p(ms: u64) -> f32 {
    if ms >= BOUNCE_MS {
        return 0.0;
    }
    let t = ms as f32 / BOUNCE_MS as f32;
    0.5 * (t * std::f32::consts::PI).sin()
}

/// The path of a letter between two anchors: a quadratic curve whose control point is the midpoint raised
/// `clamp(dist / 4, 2, 6)` rows (a row counting as two columns); cards in the same column bow right by 3.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Path {
    pub from: (f32, f32),
    pub ctl: (f32, f32),
    pub to: (f32, f32),
}

impl Path {
    pub fn new(from: Cell, to: Cell) -> Path {
        let (x0, y0) = (from.0 as f32, from.1 as f32);
        let (x1, y1) = (to.0 as f32, to.1 as f32);
        let (dx, dy) = (x1 - x0, y1 - y0);
        let dist = (dx * dx + (2.0 * dy) * (2.0 * dy)).sqrt();
        let h = (dist / 4.0).clamp(2.0, 6.0);
        let mid = ((x0 + x1) / 2.0, (y0 + y1) / 2.0);
        // the control point sits twice as far as the bow the curve reaches
        let ctl = if dx.abs() < 2.0 { (mid.0 + 6.0, mid.1) } else { (mid.0, mid.1 - 2.0 * h) };
        Path { from: (x0, y0), ctl, to: (x1, y1) }
    }

    /// The point `p` (0..1) along the curve, as a cell clamped into `body`.
    pub fn at(&self, p: f32, body: Rect) -> Cell {
        let p = p.clamp(0.0, 1.0);
        let q = 1.0 - p;
        let x = q * q * self.from.0 + 2.0 * q * p * self.ctl.0 + p * p * self.to.0;
        let y = q * q * self.from.1 + 2.0 * q * p * self.ctl.1 + p * p * self.to.1;
        clamp_in(x.round(), y.round(), body)
    }
}

pub(super) fn clamp_in(x: f32, y: f32, body: Rect) -> Cell {
    if body.width == 0 || body.height == 0 {
        return (body.x, body.y);
    }
    let cx = x.clamp(body.x as f32, (body.x + body.width - 1) as f32) as u16;
    let cy = y.clamp(body.y as f32, (body.y + body.height - 1) as f32) as u16;
    (cx, cy)
}

/// The trail glyphs behind a letter, nearest first.
pub fn trail_glyph(k: usize, ascii: bool) -> &'static str {
    if ascii {
        [".", ".", ".", ".", "."][k.min(4)]
    } else {
        ["•", "∙", "·", "·", "."][k.min(4)]
    }
}

/// The path positions of the trail: five samples, 32 ms apart in time, nearest first. Empty while the letter
/// has not left.
pub fn trail(ms: u64, path: &Path, body: Rect) -> Vec<Cell> {
    if ms < LIFT_MS {
        return Vec::new();
    }
    (1..=5u64).map(|k| path.at(path_p(ms.saturating_sub(k * 32)), body)).collect()
}

/// The colour of the `k`th trail sample (1..=5): the accent fading into the ground.
pub fn trail_color(theme: &Theme, ground: Color, k: usize) -> Color {
    fade(theme, theme.accent, ground, k as f32 / 6.0)
}

/// A hop from block to block in `stops` steps: the cell after `p` (0..1) of the way.
pub fn hop(from: Cell, to: Cell, p: f32, stops: u32) -> Cell {
    let i = ((p.clamp(0.0, 1.0) * stops as f32).floor() as u32).min(stops);
    let t = i as f32 / stops.max(1) as f32;
    let lerp = |a: u16, b: u16| (a as f32 + (b as f32 - a as f32) * t).round() as u16;
    (lerp(from.0, to.0), lerp(from.1, to.1))
}

// ------------------------------------------------------------------------------------------ small effects

/// The six particles of a test run that passed: cell offsets (columns, rows) from the glyph, `ms` after it.
/// The radius grows `ease_out(t) * 3`; columns count double so the ring looks round.
pub fn particles(ms: u64) -> Vec<(i32, i32)> {
    if ms >= BURST_MS {
        return Vec::new();
    }
    let r = ease_out(ms as f64 / BURST_MS as f64) as f32 * 3.0;
    (0..6)
        .map(|k| {
            let a = k as f32 * std::f32::consts::TAU / 6.0;
            ((a.cos() * r * 2.0).round() as i32, (a.sin() * r * 0.5).round() as i32)
        })
        .collect()
}

/// How far a failed run's glyph is moved `ms` after it appeared: +1, -1, +1, -1 every 60 ms, then still.
pub fn shake(ms: u64) -> i32 {
    if ms >= SHAKE_MS {
        return 0;
    }
    if (ms / SHAKE_STEP_MS) & 1 == 0 {
        1
    } else {
        -1
    }
}

/// The commit glyph's three frames (`·` `•` `◉`), 80 ms each, then the final one.
pub fn commit_frame(ms: u64, ascii: bool) -> &'static str {
    let frames = if ascii { [".", "o", "c"] } else { ["·", "•", "◉"] };
    frames[((ms / COMMIT_FRAME_MS) as usize).min(2)]
}

/// How far a push arrow has slid into its cell (0..1).
pub fn push_p(ms: u64) -> f32 {
    ease_out(ms as f64 / PUSH_MS as f64) as f32
}

/// A hump 0..1..0 over `total` ms; 0 outside.
pub fn hump_ms(ms: u64, total: u64) -> f32 {
    if ms >= total || total == 0 {
        return 0.0;
    }
    (ms as f32 / total as f32 * std::f32::consts::PI).sin()
}

/// A slow breath 0..1..0 with period `period` (a pure function of the time).
pub fn breath(ms: u64, period: u64) -> f32 {
    let phase = (ms % period.max(1)) as f32 / period.max(1) as f32 * std::f32::consts::TAU;
    0.5 - 0.5 * phase.cos()
}

/// Where the satellites of a card sit on its bottom border: the first one cell in from the corner by two,
/// the others two cells apart going left. `slot` counts from 0.
pub fn satellite_x(card: Rect, slot: u16) -> u16 {
    (card.x + card.width).saturating_sub(3 + 2 * slot)
}

// ------------------------------------------------------------------------------------------ the swarm
