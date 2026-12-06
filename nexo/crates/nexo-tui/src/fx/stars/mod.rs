//! A turning constellation of dots on the welcome screen: about nine bright nodes on a sphere, joined
//! by thin lines of dots to their nearest neighbours, inside a cloud of faint stars and a slim tilted
//! ring. It is drawn live into braille cells (2 x 4 dots each, U+2800), or into `.`, `:`, `*` in ASCII mode.
//!
//! The scene is a fixed point set written by a small generator, rotated by a pure function of the
//! phase it is asked about; no randomness and no libm at run time (`sin` and `cos` here use only
//! IEEE operations), so the same phase gives the same frame on every machine.
//!
//! The faint stars are not part of the figure: they are the starfield of `fx_starfield`,
//! painted over the blank cells of the whole free area above the card once the figure is drawn.
//!
//! The figure turns on the spinner beat while someone is at the keys. After `REST_AFTER_MS` with no key
//! or mouse event it eases to a stop over `STOP_MS` and asks for no more frames; the next input wakes it.
//! The stars follow it: they fade out over those same `STOP_MS` (visibility 1 to 0) and, once gone, ask for
//! no more frames either; a key or mouse event fades them back in over `FADE_IN_MS` from where they were.

use std::cell::Cell;
use std::sync::OnceLock;
use std::time::Instant;

use ratatui::layout::Rect;
use ratatui::style::{Modifier, Style};
use ratatui::Frame;

use nexo_core::config::Figure;

use crate::anim::{ease_out, progress};
use crate::app::App;
use crate::fx_galaxy;
use crate::fx_starfield::{render_stars, Look};
use crate::motion::fade;

/// The full figure in cells, and the smallest one a lower or narrower room still gets (the same shape,
/// 9 columns to every 4 rows, because a braille dot is square).
pub const FULL: (u16, u16) = (36, 16);
pub const SMALL: (u16, u16) = (20, 9);
/// One turn around the axis.
pub const TURN_MS: f64 = 13_500.0;
/// The dots gather from scattered to the figure in this long, once per start.
pub const GATHER_MS: u64 = 600;
/// With no key or mouse event for this long the figure comes to rest.
pub const REST_AFTER_MS: u64 = 20_000;
/// ... easing to a stop over this long.
pub const STOP_MS: u64 = 1000;
/// How long the stars take to come back after a key or mouse event (from the visibility they had then).
pub const FADE_IN_MS: u64 = 1000;
/// How long frames still come after the stars are gone, so the last one drawn is the empty sky (a bit more
/// than one beat).
const TAIL_MS: u64 = 150;
/// The phase of the still frame (animations off, mono): the nicest angle.
pub const NICE_MS: f64 = 2250.0;

const NODES: usize = 9;
const RING_DOTS: usize = 120;
/// Tilt of the axis (towards the viewer) and its roll, in radians.
const TILT: f32 = 0.42;
const ROLL: f32 = 0.30;
/// How far the ring is tilted against the equator.
const RING_TILT: f32 = 0.25;
const RING_R: f32 = 1.22;

mod canvas;
mod draw;
mod figure;
mod maths;
mod scene;
mod time;

#[cfg(test)]
mod tests;

pub(crate) use canvas::{lit, Canvas};
pub use canvas::{FigCell, Grid};
pub use draw::draw;
#[cfg(test)]
use figure::build;
pub use figure::{fit, frame, grid};
pub(crate) use maths::{cos, mix, sin, smooth, soft_k, unit, PI, TAU};
use scene::{scene, Rot};
pub use time::StarsFx;
