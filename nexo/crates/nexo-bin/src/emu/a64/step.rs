//! One AArch64 instruction run, by mnemonic and operand shape.

use super::*;

impl Arm {
    pub(super) fn step(&mut self, mem: &mut Mem, ins: &Ins) -> Res<()> {
        let ops = &ins.ops;
        let mn = ins.mn.as_str();
        let x = is_x(&ops[0]);
        match mn {
            // hints that change nothing a function can see (pointer authentication is not modelled: signing
            // and checking are both skipped, so a signed return address stays valid)
            "nop" | "yield" | "dgh" | "esb" | "csdb" | "xpaclri" | "pacia1716" | "pacib1716" | "autia1716"
            | "autib1716" | "paciaz" | "paciasp" | "pacibz" | "pacibsp" | "autiaz" | "autiasp" | "autibz"
            | "autibsp" | "bti" | "bti c" | "bti j" | "bti jc" | "hint" | "dmb" | "dsb" | "isb" | "clrex" | "prfm"
            | "prfum" => Ok(()),
            "mov" => {
                let v = self.get(&ops[1])?;
                self.put(&ops[0], v)
            }
            "mvn" => {
                let v = self.shifted(self.get(&ops[1])?, &ops[2], x)?;
                self.put(&ops[0], !v)
            }
            "movz" => {
                let v = self.get(&ops[1])? << shift_amt(&ops[2]);
                self.put(&ops[0], v)
            }
            "movn" => {
                let v = self.get(&ops[1])? << shift_amt(&ops[2]);
                self.put(&ops[0], !v)
            }
            "movk" => {
                let sh = shift_amt(&ops[2]);
                let old = self.get(&ops[0])?;
                let v = (old & !(0xffffu64 << sh)) | ((self.get(&ops[1])? & 0xffff) << sh);
                self.put(&ops[0], v)
            }
            "adr" | "adrp" => {
                let v = self.get(&ops[1])?;
                self.put(&ops[0], v)
            }
            "add" | "adds" | "sub" | "subs" | "cmp" | "cmn" | "neg" | "negs" => {
                let sub = matches!(mn, "sub" | "subs" | "cmp" | "neg" | "negs");
                let set = matches!(mn, "adds" | "subs" | "cmp" | "cmn" | "negs");
                let has_d = !matches!(mn, "cmp" | "cmn");
                let neg = matches!(mn, "neg" | "negs");
                let k = usize::from(has_d);
                let (a, bi) = if neg { (0, 1) } else { (self.get(&ops[k])?, k + 1) };
                let b = self.operand2(&ops[bi], &ops[bi + 1], x)?;
                let r = if sub { self.add(a, mask(!b, x), 1, x, set) } else { self.add(a, b, 0, x, set) };
                if has_d {
                    self.put(&ops[0], r)?;
                }
                Ok(())
            }
            "adc" | "adcs" | "sbc" | "sbcs" | "ngc" | "ngcs" => {
                let sub = mn.starts_with("sb") || mn.starts_with("ng");
                let neg = mn.starts_with("ng");
                let (a, bi) = if neg { (0, 1) } else { (self.get(&ops[1])?, 2) };
                let b = self.get(&ops[bi])?;
                let cin = u64::from(self.c);
                let set = mn.ends_with('s');
                let r = if sub { self.add(a, mask(!b, x), cin, x, set) } else { self.add(a, b, cin, x, set) };
                self.put(&ops[0], r)
            }
            "and" | "ands" | "orr" | "eor" | "bic" | "bics" | "orn" | "eon" | "tst" => {
                let has_d = mn != "tst";
                let k = usize::from(has_d);
                let a = self.get(&ops[k])?;
                let mut b = self.shifted(self.get(&ops[k + 1])?, &ops[k + 2], x)?;
                if matches!(mn, "bic" | "bics" | "orn" | "eon") {
                    b = mask(!b, x);
                }
                let r = match mn {
                    "and" | "ands" | "bic" | "bics" | "tst" => a & b,
                    "orr" | "orn" => a | b,
                    _ => a ^ b,
                };
                if matches!(mn, "ands" | "bics" | "tst") {
                    self.logic_flags(r, x);
                }
                if has_d {
                    self.put(&ops[0], r)?;
                }
                Ok(())
            }
            "lsl" | "lsr" | "asr" | "ror" => {
                let v = self.get(&ops[1])?;
                let size: u64 = if x { 64 } else { 32 };
                let amt = match ops[2] {
                    Opd::Gpr { .. } => self.get(&ops[2])? % size,
                    Opd::Dec(n) => (n as u64) % size,
                    _ => return Err(shape()),
                };
                let kind = match mn {
                    "lsl" => 0,
                    "lsr" => 1,
                    "asr" => 2,
                    _ => 3,
                };
                let r = self.shifted(v, &Opd::Shift { kind, amt: amt as u8 }, x)?;
                self.put(&ops[0], r)
            }
            "ubfx" | "sbfx" => {
                let lsb = self.get(&ops[2])? as u32;
                let w = self.get(&ops[3])? as u32;
                let mut v = (self.get(&ops[1])? >> lsb) & low(w);
                if mn == "sbfx" {
                    v = sext(v, w);
                }
                self.put(&ops[0], v)
            }
            "ubfiz" | "sbfiz" => {
                let lsb = self.get(&ops[2])? as u32;
                let w = self.get(&ops[3])? as u32;
                let mut v = self.get(&ops[1])? & low(w);
                if mn == "sbfiz" {
                    v = sext(v, w);
                }
                self.put(&ops[0], v << lsb)
            }
            "bfi" => {
                let lsb = self.get(&ops[2])? as u32;
                let m = low(self.get(&ops[3])? as u32) << lsb;
                let v = (self.get(&ops[0])? & !m) | ((self.get(&ops[1])? << lsb) & m);
                self.put(&ops[0], v)
            }
            "bfxil" => {
                let lsb = self.get(&ops[2])? as u32;
                let m = low(self.get(&ops[3])? as u32);
                let v = (self.get(&ops[0])? & !m) | ((self.get(&ops[1])? >> lsb) & m);
                self.put(&ops[0], v)
            }
            "bfc" => {
                let lsb = self.get(&ops[1])? as u32;
                let m = low(self.get(&ops[2])? as u32) << lsb;
                let v = self.get(&ops[0])? & !m;
                self.put(&ops[0], v)
            }
            "sxtb" | "sxth" | "sxtw" => {
                let w = match mn {
                    "sxtb" => 8,
                    "sxth" => 16,
                    _ => 32,
                };
                let v = sext(self.get(&ops[1])?, w);
                self.put(&ops[0], v)
            }
            "uxtb" | "uxth" => {
                let v = self.get(&ops[1])? & if mn == "uxtb" { 0xff } else { 0xffff };
                self.put(&ops[0], v)
            }
            "extr" => {
                let (hi, lo) = (self.get(&ops[1])?, self.get(&ops[2])?);
                let lsb = self.get(&ops[3])? as u32;
                let size = if x { 64 } else { 32 };
                let v = if lsb == 0 { lo } else { (lo >> lsb) | (hi << (size - lsb)) };
                self.put(&ops[0], v)
            }
            "csel" | "csinc" | "csinv" | "csneg" => {
                let Opd::Cond(c) = ops[3] else { return Err(shape()) };
                let v = if self.holds(c) {
                    self.get(&ops[1])?
                } else {
                    let m = self.get(&ops[2])?;
                    match mn {
                        "csel" => m,
                        "csinc" => m.wrapping_add(1),
                        "csinv" => !m,
                        _ => m.wrapping_neg(),
                    }
                };
                self.put(&ops[0], v)
            }
            "cset" | "csetm" => {
                let Opd::Cond(c) = ops[1] else { return Err(shape()) };
                let v = if !self.holds(c) {
                    0
                } else if mn == "csetm" {
                    u64::MAX
                } else {
                    1
                };
                self.put(&ops[0], v)
            }
            "cinc" | "cinv" | "cneg" => {
                let Opd::Cond(c) = ops[2] else { return Err(shape()) };
                let n = self.get(&ops[1])?;
                let v = if !self.holds(c) {
                    n
                } else {
                    match mn {
                        "cinc" => n.wrapping_add(1),
                        "cinv" => !n,
                        _ => n.wrapping_neg(),
                    }
                };
                self.put(&ops[0], v)
            }
            "ccmp" | "ccmn" => {
                let Opd::Cond(c) = ops[3] else { return Err(shape()) };
                let Opd::Dec(f) = ops[2] else { return Err(shape()) };
                if self.holds(c) {
                    let a = self.get(&ops[0])?;
                    let b = mask(self.get(&ops[1])?, x);
                    if mn == "ccmp" {
                        self.add(a, mask(!b, x), 1, x, true);
                    } else {
                        self.add(a, b, 0, x, true);
                    }
                } else {
                    self.set_nzcv(f as u64);
                }
                Ok(())
            }
            "mul" | "mneg" | "madd" | "msub" => {
                let p = self.get(&ops[1])?.wrapping_mul(self.get(&ops[2])?);
                let v = match mn {
                    "mul" => p,
                    "mneg" => p.wrapping_neg(),
                    "madd" => self.get(&ops[3])?.wrapping_add(p),
                    _ => self.get(&ops[3])?.wrapping_sub(p),
                };
                self.put(&ops[0], v)
            }
            "smull" | "smnegl" | "smaddl" | "smsubl" | "umull" | "umnegl" | "umaddl" | "umsubl" => {
                let (a, b) = (self.get(&ops[1])?, self.get(&ops[2])?);
                let p = if mn.starts_with('s') {
                    (sext(a, 32) as i64).wrapping_mul(sext(b, 32) as i64) as u64
                } else {
                    a.wrapping_mul(b)
                };
                let acc = if matches!(ops[3], Opd::None) { 0 } else { self.get(&ops[3])? };
                let v = if mn.ends_with("negl") || mn.ends_with("subl") {
                    acc.wrapping_sub(p)
                } else {
                    acc.wrapping_add(p)
                };
                self.put(&ops[0], v)
            }
            "smulh" | "umulh" => {
                let (a, b) = (self.get(&ops[1])?, self.get(&ops[2])?);
                let hi = if mn == "smulh" {
                    ((i128::from(a as i64) * i128::from(b as i64)) >> 64) as u64
                } else {
                    ((u128::from(a) * u128::from(b)) >> 64) as u64
                };
                self.put(&ops[0], hi)
            }
            "udiv" | "sdiv" => {
                let (a, b) = (self.get(&ops[1])?, self.get(&ops[2])?);
                let v = if b == 0 {
                    0
                } else if mn == "udiv" {
                    a / b
                } else if x {
                    (a as i64).wrapping_div(b as i64) as u64
                } else {
                    u64::from((a as u32 as i32).wrapping_div(b as u32 as i32) as u32)
                };
                self.put(&ops[0], v)
            }
            "clz" | "cls" | "rbit" | "rev" | "rev16" | "rev32" => {
                let a = self.get(&ops[1])?;
                let v = match mn {
                    "clz" => u64::from(if x { a.leading_zeros() } else { (a as u32).leading_zeros() }),
                    "cls" => {
                        let size = if x { 64 } else { 32 };
                        let msb = (a >> (size - 1)) & 1;
                        let mut n = 0;
                        for i in (0..size - 1).rev() {
                            if (a >> i) & 1 != msb {
                                break;
                            }
                            n += 1;
                        }
                        n
                    }
                    "rbit" => {
                        if x {
                            a.reverse_bits()
                        } else {
                            u64::from((a as u32).reverse_bits())
                        }
                    }
                    "rev" => {
                        if x {
                            a.swap_bytes()
                        } else {
                            u64::from((a as u32).swap_bytes())
                        }
                    }
                    "rev16" => ((a & 0x00ff_00ff_00ff_00ff) << 8) | ((a >> 8) & 0x00ff_00ff_00ff_00ff),
                    _ => u64::from((a as u32).swap_bytes()) | (u64::from(((a >> 32) as u32).swap_bytes()) << 32),
                };
                self.put(&ops[0], v)
            }
            "b" => {
                let t = ins.target.ok_or_else(shape)?;
                if ins.cc == 0xff || self.holds(ins.cc) {
                    self.pc = t;
                }
                Ok(())
            }
            "bl" => {
                self.x[30] = ins.pc.wrapping_add(4);
                self.pc = ins.target.ok_or_else(shape)?;
                Ok(())
            }
            "br" => {
                self.pc = self.get(&ops[0])?;
                Ok(())
            }
            "blr" => {
                let t = self.get(&ops[0])?;
                self.x[30] = ins.pc.wrapping_add(4);
                self.pc = t;
                Ok(())
            }
            "ret" => {
                self.pc = if matches!(ops[0], Opd::None) { self.x[30] } else { self.get(&ops[0])? };
                Ok(())
            }
            "cbz" | "cbnz" => {
                let zero = self.get(&ops[0])? == 0;
                if zero == (mn == "cbz") {
                    self.pc = ins.target.ok_or_else(shape)?;
                }
                Ok(())
            }
            "tbz" | "tbnz" => {
                let v = self.get(&ops[0])?;
                let bit = self.get(&ops[1])? as u32;
                let set = ((v >> bit) & 1) == 1;
                if set == (mn == "tbnz") {
                    self.pc = ins.target.ok_or_else(shape)?;
                }
                Ok(())
            }
            "mrs" => match ops[1] {
                Opd::Sys(TPIDR_EL0) => self.put(&ops[0], 0),
                _ => Err(shape()),
            },
            "brk" => Err(Stop::Trap("breakpoint instruction (brk)")),
            "hlt" => Err(Stop::Trap("halt instruction (hlt)")),
            "udf" => Err(Stop::Trap("undefined instruction (udf)")),
            "ldp" | "ldnp" => self.pair(mem, ins, true, false),
            "stp" | "stnp" => self.pair(mem, ins, false, false),
            "ldpsw" => self.pair(mem, ins, true, true),
            _ => match single_kind(mn) {
                Some((load, size, signed)) => self.single(mem, ins, load, size, signed),
                None => Err(shape()),
            },
        }
    }
}
