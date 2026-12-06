//! Data processing with an immediate: adr/adrp, add/sub, logical (bitmask) immediates, moves, bitfields and extr.

use super::super::{bits, gpr, gsp, sext, Ins, Opd, Why, R};
use super::{mn, w};

/// The value a logical-immediate encoding stands for, or None when the encoding is undefined.
fn bitmask(n: u32, imms: u32, immr: u32, datasize: u32) -> Option<u64> {
    let x = (n << 6) | (!imms & 0x3f);
    if x == 0 {
        return None;
    }
    let len = 31 - x.leading_zeros();
    if len < 1 {
        return None;
    }
    let esize = 1u32 << len;
    if esize > datasize {
        return None;
    }
    let levels = esize - 1;
    let s = imms & levels;
    let r = immr & levels;
    if s == levels {
        return None;
    }
    let welem: u64 = if s + 1 >= 64 { u64::MAX } else { (1u64 << (s + 1)) - 1 };
    let emask: u64 = if esize >= 64 { u64::MAX } else { (1u64 << esize) - 1 };
    let rot = if r == 0 { welem } else { ((welem >> r) | (welem << (esize - r))) & emask };
    let mut out = 0u64;
    let mut at = 0;
    while at < datasize {
        out |= rot << at;
        at += esize;
    }
    Some(if datasize == 32 { out & 0xffff_ffff } else { out })
}

pub(in crate::a64) fn imm(i: &mut Ins) -> R {
    let raw = i.raw;
    let sf = bits(raw, 31, 31) == 1;
    let rd = bits(raw, 4, 0);
    let rn = bits(raw, 9, 5);
    match bits(raw, 25, 23) {
        0b000 | 0b001 => {
            let imm = sext(u64::from((bits(raw, 23, 5) << 2) | bits(raw, 30, 29)), 21);
            if sf {
                let page = (i.pc & !0xfff).wrapping_add((imm << 12) as u64);
                mn(i, "adrp");
                i.ops = [gpr(rd, true), Opd::Target(page), Opd::None, Opd::None, Opd::None];
                i.adrp = Some((rd as u8, page));
            } else {
                let a = i.pc.wrapping_add(imm as u64);
                mn(i, "adr");
                i.ops = [gpr(rd, true), Opd::Target(a), Opd::None, Opd::None, Opd::None];
                i.adr = Some((rd as u8, a));
            }
            w(i, rd);
            Ok(())
        }
        0b010 => {
            let (sub, s) = (bits(raw, 30, 30) == 1, bits(raw, 29, 29) == 1);
            let sh = bits(raw, 22, 22) == 1;
            let imm = u64::from(bits(raw, 21, 10));
            let v = if sh { imm << 12 } else { imm };
            let shift = if sh { Opd::Shift { kind: 0, amt: 12 } } else { Opd::None };
            if s && rd == 31 {
                mn(i, if sub { "cmp" } else { "cmn" });
                i.ops = [gsp(rn, sf), Opd::Imm(imm as i64), shift, Opd::None, Opd::None];
            } else if !sub && !s && !sh && imm == 0 && (rd == 31 || rn == 31) {
                mn(i, "mov");
                i.ops = [gsp(rd, sf), gsp(rn, sf), Opd::None, Opd::None, Opd::None];
                w(i, rd);
            } else {
                mn(
                    i,
                    match (sub, s) {
                        (false, false) => "add",
                        (false, true) => "adds",
                        (true, false) => "sub",
                        (true, true) => "subs",
                    },
                );
                let d = if s { gpr(rd, sf) } else { gsp(rd, sf) };
                i.ops = [d, gsp(rn, sf), Opd::Imm(imm as i64), shift, Opd::None];
                if !sub && !s {
                    i.addimm = Some((rd as u8, rn as u8, v));
                }
                w(i, rd);
            }
            Ok(())
        }
        0b100 => {
            let opc = bits(raw, 30, 29);
            let n = bits(raw, 22, 22);
            if !sf && n == 1 {
                return Err(Why::Reserved);
            }
            let v = bitmask(n, bits(raw, 15, 10), bits(raw, 21, 16), if sf { 64 } else { 32 }).ok_or(Why::Reserved)?;
            if opc == 3 && rd == 31 {
                mn(i, "tst");
                i.ops = [gpr(rn, sf), Opd::UImm(v), Opd::None, Opd::None, Opd::None];
            } else if opc == 1 && rn == 31 {
                mn(i, "mov");
                i.ops = [
                    gsp(rd, sf),
                    Opd::Imm(if sf { v as i64 } else { i64::from(v as u32 as i32) }),
                    Opd::None,
                    Opd::None,
                    Opd::None,
                ];
                w(i, rd);
            } else {
                mn(i, ["and", "orr", "eor", "ands"][opc as usize]);
                let d = if opc == 3 { gpr(rd, sf) } else { gsp(rd, sf) };
                i.ops = [d, gpr(rn, sf), Opd::UImm(v), Opd::None, Opd::None];
                w(i, rd);
            }
            Ok(())
        }
        0b101 => {
            let opc = bits(raw, 30, 29);
            let hw = bits(raw, 22, 21);
            if opc == 1 || (!sf && hw >= 2) {
                return Err(Why::Reserved);
            }
            let imm16 = u64::from(bits(raw, 20, 5));
            let shift = hw * 16;
            let mask = if sf { u64::MAX } else { 0xffff_ffff };
            let shown = if shift != 0 { Opd::Shift { kind: 0, amt: shift as u8 } } else { Opd::None };
            w(i, rd);
            match opc {
                0 => {
                    let v = !(imm16 << shift) & mask;
                    if (imm16 == 0 && hw != 0) || (!sf && imm16 == 0xffff && hw == 0) {
                        mn(i, "movn");
                        i.ops = [gpr(rd, sf), Opd::Imm(imm16 as i64), shown, Opd::None, Opd::None];
                    } else {
                        mn(i, "mov");
                        i.ops = [
                            gpr(rd, sf),
                            Opd::Imm(if sf { v as i64 } else { i64::from(v as u32 as i32) }),
                            Opd::None,
                            Opd::None,
                            Opd::None,
                        ];
                    }
                }
                2 => {
                    if imm16 == 0 && hw != 0 {
                        mn(i, "movz");
                        i.ops = [gpr(rd, sf), Opd::Imm(0), shown, Opd::None, Opd::None];
                    } else {
                        mn(i, "mov");
                        i.ops = [
                            gpr(rd, sf),
                            Opd::Imm(if sf {
                                (imm16 << shift) as i64
                            } else {
                                i64::from((imm16 << shift) as u32 as i32)
                            }),
                            Opd::None,
                            Opd::None,
                            Opd::None,
                        ];
                    }
                }
                _ => {
                    mn(i, "movk");
                    i.ops = [gpr(rd, sf), Opd::Imm(imm16 as i64), shown, Opd::None, Opd::None];
                }
            }
            Ok(())
        }
        0b110 => bitfield(i, sf, rd, rn),
        _ => {
            // extract
            if bits(raw, 30, 29) != 0 || bits(raw, 21, 21) != 0 || bits(raw, 22, 22) != u32::from(sf) {
                return Err(Why::Reserved);
            }
            let (rm, lsb) = (bits(raw, 20, 16), bits(raw, 15, 10));
            if !sf && lsb >= 32 {
                return Err(Why::Reserved);
            }
            w(i, rd);
            if rn == rm {
                mn(i, "ror");
                i.ops = [gpr(rd, sf), gpr(rn, sf), Opd::Dec(i64::from(lsb)), Opd::None, Opd::None];
            } else {
                mn(i, "extr");
                i.ops = [gpr(rd, sf), gpr(rn, sf), gpr(rm, sf), Opd::Dec(i64::from(lsb)), Opd::None];
            }
            Ok(())
        }
    }
}

fn bitfield(i: &mut Ins, sf: bool, rd: u32, rn: u32) -> R {
    let raw = i.raw;
    let opc = bits(raw, 30, 29);
    if opc == 3 || bits(raw, 22, 22) != u32::from(sf) {
        return Err(Why::Reserved);
    }
    let (immr, imms) = (bits(raw, 21, 16), bits(raw, 15, 10));
    let size = if sf { 64 } else { 32 };
    if !sf && (immr >= 32 || imms >= 32) {
        return Err(Why::Reserved);
    }
    w(i, rd);
    let d = |n: i64| Opd::Dec(n);
    let (rdo, rno) = (gpr(rd, sf), gpr(rn, sf));
    match opc {
        0 => {
            if imms == size - 1 {
                mn(i, "asr");
                i.ops = [rdo, rno, d(i64::from(immr)), Opd::None, Opd::None];
            } else if immr == 0 && matches!(imms, 7 | 15) || (immr == 0 && imms == 31 && sf) {
                mn(
                    i,
                    match imms {
                        7 => "sxtb",
                        15 => "sxth",
                        _ => "sxtw",
                    },
                );
                i.ops = [rdo, gpr(rn, false), Opd::None, Opd::None, Opd::None];
            } else if imms < immr {
                mn(i, "sbfiz");
                i.ops = [rdo, rno, d(i64::from((size - immr) % size)), d(i64::from(imms + 1)), Opd::None];
            } else {
                mn(i, "sbfx");
                i.ops = [rdo, rno, d(i64::from(immr)), d(i64::from(imms - immr + 1)), Opd::None];
            }
        }
        2 => {
            if imms != size - 1 && imms + 1 == immr {
                mn(i, "lsl");
                i.ops = [rdo, rno, d(i64::from(size - 1 - imms)), Opd::None, Opd::None];
            } else if imms == size - 1 {
                mn(i, "lsr");
                i.ops = [rdo, rno, d(i64::from(immr)), Opd::None, Opd::None];
            } else if !sf && immr == 0 && matches!(imms, 7 | 15) {
                mn(i, if imms == 7 { "uxtb" } else { "uxth" });
                i.ops = [rdo, rno, Opd::None, Opd::None, Opd::None];
            } else if imms < immr {
                mn(i, "ubfiz");
                i.ops = [rdo, rno, d(i64::from((size - immr) % size)), d(i64::from(imms + 1)), Opd::None];
            } else {
                mn(i, "ubfx");
                i.ops = [rdo, rno, d(i64::from(immr)), d(i64::from(imms - immr + 1)), Opd::None];
            }
        }
        _ => {
            if rn == 31 && imms < immr {
                mn(i, "bfc");
                i.ops = [rdo, d(i64::from((size - immr) % size)), d(i64::from(imms + 1)), Opd::None, Opd::None];
            } else if imms < immr {
                mn(i, "bfi");
                i.ops = [rdo, rno, d(i64::from((size - immr) % size)), d(i64::from(imms + 1)), Opd::None];
            } else {
                mn(i, "bfxil");
                i.ops = [rdo, rno, d(i64::from(immr)), d(i64::from(imms - immr + 1)), Opd::None];
            }
        }
    }
    Ok(())
}
