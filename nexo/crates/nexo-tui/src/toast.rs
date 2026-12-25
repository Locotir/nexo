//! Toasts: small confirmations (copied, saved, an error) stacked at the top right of the
//! transcript. A toast rises one line, stays about three seconds and fades out.
//! Time is always passed in, so the frames are deterministic.

use std::collections::VecDeque;
use std::time::Instant;

use ratatui::layout::Rect;
use ratatui::style::{Modifier, Style};
use ratatui::Frame;
use unicode_width::UnicodeWidthStr;

use crate::anim::ease_out;
use crate::motion::{fade, RAIL_MS};
use crate::render::wrap::truncate;
use crate::theme::Theme;

pub const MAX: usize = 3;
pub const SLIDE_MS: u64 = 100;
pub const LIFE_MS: u64 = 3000;
pub const FADE_MS: u64 = 133;
/// The tick of a toast's mark: a dot, then a dim tick, then one colour pass over the next `PASS_MS`.
const DOT_MS: u64 = 90;
const TICK_MS: u64 = 180;
const PASS_MS: u64 = 300;
/// Below this width only the newest toast shows.
pub const NARROW: u16 = 50;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Info,
    Success,
    Error,
}

#[derive(Debug, Clone)]
pub struct Toast {
    pub kind: Kind,
    pub text: String,
    pub at: Instant,
    /// When it first appeared (a repeat restarts `at`, not the slide-in) and its place in line.
    pub born: Instant,
    pub seq: u64,
    /// How many times the same text arrived while it was up (shown as `x2`).
    pub count: u32,
    job: Option<u32>,
}

#[derive(Debug, Default, Clone)]
pub struct Toasts {
    items: VecDeque<Toast>,
    /// Toasts that just left (their place in line, and when): the ones after them slide up.
    gone: Vec<(u64, Instant)>,
    next: u64,
}

impl Toasts {
    pub fn push(&mut self, kind: Kind, text: &str, now: Instant) {
        self.push_for(kind, text, now, None);
    }

    pub(crate) fn push_for(&mut self, kind: Kind, text: &str, now: Instant, job: Option<u32>) {
        let text: String = text.chars().filter(|c| !c.is_control()).collect();
        if let Some(t) = self.items.iter_mut().find(|t| t.job == job && t.kind == kind && t.text == text) {
            t.count = t.count.saturating_add(1);
            t.at = now;
            return;
        }
        self.items.push_back(Toast { kind, text, at: now, born: now, seq: self.next, count: 1, job });
        self.next += 1;
        while self.items.len() > MAX {
            if let Some(old) = self.items.pop_front() {
                self.gone.push((old.seq, now));
            }
        }
    }

    /// A visible receipt takes over from its temporary alert. Other alerts stay live.
    pub(crate) fn received(&mut self, id: u32) {
        self.items.retain(|t| t.job != Some(id));
    }

    /// Drops the toasts whose time is up.
    pub fn prune(&mut self, now: Instant) {
        let gone = &mut self.gone;
        self.items.retain(|t| {
            let live = (now.saturating_duration_since(t.at).as_millis() as u64) < LIFE_MS;
            if !live {
                gone.push((t.seq, t.at + std::time::Duration::from_millis(LIFE_MS)));
            }
            live
        });
        gone.retain(|(_, at)| (now.saturating_duration_since(*at).as_millis() as u64) < SLIDE_MS);
    }

    pub fn is_empty(&self) -> bool {
        self.items.is_empty()
    }

    pub fn len(&self) -> usize {
        self.items.len()
    }

    /// Whether anything still slides, stays or fades (the screen is drawn every frame).
    pub fn alive(&self, now: Instant) -> bool {
        self.gone.iter().any(|(_, at)| (now.saturating_duration_since(*at).as_millis() as u64) < SLIDE_MS)
            || self.items.iter().any(|t| (now.saturating_duration_since(t.at).as_millis() as u64) < LIFE_MS)
    }

    /// Whether something about the stack changes by itself fast enough to need frames: a toast sliding in
    /// or drawing its mark, one repeated (it pulses), one fading out, or a place being closed up. A toast
    /// that only stays on screen is `alive`, not moving: it needs no frame until it fades.
    pub fn moving(&self, now: Instant) -> bool {
        let age = |at: Instant| now.saturating_duration_since(at).as_millis() as u64;
        self.gone.iter().any(|(_, at)| age(*at) < SLIDE_MS)
            || self.items.iter().any(|t| {
                let settle = if t.job.is_some() { RAIL_MS } else { TICK_MS + PASS_MS };
                age(t.born) < settle || age(t.at) < PASS_MS || (age(t.at) + FADE_MS >= LIFE_MS && age(t.at) < LIFE_MS)
            })
    }

    pub(crate) fn fading(&self, now: Instant) -> bool {
        self.items.iter().any(|t| {
            let age = now.saturating_duration_since(t.at).as_millis() as u64;
            age < 100 || (LIFE_MS - 100..LIFE_MS).contains(&age)
        })
    }

    pub fn texts(&self) -> Vec<&str> {
        self.items.iter().map(|t| t.text.as_str()).collect()
    }

    /// The toasts, oldest first (for `/toasts`).
    pub fn iter(&self) -> impl Iterator<Item = &Toast> {
        self.items.iter()
    }

    /// The label of a toast: its text, then `x2` when it was repeated.
    pub fn label(t: &Toast) -> String {
        if t.count > 1 {
            format!("{} x{}", t.text, t.count)
        } else {
            t.text.clone()
        }
    }
}

/// Rows the toast `seq` still has to climb because older ones left: 1 right after one goes, 0 once it slid.
fn lift(toasts: &Toasts, seq: u64, now: Instant, animate: bool) -> f64 {
    if !animate {
        return 0.0;
    }
    toasts
        .gone
        .iter()
        .filter(|(s, _)| *s < seq)
        .map(|(_, at)| 1.0 - slide(now.saturating_duration_since(*at).as_millis() as u64, true))
        .sum()
}

/// 0..1: how far a toast of age `ms` has slid in (1 with the motion off).
pub fn slide(ms: u64, animate: bool) -> f64 {
    if !animate {
        return 1.0;
    }
    ease_out(ms as f64 / SLIDE_MS as f64)
}

/// 0..1: how much of its colour a toast of age `ms` still has (1 with the motion off).
pub fn opacity(ms: u64, animate: bool) -> f32 {
    if !animate || ms + FADE_MS < LIFE_MS {
        return 1.0;
    }
    let t = (LIFE_MS.saturating_sub(ms) as f32 / FADE_MS as f32).clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

/// The mark of a toast `ms` after it appeared: the glyph, whether it is dim, and how far the colour pass has
/// gone (0..1..0, towards the text colour). A success draws as a tick: a dot, a dim `✓`, then the pass; an
/// error is the `✗` at once with one pass; anything else keeps its dot.
pub fn mark_frame(ms: u64, kind: Kind) -> (char, bool, f32) {
    let pass = |from: u64| ((ms.saturating_sub(from)) as f32 / PASS_MS as f32).clamp(0.0, 1.0);
    let hump = |p: f32| if ms < TICK_MS || p >= 1.0 { 0.0 } else { (p * std::f32::consts::PI).sin() };
    match kind {
        Kind::Info => ('·', false, 0.0),
        Kind::Success if ms < DOT_MS => ('·', false, 0.0),
        Kind::Success if ms < TICK_MS => ('✓', true, 0.0),
        Kind::Success => ('✓', false, hump(pass(TICK_MS))),
        Kind::Error => ('✗', false, hump(pass(TICK_MS))),
    }
}

/// Draws the stack in the top right corner of `area` (the transcript: never the input box).
pub fn draw(f: &mut Frame, toasts: &Toasts, theme: &Theme, area: Rect, now: Instant, animate: bool, reduced: bool) {
    if toasts.items.is_empty() || area.width < 12 || area.height == 0 {
        return;
    }
    let narrow = area.width < NARROW;
    let max_rows = if narrow { 1 } else { MAX.min(area.height as usize) };
    let shown: Vec<&Toast> = toasts.items.iter().rev().take(max_rows).collect();
    let buf = f.buffer_mut();
    for (row, t) in shown.iter().rev().enumerate() {
        let ms = now.saturating_duration_since(t.at).as_millis() as u64;
        if ms >= LIFE_MS {
            continue;
        }
        let colour = match t.kind {
            Kind::Info => theme.info,
            Kind::Success => theme.success,
            Kind::Error => theme.error,
        };
        // one cell each, and three shapes: the kind reads without colour too; a new one draws its mark in
        let age = now.saturating_duration_since(t.born).as_millis() as u64;
        // Jobs land on the same clock as tool results. The mark and label stay put from frame one.
        let job = t.job.is_some();
        let colour = if animate && job && age < RAIL_MS {
            let k = crate::motion::ease_in_out(age as f64 / RAIL_MS as f64);
            fade(theme, colour, theme.fg, 0.55 * (1.0 - k as f32))
        } else {
            colour
        };
        let (icon, dim, pass) = mark_frame(if animate && !job { age } else { u64::MAX }, t.kind);
        let room = area.width.saturating_sub(2) as usize;
        let text = crate::render::markdown::strip_md(&Toasts::label(t));
        let body = truncate(&text, room.saturating_sub(5).max(1));
        let label = format!(" {icon} {body} ");
        // the pass moves the mark to the text colour and back; with 16 colours it would only flash, so it is left out
        let steps = matches!(colour, ratatui::style::Color::Rgb(..) | ratatui::style::Color::Indexed(_));
        let mark_colour = if dim {
            theme.dim
        } else if steps {
            fade(theme, colour, theme.fg, pass)
        } else {
            colour
        };
        let w = (UnicodeWidthStr::width(label.as_str()) as u16).min(area.width);
        let rise = if !job && !narrow && shown.len() == 1 && area.height > 1 { 1.0 - slide(age, animate) } else { 0.0 };
        let x = area.x + area.width - w;
        // survivors climb into the place of one that left instead of snapping up
        let climb = if narrow { 0.0 } else { lift(toasts, t.seq, now, animate) };
        let y = area.y + ((row as f64 + climb + rise).round() as u16).min(area.height - 1);
        let k = if reduced {
            let ramp = ms.min(LIFE_MS.saturating_sub(ms)).min(100) as f32 / 100.0;
            0.68 + 0.32 * ramp
        } else {
            opacity(ms, animate)
        };
        let bg = theme.modal_bg;
        // a repeat pulses the colour instead of sliding in again
        let pulse = if t.count > 1 && animate { crate::motion::hump(Some(t.at), now, 300) } else { 0.0 };
        let colour = fade(theme, colour, theme.fg, pulse * 0.6);
        let from = theme.under(bg);
        let style = Style::default().fg(fade(theme, from, colour, k)).bg(bg).add_modifier(if theme.mono {
            Modifier::REVERSED
        } else {
            Modifier::empty()
        });
        let right = area.x + area.width;
        let mark_style = Style::default().fg(fade(theme, from, mark_colour, k)).bg(bg).add_modifier(if theme.mono {
            Modifier::REVERSED | Modifier::BOLD
        } else {
            Modifier::empty()
        });
        let mut cx = x;
        for (n, ch) in label.chars().enumerate() {
            let cw = unicode_width::UnicodeWidthChar::width(ch).unwrap_or(1) as u16;
            if cx + cw > right {
                break;
            }
            if let Some(cell) = buf.cell_mut((cx, y)) {
                cell.modifier.remove(Modifier::DIM);
                cell.set_char(ch).set_style(if n == 1 { mark_style } else { style });
            }
            cx += cw;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    fn at(t0: Instant, ms: u64) -> Instant {
        t0 + Duration::from_millis(ms)
    }

    #[test]
    fn a_success_mark_draws_a_dot_a_dim_tick_then_one_pass_and_an_error_is_a_cross_at_once() {
        assert_eq!(mark_frame(0, Kind::Success), ('·', false, 0.0));
        assert_eq!(mark_frame(100, Kind::Success), ('✓', true, 0.0));
        let (c, dim, mid) = mark_frame(TICK_MS + PASS_MS / 2, Kind::Success);
        assert_eq!((c, dim), ('✓', false));
        assert!(mid > 0.99, "the pass peaks half way: {mid}");
        assert_eq!(mark_frame(TICK_MS + PASS_MS, Kind::Success), ('✓', false, 0.0));
        assert_eq!(mark_frame(u64::MAX, Kind::Success), ('✓', false, 0.0), "no motion: the plain tick");
        assert_eq!(mark_frame(0, Kind::Error).0, '✗');
        assert_eq!(mark_frame(0, Kind::Info).0, '·');
    }

    #[test]
    fn a_toast_moves_while_it_slides_in_draws_its_mark_and_fades_out_but_not_in_between() {
        let t0 = Instant::now();
        let mut s = Toasts::default();
        s.push(Kind::Success, "done", t0);
        assert!(s.moving(at(t0, 10)));
        assert!(!s.moving(at(t0, 1500)));
        assert!(s.alive(at(t0, 1500)));
        assert!(s.moving(at(t0, LIFE_MS - 100)));
        assert!(s.fading(at(t0, 50)));
        assert!(!s.fading(at(t0, 100)));
        assert!(s.fading(at(t0, LIFE_MS - 50)));
        assert!(!s.fading(at(t0, LIFE_MS)));
    }

    #[test]
    fn the_stack_keeps_three_and_toasts_expire() {
        let t0 = Instant::now();
        let mut s = Toasts::default();
        for i in 0..5 {
            s.push(Kind::Info, &format!("n{i}"), at(t0, i * 10));
        }
        assert_eq!(s.texts(), ["n2", "n3", "n4"]);
        s.prune(at(t0, LIFE_MS + 35));
        assert_eq!(s.texts(), ["n4"]);
        assert!(s.alive(at(t0, 100)));
        s.prune(at(t0, 10_000));
        assert!(s.is_empty() && !s.alive(at(t0, 10_000)));
    }

    #[test]
    fn slide_and_fade_maths() {
        assert_eq!(slide(0, true), 0.0);
        assert_eq!(slide(SLIDE_MS, true), 1.0);
        assert_eq!(slide(0, false), 1.0);
        assert_eq!(opacity(1000, true), 1.0);
        assert!(opacity(LIFE_MS - 50, true) < 0.5);
        assert_eq!(opacity(LIFE_MS - 100, false), 1.0);
    }
}

#[cfg(test)]
mod stack_tests {
    use super::*;

    #[test]
    fn a_repeated_text_stacks_as_x2_instead_of_a_new_row() {
        let t0 = Instant::now();
        let mut s = Toasts::default();
        s.push(Kind::Success, "copied", t0);
        s.push(Kind::Success, "copied", t0 + std::time::Duration::from_millis(500));
        s.push(Kind::Error, "copied", t0);
        assert_eq!(s.len(), 2);
        let labels: Vec<String> = s.iter().map(Toasts::label).collect();
        assert_eq!(labels, ["copied x2", "copied"]);
        // the repeat restarts the clock
        assert!(s.alive(t0 + std::time::Duration::from_millis(LIFE_MS + 200)));
    }
}

#[cfg(test)]
mod motion_tests {
    use super::*;
    use std::time::Duration;

    fn at(t0: Instant, ms: u64) -> Instant {
        t0 + Duration::from_millis(ms)
    }

    fn rows(t: &Toasts, theme: &Theme, now: Instant) -> Vec<(u16, String)> {
        let mut term = ratatui::Terminal::new(ratatui::backend::TestBackend::new(60, 6)).unwrap();
        term.draw(|f| draw(f, t, theme, Rect::new(0, 0, 60, 6), now, true, false)).unwrap();
        let b = term.backend().buffer();
        (0..6u16)
            .map(|y| (y, (0..60u16).map(|x| b[(x, y)].symbol().to_string()).collect::<String>()))
            .filter(|(_, s)| s.trim() != "")
            .collect()
    }

    #[test]
    fn survivors_climb_into_the_place_of_a_toast_that_left() {
        let th = Theme::dark();
        let t0 = Instant::now();
        let mut s = Toasts::default();
        s.push(Kind::Info, "first", at(t0, 0));
        s.push(Kind::Info, "second", at(t0, 1000));
        let before = rows(&s, &th, at(t0, 2000));
        assert_eq!(before.iter().position(|(_, r)| r.contains("second")), Some(1));
        let now = at(t0, LIFE_MS + 10);
        s.prune(now);
        assert!(s.alive(now), "still moving");
        let mid = rows(&s, &th, now);
        assert_eq!(mid[0].0, 1, "it has not snapped up yet");
        let end = at(t0, LIFE_MS + SLIDE_MS + 10);
        s.prune(end);
        assert_eq!(rows(&s, &th, end)[0].0, 0);
    }

    #[test]
    fn a_repeat_pulses_in_place_without_sliding_in_again() {
        let th = Theme::dark();
        let t0 = Instant::now();
        let mut s = Toasts::default();
        s.push(Kind::Success, "copied", at(t0, 0));
        s.push(Kind::Success, "copied", at(t0, 2000));
        let start = rows(&s, &th, at(t0, 2000));
        assert!(start[0].1.ends_with("copied x2 ") || start[0].1.contains("copied x2"), "{start:?}");
        assert!(start[0].1.trim_end().ends_with("x2"), "already home, not sliding from the right");
    }
}
