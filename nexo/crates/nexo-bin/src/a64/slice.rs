//! A backward slice on AArch64: which instructions of one function produced a value at an instruction.
//!
//! The same question and the same answer as `crate::slice` (x86-64), with the AArch64 counterparts:
//! registers are x0..x30 (a `w` register is the low half of its `x` register, and a write to `w` replaces the
//! whole `x`), `sp` and `x29` are the bases of stack slots, a call (`bl`, `blr`) returns in x0, changes x1..x18
//! and x30 and keeps x19..x29 (AAPCS64), arguments are x0..x7, a global comes from an `adrp` pair worked out by
//! [`super::scan::Tracker`], and `movz`/`movk` chains are followed through the register they fill.
//!
//! What is not followed, and is said so: the flags, memory reached through a register that is not `sp`, `x29`
//! or an `adrp` pair, vector registers, atomics, and words the decoder does not read.

use super::{Flow, Ins};
use crate::graph::{node_name, node_of};
use crate::{Error, Image, Result};

mod effects;
mod window;

pub(super) use effects::{effects, resolve, Sp};
pub(crate) use window::slice_window;

pub(super) const SP: u8 = 31;
pub(super) const FP: u8 = 29;
pub(super) const LR: u8 = 30;
/// x0..x7 carry the first eight integer arguments.
pub(super) const ARG_REGS: u8 = 8;

/// A place a value lives.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Debug)]
pub(super) enum Loc {
    /// x0..x30.
    Reg(u8),
    /// `[base + disp]` with base sp (31) or x29, `size` bytes.
    Slot(u8, i64, u32),
    /// `size` bytes at a fixed address.
    Global(u64, u32),
}

pub(super) fn overlaps(a: &Loc, b: &Loc) -> bool {
    match (a, b) {
        (Loc::Reg(x), Loc::Reg(y)) => x == y,
        (Loc::Slot(b1, d1, s1), Loc::Slot(b2, d2, s2)) => {
            b1 == b2 && *d1 < *d2 + i64::from(*s2) && *d2 < *d1 + i64::from(*s1)
        }
        (Loc::Global(x, s1), Loc::Global(y, s2)) => *x < *y + u64::from(*s2) && *y < *x + u64::from(*s1),
        _ => false,
    }
}

/// Whether a write of `store` replaces everything `held` stands for.
pub(super) fn covers(store: &Loc, held: &Loc) -> bool {
    match (store, held) {
        (Loc::Slot(b1, d1, s1), Loc::Slot(b2, d2, s2)) => {
            b1 == b2 && *d1 <= *d2 && *d2 + i64::from(*s2) <= *d1 + i64::from(*s1)
        }
        (Loc::Global(x, s1), Loc::Global(y, s2)) => *x <= *y && *y + u64::from(*s2) <= *x + u64::from(*s1),
        _ => false,
    }
}

pub(super) fn reg_name(n: u8) -> String {
    format!("x{n}")
}

fn base_name(b: u8) -> &'static str {
    if b == SP {
        "sp"
    } else {
        "x29"
    }
}

pub(super) fn loc_text(img: &Image, l: &Loc) -> String {
    match l {
        Loc::Reg(n) => reg_name(*n),
        Loc::Slot(b, d, _) => {
            if *d < 0 {
                format!("[{}-{:#x}]", base_name(*b), -d)
            } else {
                format!("[{}+{:#x}]", base_name(*b), d)
            }
        }
        Loc::Global(a, _) => {
            match img.name_at(*a).map(str::to_string).or_else(|| img.symbol_covering(*a).map(|(n, _)| n.to_string())) {
                Some(n) => format!("global {n} {a:#x}"),
                None => format!("global {a:#x}"),
            }
        }
    }
}

/// `x0`..`x30`, `w0`..`w30`, `fp`, `lr`.
pub(super) fn parse_reg(s: &str) -> Result<u8> {
    let t = s.trim().to_ascii_lowercase();
    match t.as_str() {
        "sp" | "wsp" => {
            return Err(Error::Bad(
                "sp is the stack pointer, not a value to follow; give --mem sp+0x10 for a slot".into(),
            ))
        }
        "xzr" | "wzr" => return Err(Error::Bad("the zero register always reads 0; there is nothing to follow".into())),
        "fp" => return Ok(FP),
        "lr" => return Ok(LR),
        _ => {}
    }
    let bad = || Error::Bad(format!("{s:?} is not a register name (x0..x30, w0..w30, fp, lr)"));
    let rest = t.strip_prefix('x').or_else(|| t.strip_prefix('w')).ok_or_else(bad)?;
    match rest.parse::<u8>() {
        Ok(n) if n <= 30 && !rest.starts_with('+') => Ok(n),
        _ => Err(bad()),
    }
}

/// `sp+0x10`, `x29-0x20`, `[sp, #16]`.
pub(super) fn parse_mem(s: &str) -> Result<Loc> {
    let t = s.trim().trim_start_matches('[').trim_end_matches(']').replace([' ', '#'], "");
    let bad = || Error::Bad(format!("{s:?} is not a stack slot; write sp+0x10 or x29-0x20"));
    let (name, off) = match t.find(['+', '-']) {
        Some(pos) => {
            let n = crate::parse_number(&t[pos + 1..]).map_err(|_| bad())? as i64;
            (&t[..pos], if t.as_bytes()[pos] == b'-' { -n } else { n })
        }
        None => (t.as_str(), 0),
    };
    let base = match name.to_ascii_lowercase().as_str() {
        "sp" => SP,
        "x29" | "fp" => FP,
        _ => return Err(bad()),
    };
    Ok(Loc::Slot(base, off, 8))
}

pub(super) fn call_name(img: &Image, ins: &Ins) -> String {
    match (ins.flow, ins.target) {
        (Flow::Call, Some(t)) => node_name(img, node_of(img, t)),
        _ => "an indirect target".into(),
    }
}
