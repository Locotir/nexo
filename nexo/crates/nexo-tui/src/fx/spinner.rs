//! The spinner set, one table. A frame is a pure function of the elapsed ms; without motion the first frame
//! stays, so nothing asks for a redraw. All glyph tables are `'static`: no allocation per frame.

use ratatui::style::Color;

use crate::theme::Theme;

#[derive(Clone, Copy, Debug)]
pub struct Spinner {
    pub name: &'static str,
    pub frames: &'static [&'static str],
    pub step: u64,
}

pub const BEAT: Spinner =
    Spinner { name: "beat", frames: &["⠋", "⠙", "⠹", "⠸", "⠼", "⠴", "⠦", "⠧", "⠇", "⠏"], step: 83 };
pub const PULSE: Spinner = Spinner {
    name: "pulso",
    frames: &["▁", "▂", "▃", "▄", "▅", "▆", "▇", "█", "▇", "▆", "▅", "▄", "▃", "▂"],
    step: 70,
};
pub const ORBIT: Spinner = Spinner { name: "orbita", frames: &["◐", "◓", "◑", "◒"], step: 120 };
pub const COMET: Spinner =
    Spinner { name: "cometa", frames: &["⣾", "⣽", "⣻", "⢿", "⡿", "⣟", "⣯", "⣷"], step: 90 };
pub const WAVE: Spinner = Spinner {
    name: "onda",
    frames: &["▰▱▱▱▱", "▰▰▱▱▱", "▰▰▰▱▱", "▱▰▰▰▱", "▱▱▰▰▰", "▱▱▱▰▰", "▱▱▱▱▰", "▱▱▱▱▱"],
    step: 110,
};
pub const SCANNER: Spinner = Spinner {
    name: "scanner",
    frames: &["[■    ]", "[ ■   ]", "[  ■  ]", "[   ■ ]", "[    ■]", "[   ■ ]", "[  ■  ]", "[ ■   ]"],
    step: 80,
};
pub const HEART: Spinner = Spinner { name: "latido", frames: &["·", "•", "●", "•"], step: 150 };

pub const ALL: [Spinner; 7] = [BEAT, PULSE, ORBIT, COMET, WAVE, SCANNER, HEART];

/// Live UI marks. The caller owns the phase: reading a frame never starts a clock.
/// A thought traces dots; a tool describes an arc; a background job turns a disc.
pub(crate) struct CellLoop {
    frames: &'static [&'static str],
    hold_beats: usize,
}

pub(crate) const THOUGHT: CellLoop = CellLoop { frames: BEAT.frames, hold_beats: 1 };
pub(crate) const CALL: CellLoop = CellLoop { frames: &["◜", "◝", "◞", "◟"], hold_beats: 2 };
pub(crate) const JOB: CellLoop = CellLoop { frames: ORBIT.frames, hold_beats: 2 };
const ASCII_TURN: &[&str] = &["|", "/", "-", "\\"];

impl CellLoop {
    pub(crate) fn at_step(&self, step: usize, ascii: bool) -> &'static str {
        let frames = if ascii { ASCII_TURN } else { self.frames };
        frames[step % frames.len()]
    }

    pub(crate) fn on_beat(&self, beat: usize, ascii: bool) -> &'static str {
        self.at_step(beat / self.hold_beats, ascii)
    }

    pub(crate) fn at_ms(&self, ms: u64, ascii: bool) -> &'static str {
        let beat_ms = crate::frame::BEAT.as_millis() as u64;
        self.on_beat((ms / beat_ms) as usize, ascii)
    }
}

/// The wait verb borrows the seconds of its clock. No extra wake or layout change.
pub(crate) fn wait_dots(seconds: u64, motion: bool) -> &'static str {
    const DOTS: [&str; 3] = [".  ", ".. ", "..."];
    if motion {
        DOTS[(seconds % 3) as usize]
    } else {
        DOTS[2]
    }
}

/// The frame at `ms`; the first one without motion.
pub fn frame(s: &Spinner, ms: u64, motion: bool) -> &'static str {
    if !motion || s.frames.is_empty() || s.step == 0 {
        return s.frames.first().copied().unwrap_or("");
    }
    s.frames[(ms / s.step) as usize % s.frames.len()]
}

/// The theme colour of a spinner.
pub fn colour(s: &Spinner, th: &Theme) -> Color {
    match s.name {
        "pulso" => th.accent2,
        "orbita" => th.info,
        "cometa" => th.warn,
        "onda" => th.success,
        "scanner" => th.error,
        "latido" => th.h1,
        _ => th.accent,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn steps_and_wraps() {
        assert_eq!(frame(&BEAT, 0, true), "⠋");
        assert_eq!(frame(&BEAT, 83, true), "⠙");
        assert_eq!(frame(&BEAT, 83 * 10, true), "⠋");
        assert_eq!(frame(&ORBIT, 120 * 5, true), "◓");
    }

    #[test]
    fn reduced_motion_is_the_first_frame() {
        for s in ALL {
            assert_eq!(frame(&s, 12_345, false), s.frames[0], "{}", s.name);
        }
    }

    #[test]
    fn tables_are_sound() {
        for s in ALL {
            assert!(!s.frames.is_empty() && s.step > 0, "{}", s.name);
            let w = s.frames[0].chars().count();
            assert!(s.frames.iter().all(|f| f.chars().count() == w || s.name == "pulso" || s.name == "latido"));
        }
    }

    #[test]
    fn every_work_mark_is_one_cell_and_has_an_ordered_ascii_cycle() {
        use unicode_width::UnicodeWidthStr;
        for mark in [THOUGHT, CALL, JOB] {
            assert!(mark.frames.iter().all(|s| s.width() == 1));
            let h = mark.hold_beats;
            assert_eq!(mark.on_beat(0, false), mark.on_beat(h - 1, false));
            assert_ne!(mark.on_beat(0, false), mark.on_beat(h, false));
            assert_eq!([0, 1, 2, 3, 4].map(|i| mark.on_beat(h * i, true)), ["|", "/", "-", "\\", "|"]);
        }
    }

    #[test]
    fn colours_are_theme_fields() {
        let t = Theme::nexo();
        assert_eq!(colour(&BEAT, &t), t.accent);
        assert_eq!(colour(&SCANNER, &t), t.error);
    }
}
