//! The SSE moves the lifter models: frame-pointer offsets and scalar xmm reads and writes.

use super::super::*;

impl<'a> Lifter<'a> {
    /// `mov rbp, rsp` and `lea rbp, [rsp+x]`: the offset the frame pointer holds.
    pub(super) fn reg_to_off(&self, ins: &Instruction) -> Option<i64> {
        if ins.op1_kind() == OpKind::Register && ins.op1_register() == Register::RSP {
            return self.st.rsp;
        }
        None
    }

    pub(super) fn simple_xmm(&self, ins: &Instruction) -> bool {
        let reg_ok = |n: u32| match ins.op_kind(n) {
            OpKind::Register => {
                let r = ins.op_register(n);
                r.is_xmm() || r.is_gpr64() || r.is_gpr32()
            }
            OpKind::Memory => true,
            _ => false,
        };
        // packed moves of 16 bytes are left raw
        let packed = matches!(
            ins.mnemonic(),
            Mnemonic::Movaps | Mnemonic::Movapd | Mnemonic::Movups | Mnemonic::Movdqa | Mnemonic::Movdqu
        );
        if packed {
            let x = |n: u32| {
                ins.op_kind(n) == OpKind::Memory || (ins.op_kind(n) == OpKind::Register && ins.op_register(n).is_xmm())
            };
            return x(0) && x(1);
        }
        reg_ok(0) && reg_ok(1)
    }

    pub(super) fn xmm_bits(ins: &Instruction) -> Bits {
        match ins.mnemonic() {
            Mnemonic::Movaps | Mnemonic::Movapd | Mnemonic::Movups | Mnemonic::Movdqa | Mnemonic::Movdqu => 128,
            Mnemonic::Movss => 32,
            Mnemonic::Movd => 32,
            _ => 64,
        }
    }

    pub(super) fn xmm_read(&mut self, ins: &Instruction, n: u32, w: Bits) -> Expr {
        match ins.op_kind(n) {
            OpKind::Register => {
                let r = ins.op_register(n);
                if r.is_xmm() {
                    Expr::Var(Var::Xmm(r.number() as u8), w)
                } else {
                    self.reg_read(r)
                }
            }
            OpKind::Memory => {
                let a = self.mem_addr(ins);
                a.load(w)
            }
            _ => Expr::Unknown(w),
        }
    }

    pub(super) fn xmm_move(&mut self, ins: &Instruction) {
        let addr = ins.ip();
        let w = Self::xmm_bits(ins);
        let v = self.xmm_read(ins, 1, w);
        match ins.op_kind(0) {
            OpKind::Register => {
                let r = ins.op_register(0);
                if r.is_xmm() {
                    let v = if ins.op_kind(1) == OpKind::Register && !ins.op_register(1).is_xmm() {
                        Expr::Intr("as_float", vec![v], w)
                    } else {
                        v
                    };
                    self.assign(addr, Var::Xmm(r.number() as u8), v);
                } else {
                    let v = if v.bits() != w { v.trunc(w) } else { v };
                    self.write_reg(addr, r, Expr::Intr("as_int", vec![v], w).zext(64));
                }
            }
            OpKind::Memory => {
                let a = self.mem_addr(ins);
                self.emit(addr, Stmt::Store(a, w, v.trunc(w)));
            }
            _ => self.raw(ins),
        }
    }
}
