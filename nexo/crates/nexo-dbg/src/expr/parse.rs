//! The recursive-descent evaluator: operators by precedence, casts, reads of memory and calls.

use super::*;

impl P<'_> {
    pub(super) fn peek_op(&self, o: &str) -> bool {
        matches!(self.t.get(self.i), Some(Tok::Op(x)) if *x == o)
    }

    pub(super) fn eat(&mut self, o: &str) -> bool {
        let r = self.peek_op(o);
        if r {
            self.i += 1;
        }
        r
    }

    pub(super) fn ternary(&mut self) -> Result<Val> {
        let c = self.bin(0)?;
        if self.eat("?") {
            let a = self.ternary()?;
            if !matches!(self.t.get(self.i), Some(Tok::Id(x)) if x == ":") {
                return fail("`?` needs a `:`");
            }
            self.i += 1;
            let b = self.ternary()?;
            return Ok(if c.v != 0 { a } else { b });
        }
        Ok(c)
    }

    pub(super) fn bin(&mut self, level: usize) -> Result<Val> {
        const LEVELS: [&[&str]; 9] = [
            &["||"],
            &["&&"],
            &["|"],
            &["^"],
            &["&"],
            &["==", "!="],
            &["<", "<=", ">", ">="],
            &["<<", ">>"],
            &["+", "-"],
        ];
        if level == LEVELS.len() {
            return self.mul();
        }
        let mut l = self.bin(level + 1)?;
        'outer: loop {
            for op in LEVELS[level] {
                if self.eat(op) {
                    let r = self.bin(level + 1)?;
                    l = apply(op, l, r, self.ptr)?;
                    continue 'outer;
                }
            }
            return Ok(l);
        }
    }

    pub(super) fn mul(&mut self) -> Result<Val> {
        let mut l = self.unary()?;
        'outer: loop {
            for op in ["*", "/", "%"] {
                if self.eat(op) {
                    let r = self.unary()?;
                    l = apply(op, l, r, self.ptr)?;
                    continue 'outer;
                }
            }
            return Ok(l);
        }
    }

    /// A C type at `from` followed by `)`: the type and the index after the `)`.
    pub(super) fn type_at(&self, from: usize) -> Option<(Ty, usize)> {
        let mut words: Vec<&str> = Vec::new();
        let mut i = from;
        while let Some(Tok::Id(n)) = self.t.get(i) {
            if !is_type_word(n) {
                break;
            }
            words.push(n);
            i += 1;
        }
        if words.is_empty() {
            return None;
        }
        let mut stars = 0u8;
        while matches!(self.t.get(i), Some(Tok::Op("*"))) {
            stars = stars.saturating_add(1);
            i += 1;
        }
        if !matches!(self.t.get(i), Some(Tok::Op(")"))) {
            return None;
        }
        let (bytes, signed, ch) = base_type(&words, self.ptr)?;
        Some((Ty { bytes, signed, stars, ch }, i + 1))
    }

    pub(super) fn unary(&mut self) -> Result<Val> {
        if self.eat("-") {
            let v = self.unary()?;
            return Ok(Val { v: v.v.wrapping_neg(), ty: Ty { signed: true, ..v.ty } });
        }
        if self.eat("+") {
            return self.unary();
        }
        if self.eat("!") {
            return Ok(plain((self.unary()?.v == 0) as u64));
        }
        if self.eat("~") {
            let v = self.unary()?;
            return Ok(Val { v: !v.v, ..v });
        }
        if self.eat("&") {
            // `&sym` is the address of a name, which is what a name already is here
            return self.unary();
        }
        if self.eat("*") {
            let p = self.unary()?;
            return self.deref(p.v, p.ty.pointee().with_plain(p.ty, self.ptr));
        }
        if self.peek_op("(") {
            // a cast: `(u32)x`, `(char*)p`, `(void**)p`, `(unsigned long)x`
            if let Some((ty, next)) = self.type_at(self.i + 1) {
                self.i = next;
                let v = self.unary()?;
                // a pointer is cut to the program's pointer size, a number to its type's size
                let n = ty.target_bytes_of(self.ptr) as u32;
                let v = if n >= 8 {
                    v.v
                } else {
                    let cut = v.v & (u64::MAX >> (64 - 8 * n));
                    if ty.signed && ty.stars == 0 {
                        let sh = 64 - 8 * n;
                        (((cut << sh) as i64) >> sh) as u64
                    } else {
                        cut
                    }
                };
                return Ok(Val { v, ty });
            }
        }
        self.postfix()
    }

    pub(super) fn deref(&mut self, addr: u64, ty: Ty) -> Result<Val> {
        let n = ty.target_bytes_of(self.ptr);
        match self.env.load(addr, n) {
            Some(raw) => {
                let v = if ty.signed && ty.stars == 0 && n < 8 {
                    let sh = 64 - 8 * (n as u32);
                    (((raw << sh) as i64) >> sh) as u64
                } else {
                    raw
                };
                Ok(Val { v, ty })
            }
            None => fail(format!("cannot read {n} bytes at {addr:#x}")),
        }
    }

    pub(super) fn postfix(&mut self) -> Result<Val> {
        let mut v = self.atom()?;
        loop {
            // `p[i]` reads element i of what a typed pointer points at
            if self.eat("[") {
                let i = self.ternary()?;
                if !self.eat("]") {
                    return fail("`[` needs a `]`");
                }
                let (step, ty) = if v.ty.is_ptr() {
                    (v.ty.step(self.ptr), v.ty.pointee().with_plain(v.ty, self.ptr))
                } else {
                    (u64::from(self.ptr), word_ty(self.ptr))
                };
                v = self.deref(v.v.wrapping_add(i.v.wrapping_mul(step)), ty)?;
            } else if self.eat("(") {
                // `f(a, b)` runs the function at that address in the program
                let args = self.call_args()?;
                v = plain(self.env.call(v.v, &args)?);
            } else {
                return Ok(v);
            }
        }
    }

    /// The arguments of a call, after its `(`, through its `)`.
    pub(super) fn call_args(&mut self) -> Result<Vec<Arg>> {
        let mut args = Vec::new();
        if self.eat(")") {
            return Ok(args);
        }
        loop {
            if let Some(Tok::Str(s)) = self.t.get(self.i).cloned() {
                self.i += 1;
                args.push(Arg::Text(s));
            } else {
                args.push(Arg::Num(self.ternary()?.v));
            }
            if self.eat(")") {
                return Ok(args);
            }
            if !self.eat(",") {
                return fail("the arguments of a call are separated by `,` and end with `)`");
            }
        }
    }

    pub(super) fn atom(&mut self) -> Result<Val> {
        match self.t.get(self.i).cloned() {
            Some(Tok::Num(n)) => {
                self.i += 1;
                Ok(plain(n))
            }
            Some(Tok::Id(n)) if n == "sizeof" && self.peek_at_op(1, "(") => {
                self.i += 2;
                let Some((ty, next)) = self.type_at(self.i) else { return fail("sizeof takes a C type: sizeof(int)") };
                self.i = next;
                Ok(plain(ty.target_bytes_of(self.ptr) as u64))
            }
            Some(Tok::Id(n)) => {
                self.i += 1;
                if let Some(v) = self.env.reg(&n) {
                    return Ok(plain(v));
                }
                if let Some(why) = self.env.missing(&n) {
                    return fail(why);
                }
                if let Some(name) = n.strip_prefix('$') {
                    return match self.env.var(name) {
                        Some(v) => Ok(v),
                        None => fail(format!("{n} is not a register and no `set {n} = ...` came before it")),
                    };
                }
                match self.env.sym(&n) {
                    Some(a) => Ok(plain(a)),
                    None => fail(format!("{n:?} is not a register, a name in the program or a number")),
                }
            }
            Some(Tok::Op("(")) => {
                self.i += 1;
                let v = self.ternary()?;
                if !self.eat(")") {
                    return fail("`(` needs a `)`");
                }
                Ok(v)
            }
            Some(Tok::Str(_)) => fail("text in quotes stands only as an argument of a call: `call f(\"text\")`"),
            Some(t) => fail(format!("unexpected {t:?} in the expression")),
            None => fail("the expression ends too soon"),
        }
    }

    pub(super) fn peek_at_op(&self, ahead: usize, o: &str) -> bool {
        matches!(self.t.get(self.i + ahead), Some(Tok::Op(x)) if *x == o)
    }
}

impl Ty {
    /// The type of `*p` when `p` has type `outer`: through a plain number, a plain word of `ptr` bytes is read.
    pub(super) fn with_plain(self, outer: Ty, ptr: u8) -> Ty {
        if outer.stars == 0 {
            word_ty(ptr)
        } else {
            self
        }
    }

    /// Bytes read for a value of this type, as the type of a loaded value: a pointer is `ptr` bytes, a plain value
    /// its size.
    pub(super) fn target_bytes_of(self, ptr: u8) -> usize {
        if self.stars > 0 {
            ptr as usize
        } else {
            self.bytes as usize
        }
    }
}

fn apply(op: &str, l: Val, r: Val, ptr: u8) -> Result<Val> {
    let signed = l.ty.signed || r.ty.signed;
    let (mut a, mut b) = (l.v, r.v);
    // pointer arithmetic moves in whole elements, as in C: `(u32*)p + 2` is p + 8
    let (lp, rp) = (l.ty.is_ptr(), r.ty.is_ptr());
    let mut ty = Ty { signed, ..U64 };
    match op {
        "+" if lp && !rp => {
            b = b.wrapping_mul(l.ty.step(ptr));
            ty = l.ty;
        }
        "+" if rp && !lp => {
            a = a.wrapping_mul(r.ty.step(ptr));
            ty = r.ty;
        }
        "-" if lp && !rp => {
            b = b.wrapping_mul(l.ty.step(ptr));
            ty = l.ty;
        }
        "-" if lp && rp => {
            let d = (a as i64).wrapping_sub(b as i64) / l.ty.step(ptr).max(1) as i64;
            return Ok(Val { v: d as u64, ty: Ty { signed: true, ..U64 } });
        }
        _ => {}
    }
    let cmp = |f: fn(i64, i64) -> bool, g: fn(u64, u64) -> bool| {
        (if signed { f(a as i64, b as i64) } else { g(a, b) }) as u64
    };
    let v = match op {
        "||" => (a != 0 || b != 0) as u64,
        "&&" => (a != 0 && b != 0) as u64,
        "|" => a | b,
        "^" => a ^ b,
        "&" => a & b,
        "==" => (a == b) as u64,
        "!=" => (a != b) as u64,
        "<" => cmp(|x, y| x < y, |x, y| x < y),
        "<=" => cmp(|x, y| x <= y, |x, y| x <= y),
        ">" => cmp(|x, y| x > y, |x, y| x > y),
        ">=" => cmp(|x, y| x >= y, |x, y| x >= y),
        "<<" => a.wrapping_shl(b as u32),
        ">>" => a.wrapping_shr(b as u32),
        "+" => a.wrapping_add(b),
        "-" => a.wrapping_sub(b),
        "*" => a.wrapping_mul(b),
        "/" | "%" => {
            if b == 0 {
                return fail("division by zero");
            }
            match (op, signed) {
                ("/", true) => (a as i64).wrapping_div(b as i64) as u64,
                ("/", false) => a / b,
                (_, true) => (a as i64).wrapping_rem(b as i64) as u64,
                _ => a % b,
            }
        }
        _ => return fail(format!("unknown operator {op}")),
    };
    Ok(Val { v, ty })
}
