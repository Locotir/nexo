//! The AArch64 lifter's building blocks: registers, operands, flags, conditions, memory and calls.

use super::*;

impl A64<'_> {
    pub(super) fn emit(&mut self, st: Stmt) {
        self.stmts.push(S { addr: self.pc, st });
    }

    pub(super) fn assign(&mut self, v: Var, e: Expr) {
        self.emit(Stmt::Assign(v, e));
    }

    pub(super) fn begin(&mut self, st: State, first: bool) {
        self.stmts.clear();
        self.st = st;
        self.in_prologue = first;
        self.known = [None; 32];
        self.imp = [None; 32];
    }

    /// Read register `n` (31 is the zero register unless `sp`).
    pub(super) fn rd(&self, n: u8, x: bool, sp: bool) -> Expr {
        let bits: Bits = if x { 64 } else { 32 };
        if n == 31 {
            if !sp {
                return konst(0, bits);
            }
            let full = match self.st.sp {
                Some(o) => Expr::StackAddr(o),
                None => Expr::Var(Var::Reg(31), 64),
            };
            return if x { full } else { full.trunc(32) };
        }
        if let Some(v) = self.known[n as usize] {
            return konst(v, bits);
        }
        if n == 29 && x {
            if let Some(o) = self.st.fp {
                return Expr::StackAddr(o);
            }
        }
        Expr::Var(Var::Reg(n), bits)
    }

    /// Write register `n`; a w write zero-extends.
    pub(super) fn wr(&mut self, n: u8, x: bool, sp: bool, v: Expr) {
        if n == 31 && !sp {
            return;
        }
        let v = if x { v.zext(64) } else { fit32(v).zext(64) };
        let v = simplify(v);
        if n == 31 {
            match v {
                Expr::StackAddr(o) => self.st.sp = Some(o),
                other => {
                    self.st.sp = None;
                    self.assign(Var::Reg(31), other);
                }
            }
            return;
        }
        if n == 29 {
            if let Expr::StackAddr(o) = v {
                self.st.fp = Some(o);
                self.known[29] = None;
                self.imp[29] = None;
                return;
            }
            self.st.fp = None;
        }
        self.known[n as usize] = v.as_const();
        self.imp[n as usize] = None;
        self.assign(Var::Reg(n), v);
    }

    pub(super) fn write_dest(&mut self, d: Opd, v: Expr) {
        if let Opd::Gpr { n, x, sp } = d {
            self.wr(n, x, sp, v);
        }
    }

    pub(super) fn val(&self, o: Opd, bits: Bits) -> Expr {
        match o {
            Opd::Gpr { n, x, sp } => self.rd(n, x, sp),
            Opd::Imm(i) | Opd::Dec(i) => konst(i as u64, bits),
            Opd::UImm(u) => konst(u, bits),
            Opd::Target(t) => konst(t, bits),
            _ => Expr::Unknown(bits),
        }
    }

    /// The flexible second operand at `ops[i]`: a register with its shift or extension, or an immediate.
    pub(super) fn op2(&self, ins: &Ins, i: usize, bits: Bits) -> Expr {
        let o = ins.ops[i];
        let m = ins.ops.get(i + 1).copied().unwrap_or(Opd::None);
        let v = self.val(o, bits);
        match (o, m) {
            (Opd::Gpr { .. }, Opd::Shift { kind, amt }) if amt > 0 => {
                let k = konst(amt as u64, bits);
                match kind {
                    1 => Expr::bin(Bin::Shr, v, k),
                    2 => Expr::bin(Bin::Sar, v, k),
                    3 => Expr::Intr("ror", vec![v, k], bits),
                    _ => Expr::bin(Bin::Shl, v, k),
                }
            }
            (Opd::Gpr { .. }, Opd::Ext { kind, amt, .. }) => {
                let e = if kind < 8 {
                    let sb: Bits = [8, 16, 32, 64][(kind & 3) as usize];
                    let e = if sb < v.bits() { v.trunc(sb) } else { v };
                    if kind < 4 {
                        e.zext(bits)
                    } else {
                        e.sext(bits)
                    }
                } else {
                    v
                };
                if amt > 0 {
                    Expr::bin(Bin::Shl, e, konst(amt as u64, bits))
                } else {
                    e
                }
            }
            (Opd::Imm(n), Opd::Shift { amt, .. }) => konst((n as u64) << amt, bits),
            _ => v,
        }
    }

    // ---- flags -------------------------------------------------------------------------------------------

    pub(super) fn flag_pair(&mut self, ops: Expr, res: Expr) {
        self.assign(Var::FlagOps, ops);
        self.assign(Var::FlagRes, res);
    }

    /// Set the flags of `a op c` (cmp, subs, cmn, adds); returns the result.
    pub(super) fn arith_flags(&mut self, op: Bin, kind: FlagKind, a: Expr, c: Expr) -> Expr {
        let r = simplify(Expr::bin(op, a.clone(), c.clone()));
        self.flag_pair(Expr::Flags(kind, b(a), b(c)), Expr::Flags(FlagKind::Res, b(r.clone()), b(r.clone())));
        self.st.add_flags = kind != FlagKind::Sub;
        r
    }

    /// Set the flags of a logic result (tst, ands, bics): carry and overflow are clear.
    pub(super) fn logic_flags(&mut self, r: Expr) {
        self.flag_pair(
            Expr::Flags(FlagKind::Logic, b(r.clone()), b(r.clone())),
            Expr::Flags(FlagKind::ResLogic, b(r.clone()), b(r)),
        );
        self.st.add_flags = true;
    }

    /// After the destination is written the result flags read it: the operands may be gone.
    pub(super) fn res_from_dest(&mut self, d: Opd, logic: bool) {
        let Opd::Gpr { n, x, sp } = d else { return };
        if n == 31 && !sp {
            return;
        }
        let rd = self.rd(n, x, sp);
        let kind = if logic { FlagKind::ResLogic } else { FlagKind::Res };
        self.assign(Var::FlagRes, Expr::Flags(kind, b(rd.clone()), b(rd.clone())));
        if logic {
            self.assign(Var::FlagOps, Expr::Flags(FlagKind::Logic, b(rd.clone()), b(rd)));
        }
    }

    /// An arm condition as an x86 one over the flag variables. After subtraction the carry is NOT-borrow, the
    /// x86 `ae`; after an add-like or logic instruction it is the x86 carry, `b`.
    pub(super) fn cond(&self, cc: u8) -> Expr {
        let add = self.st.add_flags;
        let f = flag_cond;
        match cc & 15 {
            0 => f(Cc::E),
            1 => f(Cc::NE),
            2 => f(if add { Cc::B } else { Cc::AE }),
            3 => f(if add { Cc::AE } else { Cc::B }),
            4 => f(Cc::S),
            5 => f(Cc::NS),
            6 => f(Cc::O),
            7 => f(Cc::NO),
            8 => {
                if add {
                    Expr::bin(Bin::LAnd, f(Cc::B), f(Cc::NE))
                } else {
                    f(Cc::A)
                }
            }
            9 => {
                if add {
                    Expr::bin(Bin::LOr, f(Cc::AE), f(Cc::E))
                } else {
                    f(Cc::BE)
                }
            }
            10 => f(Cc::GE),
            11 => f(Cc::L),
            12 => f(Cc::G),
            13 => f(Cc::LE),
            _ => Expr::Const(1, 1),
        }
    }

    pub(super) fn branch_cond(&self, ins: &Ins) -> Option<Expr> {
        let o = ins.ops;
        let e = match ins.mn.as_str() {
            "b" if ins.cc != 0xff => self.cond(ins.cc),
            "cbz" | "cbnz" => {
                let Opd::Gpr { n, x, sp } = o[0] else { return None };
                let c = if ins.mn.as_str() == "cbz" { Cmp::Eq } else { Cmp::Ne };
                Expr::Cmp(c, b(self.rd(n, x, sp)), b(konst(0, width(o[0]))))
            }
            "tbz" | "tbnz" => {
                let Opd::Gpr { n, x, sp } = o[0] else { return None };
                let bits = width(o[0]);
                let bit = dec(o[1])?;
                if bit < 0 || bit >= bits as i64 {
                    return None;
                }
                let c = if ins.mn.as_str() == "tbz" { Cmp::Eq } else { Cmp::Ne };
                let m = Expr::bin(Bin::And, self.rd(n, x, sp), konst(1u64 << bit, bits));
                Expr::Cmp(c, b(m), b(konst(0, bits)))
            }
            _ => return None,
        };
        Some(simplify(e))
    }

    // ---- memory ------------------------------------------------------------------------------------------

    pub(super) fn base_plus(&self, base: u8, off: i64) -> Expr {
        simplify(Expr::add(self.rd(base, true, true), konst(off as u64, 64)))
    }

    /// The address of a memory operand and the writeback (base, offset) to apply after the access.
    pub(super) fn addr_of(&mut self, m: Mem) -> (Expr, Option<(u8, i64)>) {
        match m {
            Mem::Off { base, off } => (self.base_plus(base, off), None),
            Mem::Pre { base, off } => {
                let nb = self.base_plus(base, off);
                self.wr(base, true, base == 31, nb);
                (self.rd(base, true, true), None)
            }
            Mem::Post { base, off } => (self.rd(base, true, true), Some((base, off))),
            Mem::Reg { base, idx, ext, shift } => {
                let ix = self.rd(idx, ext == 3 || ext == 7, false);
                let ix = match ext {
                    2 => ix.zext(64),
                    6 => ix.sext(64),
                    _ => ix,
                };
                let ix = if shift > 0 { Expr::bin(Bin::Mul, ix, konst(1u64 << shift, 64)) } else { ix };
                (simplify(Expr::add(self.rd(base, true, true), ix)), None)
            }
            Mem::PostReg { base, .. } => (self.rd(base, true, true), None),
        }
    }

    pub(super) fn writeback(&mut self, wb: Option<(u8, i64)>) {
        if let Some((base, off)) = wb {
            let nb = self.base_plus(base, off);
            self.wr(base, true, base == 31, nb);
        }
    }

    /// Loads and stores of general registers. False when the instruction is not one of them.
    pub(super) fn mem_ins(&mut self, ins: &Ins, mn: &str) -> bool {
        let o = ins.ops;
        let Opd::Gpr { n: t1, x: x1, .. } = o[0] else { return false };
        let (fixed, signed, store, pair): (Option<Bits>, bool, bool, bool) = match mn {
            "ldr" | "ldur" => (None, false, false, false),
            "str" | "stur" => (None, false, true, false),
            "ldrb" | "ldurb" => (Some(8), false, false, false),
            "strb" | "sturb" => (Some(8), false, true, false),
            "ldrh" | "ldurh" => (Some(16), false, false, false),
            "strh" | "sturh" => (Some(16), false, true, false),
            "ldrsb" | "ldursb" => (Some(8), true, false, false),
            "ldrsh" | "ldursh" => (Some(16), true, false, false),
            "ldrsw" | "ldursw" => (Some(32), true, false, false),
            "ldp" | "ldnp" => (None, false, false, true),
            "stp" | "stnp" => (None, false, true, true),
            "ldpsw" => (Some(32), true, false, true),
            _ => return false,
        };
        let (t2, mi) = if pair {
            match o[1] {
                Opd::Gpr { n, .. } => (n, 2),
                _ => return false,
            }
        } else {
            (0, 1)
        };
        let acc: Bits = fixed.unwrap_or(if x1 { 64 } else { 32 });
        let dest_bits: Bits = if x1 { 64 } else { 32 };
        let base_reg = match o[mi] {
            Opd::Mem(Mem::Off { base, .. } | Mem::Pre { base, .. } | Mem::Post { base, .. }) => Some(base),
            _ => None,
        };
        let (addr, wb) = match o[mi] {
            Opd::Mem(Mem::PostReg { .. }) => return false,
            Opd::Mem(m) => self.addr_of(m),
            Opd::Target(t) if !store && !pair => (konst(t, 64), None),
            _ => return false,
        };
        let count = if pair { 2 } else { 1 };
        let addrs = [addr.clone(), simplify(Expr::add(addr, konst((acc / 8) as u64, 64)))];
        let regs = [t1, t2];
        if store {
            for k in 0..count {
                let v = simplify(self.rd(regs[k], x1, false).trunc(acc));
                if self.in_prologue && x1 && (19..=30).contains(&regs[k]) {
                    if let Expr::StackAddr(off) = addrs[k] {
                        self.saves.insert(off);
                    }
                }
                self.emit(Stmt::Store(addrs[k].clone(), acc, v));
            }
        } else {
            let mut vals = Vec::new();
            for a in addrs.iter().take(count) {
                let ld = Expr::Load(b(a.clone()), acc);
                vals.push(if signed { ld.sext(dest_bits) } else { ld.zext(dest_bits) });
            }
            // `ldp x0, x1, [x0]`: the second register is written first, the base is still needed for its address
            let order: Vec<usize> = if pair && Some(t1) == base_reg { vec![1, 0] } else { (0..count).collect() };
            for k in order {
                self.wr(regs[k], x1, false, vals[k].clone());
            }
            if !pair && acc == 64 && x1 && t1 < 31 {
                if let Some(c) = addrs[0].as_const() {
                    if let Some(i) = self.env.import_slot(c) {
                        self.imp[t1 as usize] = Some(i);
                    }
                }
            }
        }
        self.writeback(wb);
        true
    }

    // ---- calls -------------------------------------------------------------------------------------------

    pub(super) fn call_name(&self, t: &Target) -> Option<String> {
        match t {
            Target::Direct(a) => self.env.name_of(*a),
            Target::Import(i) => Some(self.env.import_name(*i)),
            Target::Indirect(_) => None,
        }
    }

    pub(super) fn reg_target(&self, n: u8) -> Target {
        if let Some(i) = self.imp[n as usize] {
            Target::Import(i)
        } else if let Some(c) = self.known[n as usize] {
            Target::Direct(c)
        } else {
            Target::Indirect(self.rd(n, true, false))
        }
    }

    pub(super) fn call_expr(&self, target: Target) -> Expr {
        Expr::Call(Box::new(Call { target, args: Vec::new(), addr: self.pc, known: false }))
    }

    /// A call: the result lands in x0, everything the callee may destroy is clobbered. True for a call that
    /// does not return.
    pub(super) fn do_call(&mut self, target: Target) -> bool {
        let noret = self.call_name(&target).is_some_and(|n| is_noreturn(&n));
        let call = self.call_expr(target);
        self.assign(Var::Reg(0), call);
        let abi = Abi::Aapcs64;
        let mut clob: Vec<Var> = abi.caller_saved().iter().map(|&r| Var::Reg(r)).collect();
        for x in 0..abi.xmm_clobbered() {
            clob.push(Var::Xmm(x));
        }
        clob.push(Var::FlagOps);
        clob.push(Var::FlagRes);
        self.emit(Stmt::Clobber(clob));
        for r in 0..31usize {
            if !abi.callee_saved(r as u8) {
                self.known[r] = None;
                self.imp[r] = None;
            }
        }
        noret
    }
}
