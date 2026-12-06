use super::*;

/// The golden angle: satellites born one after another spread round the orbit and are never re-spaced, so
/// nothing jumps when one of them leaves.
pub const GOLDEN: f32 = 2.399_963;
/// Half the widest orbit, in cells: wide enough to read as a circle, narrow enough to stay calm.
pub const ORBIT_R: u16 = 5;
/// The blank cells a line keeps after its step for the widest orbit and the clear cells round it.
pub const ORBIT_ROOM: usize = 2 * ORBIT_R as usize + 3;
/// The orbit eases to a new width (the text beside it grew or shrank) in this long.
pub const ORBIT_EASE_MS: u64 = 400;
/// At most this many satellites go round one line; more would read as noise, not as a count.
pub const SAT_MAX: usize = 6;
/// How far behind its head, in radians, each dot of a busy satellite's trail is.
const TRAIL_STEP: f32 = 0.35;

/// What a satellite does now.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Flight {
    /// It works and goes round; `busy` while a tool runs, which leaves a trail.
    Orbit { busy: bool },
    /// It waits on the person: it holds still and breathes.
    Wait,
    /// It is on but quiet (an idle sub-agent, a lane between rounds): still and dim.
    Rest,
    /// Its work ended, well or not: a pulse, then it sinks into the middle of the orbit.
    End { ok: bool },
}

/// One satellite at one instant: what it does, where it is on its orbit (radians), the milliseconds since it
/// was born and, once it ended, since it ended.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Sat {
    pub flight: Flight,
    pub angle: f32,
    pub age_ms: u64,
    pub end_ms: u64,
}

/// A mark a satellite leaves on its line: the column (not yet rounded to a cell), glyph, colour, boldness.
#[derive(Debug, Clone, PartialEq)]
pub struct Mark {
    pub x: f32,
    pub glyph: &'static str,
    pub color: Color,
    pub bold: bool,
}

/// How long one turn takes: a quiet satellite drifts round in 9 s, one spending ten thousand tokens a minute in
/// 4.5 s, a busy one a fifth quicker, never under 4 s. Half-second steps, so a small change of rate does not
/// re-time the orbit.
pub fn orbit_period(rate: u32, busy: bool) -> u64 {
    let k = ((rate as f32 + 1.0).log10() / 4.0).clamp(0.0, 1.0);
    let ms = (9000.0 - 4500.0 * k) * if busy { 0.8 } else { 1.0 };
    (((ms / 500.0).round() * 500.0) as u64).max(4000)
}

/// The angle `ms` after a satellite was at `from`, going round once in `period` ms (None: it holds still).
pub fn orbit_angle(from: f32, ms: u64, period: Option<u64>) -> f32 {
    match period {
        Some(p) => {
            let p = p.max(1);
            (from + std::f32::consts::TAU * (ms % p) as f32 / p as f32).rem_euclid(std::f32::consts::TAU)
        }
        None => from,
    }
}

/// Where a satellite at angle `a` is on the orbit from column `lo` to `hi`, seen edge on: the column (the
/// cosine) and the depth (the sine: 1 in front, -1 behind), the orbit opened `grow` (0..1) of the way.
pub fn orbit_at(lo: f32, hi: f32, a: f32, grow: f32) -> (f32, f32) {
    let r = (hi - lo) / 2.0 * grow.clamp(0.0, 1.0);
    ((lo + hi) / 2.0 + r * a.cos(), a.sin())
}

/// The orbit's columns `ms` after it began to ease from `from` to `to`.
pub fn ease_orbit(from: (f32, f32), to: (f32, f32), ms: u64) -> (f32, f32) {
    let t = ease_out(ms as f64 / ORBIT_EASE_MS as f64) as f32;
    (from.0 + (to.0 - from.0) * t, from.1 + (to.1 - from.1) * t)
}

/// How long a satellite's end plays.
pub fn end_ms(ok: bool) -> u64 {
    if ok {
        SAT_DONE_MS
    } else {
        SAT_FAIL_MS
    }
}

/// The marks one satellite leaves on the orbit `orbit` (its first and last column), the head last. A satellite
/// grows from a point when born; going round it is big in front and small behind, and a busy one trails two
/// fading dots; one that waits breathes in the warning colour; one at rest is a dim dot; one that ended sends a
/// pulse out both ways, then sinks into the middle and is gone. `ground` is the colour the trail and the pulse
/// fade into; `still` (the reduced motion) draws the end state alone: full size, no trail, no breath.
pub fn sat_marks(theme: &Theme, s: Sat, orbit: (f32, f32), ground: Color, ascii: bool, still: bool) -> Vec<Mark> {
    let size = |k: usize| if ascii { [".", "o", "O"][k.min(2)] } else { ["·", "•", "●"][k.min(2)] };
    let grow = if still { 1.0 } else { ease_out(s.age_ms as f64 / SAT_SPAWN_MS as f64) as f32 };
    // a newborn is a point, then a dot, then whole
    let born = if grow < 0.34 {
        0
    } else if grow < 0.67 {
        1
    } else {
        2
    };
    let at = |a: f32, g: f32| orbit_at(orbit.0, orbit.1, a, g);
    let (x, depth) = at(s.angle, grow);
    let mark = |x: f32, glyph: &'static str, color: Color, bold: bool| Mark { x, glyph, color, bold };
    match s.flight {
        Flight::Orbit { busy } => {
            let front = depth > 0.35;
            let k = if front {
                2
            } else if depth < -0.35 {
                0
            } else {
                1
            };
            let near = fade(theme, theme.accent2, theme.accent, grow);
            let color = fade(theme, near, theme.dim2, (0.5 - 0.5 * depth) * 0.6);
            let mut out = Vec::new();
            if busy && !still {
                // farthest first, so the nearer dot wins a shared cell
                for t in (1..=2usize).rev() {
                    let (tx, _) = at(s.angle - t as f32 * TRAIL_STEP, grow);
                    out.push(mark(tx, trail_glyph(t, ascii), trail_color(theme, ground, t * 2), false));
                }
            }
            out.push(mark(x, size(k.min(born)), color, front));
            out
        }
        Flight::Wait => {
            let b = if still { 0.0 } else { breath(s.age_ms, SAT_BREATH_MS) };
            vec![mark(x, size(born), fade(theme, theme.warn, theme.dim2, 0.6 * b), false)]
        }
        Flight::Rest => vec![mark(x, size(born.min(1)), theme.dim2, false)],
        Flight::End { ok } => {
            let total = end_ms(ok);
            if s.end_ms >= total {
                return Vec::new();
            }
            let tone = if ok { theme.success } else { theme.error };
            // the pulse takes the first part, longer for a failure so its cross can be read
            let hold = if ok { 0.4 } else { 0.6 };
            let t = s.end_ms as f32 / total as f32;
            if t < hold {
                let p = t / hold;
                let ring = 1.0 + 2.0 * p;
                let rc = fade(theme, tone, ground, p);
                let head = if ok {
                    size(2)
                } else if ascii {
                    "x"
                } else {
                    "✗"
                };
                vec![
                    mark(x - ring, size(0), rc, false),
                    mark(x + ring, size(0), rc, false),
                    mark(x, head, fade(theme, theme.accent, tone, (p * 3.0).min(1.0)), true),
                ]
            } else {
                let q = (t - hold) / (1.0 - hold);
                let (cx, _) = at(s.angle, grow * (1.0 - ease_in_out(q as f64) as f32));
                let k = 2 - ((q * 3.0) as usize).min(2);
                vec![mark(cx, size(k), fade(theme, tone, theme.dim2, q), false)]
            }
        }
    }
}

// ------------------------------------------------------------------------------------------ the pulse row

/// A figure of the pulse row: glyph, text, colour name by role.
#[derive(Debug, Clone, PartialEq)]
pub struct Figure {
    pub id: &'static str,
    pub text: String,
    pub color: Color,
    pub bold: bool,
}

/// The heartbeat as cells: `▕▁▃▅▇▅▃▏`, with the bright cell at `lit` (None when still).
pub fn heartbeat(buckets: &[u32], cells: usize, theme: &Theme, lit: Option<usize>) -> Vec<Span<'static>> {
    let mut chars: Vec<char> = spark(buckets, cells).chars().collect();
    while chars.len() < cells {
        chars.insert(0, '▁');
    }
    let mut out = vec![Span::styled("▕", theme.dim2())];
    for (i, ch) in chars.iter().enumerate() {
        let c = if lit == Some(i) { theme.accent } else { theme.accent2 };
        let mut st = theme.style(c);
        if theme.mono && lit == Some(i) {
            st = st.add_modifier(Modifier::BOLD);
        }
        out.push(Span::styled(ch.to_string(), st));
    }
    out.push(Span::styled("▏", theme.dim2()));
    out
}
