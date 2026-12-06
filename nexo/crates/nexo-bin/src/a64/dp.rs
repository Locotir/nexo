//! Data processing (immediate and register), branches and system instructions.

use super::text::Mn;
use super::Ins;

fn w(i: &mut Ins, n: u32) {
    if n != 31 {
        i.writes |= 1 << n;
    }
}

fn mn(i: &mut Ins, s: &str) {
    i.mn = Mn::new(s);
}

mod branch;
mod imm;
mod reg;

pub(super) use branch::branch;
pub(super) use imm::imm;
pub(super) use reg::reg;
