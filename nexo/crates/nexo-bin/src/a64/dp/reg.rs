//! Data processing with registers: shifted and extended arithmetic, logical, conditional and multiply.

use super::super::{bits, gpr, gsp, Ins, Opd, Why, R};
use super::{mn, w};

fn shift_op(kind: u32, amt: u32) -> Opd {
    if amt == 0 && kind == 0 {
        Opd::None
    } else {
        Opd::Shift { kind: kind as u8, amt: amt as u8 }
    }
}

pub(in crate::a64) fn reg(i: &mut Ins) -> R {
    let raw = i.raw;
    let sf = bits(raw, 31, 31) == 1;
    let (rd, rn, rm) = (bits(raw, 4, 0), bits(raw, 9, 5), bits(raw, 20, 16));
    let none = Opd::None;
    if bits(raw, 28, 28) == 0 {
        let opc = bits(raw, 30, 29);
        let shift = bits(raw, 23, 22);
        let imm6 = bits(raw, 15, 10);
        if !sf && imm6 >= 32 {
            return Err(Why::Reserved);
        }
        if bits(raw, 24, 24) == 0 {
            // logical, shifted register
            let nbit = bits(raw, 21, 21);
            let s = shift_op(shift, imm6);
            w(i, rd);
            if opc == 1 && nbit == 0 && rn == 31 && shift == 0 && imm6 == 0 {
                mn(i, "mov");
                i.ops = [gpr(rd, sf), gpr(rm, sf), none, none, none];
            } else if opc == 1 && nbit == 1 && rn == 31 {
                mn(i, "mvn");
                i.ops = [gpr(rd, sf), gpr(rm, sf), s, none, none];
            } else if opc == 3 && nbit == 0 && rd == 31 {
                mn(i, "tst");
                i.ops = [gpr(rn, sf), gpr(rm, sf), s, none, none];
            } else {
                let names = [["and", "bic"], ["orr", "orn"], ["eor", "eon"], ["ands", "bics"]];
                mn(i, names[opc as usize][nbit as usize]);
                i.ops = [gpr(rd, sf), gpr(rn, sf), gpr(rm, sf), s, none];
            }
            return Ok(());
        }
        let (sub, s) = (bits(raw, 30, 30) == 1, bits(raw, 29, 29) == 1);
        if bits(raw, 21, 21) == 0 {
            // add/sub, shifted register
            if shift == 3 {
                return Err(Why::Reserved);
            }
            let sh = shift_op(shift, imm6);
            if s && rd == 31 {
                mn(i, if sub { "cmp" } else { "cmn" });
                i.ops = [gpr(rn, sf), gpr(rm, sf), sh, none, none];
            } else if sub && rn == 31 {
                mn(i, if s { "negs" } else { "neg" });
                i.ops = [gpr(rd, sf), gpr(rm, sf), sh, none, none];
                w(i, rd);
            } else {
                mn(i, [["add", "adds"], ["sub", "subs"]][sub as usize][s as usize]);
                i.ops = [gpr(rd, sf), gpr(rn, sf), gpr(rm, sf), sh, none];
                w(i, rd);
            }
            return Ok(());
        }
        // add/sub, extended register
        if shift != 0 {
            return Err(Why::Reserved);
        }
        let option = bits(raw, 15, 13);
        let amt = bits(raw, 12, 10);
        if amt > 4 {
            return Err(Why::Reserved);
        }
        let rm_x = option & 3 == 3;
        let uses_lsl = (rd == 31 && !s || rn == 31) && option == if sf { 3 } else { 2 };
        let ext = if uses_lsl {
            Opd::Ext { kind: 8, amt: amt as u8, show: false }
        } else {
            Opd::Ext { kind: option as u8, amt: amt as u8, show: false }
        };
        if s && rd == 31 {
            mn(i, if sub { "cmp" } else { "cmn" });
            i.ops = [gsp(rn, sf), gpr(rm, sf && rm_x), ext, none, none];
        } else {
            mn(i, [["add", "adds"], ["sub", "subs"]][sub as usize][s as usize]);
            let d = if s { gpr(rd, sf) } else { gsp(rd, sf) };
            i.ops = [d, gsp(rn, sf), gpr(rm, sf && rm_x), ext, none];
            w(i, rd);
        }
        return Ok(());
    }
    let op2 = bits(raw, 24, 21);
    match op2 {
        0b0000 => {
            if bits(raw, 15, 10) != 0 {
                return Err(Why::Reserved);
            }
            let (sub, s) = (bits(raw, 30, 30) == 1, bits(raw, 29, 29) == 1);
            w(i, rd);
            if sub && rn == 31 {
                mn(i, if s { "ngcs" } else { "ngc" });
                i.ops = [gpr(rd, sf), gpr(rm, sf), none, none, none];
            } else {
                mn(i, [["adc", "adcs"], ["sbc", "sbcs"]][sub as usize][s as usize]);
                i.ops = [gpr(rd, sf), gpr(rn, sf), gpr(rm, sf), none, none];
            }
            Ok(())
        }
        0b0010 => {
            if bits(raw, 29, 29) != 1 || bits(raw, 10, 10) != 0 || bits(raw, 4, 4) != 0 {
                return Err(Why::Reserved);
            }
            mn(i, if bits(raw, 30, 30) == 1 { "ccmp" } else { "ccmn" });
            let second = if bits(raw, 11, 11) == 1 { Opd::Dec(i64::from(rm)) } else { gpr(rm, sf) };
            i.ops =
                [gpr(rn, sf), second, Opd::Dec(i64::from(bits(raw, 3, 0))), Opd::Cond(bits(raw, 15, 12) as u8), none];
            Ok(())
        }
        0b0100 => {
            if bits(raw, 29, 29) != 0 || bits(raw, 11, 11) != 0 {
                return Err(Why::Reserved);
            }
            let op = bits(raw, 30, 30);
            let o2 = bits(raw, 10, 10);
            let cond = bits(raw, 15, 12);
            w(i, rd);
            let inv = Opd::Cond((cond ^ 1) as u8);
            let same = rn == rm && cond < 14;
            match (op, o2) {
                (0, 0) => {
                    mn(i, "csel");
                    i.ops = [gpr(rd, sf), gpr(rn, sf), gpr(rm, sf), Opd::Cond(cond as u8), none];
                }
                (0, 1) if same && rn == 31 => {
                    mn(i, "cset");
                    i.ops = [gpr(rd, sf), inv, none, none, none];
                }
                (0, 1) if same => {
                    mn(i, "cinc");
                    i.ops = [gpr(rd, sf), gpr(rn, sf), inv, none, none];
                }
                (0, 1) => {
                    mn(i, "csinc");
                    i.ops = [gpr(rd, sf), gpr(rn, sf), gpr(rm, sf), Opd::Cond(cond as u8), none];
                }
                (1, 0) if same && rn == 31 => {
                    mn(i, "csetm");
                    i.ops = [gpr(rd, sf), inv, none, none, none];
                }
                (1, 0) if same => {
                    mn(i, "cinv");
                    i.ops = [gpr(rd, sf), gpr(rn, sf), inv, none, none];
                }
                (1, 0) => {
                    mn(i, "csinv");
                    i.ops = [gpr(rd, sf), gpr(rn, sf), gpr(rm, sf), Opd::Cond(cond as u8), none];
                }
                (1, 1) if same => {
                    mn(i, "cneg");
                    i.ops = [gpr(rd, sf), gpr(rn, sf), inv, none, none];
                }
                _ => {
                    mn(i, "csneg");
                    i.ops = [gpr(rd, sf), gpr(rn, sf), gpr(rm, sf), Opd::Cond(cond as u8), none];
                }
            }
            Ok(())
        }
        0b0110 => {
            w(i, rd);
            let opcode = bits(raw, 15, 10);
            if bits(raw, 30, 30) == 1 {
                if bits(raw, 29, 29) != 0 || rm != 0 {
                    return Err(Why::Other);
                }
                let name = match (opcode, sf) {
                    (0, _) => "rbit",
                    (1, _) => "rev16",
                    (2, true) => "rev32",
                    (2, false) | (3, true) => "rev",
                    (4, _) => "clz",
                    (5, _) => "cls",
                    _ => return Err(Why::Other),
                };
                mn(i, name);
                i.ops = [gpr(rd, sf), gpr(rn, sf), none, none, none];
                return Ok(());
            }
            if bits(raw, 29, 29) != 0 {
                return Err(Why::Reserved);
            }
            let name = match opcode {
                2 => "udiv",
                3 => "sdiv",
                8 => "lsl",
                9 => "lsr",
                10 => "asr",
                11 => "ror",
                16..=19 => ["crc32b", "crc32h", "crc32w", "crc32x"][(opcode - 16) as usize],
                20..=23 => ["crc32cb", "crc32ch", "crc32cw", "crc32cx"][(opcode - 20) as usize],
                _ => return Err(Why::Other),
            };
            mn(i, name);
            let crc = opcode >= 16;
            i.ops = if crc {
                [gpr(rd, false), gpr(rn, false), gpr(rm, opcode & 3 == 3), none, none]
            } else {
                [gpr(rd, sf), gpr(rn, sf), gpr(rm, sf), none, none]
            };
            Ok(())
        }
        _ if op2 >= 0b1000 => mul(i, sf, rd, rn, rm),
        _ => Err(Why::Other),
    }
}

fn mul(i: &mut Ins, sf: bool, rd: u32, rn: u32, rm: u32) -> R {
    let raw = i.raw;
    if bits(raw, 30, 29) != 0 {
        return Err(Why::Reserved);
    }
    let ra = bits(raw, 14, 10);
    let o0 = bits(raw, 15, 15);
    let op31 = bits(raw, 23, 21);
    let none = Opd::None;
    w(i, rd);
    match op31 {
        0 => {
            if ra == 31 {
                mn(i, if o0 == 0 { "mul" } else { "mneg" });
                i.ops = [gpr(rd, sf), gpr(rn, sf), gpr(rm, sf), none, none];
            } else {
                mn(i, if o0 == 0 { "madd" } else { "msub" });
                i.ops = [gpr(rd, sf), gpr(rn, sf), gpr(rm, sf), gpr(ra, sf), none];
            }
        }
        1 | 5 if sf => {
            let (u, base) = if op31 == 5 { ("u", 0) } else { ("s", 0) };
            let _ = base;
            let name = match (u, o0, ra == 31) {
                ("s", 0, true) => "smull",
                ("s", 1, true) => "smnegl",
                ("s", 0, false) => "smaddl",
                ("s", _, _) => "smsubl",
                (_, 0, true) => "umull",
                (_, 1, true) => "umnegl",
                (_, 0, false) => "umaddl",
                _ => "umsubl",
            };
            mn(i, name);
            i.ops = if ra == 31 {
                [gpr(rd, true), gpr(rn, false), gpr(rm, false), none, none]
            } else {
                [gpr(rd, true), gpr(rn, false), gpr(rm, false), gpr(ra, true), none]
            };
        }
        2 | 6 if sf && o0 == 0 && ra == 31 => {
            mn(i, if op31 == 2 { "smulh" } else { "umulh" });
            i.ops = [gpr(rd, true), gpr(rn, true), gpr(rm, true), none, none];
        }
        _ => return Err(Why::Other),
    }
    Ok(())
}
