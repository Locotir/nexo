use super::*;

impl Cpu {
    pub(super) fn conditional(&mut self, mem: &mut Mem, ins: &Instruction) -> R<bool> {
        let ok = self.cond(ins.condition_code());
        // a jcc branches, a setcc has one operand, a cmovcc two (other instructions with a condition, such as
        // the x87 fcmov, are refused below by the operand checks)
        if ins.flow_control() == iced_x86::FlowControl::ConditionalBranch && ins.op0_kind() == OpKind::NearBranch64 {
            if ok {
                self.rip = ins.near_branch_target();
            }
        } else if ins.op_count() == 1 && Self::opsize(ins, 0) == 1 && !ins.op_register(0).is_vector_register() {
            self.write(mem, ins, 0, 1, ok as u64)?;
        } else if ins.op_count() == 2
            && ins.op0_kind() == OpKind::Register
            && ins.op_register(0).is_gpr()
            && matches!(ins.op1_kind(), OpKind::Register | OpKind::Memory)
        {
            let s = Self::opsize(ins, 0);
            // the source is read even when the move does not happen, like the CPU does
            let v = self.read(mem, ins, 1, s)?;
            if ok {
                self.write(mem, ins, 0, s, v)?;
            } else if s == 4 {
                // a 32-bit cmov clears the upper half of the destination either way
                let d = self.read(mem, ins, 0, 4)?;
                self.write(mem, ins, 0, 4, d)?;
            }
        } else {
            return Ok(false);
        }
        Ok(true)
    }

    pub(super) fn branch_target(&self, mem: &Mem, ins: &Instruction) -> R<u64> {
        match ins.op0_kind() {
            OpKind::NearBranch64 | OpKind::NearBranch32 | OpKind::NearBranch16 => Ok(ins.near_branch_target()),
            OpKind::Register | OpKind::Memory => self.read(mem, ins, 0, 8),
            k => Err(Event::Unsupported(format!("far branch ({k:?})"))),
        }
    }

    /// Low and high halves of a widening multiply or a divide, into rax/rdx (or al/ah).
    pub(super) fn store_wide(&mut self, s: usize, lo: u64, hi: u64) {
        if s == 1 {
            let ax = (lo & 0xff) | ((hi & 0xff) << 8);
            let _ = self.set_reg(Register::AX, ax);
        } else {
            let (a, d) = match s {
                2 => (Register::AX, Register::DX),
                4 => (Register::EAX, Register::EDX),
                _ => (Register::RAX, Register::RDX),
            };
            let _ = self.set_reg(a, lo);
            let _ = self.set_reg(d, hi);
        }
    }

    pub(super) fn imul(&mut self, mem: &mut Mem, ins: &Instruction) -> R<()> {
        let s = Self::opsize(ins, 0);
        let bits = s * 8;
        match ins.op_count() {
            1 => {
                let b = sext(self.read(mem, ins, 0, s)?, s) as i128;
                let a = sext(self.gpr[RAX] & mask(s), s) as i128;
                let r = a * b;
                let lo = r as u64 & mask(s);
                let hi = (r >> bits) as u64 & mask(s);
                self.store_wide(s, lo, hi);
                let fits = sext(lo, s) as i128 == r;
                self.set(CF, !fits);
                self.set(OF, !fits);
            }
            n => {
                let (x, y) = if n == 2 { (0, 1) } else { (1, 2) };
                let a = sext(self.read(mem, ins, x, s)?, s) as i128;
                let b = sext(self.read(mem, ins, y, s)?, s) as i128;
                let r = a * b;
                let lo = r as u64 & mask(s);
                let fits = sext(lo, s) as i128 == r;
                self.szp(lo, s);
                self.set(CF, !fits);
                self.set(OF, !fits);
                self.write(mem, ins, 0, s, lo)?;
            }
        }
        Ok(())
    }

    pub(super) fn divide(&mut self, mem: &mut Mem, ins: &Instruction, signed: bool) -> R<()> {
        let s = Self::opsize(ins, 0);
        let bits = s * 8;
        let d = self.read(mem, ins, 0, s)?;
        if d == 0 {
            return Err(Event::DivideError);
        }
        let (lo, hi) = if s == 1 {
            (self.gpr[RAX] & 0xff, (self.gpr[RAX] >> 8) & 0xff)
        } else {
            (self.gpr[RAX] & mask(s), self.gpr[RDX] & mask(s))
        };
        let n = ((hi as u128) << bits) | lo as u128;
        if signed {
            let n = ((n << (128 - 2 * bits)) as i128) >> (128 - 2 * bits);
            let d = sext(d, s) as i128;
            let (q, r) = (n / d, n % d);
            let lim = 1i128 << (bits - 1);
            if q >= lim || q < -lim {
                return Err(Event::DivideError);
            }
            self.store_wide(s, q as u64 & mask(s), r as u64 & mask(s));
        } else {
            let (q, r) = (n / d as u128, n % d as u128);
            if q > mask(s) as u128 {
                return Err(Event::DivideError);
            }
            self.store_wide(s, q as u64, r as u64);
        }
        Ok(())
    }

    pub(super) fn shift(&mut self, mem: &mut Mem, ins: &Instruction, m: Mnemonic) -> R<()> {
        use Mnemonic as M;
        let s = Self::opsize(ins, 0);
        let bits = (s * 8) as u32;
        let a = self.read(mem, ins, 0, s)?;
        let raw = self.read(mem, ins, 1, 1)? as u32;
        let cnt = raw & if s == 8 { 0x3f } else { 0x1f };
        if cnt == 0 {
            return Ok(());
        }
        let top = |v: u64| v & msb(s) != 0;
        let r = match m {
            M::Shl | M::Sal => {
                let wide = (a as u128) << cnt;
                let r = wide as u64 & mask(s);
                let c = (wide >> bits) & 1 != 0;
                self.szp(r, s);
                self.set(CF, c);
                self.set(OF, top(r) != c);
                r
            }
            M::Shr => {
                let r = if cnt >= 64 { 0 } else { a >> cnt };
                let c = cnt <= 64 && (a as u128 >> (cnt - 1)) & 1 != 0;
                self.szp(r, s);
                self.set(CF, c);
                self.set(OF, top(a));
                r
            }
            M::Sar => {
                let v = sext(a, s) as i128;
                let r = (v >> cnt) as u64 & mask(s);
                let c = (v >> (cnt - 1)) & 1 != 0;
                self.szp(r, s);
                self.set(CF, c);
                self.set(OF, false);
                r
            }
            M::Rol | M::Ror => {
                let n = cnt % bits;
                let r = if n == 0 {
                    a
                } else if m == M::Rol {
                    ((a << n) | (a >> (bits - n))) & mask(s)
                } else {
                    ((a >> n) | (a << (bits - n))) & mask(s)
                };
                if m == M::Rol {
                    let c = r & 1 != 0;
                    self.set(CF, c);
                    self.set(OF, top(r) != c);
                } else {
                    self.set(CF, top(r));
                    self.set(OF, top(r) != (r & (msb(s) >> 1) != 0));
                }
                r
            }
            _ => {
                // rcl / rcr: rotate through the carry, one bit at a time
                let n = cnt % (bits + 1);
                let mut v = a;
                let mut c = self.flag(CF);
                for _ in 0..n {
                    if m == M::Rcl {
                        let out = top(v);
                        v = ((v << 1) | c as u64) & mask(s);
                        c = out;
                    } else {
                        let out = v & 1 != 0;
                        v = (v >> 1) | if c { msb(s) } else { 0 };
                        c = out;
                    }
                }
                self.set(CF, c);
                if m == M::Rcl {
                    self.set(OF, top(v) != c);
                } else {
                    self.set(OF, top(v) != (v & (msb(s) >> 1) != 0));
                }
                v
            }
        };
        self.write(mem, ins, 0, s, r)
    }

    pub(super) fn double_shift(&mut self, mem: &mut Mem, ins: &Instruction, m: Mnemonic) -> R<()> {
        let s = Self::opsize(ins, 0);
        let bits = (s * 8) as u32;
        let d = self.read(mem, ins, 0, s)?;
        let src = self.read(mem, ins, 1, s)?;
        let cnt = (self.read(mem, ins, 2, 1)? as u32) & if s == 8 { 0x3f } else { 0x1f };
        if cnt == 0 {
            return Ok(());
        }
        if cnt > bits {
            return Err(Event::Unsupported(format!("{:?} by {cnt} on {bits} bits", m).to_lowercase()));
        }
        let (r, c) = if m == Mnemonic::Shld {
            let v = ((d as u128) << bits) | src as u128;
            (((v << cnt) >> bits) as u64 & mask(s), (d as u128 >> (bits - cnt)) & 1 != 0)
        } else {
            let v = ((src as u128) << bits) | d as u128;
            ((v >> cnt) as u64 & mask(s), (d as u128 >> (cnt - 1)) & 1 != 0)
        };
        self.szp(r, s);
        self.set(CF, c);
        self.set(OF, (r ^ d) & msb(s) != 0);
        self.write(mem, ins, 0, s, r)
    }

    pub(super) fn bit_test(&mut self, mem: &mut Mem, ins: &Instruction, m: Mnemonic) -> R<()> {
        let s = Self::opsize(ins, 0);
        let bits = (s * 8) as i64;
        let off = self.read(mem, ins, 1, if ins.op1_kind() == OpKind::Register { s } else { 1 })?;
        let (addr_shift, bit) = if ins.op0_kind() == OpKind::Memory && ins.op1_kind() == OpKind::Register {
            let o = sext(off, s);
            (o.div_euclid(bits) * (s as i64), o.rem_euclid(bits) as u32)
        } else {
            (0, (off % bits as u64) as u32)
        };
        let (v, a) = if ins.op0_kind() == OpKind::Memory {
            let a = self.addr(ins, 0).wrapping_add(addr_shift as u64);
            (mem.read_u(a, s)?, Some(a))
        } else {
            (self.read(mem, ins, 0, s)?, None)
        };
        self.set(CF, (v >> bit) & 1 != 0);
        let r = match m {
            Mnemonic::Bts => v | (1 << bit),
            Mnemonic::Btr => v & !(1 << bit),
            Mnemonic::Btc => v ^ (1 << bit),
            _ => return Ok(()),
        };
        match a {
            Some(a) => mem.write_u(a, s, r)?,
            None => self.write(mem, ins, 0, s, r)?,
        }
        Ok(())
    }

    pub(super) fn string_op(&mut self, mem: &mut Mem, ins: &Instruction, m: Mnemonic) -> R<()> {
        use Mnemonic as M;
        let size = match m {
            M::Movsb | M::Stosb | M::Lodsb | M::Cmpsb | M::Scasb => 1,
            M::Movsw | M::Stosw | M::Lodsw | M::Cmpsw | M::Scasw => 2,
            M::Movsd | M::Stosd | M::Lodsd | M::Cmpsd | M::Scasd => 4,
            _ => 8,
        };
        let compares =
            matches!(m, M::Cmpsb | M::Cmpsw | M::Cmpsd | M::Cmpsq | M::Scasb | M::Scasw | M::Scasd | M::Scasq);
        let rep = ins.has_rep_prefix() || ins.has_repne_prefix();
        let step = if self.flag(DF) { (size as u64).wrapping_neg() } else { size as u64 };
        let src_base = if ins.op0_kind() == OpKind::MemorySegRSI || ins.op1_kind() == OpKind::MemorySegRSI {
            self.reg(ins.memory_segment())?
        } else {
            0
        };
        let mut first = true;
        loop {
            if rep && self.gpr[RCX] == 0 {
                break;
            }
            if !first {
                if self.budget == 0 {
                    return Err(Event::Budget);
                }
                self.budget -= 1;
                self.extra_steps += 1;
            }
            first = false;
            let (si, di) = (self.gpr[RSI], self.gpr[RDI]);
            match m {
                M::Movsb | M::Movsw | M::Movsd | M::Movsq => {
                    let v = mem.read_u(src_base.wrapping_add(si), size)?;
                    mem.write_u(di, size, v)?;
                    self.gpr[RSI] = si.wrapping_add(step);
                    self.gpr[RDI] = di.wrapping_add(step);
                }
                M::Stosb | M::Stosw | M::Stosd | M::Stosq => {
                    mem.write_u(di, size, self.gpr[RAX] & mask(size))?;
                    self.gpr[RDI] = di.wrapping_add(step);
                }
                M::Lodsb | M::Lodsw | M::Lodsd | M::Lodsq => {
                    let v = mem.read_u(src_base.wrapping_add(si), size)?;
                    let r = match size {
                        1 => Register::AL,
                        2 => Register::AX,
                        4 => Register::EAX,
                        _ => Register::RAX,
                    };
                    self.set_reg(r, v)?;
                    self.gpr[RSI] = si.wrapping_add(step);
                }
                M::Cmpsb | M::Cmpsw | M::Cmpsd | M::Cmpsq => {
                    let a = mem.read_u(src_base.wrapping_add(si), size)?;
                    let b = mem.read_u(di, size)?;
                    self.sub_flags(a, b, 0, size);
                    self.gpr[RSI] = si.wrapping_add(step);
                    self.gpr[RDI] = di.wrapping_add(step);
                }
                _ => {
                    let b = mem.read_u(di, size)?;
                    self.sub_flags(self.gpr[RAX] & mask(size), b, 0, size);
                    self.gpr[RDI] = di.wrapping_add(step);
                }
            }
            if !rep {
                break;
            }
            self.gpr[RCX] = self.gpr[RCX].wrapping_sub(1);
            if compares {
                let z = self.flag(ZF);
                if (ins.has_repe_prefix() && !z) || (ins.has_repne_prefix() && z) {
                    break;
                }
            }
        }
        Ok(())
    }
}
