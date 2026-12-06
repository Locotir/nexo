//! What the AArch64 lifter does not lift: a `Stmt::Raw` with what it reads and writes.

use super::*;

impl A64<'_> {
    /// One memory operand of an instruction that is not lifted: what it reads, and what it keeps in memory.
    /// True when it wrote back a tracked frame pointer.
    pub(super) fn raw_mem(&mut self, m: Mem, fp0: Option<i64>, uses: &mut Vec<Var>, defs: &mut Vec<Var>) -> bool {
        let (base, ea, wb, idx) = match m {
            Mem::Off { base, off } => (base, Some(off), None, None),
            Mem::Pre { base, off } => (base, Some(off), Some(off), None),
            Mem::Post { base, off } => (base, Some(0), Some(off), None),
            Mem::Reg { base, idx, .. } | Mem::PostReg { base, idx } => (base, None, None, Some(idx)),
        };
        if let Some(i) = idx {
            if i < 31 {
                uses.push(Var::Reg(i));
            }
        }
        let tracked = match base {
            31 => self.st.sp,
            29 => fp0,
            _ => None,
        };
        match (tracked, ea) {
            (Some(t), Some(off)) => {
                // the access may span several slots: leave a window of the frame in memory
                let a = t.wrapping_add(off);
                for k in 0..64 {
                    self.escapes.insert(a.wrapping_add(k));
                }
            }
            (None, _) if base < 31 => uses.push(Var::Reg(base)),
            _ => {}
        }
        let mut kept_fp = false;
        if let Some(w) = wb {
            match base {
                31 => self.st.sp = self.st.sp.map(|s| s.wrapping_add(w)),
                29 if fp0.is_some() => {
                    self.st.fp = fp0.map(|s| s.wrapping_add(w));
                    kept_fp = true;
                }
                n => {
                    defs.push(Var::Reg(n));
                    self.known[n as usize] = None;
                    self.imp[n as usize] = None;
                }
            }
        }
        kept_fp
    }

    /// An instruction this version does not lift: keep its text and what it reads and writes.
    pub(super) fn raw_ins(&mut self, ins: &Ins) {
        self.raw += 1;
        let mn = ins.mn.as_str();
        let store = mn.starts_with("st");
        let nodest = store
            || mn.starts_with("fcmp")
            || mn.starts_with("fccmp")
            || mn.starts_with("cmp")
            || mn.starts_with("ccm");
        let pair_load = matches!(mn, "ldp" | "ldnp" | "ldxp" | "ldaxp" | "ldpsw");
        let mut uses: Vec<Var> = Vec::new();
        let mut defs: Vec<Var> = Vec::new();
        let mut mem = ins.undecoded.is_some();
        let fp0 = self.st.fp;
        let mut kept_fp = false;
        for (i, op) in ins.ops.iter().enumerate() {
            match *op {
                Opd::Gpr { n, .. } if n < 31 => {
                    let written = (ins.writes >> n) & 1 != 0;
                    if !(written && (i == 0 || (i == 1 && pair_load))) {
                        uses.push(Var::Reg(n));
                    }
                }
                Opd::Fp { n, .. } => {
                    if i == 0 && !nodest {
                        defs.push(Var::Xmm(n));
                    } else {
                        uses.push(Var::Xmm(n));
                    }
                }
                Opd::List { n, count, .. } => {
                    for j in 0..count {
                        let v = Var::Xmm(n.wrapping_add(j) & 31);
                        if i == 0 && !nodest {
                            defs.push(v);
                        } else {
                            uses.push(v);
                        }
                    }
                }
                Opd::Mem(m) => {
                    mem = true;
                    kept_fp |= self.raw_mem(m, fp0, &mut uses, &mut defs);
                }
                _ => {}
            }
        }
        for n in 0..31u8 {
            if (ins.writes >> n) & 1 != 0 {
                defs.push(Var::Reg(n));
                self.known[n as usize] = None;
                self.imp[n as usize] = None;
                if n == 29 && !kept_fp {
                    self.st.fp = None;
                }
            }
        }
        let flags = matches!(
            mn,
            "adc"
                | "adcs"
                | "sbc"
                | "sbcs"
                | "ngc"
                | "ngcs"
                | "ccmp"
                | "ccmn"
                | "fcmp"
                | "fcmpe"
                | "fccmp"
                | "fccmpe"
                | "fcsel"
                | "msr"
                | "mrs"
                | "setf8"
                | "setf16"
                | "rmif"
                | "cfinv"
                | "axflag"
                | "xaflag"
        );
        if flags {
            uses.push(Var::FlagOps);
            uses.push(Var::FlagRes);
            defs.push(Var::FlagOps);
            defs.push(Var::FlagRes);
            self.st.add_flags = false;
        }
        let text = ins.text();
        self.emit(Stmt::Raw { text, uses, defs, mem });
    }
}
