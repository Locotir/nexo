//! `Lifter::lift`: one x86-64 instruction to IR statements, by mnemonic.

use super::super::*;

impl<'a> Lifter<'a> {
    /// Lift one non-terminating instruction (calls included). Returns true when execution does not continue.
    pub(in crate::decomp::lift) fn lift(&mut self, ins: &Instruction) -> bool {
        use Mnemonic as M;
        let addr = ins.ip();
        let m = ins.mnemonic();
        if m != M::Push && m != M::Sub && m != M::Nop && m != M::Endbr64 && m != M::Mov {
            self.in_prologue = false;
        }
        match m {
            M::Nop
            | M::Endbr64
            | M::Int3
            | M::Pause
            | M::Lfence
            | M::Mfence
            | M::Sfence
            | M::Prefetcht0
            | M::Prefetchw => {}
            M::Fnop => {}
            M::Mov => {
                // `mov rbp, rsp` starts a frame
                if ins.op0_kind() == OpKind::Register && ins.op0_register() == Register::RBP {
                    if let Some(o) = self.reg_to_off(ins) {
                        self.st.rbp = Some(o);
                        return false;
                    }
                }
                if ins.op0_kind() == OpKind::Register && ins.op0_register() == Register::RSP {
                    // mov rsp, rbp
                    if ins.op1_kind() == OpKind::Register && ins.op1_register() == Register::RBP {
                        if let Some(o) = self.st.rbp {
                            self.st.rsp = Some(o);
                            return false;
                        }
                    }
                    self.st.rsp = None;
                    self.raw(ins);
                    return false;
                }
                let bits = self.op_bits(ins, 0);
                let v = self.read(ins, 1, bits);
                self.write(addr, ins, 0, v);
            }
            M::Movzx => {
                let bits = self.op_bits(ins, 0);
                let v = self.read(ins, 1, 0).zext(bits);
                self.write(addr, ins, 0, v);
            }
            M::Movsx | M::Movsxd => {
                let bits = self.op_bits(ins, 0);
                let v = self.read(ins, 1, 0).sext(bits);
                self.write(addr, ins, 0, v);
            }
            M::Lea => {
                let a = self.mem_addr(ins);
                let bits = self.op_bits(ins, 0);
                let a = if let Expr::StackAddr(_) = a { a } else { a.trunc(bits.max(8)) };
                self.write(addr, ins, 0, a);
            }
            M::Add | M::Sub | M::And | M::Or | M::Xor => {
                // frame bookkeeping on the stack pointer
                if ins.op0_kind() == OpKind::Register && ins.op0_register() == Register::RSP {
                    if let (Some(o), true) =
                        (self.st.rsp, ins.op1_kind() != OpKind::Register && ins.op1_kind() != OpKind::Memory)
                    {
                        let v = ins.immediate(1) as i64;
                        match m {
                            M::Add => self.st.rsp = Some(o.wrapping_add(v)),
                            M::Sub => self.st.rsp = Some(o.wrapping_sub(v)),
                            _ => self.st.rsp = None,
                        }
                        return false;
                    }
                    self.st.rsp = None;
                    self.raw(ins);
                    return false;
                }
                let bits = self.op_bits(ins, 0);
                let a = self.read(ins, 0, bits);
                let c = self.read(ins, 1, bits);
                let (op, kind) = match m {
                    M::Add => (Bin::Add, FlagKind::Add),
                    M::Sub => (Bin::Sub, FlagKind::Sub),
                    M::And => (Bin::And, FlagKind::Logic),
                    M::Or => (Bin::Or, FlagKind::Logic),
                    _ => (Bin::Xor, FlagKind::Logic),
                };
                let c = if c.bits() != bits && c.bits() != 0 { c.sext(bits).trunc(bits) } else { c };
                let r = simplify(Expr::bin(op, a.clone(), c.clone()));
                match kind {
                    FlagKind::Logic => self.flags_res(addr, r.clone(), true),
                    FlagKind::Sub => self.flags_sub(addr, a, c),
                    _ => {
                        let ops = Expr::Flags(kind, b(a), b(c));
                        self.set_flags(addr, ops, Expr::Flags(FlagKind::Res, b(r.clone()), b(r.clone())));
                    }
                }
                self.write(addr, ins, 0, r);
                self.res_from_dest(addr, ins, bits, kind == FlagKind::Logic);
            }
            M::Inc | M::Dec => {
                let bits = self.op_bits(ins, 0);
                let a = self.read(ins, 0, bits);
                let (r, c) = if m == M::Inc {
                    (Expr::add(a.clone(), Expr::Const(1, bits)), Expr::Const(mask(bits), bits))
                } else {
                    (Expr::bin(Bin::Sub, a.clone(), Expr::Const(1, bits)), Expr::Const(1, bits))
                };
                let r = simplify(r);
                self.set_flags(
                    addr,
                    Expr::Flags(FlagKind::SubNoCf, b(a), b(c)),
                    Expr::Flags(FlagKind::Res, b(r.clone()), b(r.clone())),
                );
                self.write(addr, ins, 0, r);
                self.res_from_dest(addr, ins, bits, false);
            }
            M::Neg => {
                let bits = self.op_bits(ins, 0);
                let a = self.read(ins, 0, bits);
                let r = simplify(Expr::Un(Un::Neg, b(a.clone())));
                self.set_flags(
                    addr,
                    Expr::Flags(FlagKind::Sub, b(Expr::Const(0, bits)), b(a)),
                    Expr::Flags(FlagKind::Res, b(r.clone()), b(r.clone())),
                );
                self.write(addr, ins, 0, r);
            }
            M::Not => {
                let bits = self.op_bits(ins, 0);
                let a = self.read(ins, 0, bits);
                let r = simplify(Expr::Un(Un::Not, b(a)));
                self.write(addr, ins, 0, r);
            }
            M::Cmp => {
                let bits = self.op_bits(ins, 0);
                let a = self.read(ins, 0, bits);
                let c = self.read(ins, 1, bits);
                let c = if c.bits() != bits && c.bits() != 0 { c.sext(bits).trunc(bits) } else { c };
                self.flags_sub(addr, a, c);
            }
            M::Test => {
                let bits = self.op_bits(ins, 0);
                let a = self.read(ins, 0, bits);
                let c = self.read(ins, 1, bits);
                let r = simplify(Expr::bin(Bin::And, a, c));
                self.flags_res(addr, r, true);
            }
            M::Bt => {
                let bits = self.op_bits(ins, 0);
                let a = self.read(ins, 0, bits);
                let c = self.read(ins, 1, bits);
                self.assign(addr, Var::FlagOps, Expr::Flags(FlagKind::Bt, b(a), b(c)));
                self.assign(
                    addr,
                    Var::FlagRes,
                    Expr::Flags(FlagKind::Bt, b(Expr::Const(0, bits)), b(Expr::Const(0, bits))),
                );
            }
            M::Shl | M::Sal | M::Shr | M::Sar => {
                let bits = self.op_bits(ins, 0);
                let a = self.read(ins, 0, bits);
                let c = if ins.op_count() > 1 { self.read(ins, 1, 8) } else { Expr::Const(1, 8) };
                let c = c.zext(bits.max(8)).trunc(bits);
                let op = match m {
                    M::Shl | M::Sal => Bin::Shl,
                    M::Shr => Bin::Shr,
                    _ => Bin::Sar,
                };
                let r = simplify(Expr::bin(op, a, c));
                self.flags_res(addr, r.clone(), false);
                self.write(addr, ins, 0, r);
            }
            M::Rol | M::Ror => {
                let bits = self.op_bits(ins, 0);
                let a = self.read(ins, 0, bits);
                let c = self.read(ins, 1, 8).zext(bits.max(8)).trunc(bits);
                let name = if m == M::Rol { "rotl" } else { "rotr" };
                self.write(addr, ins, 0, Expr::Intr(name, vec![a, c], bits));
            }
            M::Imul if ins.op_count() >= 2 => {
                let bits = self.op_bits(ins, 0);
                let (x, y) = if ins.op_count() == 3 {
                    (self.read(ins, 1, bits), self.read(ins, 2, bits))
                } else {
                    (self.read(ins, 0, bits), self.read(ins, 1, bits))
                };
                let y = if y.bits() != bits { y.sext(bits).trunc(bits) } else { y };
                let r = simplify(Expr::bin(Bin::Mul, x, y));
                self.flags_res(addr, r.clone(), false);
                self.write(addr, ins, 0, r);
            }
            M::Imul | M::Mul => {
                let bits = self.op_bits(ins, 0);
                let x = self.read(ins, 0, bits);
                let a = Expr::Var(RAX_V, bits);
                let hi = Expr::Intr(if m == M::Mul { "umulh" } else { "smulh" }, vec![a.clone(), x.clone()], bits);
                let lo = simplify(Expr::bin(Bin::Mul, a, x));
                if bits == 8 {
                    self.raw(ins);
                } else {
                    self.assign(addr, RDX, hi.zext(64));
                    self.assign(addr, RAX, lo.zext(64));
                    self.assign(
                        addr,
                        Var::FlagOps,
                        Expr::Flags(FlagKind::Res, b(Expr::Const(0, 1)), b(Expr::Const(0, 1))),
                    );
                    self.assign(
                        addr,
                        Var::FlagRes,
                        Expr::Flags(FlagKind::Res, b(Expr::Const(0, 1)), b(Expr::Const(0, 1))),
                    );
                }
            }
            M::Div | M::Idiv => {
                let bits = self.op_bits(ins, 0);
                if bits < 32 {
                    self.raw(ins);
                } else {
                    let d = self.read(ins, 0, bits);
                    let n = Expr::Var(RAX_V, bits);
                    let (q, r) = if m == M::Div { (Bin::UDiv, Bin::UMod) } else { (Bin::SDiv, Bin::SMod) };
                    let rem = Expr::bin(r, n.clone(), d.clone());
                    let quo = Expr::bin(q, n, d);
                    self.assign(addr, RDX, simplify(rem).zext(64));
                    self.assign(addr, RAX, simplify(quo).zext(64));
                }
            }
            M::Cdq | M::Cqo => {
                let bits = if m == M::Cdq { 32 } else { 64 };
                let e = simplify(Expr::bin(Bin::Sar, Expr::Var(RAX_V, bits), Expr::Const(bits as u64 - 1, bits)));
                self.assign(addr, RDX, e.zext(64));
            }
            M::Cdqe => {
                self.assign(addr, RAX, Expr::Var(RAX_V, 32).sext(64));
            }
            M::Cwde => {
                self.assign(addr, RAX, Expr::Var(RAX_V, 16).sext(32).zext(64));
            }
            M::Cbw => {
                let e = Expr::Var(RAX_V, 8).sext(16);
                self.write_reg(addr, Register::AX, e);
            }
            M::Cwd => {
                let e = simplify(Expr::bin(Bin::Sar, Expr::Var(RAX_V, 16), Expr::Const(15, 16)));
                self.write_reg(addr, Register::DX, e);
            }
            M::Xchg => {
                let bits = self.op_bits(ins, 0);
                if ins.op0_kind() == OpKind::Register
                    && ins.op1_kind() == OpKind::Register
                    && ins.op0_register() == ins.op1_register()
                {
                    return false;
                }
                let a = self.read(ins, 0, bits);
                let c = self.read(ins, 1, bits);
                self.assign(addr, Var::Tmp(0), a.zext(64));
                self.write(addr, ins, 0, c);
                let t = Expr::Var(Var::Tmp(0), bits);
                self.write(addr, ins, 1, t);
            }
            M::Seta
            | M::Setae
            | M::Setb
            | M::Setbe
            | M::Sete
            | M::Setg
            | M::Setge
            | M::Setl
            | M::Setle
            | M::Setne
            | M::Setno
            | M::Setnp
            | M::Setns
            | M::Seto
            | M::Setp
            | M::Sets => {
                let c = flag_cond(cc_of(ins));
                self.write(addr, ins, 0, c.zext(8));
            }
            M::Cmova
            | M::Cmovae
            | M::Cmovb
            | M::Cmovbe
            | M::Cmove
            | M::Cmovg
            | M::Cmovge
            | M::Cmovl
            | M::Cmovle
            | M::Cmovne
            | M::Cmovno
            | M::Cmovnp
            | M::Cmovns
            | M::Cmovo
            | M::Cmovp
            | M::Cmovs => {
                let bits = self.op_bits(ins, 0);
                let src = self.read(ins, 1, bits);
                let old = self.read(ins, 0, bits);
                let c = flag_cond(cc_of(ins));
                let sel = Expr::Select(b(c), b(src), b(old));
                self.write(addr, ins, 0, sel);
            }
            M::Sbb
                if ins.op_count() == 2
                    && ins.op0_kind() == OpKind::Register
                    && ins.op1_kind() == OpKind::Register
                    && ins.op0_register() == ins.op1_register() =>
            {
                let bits = self.op_bits(ins, 0);
                let c = flag_cond(Cc::B).zext(bits);
                self.write(addr, ins, 0, simplify(Expr::Un(Un::Neg, b(c))));
            }
            M::Adc | M::Sbb => {
                let bits = self.op_bits(ins, 0);
                let a = self.read(ins, 0, bits);
                let c = self.read(ins, 1, bits);
                let c = if c.bits() != bits && c.bits() != 0 { c.sext(bits).trunc(bits) } else { c };
                let cf = flag_cond(Cc::B).zext(bits);
                let (op, other) = if m == M::Adc { (Bin::Add, Bin::Add) } else { (Bin::Sub, Bin::Sub) };
                let r = simplify(Expr::bin(other, simplify(Expr::bin(op, a, c)), cf));
                self.set_flags(addr, Expr::Unknown(0), Expr::Flags(FlagKind::Res, b(r.clone()), b(r.clone())));
                self.write(addr, ins, 0, r);
            }
            M::Push => {
                let v = self.read(ins, 0, 64);
                let Some(o) = self.st.rsp else {
                    self.raw(ins);
                    return false;
                };
                let o = o - 8;
                self.st.rsp = Some(o);
                if self.in_prologue && ins.op0_kind() == OpKind::Register {
                    let r = gpr_number(ins.op0_register());
                    if self.abi.callee_saved(r) {
                        self.saves.insert(o);
                    }
                }
                self.emit(addr, Stmt::Store(Expr::StackAddr(o), 64, v));
            }
            M::Pop => {
                let Some(o) = self.st.rsp else {
                    self.raw(ins);
                    return false;
                };
                self.st.rsp = Some(o + 8);
                let v = Expr::StackAddr(o).load(64);
                if ins.op0_register() == Register::RBP {
                    self.st.rbp = None;
                }
                self.write_reg(addr, ins.op0_register(), v);
            }
            M::Leave => {
                if let Some(o) = self.st.rbp {
                    self.st.rsp = Some(o + 8);
                    let v = Expr::StackAddr(o).load(64);
                    self.st.rbp = None;
                    self.assign(addr, Var::Reg(5), v);
                } else {
                    self.st.rsp = None;
                    self.raw(ins);
                }
            }
            M::Call => return self.do_call(ins),
            M::Movss | M::Movsd | M::Movaps | M::Movapd | M::Movups | M::Movdqa | M::Movdqu | M::Movq | M::Movd
                if self.simple_xmm(ins) =>
            {
                self.xmm_move(ins);
            }
            M::Pxor | M::Xorps | M::Xorpd
                if ins.op0_kind() == OpKind::Register
                    && ins.op1_kind() == OpKind::Register
                    && ins.op0_register() == ins.op1_register() =>
            {
                self.write_reg(addr, ins.op0_register(), Expr::Const(0, 64));
            }
            M::Addsd | M::Subsd | M::Mulsd | M::Divsd | M::Addss | M::Subss | M::Mulss | M::Divss => {
                let w: Bits = if matches!(m, M::Addsd | M::Subsd | M::Mulsd | M::Divsd) { 64 } else { 32 };
                let a = self.xmm_read(ins, 0, w);
                let c = self.xmm_read(ins, 1, w);
                let op = match m {
                    M::Addsd | M::Addss => Bin::FAdd,
                    M::Subsd | M::Subss => Bin::FSub,
                    M::Mulsd | M::Mulss => Bin::FMul,
                    _ => Bin::FDiv,
                };
                self.write_reg(addr, ins.op0_register(), Expr::bin(op, a, c));
            }
            M::Cvtsi2sd | M::Cvtsi2ss => {
                let bits = self.op_bits(ins, 1).max(32);
                let src = self.read(ins, 1, bits);
                let w: Bits = if m == M::Cvtsi2sd { 64 } else { 32 };
                self.write_reg(
                    addr,
                    ins.op0_register(),
                    Expr::Intr(if w == 64 { "(double)" } else { "(float)" }, vec![src], w),
                );
            }
            M::Cvttsd2si | M::Cvttss2si | M::Cvtsd2si | M::Cvtss2si => {
                let bits = self.op_bits(ins, 0);
                let w: Bits = if matches!(m, M::Cvttsd2si | M::Cvtsd2si) { 64 } else { 32 };
                let src = self.xmm_read(ins, 1, w);
                self.write(addr, ins, 0, Expr::Intr("(int)", vec![src], bits));
            }
            M::Cvtss2sd => {
                let src = self.xmm_read(ins, 1, 32);
                self.write_reg(addr, ins.op0_register(), Expr::Intr("(double)", vec![src], 64));
            }
            M::Cvtsd2ss => {
                let src = self.xmm_read(ins, 1, 64);
                self.write_reg(addr, ins.op0_register(), Expr::Intr("(float)", vec![src], 32));
            }
            M::Ucomisd | M::Comisd | M::Ucomiss | M::Comiss => {
                let w: Bits = if matches!(m, M::Ucomisd | M::Comisd) { 64 } else { 32 };
                let a = self.xmm_read(ins, 0, w);
                let c = self.xmm_read(ins, 1, w);
                self.assign(addr, Var::FlagOps, Expr::Flags(FlagKind::FCmp, b(a.clone()), b(c.clone())));
                self.assign(addr, Var::FlagRes, Expr::Flags(FlagKind::FCmp, b(a), b(c)));
            }
            _ => self.raw(ins),
        }
        false
    }
}
