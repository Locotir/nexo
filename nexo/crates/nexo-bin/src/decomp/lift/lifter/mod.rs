//! The per-function lifter: one x86-64 instruction at a time to IR statements.

use super::*;

mod insn;
mod xmm;

impl<'a> Lifter<'a> {
    fn emit(&mut self, addr: u64, st: Stmt) {
        self.stmts.push(S { addr, st });
    }

    pub(super) fn assign(&mut self, addr: u64, v: Var, e: Expr) {
        self.emit(addr, Stmt::Assign(v, e));
    }

    fn reg_read(&self, r: Register) -> Expr {
        match reg_num(r) {
            Some((n, bits, false)) => {
                if n == 4 && bits == 64 {
                    if let Some(o) = self.st.rsp {
                        return Expr::StackAddr(o);
                    }
                }
                if n == 5 && bits == 64 {
                    if let Some(o) = self.st.rbp {
                        return Expr::StackAddr(o);
                    }
                }
                Expr::Var(Var::Reg(n), bits)
            }
            Some((n, _, true)) => Expr::Intr("high8", vec![Expr::Var(Var::Reg(n), 64)], 8),
            None if r.is_xmm() => Expr::Var(Var::Xmm(r.number() as u8), 64),
            None => Expr::Unknown(64),
        }
    }

    fn mem_addr(&mut self, i: &Instruction) -> Expr {
        let mut e: Option<Expr> = None;
        if i.is_ip_rel_memory_operand() {
            e = Some(Expr::Const(i.ip_rel_memory_address(), 64));
        } else if i.memory_base() != Register::None {
            let base = i.memory_base();
            let bv = if base.is_gpr64() {
                self.reg_read(base)
            } else {
                self.reg_read(base.full_register()).trunc(32).zext(64)
            };
            e = Some(bv);
        }
        if i.memory_index() != Register::None {
            let ix = i.memory_index();
            let mut v =
                if ix.is_gpr64() { self.reg_read(ix) } else { self.reg_read(ix.full_register()).trunc(32).zext(64) };
            let sc = i.memory_index_scale() as u64;
            if sc != 1 {
                v = Expr::bin(Bin::Mul, v, Expr::Const(sc, 64));
            }
            e = Some(match e {
                Some(x) => Expr::add(x, v),
                None => v,
            });
        }
        if !i.is_ip_rel_memory_operand() {
            let d = i.memory_displacement64();
            let disp = if d == 0 { None } else { Some(Expr::Const(d, 64)) };
            if let Some(d) = disp {
                e = Some(match e {
                    Some(x) => Expr::add(x, d),
                    None => d,
                });
            }
        }
        let mut e = e.unwrap_or(Expr::Const(0, 64));
        match i.segment_prefix() {
            Register::FS => e = Expr::add(Expr::SegBase(0), e),
            Register::GS => e = Expr::add(Expr::SegBase(1), e),
            _ => {}
        }
        simplify(e)
    }

    fn op_bits(&self, i: &Instruction, n: u32) -> Bits {
        match i.op_kind(n) {
            OpKind::Register => reg_num(i.op_register(n)).map(|x| x.1).unwrap_or(64),
            OpKind::Memory => mem_size_bits(i),
            _ => 0,
        }
    }

    fn imm(&self, i: &Instruction, n: u32, bits: Bits) -> Expr {
        konst(i.immediate(n), if bits == 0 { 64 } else { bits })
    }

    /// Read operand `n`; an immediate takes `hint` bits.
    pub(super) fn read(&mut self, i: &Instruction, n: u32, hint: Bits) -> Expr {
        match i.op_kind(n) {
            OpKind::Register => self.reg_read(i.op_register(n)),
            OpKind::Memory => {
                let a = self.mem_addr(i);
                self.escape_check(&a);
                a.load(mem_size_bits(i))
            }
            OpKind::NearBranch64 => Expr::Const(i.near_branch_target(), 64),
            _ => self.imm(i, n, hint),
        }
    }

    fn escape_check(&mut self, _a: &Expr) {}

    fn write_reg(&mut self, addr: u64, r: Register, v: Expr) {
        match reg_num(r) {
            Some((n, 64, _)) => {
                if n == 4 || (n == 5 && self.st.rbp.is_some()) {
                    // stack pointer arithmetic is tracked, not emitted
                    if n == 5 {
                        self.st.rbp = None;
                        self.assign(addr, Var::Reg(5), v.zext(64));
                    }
                    return;
                }
                if n == 5 {
                    self.st.rbp = None;
                }
                self.assign(addr, Var::Reg(n), v.zext(64));
            }
            Some((n, 32, _)) => {
                if n == 5 {
                    self.st.rbp = None;
                }
                self.assign(addr, Var::Reg(n), v.trunc(32).zext(64));
            }
            Some((n, w, false)) => {
                if n == 5 {
                    self.st.rbp = None;
                }
                let old = Expr::Var(Var::Reg(n), 64);
                self.assign(addr, Var::Reg(n), Expr::Insert(b(old), b(v.trunc(w))));
            }
            Some((n, _, true)) => {
                // ah, ch, dh, bh: keep the other bits through an intrinsic
                let old = Expr::Var(Var::Reg(n), 64);
                self.assign(addr, Var::Reg(n), Expr::Intr("set_high8", vec![old, v.trunc(8)], 64));
            }
            None if r.is_xmm() => {
                let n = r.number() as u8;
                self.assign(addr, Var::Xmm(n), v);
            }
            None => {}
        }
    }

    fn write(&mut self, addr: u64, i: &Instruction, n: u32, v: Expr) {
        match i.op_kind(n) {
            OpKind::Register => self.write_reg(addr, i.op_register(n), v),
            OpKind::Memory => {
                let a = self.mem_addr(i);
                let w = mem_size_bits(i);
                self.emit(addr, Stmt::Store(a, w, v.trunc(w)));
            }
            _ => {}
        }
    }

    fn set_flags(&mut self, addr: u64, ops: Expr, res: Expr) {
        self.assign(addr, Var::FlagOps, ops);
        self.assign(addr, Var::FlagRes, res);
    }

    /// After an instruction that writes its destination register, the result flags read the
    /// register: its operands may be overwritten, the register is what the next test sees.
    fn res_from_dest(&mut self, addr: u64, ins: &Instruction, bits: Bits, logic: bool) {
        if ins.op0_kind() != OpKind::Register || ins.op0_register().is_xmm() || bits < 8 {
            return;
        }
        let rd = self.read(ins, 0, bits);
        let kind = if logic { FlagKind::ResLogic } else { FlagKind::Res };
        self.assign(addr, Var::FlagRes, Expr::Flags(kind, b(rd.clone()), b(rd.clone())));
        if logic {
            self.assign(addr, Var::FlagOps, Expr::Flags(FlagKind::Logic, b(rd.clone()), b(rd)));
        }
    }

    fn flags_sub(&mut self, addr: u64, a: Expr, c: Expr) {
        let r = simplify(Expr::bin(Bin::Sub, a.clone(), c.clone()));
        self.set_flags(addr, Expr::Flags(FlagKind::Sub, b(a), b(c)), Expr::Flags(FlagKind::Res, b(r.clone()), b(r)));
    }

    fn flags_res(&mut self, addr: u64, r: Expr, logic: bool) {
        let ops = Expr::Flags(if logic { FlagKind::Logic } else { FlagKind::Res }, b(r.clone()), b(r.clone()));
        let res = Expr::Flags(if logic { FlagKind::ResLogic } else { FlagKind::Res }, b(r.clone()), b(r));
        self.set_flags(addr, ops, res);
    }

    fn raw(&mut self, ins: &Instruction) {
        self.raw += 1;
        let mut text = String::new();
        iced_x86::Formatter::format(&mut self.fmt, ins, &mut text);
        let mut uses = Vec::new();
        let mut defs = Vec::new();
        let mut mem = false;
        let info = self.info.info(ins);
        for u in info.used_registers() {
            let r = u.register();
            let v = if r.is_gpr() {
                let n = gpr_number(r);
                if n == 4 {
                    continue;
                }
                Var::Reg(n)
            } else if r.is_xmm() || r.is_ymm() || r.is_zmm() {
                Var::Xmm(r.number() as u8)
            } else {
                continue;
            };
            let partial = r.is_gpr() && r.size() < 4;
            match u.access() {
                OpAccess::Read | OpAccess::CondRead => uses.push(v),
                OpAccess::Write | OpAccess::CondWrite => {
                    defs.push(v);
                    if partial {
                        uses.push(v);
                    }
                }
                OpAccess::ReadWrite | OpAccess::ReadCondWrite => {
                    uses.push(v);
                    defs.push(v);
                }
                _ => {}
            }
        }
        for m in info.used_memory() {
            if matches!(
                m.access(),
                OpAccess::Write | OpAccess::CondWrite | OpAccess::ReadWrite | OpAccess::ReadCondWrite
            ) {
                mem = true;
            }
            // anything that touches the frame leaves its slot in memory
            let base = m.base();
            if (base == Register::RSP && self.st.rsp.is_some()) || (base == Register::RBP && self.st.rbp.is_some()) {
                let off = if base == Register::RSP { self.st.rsp } else { self.st.rbp }.unwrap_or(0);
                self.escapes.insert(off.wrapping_add(m.displacement() as i64));
            }
        }
        if ins.rflags_written() != 0 {
            defs.push(Var::FlagOps);
            defs.push(Var::FlagRes);
        }
        if ins.rflags_read() != 0 {
            uses.push(Var::FlagOps);
            uses.push(Var::FlagRes);
        }
        if ins.has_rep_prefix() || ins.has_repne_prefix() {
            mem = true;
        }
        let addr = ins.ip();
        self.emit(addr, Stmt::Raw { text, uses, defs, mem });
    }

    pub(super) fn call_expr(&mut self, ins: &Instruction) -> Expr {
        let target = match ins.op0_kind() {
            OpKind::NearBranch64 => {
                let t = ins.near_branch_target();
                Target::Direct(t)
            }
            OpKind::Memory
                if ins.is_ip_rel_memory_operand() && self.env.import_slot(ins.ip_rel_memory_address()).is_some() =>
            {
                Target::Import(self.env.import_slot(ins.ip_rel_memory_address()).unwrap_or(0))
            }
            _ => {
                let t = self.read(ins, 0, 64);
                Target::Indirect(t)
            }
        };
        Expr::Call(Box::new(Call { target, args: Vec::new(), addr: ins.ip(), known: false }))
    }

    pub(super) fn call_target_name(&self, e: &Expr) -> Option<String> {
        if let Expr::Call(c) = e {
            return match &c.target {
                Target::Direct(a) => self.env.name_of(*a),
                Target::Import(i) => Some(self.env.import_name(*i)),
                Target::Indirect(_) => None,
            };
        }
        None
    }

    fn do_call(&mut self, ins: &Instruction) -> bool {
        let addr = ins.ip();
        let call = self.call_expr(ins);
        let noret = self.call_target_name(&call).is_some_and(|n| is_noreturn(&n));
        self.assign(addr, RAX, call);
        let mut clob: Vec<Var> = self.abi.caller_saved().iter().map(|&r| Var::Reg(r)).collect();
        for x in 0..self.abi.xmm_clobbered() {
            clob.push(Var::Xmm(x));
        }
        clob.push(Var::FlagOps);
        clob.push(Var::FlagRes);
        self.emit(addr, Stmt::Clobber(clob));
        noret
    }
}
