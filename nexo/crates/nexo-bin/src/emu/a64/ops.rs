//! The AArch64 processor's operands, flags, conditions and memory accesses.

use super::*;

impl Arm {
    pub(super) fn new() -> Arm {
        Arm { x: [0; 31], sp: 0, pc: 0, n: false, z: false, c: false, v: false }
    }

    /// x0..x30 and sp, in one array (index 31 is sp).
    pub(super) fn regs(&self) -> [u64; 32] {
        let mut r = [0u64; 32];
        r[..31].copy_from_slice(&self.x);
        r[31] = self.sp;
        r
    }

    pub(super) fn nzcv(&self) -> u64 {
        (u64::from(self.n) << 3) | (u64::from(self.z) << 2) | (u64::from(self.c) << 1) | u64::from(self.v)
    }

    pub(super) fn set_nzcv(&mut self, f: u64) {
        self.n = f & 8 != 0;
        self.z = f & 4 != 0;
        self.c = f & 2 != 0;
        self.v = f & 1 != 0;
    }

    /// Register `n`: 31 is the zero register, or sp when `sp`.
    pub(super) fn reg(&self, n: u8, sp: bool) -> u64 {
        if n < 31 {
            self.x[n as usize]
        } else if sp {
            self.sp
        } else {
            0
        }
    }

    /// The value of a register or immediate operand, at the width the operand names.
    pub(super) fn get(&self, o: &Opd) -> Res<u64> {
        match *o {
            Opd::Gpr { n, x, sp } => Ok(mask(self.reg(n, sp), x)),
            Opd::Imm(v) | Opd::Dec(v) => Ok(v as u64),
            Opd::UImm(v) | Opd::Target(v) => Ok(v),
            _ => Err(shape()),
        }
    }

    /// Write a register operand: a w register gets the low 32 bits and a zero upper half; xzr takes it and drops it.
    pub(super) fn put(&mut self, o: &Opd, v: u64) -> Res<()> {
        match *o {
            Opd::Gpr { n, x, sp } => {
                let v = mask(v, x);
                if n < 31 {
                    self.x[n as usize] = v;
                } else if sp {
                    self.sp = v;
                }
                Ok(())
            }
            _ => Err(shape()),
        }
    }

    /// `v` shifted by the operand `sh` (none, or lsl/lsr/asr/ror by an amount) at width x or w.
    pub(super) fn shifted(&self, v: u64, sh: &Opd, x: bool) -> Res<u64> {
        match *sh {
            Opd::None => Ok(mask(v, x)),
            Opd::Shift { kind, amt } => {
                let size = if x { 64 } else { 32 };
                let amt = u32::from(amt);
                if amt >= size {
                    return Err(shape());
                }
                let v = mask(v, x);
                let r = match kind {
                    0 => v << amt,
                    1 => v >> amt,
                    2 => {
                        if x {
                            ((v as i64) >> amt) as u64
                        } else {
                            u64::from(((v as u32 as i32) >> amt) as u32)
                        }
                    }
                    3 => {
                        if x {
                            v.rotate_right(amt)
                        } else {
                            u64::from((v as u32).rotate_right(amt))
                        }
                    }
                    _ => return Err(shape()),
                };
                Ok(mask(r, x))
            }
            _ => Err(shape()),
        }
    }

    /// The second operand of add/sub: an immediate or a register, shifted or extended.
    pub(super) fn operand2(&self, o: &Opd, sh: &Opd, x: bool) -> Res<u64> {
        let v = self.get(o)?;
        if let Opd::Ext { kind, amt, .. } = *sh {
            let e = match kind {
                0 => v & 0xff,
                1 => v & 0xffff,
                2 => v & 0xffff_ffff,
                4 => sext(v, 8),
                5 => sext(v, 16),
                6 => sext(v, 32),
                _ => v,
            };
            return Ok(mask(e << u32::from(amt), x));
        }
        self.shifted(v, sh, x)
    }

    /// `a + b + cin` at width x or w (both already cut to it); sets NZCV when `set`.
    pub(super) fn add(&mut self, a: u64, b: u64, cin: u64, x: bool, set: bool) -> u64 {
        let (res, carry) = if x {
            let (s1, c1) = a.overflowing_add(b);
            let (s2, c2) = s1.overflowing_add(cin);
            (s2, c1 || c2)
        } else {
            let s = a + b + cin;
            (s & 0xffff_ffff, (s >> 32) != 0)
        };
        if set {
            let top = if x { 63 } else { 31 };
            self.n = ((res >> top) & 1) == 1;
            self.z = res == 0;
            self.c = carry;
            self.v = ((((a ^ res) & (b ^ res)) >> top) & 1) == 1;
        }
        res
    }

    /// The N and Z flags of a logical result; C and V clear.
    pub(super) fn logic_flags(&mut self, res: u64, x: bool) {
        self.n = ((res >> if x { 63 } else { 31 }) & 1) == 1;
        self.z = res == 0;
        self.c = false;
        self.v = false;
    }

    /// Whether condition code `cc` holds.
    pub(super) fn holds(&self, cc: u8) -> bool {
        let r = match cc >> 1 {
            0 => self.z,
            1 => self.c,
            2 => self.n,
            3 => self.v,
            4 => self.c && !self.z,
            5 => self.n == self.v,
            6 => self.n == self.v && !self.z,
            _ => true,
        };
        if (cc & 1) == 1 && cc != 15 {
            !r
        } else {
            r
        }
    }

    /// The address of a memory operand, and the new value of the base register for pre and post index.
    pub(super) fn address(&self, m: &AMem) -> Res<(u64, Option<(u8, u64)>)> {
        Ok(match *m {
            AMem::Off { base, off } => (self.reg(base, true).wrapping_add(off as u64), None),
            AMem::Pre { base, off } => {
                let a = self.reg(base, true).wrapping_add(off as u64);
                (a, Some((base, a)))
            }
            AMem::Post { base, off } => {
                let a = self.reg(base, true);
                (a, Some((base, a.wrapping_add(off as u64))))
            }
            AMem::Reg { base, idx, ext, shift } => {
                let r = self.reg(idx, false);
                let e = match ext {
                    2 => r & 0xffff_ffff,
                    6 => sext(r, 32),
                    _ => r,
                };
                (self.reg(base, true).wrapping_add(e << u32::from(shift)), None)
            }
            AMem::PostReg { .. } => return Err(shape()),
        })
    }

    pub(super) fn set_base(&mut self, wb: Option<(u8, u64)>) {
        if let Some((b, v)) = wb {
            if b < 31 {
                self.x[b as usize] = v;
            } else {
                self.sp = v;
            }
        }
    }

    /// `ldr`, `str` and their byte, half, signed, unscaled and literal forms.
    pub(super) fn single(&mut self, mem: &mut Mem, ins: &Ins, load: bool, size: u8, signed: bool) -> Res<()> {
        let Opd::Gpr { x: rx, .. } = ins.ops[0] else { return Err(shape()) };
        let (a, wb) = match ins.ops[1] {
            Opd::Mem(m) => self.address(&m)?,
            Opd::Target(t) => (t, None),
            _ => return Err(shape()),
        };
        let sz: usize = if size != 0 {
            usize::from(size)
        } else if rx {
            8
        } else {
            4
        };
        if load {
            let mut v = mem.read_u(a, sz).map_err(Stop::Fault)?;
            if signed {
                v = sext(v, 8 * sz as u32);
            }
            self.put(&ins.ops[0], v)?;
        } else {
            let v = self.get(&ins.ops[0])?;
            mem.write_u(a, sz, v).map_err(Stop::Fault)?;
        }
        self.set_base(wb);
        Ok(())
    }

    /// `ldp`, `stp`, `ldpsw`, `ldnp`, `stnp`.
    pub(super) fn pair(&mut self, mem: &mut Mem, ins: &Ins, load: bool, sw: bool) -> Res<()> {
        let Opd::Gpr { x: rx, .. } = ins.ops[0] else { return Err(shape()) };
        let Opd::Mem(m) = ins.ops[2] else { return Err(shape()) };
        let sz: usize = if sw || !rx { 4 } else { 8 };
        let (a, wb) = self.address(&m)?;
        let a2 = a.wrapping_add(sz as u64);
        if load {
            let mut v1 = mem.read_u(a, sz).map_err(Stop::Fault)?;
            let mut v2 = mem.read_u(a2, sz).map_err(Stop::Fault)?;
            if sw {
                v1 = sext(v1, 32);
                v2 = sext(v2, 32);
            }
            self.put(&ins.ops[0], v1)?;
            self.put(&ins.ops[1], v2)?;
        } else {
            let v1 = self.get(&ins.ops[0])?;
            let v2 = self.get(&ins.ops[1])?;
            mem.write_u(a, sz, v1).map_err(Stop::Fault)?;
            mem.write_u(a2, sz, v2).map_err(Stop::Fault)?;
        }
        self.set_base(wb);
        Ok(())
    }

    /// Run one instruction; pc is already the next one, and a branch overwrites it.
    pub(super) fn exec(&mut self, mem: &mut Mem, ins: &Ins) -> Res<()> {
        self.pc = ins.pc.wrapping_add(4);
        match self.step(mem, ins) {
            Err(Stop::Unsupported(d)) if d.is_empty() => Err(Stop::Unsupported(ins.text())),
            r => r,
        }
    }
}
