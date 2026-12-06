//! The AArch64 instructions with a lifting.

use super::*;

impl A64<'_> {
    /// Lift one non-terminating instruction (calls included). True when execution does not continue.
    pub(super) fn lift_ins(&mut self, ins: &Ins) -> bool {
        self.pc = ins.pc;
        let mn = ins.mn.as_str();
        if !matches!(mn, "stp" | "str" | "stur" | "sub" | "add" | "mov" | "movz" | "movk" | "nop" | "hint" | "bti")
            && !mn.starts_with("pac")
        {
            self.in_prologue = false;
        }
        match ins.flow {
            AFlow::Call => return self.do_call(Target::Direct(ins.target.unwrap_or(0))),
            AFlow::CallReg => {
                let Opd::Gpr { n, .. } = ins.ops[0] else {
                    self.raw_ins(ins);
                    return false;
                };
                let t = self.reg_target(n);
                return self.do_call(t);
            }
            _ => {}
        }
        if ins.undecoded.is_some() {
            self.raw_ins(ins);
            return false;
        }
        if NOPS.contains(&mn) {
            return false;
        }
        if !self.try_lift(ins, mn) {
            self.raw_ins(ins);
        }
        false
    }

    /// The instructions with a lifting. False (and nothing emitted) for any other shape.
    pub(super) fn try_lift(&mut self, ins: &Ins, mn: &str) -> bool {
        let o = ins.ops;
        let Opd::Gpr { n: dn, x: dx, sp: dsp } = o[0] else { return false };
        if o[1..]
            .iter()
            .any(|p| matches!(p, Opd::Fp { .. } | Opd::List { .. } | Opd::FImm(_) | Opd::Name(_) | Opd::Sys(_)))
        {
            return false;
        }
        let bits: Bits = if dx { 64 } else { 32 };
        match mn {
            "mov" => {
                if !is_src(o[1]) {
                    return false;
                }
                let v = self.val(o[1], bits);
                self.wr(dn, dx, dsp, v);
            }
            "movz" | "movn" | "movk" => {
                let imm = dec(o[1]).unwrap_or(0) as u64 & 0xffff;
                let amt = if let Opd::Shift { amt, .. } = o[2] { amt as u32 } else { 0 };
                let v = imm << amt;
                let r = match mn {
                    "movz" => konst(v, bits),
                    "movn" => konst(!v & mask(bits), bits),
                    _ => {
                        let old = self.rd(dn, dx, false);
                        let keep = konst(!(0xffffu64 << amt) & mask(bits), bits);
                        Expr::bin(Bin::Or, Expr::bin(Bin::And, old, keep), konst(v, bits))
                    }
                };
                self.wr(dn, dx, dsp, r);
            }
            "add" | "sub" | "adds" | "subs" => {
                if !is_gpr(o[1]) || !is_src(o[2]) {
                    return false;
                }
                let a = self.val(o[1], bits);
                let c = self.op2(ins, 2, bits);
                let sub = mn.starts_with("sub");
                let (op, kind) = if sub { (Bin::Sub, FlagKind::Sub) } else { (Bin::Add, FlagKind::Add) };
                if mn.ends_with('s') {
                    let r = self.arith_flags(op, kind, a, c);
                    self.wr(dn, dx, dsp, r);
                    self.res_from_dest(o[0], false);
                } else {
                    let r = simplify(Expr::bin(op, a, c));
                    self.wr(dn, dx, dsp, r);
                }
            }
            "cmp" | "cmn" => {
                if !is_src(o[1]) {
                    return false;
                }
                let a = self.rd(dn, dx, dsp);
                let c = self.op2(ins, 1, bits);
                if mn == "cmp" {
                    self.arith_flags(Bin::Sub, FlagKind::Sub, a, c);
                } else {
                    self.arith_flags(Bin::Add, FlagKind::Add, a, c);
                }
            }
            "tst" => {
                if !is_src(o[1]) {
                    return false;
                }
                let a = self.rd(dn, dx, dsp);
                let c = self.op2(ins, 1, bits);
                let r = simplify(Expr::bin(Bin::And, a, c));
                self.logic_flags(r);
            }
            "neg" | "negs" | "mvn" => {
                if !is_gpr(o[1]) {
                    return false;
                }
                let c = self.op2(ins, 1, bits);
                match mn {
                    "mvn" => {
                        let r = simplify(Expr::Un(Un::Not, b(c)));
                        self.wr(dn, dx, dsp, r);
                    }
                    "neg" => {
                        let r = simplify(Expr::bin(Bin::Sub, konst(0, bits), c));
                        self.wr(dn, dx, dsp, r);
                    }
                    _ => {
                        let r = self.arith_flags(Bin::Sub, FlagKind::Sub, konst(0, bits), c);
                        self.wr(dn, dx, dsp, r);
                        self.res_from_dest(o[0], false);
                    }
                }
            }
            "and" | "orr" | "eor" | "ands" | "bic" | "bics" | "orn" | "eon" => {
                if !is_gpr(o[1]) || !is_src(o[2]) {
                    return false;
                }
                let a = self.val(o[1], bits);
                let mut c = self.op2(ins, 2, bits);
                if matches!(mn, "bic" | "bics" | "orn" | "eon") {
                    c = simplify(Expr::Un(Un::Not, b(c)));
                }
                let op = match mn {
                    "and" | "ands" | "bic" | "bics" => Bin::And,
                    "orr" | "orn" => Bin::Or,
                    _ => Bin::Xor,
                };
                let r = simplify(Expr::bin(op, a, c));
                if matches!(mn, "ands" | "bics") {
                    self.logic_flags(r.clone());
                    self.wr(dn, dx, dsp, r);
                    self.res_from_dest(o[0], true);
                } else {
                    self.wr(dn, dx, dsp, r);
                }
            }
            "mul" | "mneg" | "madd" | "msub" => {
                if !is_gpr(o[1]) || !is_gpr(o[2]) {
                    return false;
                }
                let p = Expr::bin(Bin::Mul, self.val(o[1], bits), self.val(o[2], bits));
                let r = match mn {
                    "mul" => p,
                    "mneg" => Expr::Un(Un::Neg, b(p)),
                    _ => {
                        if !is_gpr(o[3]) {
                            return false;
                        }
                        let ra = self.val(o[3], bits);
                        Expr::bin(if mn == "madd" { Bin::Add } else { Bin::Sub }, ra, p)
                    }
                };
                self.wr(dn, dx, dsp, simplify(r));
            }
            "smull" | "umull" | "smaddl" | "umaddl" | "smsubl" | "umsubl" => {
                if !dx || !is_gpr(o[1]) || !is_gpr(o[2]) {
                    return false;
                }
                let sg = mn.starts_with('s');
                let ext = |e: Expr| if sg { e.sext(64) } else { e.zext(64) };
                let p = Expr::bin(Bin::Mul, ext(self.val(o[1], 32)), ext(self.val(o[2], 32)));
                let r = if matches!(mn, "smull" | "umull") {
                    p
                } else {
                    if !is_gpr(o[3]) {
                        return false;
                    }
                    let ra = self.val(o[3], 64);
                    Expr::bin(if mn.ends_with("addl") { Bin::Add } else { Bin::Sub }, ra, p)
                };
                self.wr(dn, dx, dsp, simplify(r));
            }
            "smulh" | "umulh" => {
                if !dx || !is_gpr(o[1]) || !is_gpr(o[2]) {
                    return false;
                }
                let r = Expr::Intr(
                    if mn == "smulh" { "smulh" } else { "umulh" },
                    vec![self.val(o[1], 64), self.val(o[2], 64)],
                    64,
                );
                self.wr(dn, dx, dsp, r);
            }
            "udiv" | "sdiv" => {
                if !is_gpr(o[1]) || !is_gpr(o[2]) {
                    return false;
                }
                let r = Expr::bin(
                    if mn == "udiv" { Bin::UDiv } else { Bin::SDiv },
                    self.val(o[1], bits),
                    self.val(o[2], bits),
                );
                self.wr(dn, dx, dsp, simplify(r));
            }
            "lsl" | "lsr" | "asr" | "ror" => {
                if !is_gpr(o[1]) || !is_src(o[2]) {
                    return false;
                }
                let a = self.val(o[1], bits);
                let k = self.val(o[2], bits);
                let r = match mn {
                    "lsl" => Expr::bin(Bin::Shl, a, k),
                    "lsr" => Expr::bin(Bin::Shr, a, k),
                    "asr" => Expr::bin(Bin::Sar, a, k),
                    _ => Expr::Intr("ror", vec![a, k], bits),
                };
                self.wr(dn, dx, dsp, simplify(r));
            }
            "ubfx" | "sbfx" | "ubfiz" | "sbfiz" => {
                let (Some(lsb), Some(w)) = (dec(o[2]), dec(o[3])) else { return false };
                let bw = bits as i64;
                if !is_gpr(o[1]) || lsb < 0 || w < 1 || lsb + w > bw {
                    return false;
                }
                let a = self.val(o[1], bits);
                let k = |v: i64| konst(v as u64, bits);
                let r = match mn {
                    "ubfx" => Expr::bin(Bin::And, Expr::bin(Bin::Shr, a, k(lsb)), konst(mask(w as Bits), bits)),
                    "sbfx" => Expr::bin(Bin::Sar, Expr::bin(Bin::Shl, a, k(bw - lsb - w)), k(bw - w)),
                    "ubfiz" => Expr::bin(Bin::Shl, Expr::bin(Bin::And, a, konst(mask(w as Bits), bits)), k(lsb)),
                    _ => Expr::bin(Bin::Shl, Expr::bin(Bin::Sar, Expr::bin(Bin::Shl, a, k(bw - w)), k(bw - w)), k(lsb)),
                };
                self.wr(dn, dx, dsp, simplify(r));
            }
            "sxtb" | "sxth" | "sxtw" | "uxtb" | "uxth" => {
                if !is_gpr(o[1]) {
                    return false;
                }
                let sb: Bits = match mn {
                    "sxtb" | "uxtb" => 8,
                    "sxth" | "uxth" => 16,
                    _ => 32,
                };
                let a = self.val(o[1], bits).trunc(sb);
                let r = if mn.starts_with('s') { a.sext(bits) } else { a.zext(bits) };
                self.wr(dn, dx, dsp, simplify(r));
            }
            "csel" | "csinc" | "csinv" | "csneg" => {
                let Opd::Cond(cc) = o[3] else { return false };
                if !is_gpr(o[1]) || !is_gpr(o[2]) {
                    return false;
                }
                let c = self.cond(cc);
                let a = self.val(o[1], bits);
                let m = self.val(o[2], bits);
                let alt = match mn {
                    "csel" => m,
                    "csinc" => Expr::bin(Bin::Add, m, konst(1, bits)),
                    "csinv" => Expr::Un(Un::Not, b(m)),
                    _ => Expr::Un(Un::Neg, b(m)),
                };
                self.wr(dn, dx, dsp, simplify(Expr::Select(b(c), b(a), b(alt))));
            }
            "cset" | "csetm" => {
                let Opd::Cond(cc) = o[1] else { return false };
                let c = self.cond(cc);
                let r = if mn == "cset" {
                    c.zext(bits)
                } else {
                    Expr::Select(b(c), b(konst(mask(bits), bits)), b(konst(0, bits)))
                };
                self.wr(dn, dx, dsp, simplify(r));
            }
            "cinc" | "cinv" | "cneg" => {
                let Opd::Cond(cc) = o[2] else { return false };
                if !is_gpr(o[1]) {
                    return false;
                }
                let c = self.cond(cc);
                let a = self.val(o[1], bits);
                let alt = match mn {
                    "cinc" => Expr::bin(Bin::Add, a.clone(), konst(1, bits)),
                    "cinv" => Expr::Un(Un::Not, b(a.clone())),
                    _ => Expr::Un(Un::Neg, b(a.clone())),
                };
                self.wr(dn, dx, dsp, simplify(Expr::Select(b(c), b(alt), b(a))));
            }
            "adr" | "adrp" => {
                let Some((r, addr)) = (if mn == "adr" { ins.adr } else { ins.adrp }) else { return false };
                self.wr(r, true, false, konst(addr, 64));
            }
            _ => return self.mem_ins(ins, mn),
        }
        true
    }
}
