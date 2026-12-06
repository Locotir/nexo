//! What one instruction does to registers, stack slots, globals and sp: the facts both slices walk.

use super::super::scan::Via;
use super::super::{Ins, Mem, Opd};
use super::{Loc, FP, SP};

/// How an instruction moves sp.
#[derive(Clone, Copy, Default, PartialEq, Eq, Debug)]
pub(in crate::a64) enum Sp {
    #[default]
    Same,
    /// sp_after = sp_before + n.
    By(i64),
    Unknown,
}

/// One memory access of an instruction with a base register.
pub(in crate::a64) struct Mref {
    pub(in crate::a64) base: u8,
    /// Offset from the base as sp stood before the instruction, and after its write-back.
    pub(in crate::a64) before: Option<i64>,
    pub(in crate::a64) after: Option<i64>,
    /// 0 when the extent is not known (a vector structure access).
    pub(in crate::a64) size: u32,
    /// The address when an `adrp` pair or a literal gives it.
    pub(in crate::a64) via: Option<u64>,
    pub(in crate::a64) store: bool,
}

/// Where an access lands: a global, or a slot of sp or x29. `after` picks the offset as sp stands after the instruction.
pub(in crate::a64) fn resolve(m: &Mref, after: bool) -> Option<Loc> {
    if let Some(a) = m.via {
        return Some(Loc::Global(a, m.size.max(1)));
    }
    if m.size == 0 {
        return None;
    }
    match (m.base, if after { m.after } else { m.before }) {
        (SP | FP, Some(d)) => Some(Loc::Slot(m.base, d, m.size)),
        _ => None,
    }
}

#[derive(Default)]
pub(in crate::a64) struct Fx {
    /// x registers read (x29 left out: it is a base, like rbp on x86).
    pub(in crate::a64) reads: Vec<u8>,
    /// x registers replaced.
    pub(in crate::a64) defs: Vec<u8>,
    /// x registers changed from their old value (`movk`, a written-back base).
    pub(in crate::a64) rmw: Vec<u8>,
    pub(in crate::a64) refs: Vec<Mref>,
    pub(in crate::a64) sp: Sp,
    /// Why the instruction cannot be followed at all.
    pub(in crate::a64) opaque: Option<String>,
    pub(in crate::a64) zeroing: bool,
    /// An address made from `adrp`, `adr` or an `add` on an `adrp` result.
    pub(in crate::a64) addr: Option<u64>,
}

fn is_pair(mn: &str) -> bool {
    ["ldp", "stp", "ldnp", "stnp", "ldxp", "stxp", "ldaxp", "stlxp"].iter().any(|p| mn.starts_with(p))
}

fn is_atomic(mn: &str) -> bool {
    ["cas", "swp", "ldadd", "ldclr", "ldeor", "ldset", "ldsmax", "ldsmin", "ldumax", "ldumin"]
        .iter()
        .any(|p| mn.starts_with(p))
}

/// Bytes moved by each register of a load or store (0 for a vector list).
fn data_size(mn: &str, ops: &[Opd; 5]) -> u32 {
    let d = usize::from(mn.starts_with("stx") || mn.starts_with("stlx"));
    match ops[d] {
        Opd::Gpr { x, .. } => {
            if mn.ends_with('b') {
                1
            } else if mn.ends_with('h') {
                2
            } else if matches!(mn, "ldrsw" | "ldursw" | "ldtrsw" | "ldpsw") || !x {
                4
            } else {
                8
            }
        }
        Opd::Fp { sz, .. } => 1u32 << u32::from(sz.min(4)),
        _ => 0,
    }
}

fn mem_effects(fx: &mut Fx, ins: &Ins, mn: &str, m: Mem, via: Option<Via>) {
    let (base, before, wb, wb_unknown) = match m {
        Mem::Off { base, off } => (base, Some(off), None, false),
        Mem::Pre { base, off } => (base, Some(off), Some(off), false),
        Mem::Post { base, off } => (base, Some(0), Some(off), false),
        Mem::Reg { base, idx, .. } => {
            if idx < 31 {
                fx.reads.push(idx);
            }
            (base, None, None, false)
        }
        Mem::PostReg { base, idx } => {
            if idx < 31 {
                fx.reads.push(idx);
            }
            (base, None, None, true)
        }
    };
    let known = matches!(via, Some(Via::Read(_) | Via::Write(_)));
    if base < 31 && !known {
        fx.reads.push(base);
    }
    if wb.is_some() || wb_unknown {
        if base == SP {
            fx.sp = match wb {
                Some(d) => Sp::By(d),
                None => Sp::Unknown,
            };
        } else if base < 31 {
            fx.rmw.push(base);
            fx.reads.push(base);
        }
    }
    let (load, store) = (mn.starts_with("ld"), mn.starts_with("st"));
    if !load && !store {
        return;
    }
    let size = data_size(mn, &ins.ops);
    let count: u32 = if is_pair(mn) { 2 } else { 1 };
    let via_addr = match via {
        Some(Via::Read(a)) if load => Some(a),
        Some(Via::Write(a)) if store => Some(a),
        _ => None,
    };
    for e in 0..count {
        let k = i64::from(e) * i64::from(size);
        let mut b = before.map(|o| o + k);
        let mut a = b.map(|o| o - if base == SP { wb.unwrap_or(0) } else { 0 });
        if (base == FP && (wb.is_some() || wb_unknown)) || (base == SP && wb_unknown) {
            b = None;
            a = None;
        }
        fx.refs.push(Mref {
            base,
            before: b,
            after: a,
            size,
            via: via_addr.map(|v| v + u64::from(e) * u64::from(size)),
            store,
        });
    }
}

/// What one instruction reads, replaces and touches in memory.
pub(in crate::a64) fn effects(ins: &Ins, via: Option<Via>) -> Fx {
    let mut fx = Fx::default();
    if !ins.is_decoded() {
        fx.opaque = Some("a word the decoder does not read: it may write anything".into());
        return fx;
    }
    let mn = ins.mn.as_str();
    if is_atomic(mn) {
        fx.opaque = Some("an atomic read-modify-write: not followed".into());
        return fx;
    }
    let writes = ins.writes & 0x7fff_ffff;
    let pair_load = ["ldp", "ldnp", "ldxp", "ldaxp"].iter().any(|p| mn.starts_with(p));
    let rmw_op = matches!(mn, "movk" | "bfi" | "bfxil" | "bfc" | "bfm");
    for (k, o) in ins.ops.iter().enumerate() {
        match *o {
            Opd::Gpr { n, .. } if n < 31 => {
                let dest = k == 0 || (k == 1 && pair_load);
                if dest && writes >> n & 1 == 1 {
                    if rmw_op {
                        fx.rmw.push(n);
                        fx.reads.push(n);
                    } else {
                        fx.defs.push(n);
                    }
                } else {
                    fx.reads.push(n);
                }
            }
            Opd::Mem(m) => mem_effects(&mut fx, ins, mn, m, via),
            Opd::List { .. } => {
                // a vector structure access: its extent is not known
            }
            _ => {}
        }
    }
    if let Some(l) = ins.literal {
        if mn.starts_with("ld") {
            fx.refs.push(Mref {
                base: 255,
                before: None,
                after: None,
                size: data_size(mn, &ins.ops),
                via: Some(l),
                store: false,
            });
        }
    }
    for n in 0..31u8 {
        if writes >> n & 1 == 1 && !fx.defs.contains(&n) && !fx.rmw.contains(&n) {
            fx.defs.push(n);
        }
    }
    // a write to sp that is not a memory write-back
    if matches!(ins.ops[0], Opd::Gpr { n: 31, sp: true, .. }) && !matches!(mn, "cmp" | "cmn") {
        let same = matches!(ins.ops[1], Opd::Gpr { n: 31, sp: true, .. });
        fx.sp = match (mn, ins.ops[2]) {
            ("add", Opd::Imm(v)) if same && ins.ops[3] == Opd::None => Sp::By(v),
            ("sub", Opd::Imm(v)) if same && ins.ops[3] == Opd::None => Sp::By(-v),
            _ => Sp::Unknown,
        };
    }
    fx.zeroing = matches!(mn, "eor" | "sub")
        && matches!(ins.ops[1], Opd::Gpr { n, .. } if n < 31)
        && ins.ops[1] == ins.ops[2]
        && ins.ops[3] == Opd::None;
    fx.addr = match via {
        Some(Via::Addr(a)) => Some(a),
        _ => ins.adrp.map(|(_, p)| p).or(ins.adr.map(|(_, a)| a)),
    };
    if fx.addr.is_some() || fx.zeroing {
        fx.reads.clear();
    }
    fx.reads.retain(|&n| n != FP);
    fx.reads.sort_unstable();
    fx.reads.dedup();
    fx
}
