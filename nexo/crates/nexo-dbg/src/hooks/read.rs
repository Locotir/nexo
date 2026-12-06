//! Reading a hooked call: its arguments at the entry, its result at the return, and setting either.

use super::*;

impl Session {
    /// A value of type `ty` as a person reads it. Text is read from memory now; a float comes as its bits.
    pub(super) fn typed(&mut self, ty: &str, v: u64) -> String {
        if is_float(ty) {
            return float_text(bits_f64(ty, v));
        }
        if is_text(ty) {
            if v == 0 {
                return "NULL".into();
            }
            return self.cstr(v);
        }
        if is_ptr(ty) {
            return if v == 0 { "NULL".into() } else { format!("{v:#x}") };
        }
        let (bytes, unsigned) = int_kind(ty, self.bits() == 32);
        int_text(v, bytes, unsigned)
    }

    /// A value a format string's conversion took, as `printf` would show it.
    pub(super) fn conv_text(&mut self, c: Conv, v: u64) -> String {
        match c {
            Conv::Int { bytes, hex: true, .. } => {
                format!("{:#x}", v & if bytes >= 8 { u64::MAX } else { (1u64 << (bytes * 8)) - 1 })
            }
            Conv::Int { bytes, signed, .. } => int_text(v, bytes, !signed),
            Conv::Char if (v as u8).is_ascii_graphic() || v as u8 == b' ' => format!("'{}'", v as u8 as char),
            Conv::Char => int_text(v, 4, false),
            Conv::Text => self.typed("const char *", v),
            Conv::Ptr if v == 0 => "NULL".into(),
            Conv::Ptr => format!("{v:#x}"),
            Conv::Double | Conv::LongDouble => float_text(f64::from_bits(v)),
        }
    }

    /// The vector registers of `tid`, `None` where the target gives none (a core file, a remote stub).
    pub(crate) fn vector(&mut self, tid: Tid) -> Option<Vector> {
        let os = self.t.os();
        Vector::new(os, self.t.vector_state(tid)?)
    }

    /// `n` bytes of the argument at `loc`: of an integer register (at most 8), the low ones of an xmm register, or
    /// of the stack.
    pub(super) fn arg_bytes(&mut self, e: &mut Entry, loc: Loc, n: usize) -> Option<Vec<u8>> {
        match loc {
            Loc::Gp(i) => Some(e.r.get(int_regs(self.t.os()).get(i)?)?.to_le_bytes()[..n.min(8)].to_vec()),
            Loc::Xmm(i) => {
                if e.vec.is_none() {
                    e.vec = Some(self.vector(e.tid));
                }
                Some(e.vec.as_ref()?.as_ref()?.xmm(i)[..n.min(16)].to_vec())
            }
            Loc::Stack(off) => {
                let b = self.read_vec(e.stack + off, n);
                (b.len() == n).then_some(b)
            }
            Loc::Split(a, b) => {
                let mut out = Vec::new();
                for h in [Some(a), b].into_iter().flatten() {
                    let at = match h {
                        Half::Gp(i) => Loc::Gp(i),
                        Half::Xmm(i) => Loc::Xmm(i),
                    };
                    out.extend(self.arg_bytes(e, at, 8)?);
                }
                out.truncate(n);
                Some(out)
            }
            Loc::RefGp(i) => self.copy_at(e, Loc::Gp(i), n),
            Loc::RefStack(off) => self.copy_at(e, Loc::Stack(off), n),
        }
    }

    /// `n` bytes of the caller's copy whose address is at `slot` (Win64 passes a large struct so).
    pub(super) fn copy_at(&mut self, e: &mut Entry, slot: Loc, n: usize) -> Option<Vec<u8>> {
        let at = value_of(&self.arg_bytes(e, slot, 8)?);
        let b = self.read_vec(at, n);
        (b.len() == n).then_some(b)
    }

    /// The argument of shape `s` at `loc` as a person reads it, with its value when it is a scalar.
    pub(super) fn arg_shown(&mut self, e: &mut Entry, s: &Shape, class: Class, loc: Loc) -> (String, Option<u64>) {
        if let Shape::Agg(a) = s {
            return match self.arg_bytes(e, loc, a.size as usize) {
                Some(b) => (agg_text(a, &b), None),
                None => (Self::unread(e, loc), None),
            };
        }
        let ty = s.scalar().unwrap_or("long");
        match self.arg_value(e, Some(ty), class, loc) {
            Some(v) => (self.typed(ty, v), Some(v)),
            None => (Self::unread(e, loc), None),
        }
    }

    /// The argument of type `ty` (taken as an integer when `None`) at `loc`, as `typed` takes it.
    pub(super) fn arg_value(&mut self, e: &mut Entry, ty: Option<&str>, class: Class, loc: Loc) -> Option<u64> {
        let n = match (class, ty.and_then(fp)) {
            (Class::X87, _) => 10,
            (_, Some(Fp::Single)) => 4,
            _ => 8,
        };
        Some(value_of(&self.arg_bytes(e, loc, n)?))
    }

    /// What an argument that could not be read says instead of its value.
    pub(super) fn unread(e: &Entry, loc: Loc) -> String {
        match loc {
            Loc::Stack(off) => format!("(its stack slot {:#x} cannot be read)", e.stack + off),
            Loc::Xmm(i) => format!("(in xmm{i}; this target gives no vector registers)"),
            Loc::Split(..) => "(in registers this target does not give)".into(),
            Loc::RefGp(_) | Loc::RefStack(_) => "(the caller's copy it points at cannot be read)".into(),
            Loc::Gp(_) => "?".into(),
        }
    }

    /// The `...` of a call to `name`, read off its format string `fmt` (the last `const char *` argument) when it is a
    /// printf or scanf one; `next` reads each value in turn (`None`: it could not be read). Else `...`.
    pub(super) fn varargs(
        &mut self,
        name: &str,
        fmt: Option<u64>,
        sz: Sizes,
        next: &mut dyn FnMut(&mut Self, Conv) -> Option<u64>,
    ) -> Vec<String> {
        let (Some(scan), Some(f)) = (format_kind(name), fmt.filter(|&f| f != 0)) else { return vec!["...".into()] };
        let mut text = self.read_vec(f, FORMAT_MAX);
        let ended = text.iter().position(|&b| b == 0).map(|i| text.truncate(i)).is_some();
        let (convs, known) = conversions(&text, scan, sz);
        let mut out = Vec::new();
        for &c in convs.iter().take(VARARGS_MAX) {
            out.push(match next(self, c) {
                Some(v) => self.conv_text(c, v),
                None => "?".into(),
            });
        }
        if !ended || !known || convs.len() > VARARGS_MAX {
            out.push("...".into());
        }
        out
    }

    /// `name(arg, ...)` from the registers and the stack at the entry. `named`: `x=12` instead of `12`. `call_len`:
    /// where the thread is, as a hook's site says (`None`: at the function's entry).
    pub(super) fn call_args(
        &mut self,
        tid: Tid,
        name: &str,
        sig: Option<&Sig>,
        r: &Regs,
        named: bool,
        call_len: Option<u8>,
    ) -> (String, Option<Shape>) {
        if r.x32 {
            return self.pushed_args(name, sig, r, named, call_len);
        }
        let os = self.t.os();
        let regs = int_regs(os);
        let reg = |i: usize| regs.get(i).and_then(|n| r.get(n));
        if let Some(s) = sig {
            let p = &s.proto;
            let mut e = Entry { tid, r, stack: first_stack_arg(os, r.rsp(), call_len.is_some()), vec: None };
            let mut abi = Abi::new(os);
            let mut lost = Lost::default();
            match hidden(sig, os, false) {
                // the address the result goes to comes first
                Ok(true) => _ = abi.next(Class::Int, false),
                Ok(false) => {}
                Err(why) => lost.why = Some(why),
            }
            let (mut parts, mut fmt) = (Vec::new(), None);
            for (shape, (_, an)) in s.args.iter().zip(&p.args) {
                let c = class(shape, os);
                if c.is_none() && lost.why.is_none() {
                    lost.why = Some(unplaced(shape));
                }
                let shown = match (lost.text(), c) {
                    (Some(t), _) => t,
                    (None, None) => "?".into(),
                    (None, Some(c)) => {
                        let loc = abi.next(c, false);
                        let (text, v) = self.arg_shown(&mut e, shape, c, loc);
                        if shape.scalar().is_some_and(is_text) {
                            fmt = v;
                        }
                        text
                    }
                };
                parts.push(label(named, an, shown));
            }
            if p.variadic && lost.why.is_some() {
                parts.push("...".into());
            } else if p.variadic {
                let sz = Sizes { long: if os == Os::Windows { 4 } else { 8 }, ptr: 8 };
                let mut next = |s: &mut Self, c: Conv| {
                    let class = match c {
                        Conv::Double => Class::Float,
                        Conv::LongDouble => class_of("long double", os),
                        _ => Class::Int,
                    };
                    let loc = abi.next(class, true);
                    s.arg_value(&mut e, None, class, loc)
                };
                parts.extend(self.varargs(name, fmt, sz, &mut next));
            }
            return (format!("{name}({})", parts.join(", ")), Some(s.ret.clone()));
        }
        if let Some((n, _)) = nexo_bin::arg_count(name) {
            let v: Vec<String> = (0..n).map(|i| reg(i).map(|x| format!("{x:#x}")).unwrap_or("?".into())).collect();
            return (format!("{name}({})", v.join(", ")), None);
        }
        let v: Vec<String> = (0..3).map(|i| format!("{}={:#x}", regs[i], reg(i).unwrap_or(0))).collect();
        (format!("{name}({}; no prototype)", v.join(", ")), None)
    }

    /// Where a 32-bit program's first argument is (cdecl: the caller pushed them, the first one lowest): past the
    /// return address at the function's entry, on top of the stack on the call instruction.
    pub(super) fn first_pushed(r: &Regs, call_len: Option<u8>) -> u64 {
        r.rsp() + if call_len.is_none() { 4 } else { 0 }
    }

    /// `n` bytes (at most 8) of the program's memory at `at`, as a little-endian number.
    pub(super) fn word_at(&mut self, at: u64, n: usize) -> Option<u64> {
        let mut b = [0u8; 8];
        let n = n.min(8);
        (self.t.read(at, &mut b[..n]) == n).then(|| u64::from_le_bytes(b))
    }

    /// The pushed argument of type `ty` at `at`, as `typed` takes it: the bytes of its slot, an x87 `long double`
    /// read from the first 10 of its 12.
    pub(super) fn pushed_value(&mut self, at: u64, ty: &str) -> Option<u64> {
        let n = if fp(ty) == Some(Fp::Extended) { 10 } else { pushed_size(ty).min(8) as usize };
        let b = self.read_vec(at, n);
        (b.len() == n).then(|| value_of(&b))
    }

    /// `call_args` for a 32-bit thread: each argument read from the stack slot its caller pushed.
    pub(super) fn pushed_args(
        &mut self,
        name: &str,
        sig: Option<&Sig>,
        r: &Regs,
        named: bool,
        call_len: Option<u8>,
    ) -> (String, Option<Shape>) {
        let first = Self::first_pushed(r, call_len);
        if let Some(s) = sig {
            let p = &s.proto;
            let (mut parts, mut at, mut fmt) = (Vec::new(), first, None);
            let mut lost = Lost::default();
            match hidden(sig, self.t.os(), true) {
                // the address the result goes to was pushed last, so it comes first
                Ok(true) => at += 4,
                Ok(false) => {}
                Err(why) => lost.why = Some(why),
            }
            for (shape, (_, an)) in s.args.iter().zip(&p.args) {
                if matches!(shape, Shape::Unknown(_)) && lost.why.is_none() {
                    lost.why = Some(unplaced(shape));
                }
                let shown = match (lost.text(), shape) {
                    (Some(t), _) => t,
                    (None, Shape::Agg(a)) => {
                        let b = self.read_vec(at, a.size as usize);
                        if b.len() as u64 == a.size {
                            agg_text(a, &b)
                        } else {
                            format!("(its stack slot {at:#x} cannot be read)")
                        }
                    }
                    (None, _) => {
                        let ty = shape.scalar().unwrap_or("int");
                        let v = self.pushed_value(at, ty);
                        if is_text(ty) {
                            fmt = v;
                        }
                        match v {
                            Some(v) => self.typed(ty, v),
                            None => format!("(its stack slot {at:#x} cannot be read)"),
                        }
                    }
                };
                at += pushed_bytes(shape).unwrap_or(4);
                parts.push(label(named, an, shown));
            }
            if p.variadic && lost.why.is_some() {
                parts.push("...".into());
            } else if p.variadic {
                // the `...` follow in slots of their own size: a double 8 bytes, a long double 12, a long long 8
                let mut next = |s: &mut Self, c: Conv| {
                    let ty = match c {
                        Conv::Double => "double",
                        Conv::LongDouble => "long double",
                        Conv::Int { bytes: 8, .. } => "long long",
                        _ => "int",
                    };
                    let v = s.pushed_value(at, ty);
                    at += pushed_size(ty);
                    v
                };
                parts.extend(self.varargs(name, fmt, Sizes { long: 4, ptr: 4 }, &mut next));
            }
            return (format!("{name}({})", parts.join(", ")), Some(s.ret.clone()));
        }
        let word = |s: &mut Self, i: u64| s.word_at(first + 4 * i, 4).map_or("?".into(), |x| format!("{x:#x}"));
        if let Some((n, _)) = nexo_bin::arg_count(name) {
            let v: Vec<String> = (0..n as u64).map(|i| word(self, i)).collect();
            return (format!("{name}({})", v.join(", ")), None);
        }
        let off = first - r.rsp();
        let v: Vec<String> = (0..3u64).map(|i| format!("[esp+{}]={}", off + 4 * i, word(self, i))).collect();
        (format!("{name}({}; no prototype)", v.join(", ")), None)
    }

    /// The bytes of an aggregate a function returned: from the address it gives back in rax (eax) when the caller
    /// passed one, else from the registers of its eightbytes (System V: rax and rdx, xmm0 and xmm1), from rax (Win64,
    /// xmm0 for an `__int128`) or from edx:eax (a 32-bit thread).
    pub(super) fn returned_agg(&mut self, tid: Tid, a: &Agg, r: &Regs) -> std::result::Result<Vec<u8>, String> {
        let os = self.t.os();
        let n = a.size as usize;
        if Shape::Agg(a.clone()).hidden_return(os, r.x32) == Some(true) {
            let at = if r.x32 { r.gp[0] & 0xffff_ffff } else { r.gp[0] };
            let b = self.read_vec(at, n);
            return if b.len() == n { Ok(b) } else { Err(format!("the result at {at:#x} cannot be read")) };
        }
        if r.x32 {
            let v = (r.gp[0] & 0xffff_ffff) | (r.gp[3] & 0xffff_ffff) << 32;
            return Ok(v.to_le_bytes()[..n.min(8)].to_vec());
        }
        let rax = r.gp[0].to_le_bytes();
        let halves = match (os, a.sysv) {
            (Os::Windows, _) if !matches!(a.parts, crate::argshape::Parts::Int128 { .. }) => {
                return Ok(rax[..n.min(8)].to_vec())
            }
            (Os::Windows, _) => [Some(true), Some(true)],
            (_, SysV::Regs(first, second)) => [Some(first), second],
            _ => return Err("it comes back on the x87 stack, which is not split into its parts here".into()),
        };
        let vec = if halves.iter().flatten().any(|&x| x) {
            Some(self.vector(tid).ok_or("this target gives no vector registers")?)
        } else {
            None
        };
        let gps = [r.gp[0], r.get("rdx").unwrap_or(0)];
        let (mut gi, mut xi, mut out) = (0, 0, Vec::new());
        for x in halves.into_iter().flatten() {
            if let (true, Some(v)) = (x, &vec) {
                // a Win64 `__int128` fills all 16 bytes of xmm0
                if os == Os::Windows {
                    return Ok(v.xmm(0).to_vec());
                }
                out.extend(&v.xmm(xi)[..8]);
                xi += 1;
            } else {
                out.extend(gps[gi.min(1)].to_le_bytes());
                gi += 1;
            }
        }
        out.truncate(n);
        Ok(out)
    }

    /// What a function returned, as `typed` takes it: rax (eax, or edx:eax for an 8-byte value, in a 32-bit thread);
    /// a float from xmm0, or from st0 for an x87 `long double` and in a 32-bit thread. `Err`: why it cannot be read.
    pub(super) fn returned(&mut self, tid: Tid, ty: Option<&str>, r: &Regs) -> std::result::Result<u64, &'static str> {
        let Some(f) = ty.and_then(fp) else {
            if !r.x32 {
                return Ok(r.gp[0]);
            }
            let low = r.gp[0] & 0xffff_ffff;
            return Ok(if wide32(ty) { low | (r.gp[3] & 0xffff_ffff) << 32 } else { low });
        };
        let v = self.vector(tid).ok_or("this target gives no vector registers")?;
        if r.x32 || f == Fp::Extended && self.t.os() != Os::Windows {
            let x = v.st(0).ok_or("the x87 stack is empty")?;
            return Ok(if f == Fp::Single { u64::from((x as f32).to_bits()) } else { x.to_bits() });
        }
        let n = if f == Fp::Single { 4 } else { 8 };
        Ok(value_of(&v.xmm(0)[..n]))
    }

    /// Make the function return `v` (as `returned` gives it): in rax, edx:eax, xmm0 or st0.
    pub(super) fn set_returned(&mut self, tid: Tid, ty: Option<&str>, r: &mut Regs, v: u64) -> Result<()> {
        let Some(f) = ty.and_then(fp) else {
            if r.x32 {
                // eax, and edx for the high half of an 8-byte value
                r.gp[0] = v & 0xffff_ffff;
                if wide32(ty) {
                    r.gp[3] = v >> 32;
                }
            } else {
                r.gp[0] = v;
            }
            return self.t.set_regs(tid, r);
        };
        let Some(mut vec) = self.vector(tid) else { return fail("this target gives no vector registers") };
        if r.x32 || f == Fp::Extended && self.t.os() != Os::Windows {
            if !vec.set_st0(bits_f64(ty.unwrap_or("double"), v)) {
                return fail("the x87 stack is empty: there is no st0 to change");
            }
        } else {
            let mut x = vec.xmm(0);
            let n = if f == Fp::Single { 4 } else { 8 };
            x[..n].copy_from_slice(&v.to_le_bytes()[..n]);
            vec.set_xmm(0, x);
        }
        self.t.set_vector_state(tid, vec.bytes())
    }

    pub(super) fn ret_text(&mut self, ty: Option<&str>, rax: u64) -> String {
        match ty.map(str::trim) {
            Some("void") => "(void)".into(),
            Some(t) if is_ptr(t) && t.replace(' ', "").ends_with("char*") && rax != 0 => {
                format!("{rax:#x} {}", self.cstr(rax))
            }
            Some(t) => self.typed(t, rax),
            None => format!("{rax:#x}"),
        }
    }

    /// Set argument `n` of a call stopped at its entry to `v` (as `typed` takes it): its register, its xmm register
    /// or its stack slot. The text says what was done.
    pub(super) fn set_arg(
        &mut self,
        tid: Tid,
        sig: Option<&Sig>,
        r: &mut Regs,
        call_len: Option<u8>,
        n: usize,
        v: u64,
    ) -> String {
        let os = self.t.os();
        // a stack slot written here is not in the record: entries before it cannot be undone across it
        self.tape.cut();
        // `hook` takes `set` only for a scalar: past the prototype's arguments, an integer
        let ty = sig.and_then(|s| s.args.get(n)).and_then(Shape::scalar);
        let shown = match ty {
            Some(t) if is_float(t) => float_text(bits_f64(t, v)),
            _ => format!("{v:#x}"),
        };
        let size = if ty.and_then(fp) == Some(Fp::Single) { 4 } else { 8 };
        let wrote = if r.x32 {
            pushed_offset(sig, n, os).and_then(|off| {
                let at = Self::first_pushed(r, call_len) + off;
                let b = match ty.and_then(fp) {
                    Some(Fp::Extended) => f64_to_f80(f64::from_bits(v)).to_vec(),
                    _ => v.to_le_bytes()[..ty.map_or(4, |t| pushed_size(t).min(8) as usize)].to_vec(),
                };
                self.t.write(at, &b).map_err(|_| format!("its stack slot {at:#x} cannot be written"))
            })
        } else {
            arg_place(sig, n, os).and_then(|(class, loc, _)| match loc {
                Loc::Gp(i) => {
                    let name = int_regs(os)[i];
                    r.set(name, v);
                    Ok(())
                }
                Loc::Xmm(i) => match self.vector(tid) {
                    Some(mut vec) => {
                        let mut x = vec.xmm(i);
                        x[..size].copy_from_slice(&v.to_le_bytes()[..size]);
                        vec.set_xmm(i, x);
                        self.t.set_vector_state(tid, vec.bytes()).map_err(|e| e.to_string())
                    }
                    None => Err(format!("it is in xmm{i} and this target gives no vector registers")),
                },
                Loc::Stack(off) => {
                    let at = first_stack_arg(os, r.rsp(), call_len.is_some()) + off;
                    let b = if class == Class::X87 {
                        f64_to_f80(f64::from_bits(v)).to_vec()
                    } else {
                        v.to_le_bytes()[..size].to_vec()
                    };
                    self.t.write(at, &b).map_err(|_| format!("its stack slot {at:#x} cannot be written"))
                }
                Loc::Split(..) | Loc::RefGp(_) | Loc::RefStack(_) => Err("it is a struct passed by value".into()),
            })
        };
        match wrote {
            Ok(()) => format!("arg{n}={shown}"),
            Err(why) => format!("arg{n} not set: {why}"),
        }
    }
}
