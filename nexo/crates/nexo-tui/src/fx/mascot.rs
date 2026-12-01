//! The nexo mascot: a 10x8 pixel robot drawn as 10x4 cells of half blocks. Pure function of
//! `(mood, ms, motion)`: no state, no timer. A finished mood reports `alive == false`, so the run loop
//! falls back to the slow tick. Eyes are "holes" (the cell shows the terminal background), so the
//! picture reads on any theme, mono included. Colours are theme fields only.

use ratatui::style::{Color, Style};
use ratatui::text::{Line, Span};

use crate::theme::Theme;

pub const W: usize = 10;
pub const H: usize = 8;
/// Idle: blink for `BLINK_MS` every `BLINK_EVERY_MS`.
pub const BLINK_MS: u64 = 120;
pub const BLINK_EVERY_MS: u64 = 3400;
/// Working: how long each eye position lasts, and how often the antenna tip flips.
pub const LOOK_MS: u64 = 250;
pub const TIP_MS: u64 = 166;
/// Done hop and error shake.
pub const HOP_MS: u64 = 550;
pub const SHAKE_MS: u64 = 360;
pub const ERROR_MS: u64 = 900;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mood {
    Idle,
    Working,
    Done,
    Error,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Eyes {
    Open(i8),
    Closed,
    Happy,
    Cross,
}

const BASE: [&[u8; W]; H] = [
    b"....y.....",
    b"....a.....",
    b".aaaaaaaa.",
    b"aaaaaaaaaa",
    b"aaaaaaaaaa",
    b"aaaaaaaaaa",
    b"aaaaaaaaaa",
    b".a.a..a.a.",
];

/// Whether the mood still changes at `ms` (needs frames). Idle never does: its blink is a wake-up, see
/// `next_blink`.
pub fn alive(mood: Mood, ms: u64, motion: bool) -> bool {
    motion
        && match mood {
            Mood::Idle => false,
            Mood::Working => true,
            Mood::Done => ms < HOP_MS,
            Mood::Error => ms < ERROR_MS,
        }
}

/// Ms until the next blink starts or ends (the only wake-up an idle mascot asks for); `None` without motion.
pub fn next_blink(ms: u64, motion: bool) -> Option<u64> {
    if !motion {
        return None;
    }
    let p = ms % BLINK_EVERY_MS;
    let open_until = BLINK_EVERY_MS - BLINK_MS;
    Some(if p < open_until { open_until - p } else { BLINK_EVERY_MS - p })
}

fn eyes_for(mood: Mood, ms: u64, motion: bool) -> Eyes {
    match (mood, motion) {
        (Mood::Idle, true) if ms % BLINK_EVERY_MS >= BLINK_EVERY_MS - BLINK_MS => Eyes::Closed,
        (Mood::Working, true) => Eyes::Open([1, 0, -1, 0][(ms / LOOK_MS) as usize % 4]),
        (Mood::Done, _) => Eyes::Happy,
        (Mood::Error, _) => Eyes::Cross,
        _ => Eyes::Open(0),
    }
}

/// Pixel grid: 0 empty, 1 body, 2 antenna tip.
fn grid(mood: Mood, ms: u64, motion: bool) -> [[u8; W]; H] {
    let mut g = [[0u8; W]; H];
    for (y, row) in BASE.iter().enumerate() {
        for (x, c) in row.iter().enumerate() {
            g[y][x] = match c {
                b'a' => 1,
                b'y' => 2,
                _ => 0,
            };
        }
    }
    let mut hole = |y: usize, x: i32| {
        if (0..W as i32).contains(&x) {
            g[y][x as usize] = 0;
        }
    };
    match eyes_for(mood, ms, motion) {
        Eyes::Open(d) => {
            for y in [4, 5] {
                for x in [2, 3, 6, 7] {
                    hole(y, x + d as i32);
                }
            }
        }
        Eyes::Closed => {
            for x in [2, 3, 6, 7] {
                hole(5, x);
            }
        }
        Eyes::Happy => {
            // a ^ ^ face: the upper pixel of each eye only
            for x in [2, 3, 6, 7] {
                hole(4, x);
            }
        }
        Eyes::Cross => {
            // a slanted stroke per eye: one pixel per row
            for (y, x) in [(4, 2), (5, 3), (4, 6), (5, 7)] {
                hole(y, x);
            }
        }
    }
    // hop: the whole body one pixel row up
    if mood == Mood::Done && motion && ms < HOP_MS / 2 {
        for y in 0..H - 1 {
            g[y] = g[y + 1];
        }
        g[H - 1] = [0; W];
    }
    // shake: columns shifted, nothing wraps
    if mood == Mood::Error && motion && ms < SHAKE_MS {
        let dx = [1i32, -1, 1, -1, 0, 0][(ms / 60) as usize % 6];
        if dx != 0 {
            for row in g.iter_mut() {
                let old = *row;
                *row = [0; W];
                for (x, v) in old.iter().enumerate() {
                    let nx = x as i32 + dx;
                    if (0..W as i32).contains(&nx) {
                        row[nx as usize] = *v;
                    }
                }
            }
        }
    }
    g
}

/// (body, tip) colours of a mood at `ms`.
pub fn colours(mood: Mood, ms: u64, motion: bool, th: &Theme) -> (Color, Color) {
    match mood {
        Mood::Idle => (th.accent, th.dim),
        Mood::Working => {
            let tip = if motion && (ms / TIP_MS).is_multiple_of(2) { th.warn } else { th.accent2 };
            (th.accent, tip)
        }
        Mood::Done => {
            let body = if motion && ms < 100 { th.strong } else { th.success };
            let tip = if motion && ms < HOP_MS { th.h1 } else { th.success };
            (body, tip)
        }
        Mood::Error => {
            let body = if !motion || ms < ERROR_MS { th.error } else { th.warn2 };
            (body, body)
        }
    }
}

fn cell(top: u8, bottom: u8, body: Color, tip: Color) -> Span<'static> {
    let c = |v: u8| match v {
        1 => Some(body),
        2 => Some(tip),
        _ => None,
    };
    match (c(top), c(bottom)) {
        (None, None) => Span::raw(" "),
        (Some(a), None) => Span::styled("▀", Style::new().fg(a)),
        (None, Some(b)) => Span::styled("▄", Style::new().fg(b)),
        (Some(a), Some(b)) if a == b => Span::styled("█", Style::new().fg(a)),
        (Some(a), Some(b)) => Span::styled("▀", Style::new().fg(a).bg(b)),
    }
}

/// The four rows of the mascot, `ms` into `mood`. Without `motion` the final still picture.
pub fn lines(mood: Mood, ms: u64, motion: bool, th: &Theme) -> Vec<Line<'static>> {
    let g = grid(mood, ms, motion);
    let (body, tip) = colours(mood, ms, motion, th);
    (0..H)
        .step_by(2)
        .map(|y| Line::from((0..W).map(|x| cell(g[y][x], g[y + 1][x], body, tip)).collect::<Vec<_>>()))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn text(ls: &[Line<'static>]) -> Vec<String> {
        ls.iter().map(|l| l.spans.iter().map(|s| s.content.as_ref()).collect()).collect()
    }

    #[test]
    fn idle_open_frame() {
        let t = Theme::nexo();
        let f = text(&lines(Mood::Idle, 0, true, &t));
        assert_eq!(f.len(), 4);
        assert!(f.iter().all(|r| r.chars().count() == W));
        // the eyes are holes in the third row
        assert_eq!(f[2], "██  ██  ██");
    }

    #[test]
    fn blink_differs_and_wakes() {
        let t = Theme::nexo();
        let open = text(&lines(Mood::Idle, 0, true, &t));
        let shut = text(&lines(Mood::Idle, BLINK_EVERY_MS - 50, true, &t));
        assert_ne!(open, shut);
        assert_eq!(next_blink(0, true), Some(BLINK_EVERY_MS - BLINK_MS));
        assert_eq!(next_blink(BLINK_EVERY_MS - 50, true), Some(50));
        assert_eq!(next_blink(0, false), None);
    }

    #[test]
    fn done_and_error_settle() {
        assert!(alive(Mood::Done, HOP_MS - 1, true));
        assert!(!alive(Mood::Done, HOP_MS, true));
        assert!(alive(Mood::Error, ERROR_MS - 1, true));
        assert!(!alive(Mood::Error, ERROR_MS, true));
        assert!(!alive(Mood::Idle, 5, true));
        assert!(alive(Mood::Working, 123_456, true));
    }

    #[test]
    fn reduced_motion_is_still() {
        let t = Theme::nexo();
        for m in [Mood::Idle, Mood::Working, Mood::Done, Mood::Error] {
            assert!(!alive(m, 10, false));
            assert_eq!(text(&lines(m, 0, false, &t)), text(&lines(m, 9_999, false, &t)), "{m:?}");
        }
        assert_eq!(colours(Mood::Done, 0, false, &t).0, t.success);
        assert_eq!(colours(Mood::Error, 5_000, false, &t).0, t.error);
    }

    #[test]
    fn error_cools_to_warn() {
        let t = Theme::nexo();
        assert_eq!(colours(Mood::Error, 100, true, &t).0, t.error);
        assert_eq!(colours(Mood::Error, ERROR_MS, true, &t).0, t.warn2);
    }

    #[test]
    fn working_eyes_look_around() {
        let t = Theme::nexo();
        let a = text(&lines(Mood::Working, 0, true, &t));
        let b = text(&lines(Mood::Working, 2 * LOOK_MS, true, &t));
        assert_ne!(a, b);
        assert_eq!(a, text(&lines(Mood::Working, 4 * LOOK_MS, true, &t)));
    }

    #[test]
    fn shake_moves_columns() {
        let t = Theme::nexo();
        let still = text(&lines(Mood::Error, SHAKE_MS, true, &t));
        let moved = text(&lines(Mood::Error, 0, true, &t));
        assert_ne!(still, moved);
    }
}
