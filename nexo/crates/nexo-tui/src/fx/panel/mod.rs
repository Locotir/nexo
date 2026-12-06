//! The look and the motion of `/panel`'s events: which glyph and colour each kind of event has, the ribbon of
//! the last twelve, the bars and sparklines, and the shapes of the effects (a letter's flight, the burst of a
//! passing test run, the squash of a compaction). Everything here is a pure function of the milliseconds
//! since the effect was born, so a test can ask for any instant; the view decides when an effect starts.

use nexo_supervise::{Ev, EvKind, Secs};
use ratatui::layout::Rect;
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::Span;

use crate::anim::ease_out;
use crate::motion::{ease_in_out, fade};
use crate::render::wrap::width;
use crate::theme::Theme;

/// A cell of the screen: column, row.
pub type Cell = (u16, u16);

// ------------------------------------------------------------------------------------------ durations

/// The letter lifts off the sender, flies, lands: milliseconds of each leg.
pub const LIFT_MS: u64 = 120;
pub const FLY_MS: u64 = 900;
pub const LAND_MS: u64 = 420;
pub const LETTER_MS: u64 = LIFT_MS + FLY_MS + LAND_MS;
/// A letter that comes back (refused, failed, expired).
pub const BOUNCE_MS: u64 = 600;
/// One soft highlight on a returning sub-agent's tree link.
pub const RETURN_MS: u64 = 450;

pub fn return_light(ms: u64, still: bool) -> f32 {
    if still {
        0.0
    } else {
        hump_ms(ms, RETURN_MS)
    }
}
/// A letter in a line view or a far-zoom view.
pub const HOP_MS: u64 = 700;
/// A letter whose receiver is out of sight stays at the edge this long.
pub const EDGE_MS: u64 = 1200;
/// The delay between letters when more than three are in the air.
pub const STAGGER_MS: u64 = 150;
/// Letters sent by one look past this many are not flown (the cards still show their mail): a burst of two
/// hundred would keep the panel moving for half a minute.
pub const MAX_LETTERS: usize = 9;
pub const SQUASH_MS: u64 = 360;
pub const BURST_MS: u64 = 400;
pub const SHAKE_STEP_MS: u64 = 60;
pub const SHAKE_MS: u64 = SHAKE_STEP_MS * 4;
pub const COMMIT_FRAME_MS: u64 = 80;
pub const COMMIT_MS: u64 = 300;
pub const PUSH_MS: u64 = 300;
pub const ERROR_MS: u64 = 450;
/// A satellite grows from a point in this long.
pub const SAT_SPAWN_MS: u64 = 300;
/// A satellite whose work ended well pulses, then sinks into the middle of its orbit, in this long.
pub const SAT_DONE_MS: u64 = 500;
/// One that failed holds its cross long enough to be read before it sinks.
pub const SAT_FAIL_MS: u64 = 1500;
/// A satellite waiting on the person breathes once in this long.
pub const SAT_BREATH_MS: u64 = 1600;
/// The border of a card waiting for a permission breathes in this long.
pub const LOCK_BREATH_MS: u64 = 1600;
/// A mail waiting for its reader's idle point breathes slowly.
pub const WAIT_BREATH_MS: u64 = 2400;
/// The heartbeat's bright cell crosses the line in this long.
pub const SWEEP_MS: u64 = 2400;
/// The pulse row flashes this long when a figure changes.
pub const FLASH_MS: u64 = 200;
/// A new flash waits this long after the last one ended, so a busy fleet does not make the row flicker.
pub const FLASH_GAP_MS: u64 = 2000;
/// A receipt stays on the sender's card this many seconds.
pub const RECEIPT_SECS: i64 = 20;
/// An error keeps its red this many seconds in the ribbon.
pub const ERROR_RED_SECS: i64 = 30;
/// How long the longest effect of an event lives (the view forgets it after this).
pub const EFFECT_MS: u64 = 1500;

// ------------------------------------------------------------------------------------------ glyphs

mod bars;
mod events;
mod motion;
mod swarm;

pub use bars::*;
pub use events::*;
pub use motion::*;
pub use swarm::*;

#[cfg(test)]
mod tests;
