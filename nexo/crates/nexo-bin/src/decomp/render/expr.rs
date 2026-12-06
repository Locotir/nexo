//! Expressions: variables, constants, calls, memory and operators with the fewest parentheses.

use super::super::ir::*;
use super::{hex, itype, op_text, prec, utype, Printer};

impl Printer<'_> {
    pub(super) fn var_text(&self, v: Var, _bits: Bits) -> String {
        match v {
            Var::Web(w) => {
                let n = self.web.names.get(&w).cloned().unwrap_or_else(|| format!("v{w}"));
                self.names.var_name(&n).unwrap_or(n)
            }
            Var::Reg(31) if self.a64 => "sp".to_string(),
            Var::Reg(r) if self.a64 => format!("x{r}"),
            Var::Reg(r) => REG_NAMES[r as usize & 15].to_string(),
            Var::Xmm(x) if self.a64 => format!("vreg{x}"),
            Var::Xmm(x) => format!("xmm{x}"),
            Var::Stack(o) => self.slot_name(i64::from(o)),
            Var::FlagOps => "flags".into(),
            Var::FlagRes => "flags_res".into(),
            Var::Tmp(t) => format!("tmp{t}"),
        }
    }

    pub(super) fn slot_key(&self, o: i64) -> String {
        if o < 0 {
            format!("local_{:x}", -o)
        } else if o >= self.abi_stack_arg {
            format!("stack_{:x}", o - self.abi_stack_arg)
        } else {
            format!("saved_{o:x}")
        }
    }

    pub(super) fn slot_name(&self, o: i64) -> String {
        let n = self.slot_key(o);
        self.names.var_name(&n).unwrap_or(n)
    }

    pub(super) fn konst(&self, v: u64, bits: Bits) -> String {
        if bits >= 32 {
            if let Some(s) = self.names.string(v) {
                return format!("\"{}\"", s);
            }
            if v >= 0x1000 {
                if let Some(g) = self.names.global(v) {
                    return format!("&{g}");
                }
            }
        }
        let s = signed(v, bits);
        if s < 0 && s > -0x10000 {
            format!("-{}", hex(s.unsigned_abs()))
        } else {
            hex(v & mask(bits))
        }
    }

    pub(super) fn call_text(&self, c: &Call) -> String {
        let args: Vec<String> = c.args.iter().map(|a| self.expr(a, 0)).collect();
        let name = match &c.target {
            Target::Direct(a) => self.names.func(*a).unwrap_or_else(|| format!("sub_{a:x}")),
            Target::Import(i) => self.names.import(*i),
            Target::Indirect(e) => format!("(*{})", self.expr(e, 12)),
        };
        let call = format!("{name}({})", args.join(", "));
        match (&c.target, self.names.call_note(c.addr)) {
            (Target::Indirect(_), Some(n)) => format!("{call} /* {n} */"),
            _ => call,
        }
    }

    pub(super) fn mem_text(&self, addr: &Expr, bits: Bits) -> String {
        let (base, off) = match addr {
            Expr::Bin(Bin::Add, b, k) if k.as_const().is_some() => (&**b, k.as_const().unwrap_or(0)),
            other => (other, 0),
        };
        if let Expr::Var(Var::Web(w), _) = base {
            if let Some(key) = self.web.names.get(w) {
                if let Some(fld) = self.names.field(key, off) {
                    let v = self.var_text(Var::Web(*w), 64);
                    return format!("{v}->{fld}");
                }
            }
        }
        if let Expr::Var(Var::Stack(o), _) = base {
            let key = self.slot_key(i64::from(*o));
            if let Some(fld) = self.names.field(&key, off) {
                return format!("{}->{fld}", self.slot_name(i64::from(*o)));
            }
        }
        match addr {
            Expr::StackAddr(o) => self.slot_name(*o),
            Expr::Const(a, _) => match self.names.global(*a) {
                Some(g) => g,
                None => format!("*({}*){}", utype(bits), hex(*a)),
            },
            // base + index * scale
            Expr::Bin(Bin::Add, b, i) => {
                if let Expr::Bin(Bin::Mul, x, s) = &**i {
                    if let Some(k) = s.as_const() {
                        if u64::from(bits) / 8 == k {
                            return format!("(({}*){})[{}]", utype(bits), self.expr(b, 12), self.expr(x, 0));
                        }
                    }
                }
                format!("*({}*)({})", utype(bits), self.expr(addr, 0))
            }
            _ => format!("*({}*){}", utype(bits), self.expr(addr, 11)),
        }
    }

    pub fn expr(&self, e: &Expr, min: u8) -> String {
        let paren = |p: u8, s: String| if p < min { format!("({s})") } else { s };
        match e {
            Expr::Const(v, b) => self.konst(*v, *b),
            Expr::Var(v, b) => {
                let t = self.var_text(*v, *b);
                if let Var::Web(w) = v {
                    if let Some(&wb) = self.web.bits.get(w) {
                        if *b < wb && *b > 1 {
                            return format!("({}){t}", utype(*b));
                        }
                    }
                }
                t
            }
            Expr::Unknown(_) => "undefined".into(),
            Expr::StackAddr(o) => format!("&{}", self.slot_name(*o)),
            Expr::SegBase(s) => (if *s == 0 { "fs_base" } else { "gs_base" }).into(),
            Expr::Load(a, b) => self.mem_text(a, *b),
            Expr::Un(op, x) => {
                let c = match op {
                    Un::Neg => "-",
                    Un::Not => "~",
                    Un::LNot => "!",
                };
                paren(11, format!("{c}{}", self.expr(x, 11)))
            }
            Expr::Bin(op, a, c) => {
                // `x + -n` reads better as `x - n`
                if let (Bin::Add, Some(k)) = (op, c.as_const()) {
                    let s = signed(k, c.bits());
                    if s < 0 && s > -0x10000 {
                        let p = prec(Bin::Sub);
                        return paren(p, format!("{} - {}", self.expr(a, p), hex(s.unsigned_abs())));
                    }
                }
                let p = prec(*op);
                paren(p, format!("{} {} {}", self.expr(a, p), op_text(*op), self.expr(c, p + 1)))
            }
            Expr::Trunc(x, b) => {
                if let Expr::Var(..) = &**x {
                    format!("({}){}", utype(*b), self.expr(x, 11))
                } else {
                    format!("({})({})", utype(*b), self.expr(x, 0))
                }
            }
            Expr::Zext(x, b) => match &**x {
                Expr::Var(..) | Expr::Load(..) | Expr::Call(_) | Expr::Const(..) | Expr::Cmp(..) => self.expr(x, min),
                _ => format!("({})({})", utype(*b), self.expr(x, 0)),
            },
            Expr::Sext(x, b) => match &**x {
                Expr::Var(..) | Expr::Load(..) | Expr::Call(_) | Expr::Const(..) => self.expr(x, min),
                _ => format!("({})({})", itype(*b), self.expr(x, 0)),
            },
            Expr::Insert(a, c) => format!("INSERT({}, {})", self.expr(a, 0), self.expr(c, 0)),
            Expr::Cmp(op, a, c) => {
                let (ta, tc) = if op.is_unsigned() {
                    let w = a.bits().max(c.bits());
                    let cast = |x: &Expr| {
                        if x.as_const().is_some() {
                            self.expr(x, 8)
                        } else {
                            format!("({}){}", utype(w), self.expr(x, 11))
                        }
                    };
                    (cast(a), cast(c))
                } else if op.is_signed() {
                    (self.signed_operand(a), self.signed_operand(c))
                } else {
                    (self.expr(a, 8), self.expr(c, 8))
                };
                let q = if matches!(op, Cmp::Eq | Cmp::Ne | Cmp::Feq | Cmp::Fne) { 6 } else { 7 };
                paren(q, format!("{ta} {} {tc}", op.text()))
            }
            Expr::Flags(k, a, c) => format!("flags_{k:?}({}, {})", self.expr(a, 0), self.expr(c, 0)).to_lowercase(),
            Expr::Cond(cc, a, c) => format!("cond_{}({}, {})", cc.name(), self.expr(a, 0), self.expr(c, 0)),
            Expr::Select(c, a, b) => {
                paren(0, format!("{} ? {} : {}", self.expr(c, 1), self.expr(a, 1), self.expr(b, 1)))
            }
            Expr::Call(c) => self.call_text(c),
            Expr::Intr(n, args, _) => {
                let a: Vec<String> = args.iter().map(|x| self.expr(x, 0)).collect();
                format!("{n}({})", a.join(", "))
            }
        }
    }

    /// A signed predicate decides the sign of its operands: a narrowed operand is cast to `iN`, never `uN`.
    pub(super) fn signed_operand(&self, x: &Expr) -> String {
        match x {
            Expr::Trunc(inner, b) => match &**inner {
                Expr::Var(..) => format!("({}){}", itype(*b), self.expr(inner, 11)),
                _ => format!("({})({})", itype(*b), self.expr(inner, 0)),
            },
            Expr::Var(Var::Web(w), b) if *b > 1 && self.web.bits.get(w).is_some_and(|&wb| *b < wb) => {
                format!("({}){}", itype(*b), self.var_text(Var::Web(*w), *b))
            }
            _ => self.expr(x, 8),
        }
    }
}
