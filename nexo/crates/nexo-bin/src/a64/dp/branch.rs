//! Branches, exceptions and system instructions (hints, barriers, system registers).

use super::super::{bits, gpr, sext, Flow, Ins, Opd, Why, R};
use super::{mn, w};

const HINTS: [(u32, &str); 24] = [
    (0, "nop"),
    (1, "yield"),
    (2, "wfe"),
    (3, "wfi"),
    (4, "sev"),
    (5, "sevl"),
    (6, "dgh"),
    (7, "xpaclri"),
    (8, "pacia1716"),
    (10, "pacib1716"),
    (12, "autia1716"),
    (14, "autib1716"),
    (16, "esb"),
    (20, "csdb"),
    (24, "paciaz"),
    (25, "paciasp"),
    (26, "pacibz"),
    (27, "pacibsp"),
    (28, "autiaz"),
    (29, "autiasp"),
    (30, "autibz"),
    (31, "autibsp"),
    (32, "bti"),
    (34, "bti c"),
];

fn barrier(v: u32) -> Opd {
    match v {
        1 => Opd::Name("oshld"),
        2 => Opd::Name("oshst"),
        3 => Opd::Name("osh"),
        5 => Opd::Name("nshld"),
        6 => Opd::Name("nshst"),
        7 => Opd::Name("nsh"),
        9 => Opd::Name("ishld"),
        10 => Opd::Name("ishst"),
        11 => Opd::Name("ish"),
        13 => Opd::Name("ld"),
        14 => Opd::Name("st"),
        15 => Opd::Name("sy"),
        n => Opd::Imm(i64::from(n)),
    }
}

fn sysreg(raw: u32) -> Opd {
    Opd::Sys(bits(raw, 19, 5) as u16)
}

pub(in crate::a64) fn branch(i: &mut Ins) -> R {
    let raw = i.raw;
    let top = bits(raw, 31, 29);
    match top {
        0b000 | 0b100 => {
            let off = sext(u64::from(bits(raw, 25, 0)), 26) << 2;
            let t = i.pc.wrapping_add(off as u64);
            let call = top == 0b100;
            mn(i, if call { "bl" } else { "b" });
            i.ops[0] = Opd::Target(t);
            i.target = Some(t);
            i.flow = if call { Flow::Call } else { Flow::Jump };
            if call {
                i.writes |= 1 << 30;
            }
            Ok(())
        }
        0b001 | 0b101 => {
            let sf = top == 0b101;
            let rt = bits(raw, 4, 0);
            let off = sext(u64::from(bits(raw, 23, 5)), 19) << 2;
            if bits(raw, 25, 25) == 0 {
                mn(i, if bits(raw, 24, 24) == 1 { "cbnz" } else { "cbz" });
                let t = i.pc.wrapping_add(off as u64);
                i.ops = [gpr(rt, sf), Opd::Target(t), Opd::None, Opd::None, Opd::None];
                i.target = Some(t);
            } else {
                let off = sext(u64::from(bits(raw, 18, 5)), 14) << 2;
                let bit = (bits(raw, 31, 31) << 5) | bits(raw, 23, 19);
                mn(i, if bits(raw, 24, 24) == 1 { "tbnz" } else { "tbz" });
                let t = i.pc.wrapping_add(off as u64);
                i.ops = [gpr(rt, bit >= 32), Opd::Dec(i64::from(bit)), Opd::Target(t), Opd::None, Opd::None];
                i.target = Some(t);
            }
            i.flow = Flow::Cond;
            Ok(())
        }
        0b010 => {
            if bits(raw, 25, 25) != 0 || bits(raw, 4, 4) != 0 {
                return Err(Why::Other);
            }
            let off = sext(u64::from(bits(raw, 23, 5)), 19) << 2;
            let t = i.pc.wrapping_add(off as u64);
            mn(i, "b");
            i.cc = bits(raw, 3, 0) as u8;
            i.ops[0] = Opd::Target(t);
            i.target = Some(t);
            i.flow = Flow::Cond;
            Ok(())
        }
        0b110 => system(i),
        _ => Err(Why::Reserved),
    }
}

fn system(i: &mut Ins) -> R {
    let raw = i.raw;
    if bits(raw, 31, 24) == 0b1101_0100 {
        // exception generation
        let (opc, ll) = (bits(raw, 23, 21), bits(raw, 1, 0));
        let imm = Opd::Imm(i64::from(bits(raw, 20, 5)));
        let name = match (opc, ll) {
            (0, 1) => "svc",
            (0, 2) => "hvc",
            (0, 3) => "smc",
            (1, 0) => "brk",
            (2, 0) => "hlt",
            (5, 1) => "dcps1",
            (5, 2) => "dcps2",
            (5, 3) => "dcps3",
            _ => return Err(Why::Reserved),
        };
        mn(i, name);
        i.ops[0] = imm;
        if matches!(name, "brk" | "hlt") {
            i.flow = Flow::Trap;
        }
        return Ok(());
    }
    if bits(raw, 31, 22) == 0b11_0101_0100 {
        let l = bits(raw, 21, 21);
        let (crm, op2, rt) = (bits(raw, 11, 8), bits(raw, 7, 5), bits(raw, 4, 0));
        let crn = bits(raw, 15, 12);
        let op1 = bits(raw, 18, 16);
        if bits(raw, 21, 19) == 0 && op1 == 3 && crn == 2 && rt == 31 {
            let code = (crm << 3) | op2;
            if let Some(&(_, n)) = HINTS.iter().find(|&&(c, _)| c == code) {
                mn(i, n);
            } else if code == 36 {
                mn(i, "bti j");
            } else if code == 38 {
                mn(i, "bti jc");
            } else {
                mn(i, "hint");
                i.ops[0] = Opd::Imm(i64::from(code));
            }
            return Ok(());
        }
        if bits(raw, 21, 19) == 0 && op1 == 3 && crn == 3 && rt == 31 {
            match op2 {
                2 => {
                    mn(i, "clrex");
                    if crm != 15 {
                        i.ops[0] = Opd::Imm(i64::from(crm));
                    }
                }
                4 => {
                    mn(i, "dsb");
                    i.ops[0] = barrier(crm);
                }
                5 => {
                    mn(i, "dmb");
                    i.ops[0] = barrier(crm);
                }
                6 => {
                    mn(i, "isb");
                    if crm != 15 {
                        i.ops[0] = Opd::Imm(i64::from(crm));
                    }
                }
                _ => return Err(Why::Other),
            }
            return Ok(());
        }
        if bits(raw, 20, 20) == 1 {
            // msr / mrs (register)
            if l == 1 {
                mn(i, "mrs");
                i.ops = [gpr(rt, true), sysreg(raw), Opd::None, Opd::None, Opd::None];
                w(i, rt);
            } else {
                mn(i, "msr");
                i.ops = [sysreg(raw), gpr(rt, true), Opd::None, Opd::None, Opd::None];
            }
            return Ok(());
        }
        if bits(raw, 21, 19) == 0b001 && l == 0 {
            let name = match (op1, crn, crm, op2) {
                (3, 7, 4, 1) => Some("dc zva"),
                (3, 7, 10, 1) => Some("dc cvac"),
                (3, 7, 11, 1) => Some("dc cvau"),
                (3, 7, 14, 1) => Some("dc civac"),
                (3, 7, 5, 1) => Some("ic ivau"),
                (0, 7, 5, 0) => Some("ic iallu"),
                _ => None,
            };
            if let Some(n) = name {
                mn(i, n);
                if rt != 31 || (crm, op2) != (5, 0) {
                    i.ops[0] = gpr(rt, true);
                }
                return Ok(());
            }
        }
        return Err(Why::Other);
    }
    if bits(raw, 31, 25) == 0b110_1011 {
        let (opc, op2, op3, rn, op4) =
            (bits(raw, 24, 21), bits(raw, 20, 16), bits(raw, 15, 10), bits(raw, 9, 5), bits(raw, 4, 0));
        if op2 != 0b11111 {
            return Err(Why::Reserved);
        }
        match (opc, op3, op4) {
            (0, 0, 0) => {
                mn(i, "br");
                i.ops[0] = gpr(rn, true);
                i.flow = Flow::JumpReg;
            }
            (1, 0, 0) => {
                mn(i, "blr");
                i.ops[0] = gpr(rn, true);
                i.flow = Flow::CallReg;
                i.writes |= 1 << 30;
            }
            (2, 0, 0) => {
                mn(i, "ret");
                if rn != 30 {
                    i.ops[0] = gpr(rn, true);
                }
                i.flow = Flow::Ret;
            }
            (4, 0, 0) if rn == 31 => {
                mn(i, "eret");
                i.flow = Flow::Ret;
            }
            (2, 2, 31) if rn == 31 => {
                mn(i, "retaa");
                i.flow = Flow::Ret;
            }
            (2, 3, 31) if rn == 31 => {
                mn(i, "retab");
                i.flow = Flow::Ret;
            }
            (0, 2, 31) => {
                mn(i, "braaz");
                i.ops[0] = gpr(rn, true);
                i.flow = Flow::JumpReg;
            }
            (1, 2, 31) => {
                mn(i, "blraaz");
                i.ops[0] = gpr(rn, true);
                i.flow = Flow::CallReg;
                i.writes |= 1 << 30;
            }
            _ => return Err(Why::Other),
        }
        return Ok(());
    }
    Err(Why::Other)
}
