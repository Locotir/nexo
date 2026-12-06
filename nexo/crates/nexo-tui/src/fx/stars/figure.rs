//! The figure built at a phase of its turn, and the size it gets in the room above the card.

use super::*;

/// The figure at `phase_ms` of its turn, with the dots `gather` (0 scattered, 1 gathered) of the way in.
pub fn grid(phase_ms: f64, gather: f32, cols: u16, rows: u16, ascii: bool) -> Grid {
    build(phase_ms, gather, cols, rows, ascii)
}

pub(super) fn build(phase_ms: f64, gather: f32, cols: u16, rows: u16, ascii: bool) -> Grid {
    let mut cv = Canvas::new(cols, rows, ascii);
    if cols == 0 || rows == 0 {
        return cv.finish();
    }
    let sc = scene();
    let rot = Rot::new(((phase_ms % TURN_MS) / TURN_MS) as f32);
    let (w, h) = cv.dots();
    // the ascii cell is twice as tall as it is wide, and its canvas has 2 dots in that height
    let s = (0.39 * h).min(0.34 * w);
    let (cx, cy) = (w / 2.0, h / 2.0);
    let g = ease_out(gather.clamp(0.0, 1.0) as f64) as f32;
    let seen = 0.35 + 0.65 * g;
    let project = |p: [f32; 3]| {
        let q = rot.apply(p);
        let f = 1.0 / (1.0 - 0.10 * q[2]);
        (cx + q[0] * s * f, cy - q[1] * s * f, q[2])
    };
    let place =
        |x: f32, y: f32, from: (f32, f32)| (from.0 * w + (x - from.0 * w) * g, from.1 * h + (y - from.1 * h) * g);
    // the ring
    let (cr, sr) = (cos(RING_TILT), sin(RING_TILT));
    let ring = if (cols as usize * rows as usize) < 300 { RING_DOTS / 2 } else { RING_DOTS };
    for k in 0..ring {
        let a = k as f32 / ring as f32 * TAU;
        let (x, y, z) = project([RING_R * cos(a), RING_R * sin(a) * sr, RING_R * sin(a) * cr]);
        let from = (unit(3000 + k as u32 * 2), unit(3001 + k as u32 * 2));
        let (x, y) = place(x, y, from);
        cv.plot(x, y, lit(z / RING_R) * 0.7 * seen, false);
    }
    // the lines come once the dots are nearly in place
    let shown = ((gather - 0.45) / 0.55).clamp(0.0, 1.0);
    for &(a, b) in &sc.edges {
        let (pa, pb) = (sc.nodes[a], sc.nodes[b]);
        let dot = pa[0] * pb[0] + pa[1] * pb[1] + pa[2] * pb[2];
        // the angle between the nodes, from their chord (no acos)
        let chord = (2.0 - 2.0 * dot).clamp(0.0, 4.0).sqrt();
        let ang = chord * (1.0 + chord * chord / 24.0);
        let n = ((ang / 0.075) as usize).max(2);
        let take = (n as f32 * shown) as usize;
        for k in 0..=take.min(n) {
            let t = k as f32 / n as f32;
            let m = [pa[0] + (pb[0] - pa[0]) * t, pa[1] + (pb[1] - pa[1]) * t, pa[2] + (pb[2] - pa[2]) * t];
            let len = (m[0] * m[0] + m[1] * m[1] + m[2] * m[2]).sqrt().max(0.01);
            let (x, y, z) = project([m[0] / len, m[1] / len, m[2] / len]);
            cv.plot(x, y, lit(z) * 0.85, false);
        }
    }
    // the nodes: a small block of dots, bigger when near
    for (i, p) in sc.nodes.iter().enumerate() {
        let (x, y, z) = project(*p);
        let from = (unit(2000 + i as u32 * 2), unit(2001 + i as u32 * 2));
        let (x, y) = place(x, y, from);
        let l = lit(z).max(0.4) * seen.max(0.6);
        cv.plot(x, y, l, true);
        if !ascii {
            cv.plot(x + 1.0, y, l, true);
            cv.plot(x, y + 1.0, l, true);
            cv.plot(x + 1.0, y + 1.0, l, true);
        }
    }
    cv.finish()
}

/// The lines of the figure at `t_ms`, fully gathered, as braille (a space where there is no dot).
pub fn frame(t_ms: u32, cols: u16, rows: u16) -> Vec<String> {
    let g = grid(t_ms as f64, 1.0, cols, rows, false);
    (0..g.rows).map(|y| g.line(y)).collect()
}

/// The size of the figure for the room above the card (`free_w` x `free_h`): the full one when it fits, else
/// the same shape scaled down to the room, never smaller than `SMALL`; none when even that does not fit.
pub fn fit(free_w: u16, free_h: u16) -> Option<(u16, u16)> {
    // 20 columns go with 9 rows and 36 with 16
    let cols = |rows: u16| ((rows as u32 * 9 + 2) / 4) as u16;
    let rows = (SMALL.1..=free_h.min(FULL.1)).rev().find(|&r| cols(r) <= free_w)?;
    Some((cols(rows), rows))
}
