use super::*;

impl Cpu {
    /// Run one integer instruction. `rip` already points past it. `Ok(false)` means the mnemonic is not one
    /// this core knows (the caller tries the vector unit next).
    pub(crate) fn exec(&mut self, mem: &mut Mem, ins: &Instruction) -> R<bool> {
        use Mnemonic as M;
        let m = ins.mnemonic();
        match m {
            M::Nop
            | M::Endbr64
            | M::Endbr32
            | M::Pause
            | M::Lfence
            | M::Mfence
            | M::Sfence
            | M::Prefetch
            | M::Prefetchnta
            | M::Prefetcht0
            | M::Prefetcht1
            | M::Prefetcht2
            | M::Prefetchw => {}
            M::Mov => {
                let s = Self::opsize(ins, 0);
                let v = self.read(mem, ins, 1, s)?;
                self.write(mem, ins, 0, s, v)?;
            }
            M::Movzx => {
                let (d, s) = (Self::opsize(ins, 0), Self::opsize(ins, 1));
                let v = self.read(mem, ins, 1, s)?;
                self.write(mem, ins, 0, d, v)?;
            }
            M::Movsx | M::Movsxd => {
                let (d, s) = (Self::opsize(ins, 0), Self::opsize(ins, 1));
                let v = sext(self.read(mem, ins, 1, s)?, s) as u64;
                self.write(mem, ins, 0, d, v)?;
            }
            M::Lea => {
                let d = Self::opsize(ins, 0);
                let a = ins.virtual_address(1, 0, |r, _, _| match r {
                    Register::FS | Register::GS => Some(0),
                    _ => self.reg(r).ok(),
                });
                self.write(mem, ins, 0, d, a.unwrap_or(0))?;
            }
            M::Push => {
                let s = match ins.op0_kind() {
                    OpKind::Register | OpKind::Memory => Self::opsize(ins, 0),
                    _ => 8,
                };
                if s != 8 {
                    return Err(Event::Unsupported(format!("push of {s} bytes")));
                }
                let v = self.read(mem, ins, 0, 8)?;
                self.push(mem, v)?;
            }
            M::Pop => {
                let s = Self::opsize(ins, 0);
                if s != 8 {
                    return Err(Event::Unsupported(format!("pop of {s} bytes")));
                }
                let v = self.pop(mem)?;
                self.write(mem, ins, 0, 8, v)?;
            }
            M::Xchg => {
                let s = Self::opsize(ins, 0);
                let a = self.read(mem, ins, 0, s)?;
                let b = self.read(mem, ins, 1, s)?;
                self.write(mem, ins, 0, s, b)?;
                self.write(mem, ins, 1, s, a)?;
            }
            M::Add | M::Adc | M::Sub | M::Sbb | M::Cmp | M::And | M::Or | M::Xor | M::Test => {
                let s = Self::opsize(ins, 0);
                let a = self.read(mem, ins, 0, s)?;
                let b = self.read(mem, ins, 1, s)?;
                let c = self.flag(CF) as u64;
                let r = match m {
                    M::Add => self.add_flags(a, b, 0, s),
                    M::Adc => self.add_flags(a, b, c, s),
                    M::Sub | M::Cmp => self.sub_flags(a, b, 0, s),
                    M::Sbb => self.sub_flags(a, b, c, s),
                    M::And | M::Test => a & b,
                    M::Or => a | b,
                    _ => a ^ b,
                };
                if matches!(m, M::And | M::Or | M::Xor | M::Test) {
                    self.logic(r, s);
                }
                if !matches!(m, M::Cmp | M::Test) {
                    self.write(mem, ins, 0, s, r)?;
                }
            }
            M::Inc | M::Dec => {
                let s = Self::opsize(ins, 0);
                let a = self.read(mem, ins, 0, s)?;
                let c = self.flag(CF);
                let r = if m == M::Inc { self.add_flags(a, 1, 0, s) } else { self.sub_flags(a, 1, 0, s) };
                self.set(CF, c);
                self.write(mem, ins, 0, s, r)?;
            }
            M::Neg => {
                let s = Self::opsize(ins, 0);
                let a = self.read(mem, ins, 0, s)?;
                let r = self.sub_flags(0, a, 0, s);
                self.write(mem, ins, 0, s, r)?;
            }
            M::Not => {
                let s = Self::opsize(ins, 0);
                let a = self.read(mem, ins, 0, s)?;
                self.write(mem, ins, 0, s, !a)?;
            }
            M::Shl | M::Sal | M::Shr | M::Sar | M::Rol | M::Ror | M::Rcl | M::Rcr => self.shift(mem, ins, m)?,
            M::Shld | M::Shrd => self.double_shift(mem, ins, m)?,
            M::Imul => self.imul(mem, ins)?,
            M::Mul => {
                let s = Self::opsize(ins, 0);
                let b = self.read(mem, ins, 0, s)? as u128;
                let a = (self.gpr[RAX] & mask(s)) as u128;
                let r = a * b;
                let hi = (r >> (s * 8)) as u64 & mask(s);
                self.store_wide(s, r as u64 & mask(s), hi);
                self.set(CF, hi != 0);
                self.set(OF, hi != 0);
            }
            M::Div | M::Idiv => self.divide(mem, ins, m == M::Idiv)?,
            M::Cbw => {
                let v = sext(self.gpr[RAX] & 0xff, 1) as u64;
                self.set_reg(Register::AX, v)?;
            }
            M::Cwde => {
                let v = sext(self.gpr[RAX] & 0xffff, 2) as u64;
                self.set_reg(Register::EAX, v)?;
            }
            M::Cdqe => self.gpr[RAX] = sext(self.gpr[RAX] & 0xffff_ffff, 4) as u64,
            M::Cwd => {
                let v = if self.gpr[RAX] & 0x8000 != 0 { 0xffff } else { 0 };
                self.set_reg(Register::DX, v)?;
            }
            M::Cdq => {
                let v = if self.gpr[RAX] & 0x8000_0000 != 0 { 0xffff_ffff } else { 0 };
                self.set_reg(Register::EDX, v)?;
            }
            M::Cqo => self.gpr[RDX] = if self.gpr[RAX] >> 63 != 0 { u64::MAX } else { 0 },
            M::Jmp => {
                self.rip = self.branch_target(mem, ins)?;
            }
            M::Call => {
                let t = self.branch_target(mem, ins)?;
                let back = ins.next_ip();
                self.push(mem, back)?;
                self.rip = t;
            }
            M::Ret => {
                let t = self.pop(mem)?;
                if ins.op_count() == 1 {
                    self.gpr[RSP] = self.gpr[RSP].wrapping_add(ins.immediate(0) & 0xffff);
                }
                self.rip = t;
            }
            M::Leave => {
                self.gpr[RSP] = self.gpr[RBP];
                self.gpr[RBP] = self.pop(mem)?;
            }
            M::Jrcxz | M::Jecxz => {
                let s = if m == M::Jrcxz { 8 } else { 4 };
                if self.gpr[RCX] & mask(s) == 0 {
                    self.rip = ins.near_branch_target();
                }
            }
            M::Loop | M::Loope | M::Loopne => {
                self.gpr[RCX] = self.gpr[RCX].wrapping_sub(1);
                let z = self.flag(ZF);
                let go = self.gpr[RCX] != 0 && (m == M::Loop || (m == M::Loope) == z);
                if go {
                    self.rip = ins.near_branch_target();
                }
            }
            M::Bt | M::Bts | M::Btr | M::Btc => self.bit_test(mem, ins, m)?,
            M::Bsf | M::Bsr | M::Tzcnt | M::Lzcnt | M::Popcnt => {
                let s = Self::opsize(ins, 0);
                let v = self.read(mem, ins, 1, s)?;
                let bits = (s * 8) as u64;
                match m {
                    M::Bsf | M::Bsr => {
                        self.set(ZF, v == 0);
                        if v != 0 {
                            let r = if m == M::Bsf { v.trailing_zeros() as u64 } else { 63 - v.leading_zeros() as u64 };
                            self.write(mem, ins, 0, s, r)?;
                        }
                    }
                    M::Tzcnt | M::Lzcnt => {
                        let r = if v == 0 {
                            bits
                        } else if m == M::Tzcnt {
                            v.trailing_zeros() as u64
                        } else {
                            v.leading_zeros() as u64 - (64 - bits)
                        };
                        self.set(CF, v == 0);
                        self.set(ZF, r == 0);
                        self.write(mem, ins, 0, s, r)?;
                    }
                    _ => {
                        let r = v.count_ones() as u64;
                        self.flags &= !ARITH;
                        self.set(ZF, v == 0);
                        self.write(mem, ins, 0, s, r)?;
                    }
                }
            }
            M::Bswap => {
                let s = Self::opsize(ins, 0);
                let v = self.read(mem, ins, 0, s)?;
                let r = if s == 8 { v.swap_bytes() } else { (v as u32).swap_bytes() as u64 };
                self.write(mem, ins, 0, s, r)?;
            }
            M::Cld => self.set(DF, false),
            M::Std => self.set(DF, true),
            M::Clc => self.set(CF, false),
            M::Stc => self.set(CF, true),
            M::Cmc => self.flags ^= CF,
            M::Xadd => {
                let s = Self::opsize(ins, 0);
                let a = self.read(mem, ins, 0, s)?;
                let b = self.read(mem, ins, 1, s)?;
                let r = self.add_flags(a, b, 0, s);
                self.write(mem, ins, 1, s, a)?;
                self.write(mem, ins, 0, s, r)?;
            }
            M::Cmpxchg => {
                let s = Self::opsize(ins, 0);
                let d = self.read(mem, ins, 0, s)?;
                let acc = self.gpr[RAX] & mask(s);
                self.sub_flags(acc, d, 0, s);
                if acc == d {
                    let v = self.read(mem, ins, 1, s)?;
                    self.write(mem, ins, 0, s, v)?;
                } else {
                    let acc_reg = match s {
                        1 => Register::AL,
                        2 => Register::AX,
                        4 => Register::EAX,
                        _ => Register::RAX,
                    };
                    self.set_reg(acc_reg, d)?;
                }
            }
            M::Sahf => {
                let ah = (self.gpr[RAX] >> 8) & 0xd5;
                self.flags = (self.flags & !0xd5) | ah;
            }
            M::Lahf => {
                let v = (self.flags & 0xd5) | 2;
                self.set_reg(Register::AH, v)?;
            }
            M::Hlt => return Err(Event::Trap("hlt")),
            M::Int3 => return Err(Event::Trap("int3")),
            M::Ud2 => return Err(Event::Trap("ud2")),
            M::Int | M::Int1 | M::Into => return Err(Event::Trap("int")),
            M::Syscall => return Err(Event::Syscall(self.gpr[RAX])),
            M::Movsb
            | M::Movsw
            | M::Movsq
            | M::Stosb
            | M::Stosw
            | M::Stosd
            | M::Stosq
            | M::Lodsb
            | M::Lodsw
            | M::Lodsd
            | M::Lodsq
            | M::Cmpsb
            | M::Cmpsw
            | M::Cmpsq
            | M::Scasb
            | M::Scasw
            | M::Scasd
            | M::Scasq => self.string_op(mem, ins, m)?,
            // these two names are also SSE instructions; the string forms have no register operand
            M::Movsd | M::Cmpsd if ins.op0_kind() != OpKind::Register && ins.op1_kind() != OpKind::Register => {
                self.string_op(mem, ins, m)?
            }
            _ => {
                if ins.condition_code() != ConditionCode::None {
                    return self.conditional(mem, ins);
                }
                return Ok(false);
            }
        }
        Ok(true)
    }
}
