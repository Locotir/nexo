//! Output: puts, putc, fputs, fwrite and the printf family with its formatting.

use super::super::{file_value, Machine, Stop};
use super::{a, cstr, ok_num, read, write, Answer, STR_MAX};

fn to_err(fp: u64) -> Option<bool> {
    if fp == file_value(1) {
        Some(false)
    } else if fp == file_value(2) {
        Some(true)
    } else {
        None
    }
}

fn stream(fp: u64, call: &str) -> Result<bool, Stop> {
    to_err(fp).ok_or_else(|| {
        Stop::Abort(format!("{call} to a FILE {fp:#x} that is not stdout or stderr (nexo stubs only those two)"))
    })
}

pub(super) fn puts(m: &mut Machine, call: &str) -> Answer {
    let p = a(m, 0, call)?;
    let mut b = cstr(m, p, STR_MAX, call)?;
    b.push(b'\n');
    m.emit(false, &b);
    ok_num(b.len() as u64, m.show_ptr(p))
}

pub(super) fn putc(m: &mut Machine, call: &str) -> Answer {
    let c = a(m, 0, call)? as u8;
    let err = if call.starts_with("putchar") { false } else { stream(a(m, 1, call)?, call)? };
    m.emit(err, &[c]);
    ok_num(c as u64, format!("{:?}", c as char))
}

pub(super) fn fputs(m: &mut Machine, call: &str) -> Answer {
    let (p, fp) = (a(m, 0, call)?, a(m, 1, call)?);
    let err = stream(fp, call)?;
    let b = cstr(m, p, STR_MAX, call)?;
    m.emit(err, &b);
    ok_num(1, m.show_ptr(p))
}

pub(super) fn fwrite(m: &mut Machine, call: &str) -> Answer {
    let (p, size, n, fp) = (a(m, 0, call)?, a(m, 1, call)?, a(m, 2, call)?, a(m, 3, call)?);
    let err = stream(fp, call)?;
    let b = read(m, p, size.saturating_mul(n), call)?;
    m.emit(err, &b);
    ok_num(n, format!("{p:#x}, {size}, {n}"))
}

pub(super) fn printf(m: &mut Machine, call: &str) -> Answer {
    // where the format is, and where the output goes
    let (fmt_at, dest) = match call {
        "printf" => (0, Dest::Out(false)),
        "__printf_chk" => (1, Dest::Out(false)),
        "fprintf" => (1, Dest::Out(stream(a(m, 0, call)?, call)?)),
        "__fprintf_chk" => (2, Dest::Out(stream(a(m, 0, call)?, call)?)),
        "dprintf" => (1, Dest::Out(a(m, 0, call)? == 2)),
        "sprintf" => (1, Dest::Buf(a(m, 0, call)?, None)),
        "__sprintf_chk" => (3, Dest::Buf(a(m, 0, call)?, Some(a(m, 2, call)?))),
        "snprintf" => (2, Dest::Buf(a(m, 0, call)?, Some(a(m, 1, call)?))),
        _ => (4, Dest::Buf(a(m, 0, call)?, Some(a(m, 1, call)?))), // __snprintf_chk
    };
    let f = a(m, fmt_at, call)?;
    let fmt = cstr(m, f, STR_MAX, call)?;
    let mut cur = Cursor::new(m.ms_abi, m.a64.is_some(), fmt_at + 1);
    let out = format(m, &fmt, &mut cur, call)?;
    let shown = m.show_ptr(f);
    match dest {
        Dest::Out(err) => m.emit(err, &out),
        Dest::Buf(d, cap) => {
            let mut b = out.clone();
            if let Some(cap) = cap {
                if call.starts_with("__sprintf") && b.len() as u64 >= cap {
                    return Err(Stop::Abort(format!(
                        "{call}: {} bytes into a buffer of {cap} (buffer overflow)",
                        b.len() + 1
                    )));
                }
                b.truncate(cap.saturating_sub(1) as usize);
            }
            if cap != Some(0) {
                b.push(0);
                write(m, d, &b, call)?;
            }
        }
    }
    ok_num(out.len() as u64, shown)
}

enum Dest {
    Out(bool),
    Buf(u64, Option<u64>),
}

/// Walks the variable arguments of a call: integers and floats take separate registers in System V and
/// share the stack after them; Microsoft x64 has one position for both.
struct Cursor {
    ms: bool,
    /// Integer argument registers: 4 on Microsoft x64, 6 on System V, 8 on AAPCS64.
    regs: usize,
    int: usize,
    float: usize,
    stack: usize,
}

impl Cursor {
    fn new(ms: bool, a64: bool, first: usize) -> Cursor {
        let regs = if ms {
            4
        } else if a64 {
            8
        } else {
            6
        };
        Cursor { ms, regs, int: first.min(regs), float: 0, stack: first.saturating_sub(regs) }
    }

    fn int(&mut self, m: &Machine, call: &str) -> Result<u64, Stop> {
        let regs = self.regs;
        if self.int < regs {
            self.int += 1;
            return a(m, self.int - 1, call);
        }
        self.stack += 1;
        a(m, regs + self.stack - 1, call)
    }

    fn float(&mut self, m: &Machine, call: &str) -> Result<f64, Stop> {
        if m.a64.is_some() {
            return Err(Stop::Unsupported(format!(
                "a floating-point argument of {call}: nexo has no FP registers on arm64"
            )));
        }
        if self.ms {
            return self.int(m, call).map(f64::from_bits);
        }
        if self.float < 8 {
            self.float += 1;
            return Ok(f64::from_bits(m.cpu.xmm[self.float - 1] as u64));
        }
        self.stack += 1;
        a(m, 6 + self.stack - 1, call).map(f64::from_bits)
    }
}

/// C's printf formatting, for the conversions small programs use.
fn format(m: &Machine, fmt: &[u8], cur: &mut Cursor, call: &str) -> Result<Vec<u8>, Stop> {
    let mut out = Vec::new();
    let mut i = 0;
    while i < fmt.len() {
        if fmt[i] != b'%' {
            out.push(fmt[i]);
            i += 1;
            continue;
        }
        i += 1;
        let (mut left, mut plus, mut space, mut alt, mut zero) = (false, false, false, false, false);
        while let Some(&c) = fmt.get(i) {
            match c {
                b'-' => left = true,
                b'+' => plus = true,
                b' ' => space = true,
                b'#' => alt = true,
                b'0' => zero = true,
                _ => break,
            }
            i += 1;
        }
        let mut width = 0usize;
        if fmt.get(i) == Some(&b'*') {
            let w = cur.int(m, call)? as i32;
            left |= w < 0;
            width = w.unsigned_abs() as usize;
            i += 1;
        } else {
            while let Some(d) = fmt.get(i).filter(|c| c.is_ascii_digit()) {
                width = width * 10 + (d - b'0') as usize;
                i += 1;
            }
        }
        let mut prec: Option<usize> = None;
        if fmt.get(i) == Some(&b'.') {
            i += 1;
            if fmt.get(i) == Some(&b'*') {
                let p = cur.int(m, call)? as i32;
                prec = (p >= 0).then_some(p as usize);
                i += 1;
            } else {
                let mut p = 0;
                while let Some(d) = fmt.get(i).filter(|c| c.is_ascii_digit()) {
                    p = p * 10 + (d - b'0') as usize;
                    i += 1;
                }
                prec = Some(p);
            }
        }
        width = width.min(4096);
        let prec = prec.map(|p| p.min(4096));
        let mut bits = 32;
        while let Some(&c) = fmt.get(i) {
            match c {
                b'h' => bits = if bits == 16 { 8 } else { 16 },
                b'l' | b'z' | b'j' | b't' | b'q' | b'L' => bits = 64,
                _ => break,
            }
            i += 1;
        }
        let Some(&conv) = fmt.get(i) else { break };
        i += 1;
        let pad = |out: &mut Vec<u8>, prefix: &[u8], body: &[u8], numeric: bool| {
            let len = prefix.len() + body.len();
            let fill = width.saturating_sub(len);
            if left {
                out.extend_from_slice(prefix);
                out.extend_from_slice(body);
                out.extend(std::iter::repeat_n(b' ', fill));
            } else if zero && numeric {
                out.extend_from_slice(prefix);
                out.extend(std::iter::repeat_n(b'0', fill));
                out.extend_from_slice(body);
            } else {
                out.extend(std::iter::repeat_n(b' ', fill));
                out.extend_from_slice(prefix);
                out.extend_from_slice(body);
            }
        };
        let sign = |neg: bool| -> &'static [u8] {
            if neg {
                b"-"
            } else if plus {
                b"+"
            } else if space {
                b" "
            } else {
                b""
            }
        };
        match conv {
            b'%' => out.push(b'%'),
            b'd' | b'i' => {
                let v = cur.int(m, call)?;
                let v = match bits {
                    8 => v as i8 as i64,
                    16 => v as i16 as i64,
                    32 => v as i32 as i64,
                    _ => v as i64,
                };
                let body = digits(v.unsigned_abs(), 10, false, prec);
                pad(&mut out, sign(v < 0), &body, prec.is_none());
            }
            b'u' | b'x' | b'X' | b'o' => {
                let v = cur.int(m, call)? & if bits == 64 { u64::MAX } else { (1u64 << bits) - 1 };
                let base = match conv {
                    b'u' => 10,
                    b'o' => 8,
                    _ => 16,
                };
                let mut body = digits(v, base, conv == b'X', prec);
                let prefix: &[u8] = match conv {
                    b'x' if alt && v != 0 => b"0x",
                    b'X' if alt && v != 0 => b"0X",
                    _ => b"",
                };
                if conv == b'o' && alt && body.first() != Some(&b'0') {
                    body.insert(0, b'0');
                }
                pad(&mut out, prefix, &body, prec.is_none());
            }
            b'c' => {
                let c = cur.int(m, call)? as u8;
                pad(&mut out, b"", &[c], false);
            }
            b's' => {
                let p = cur.int(m, call)?;
                let s = if p == 0 { b"(null)".to_vec() } else { cstr(m, p, prec.unwrap_or(STR_MAX), call)? };
                pad(&mut out, b"", &s, false);
            }
            b'p' => {
                let p = cur.int(m, call)?;
                if p == 0 {
                    pad(&mut out, b"", b"(nil)", false);
                } else {
                    pad(&mut out, b"0x", &digits(p, 16, false, None), false);
                }
            }
            b'f' | b'F' | b'e' | b'E' | b'g' | b'G' => {
                let v = cur.float(m, call)?;
                let body = float(v.abs(), conv, prec.unwrap_or(6), alt);
                pad(&mut out, sign(v.is_sign_negative() && !v.is_nan()), body.as_bytes(), v.is_finite());
            }
            b'n' => {
                cur.int(m, call)?;
            }
            other => {
                return Err(Stop::Abort(format!(
                    "{call}: format conversion %{} is not one nexo's printf stub knows",
                    other as char
                )))
            }
        }
    }
    Ok(out)
}

fn digits(v: u64, base: u64, upper: bool, prec: Option<usize>) -> Vec<u8> {
    let set: &[u8] = if upper { b"0123456789ABCDEF" } else { b"0123456789abcdef" };
    let mut d = Vec::new();
    let mut x = v;
    while x > 0 {
        d.push(set[(x % base) as usize]);
        x /= base;
    }
    let min = prec.unwrap_or(1);
    while d.len() < min {
        d.push(b'0');
    }
    d.reverse();
    d
}

/// `%f`, `%e` and `%g` of a value that is not negative.
fn float(v: f64, conv: u8, prec: usize, alt: bool) -> String {
    let upper = conv.is_ascii_uppercase();
    let s = if v.is_nan() {
        "nan".to_string()
    } else if v.is_infinite() {
        "inf".to_string()
    } else {
        match conv.to_ascii_lowercase() {
            b'f' => format!("{v:.prec$}"),
            b'e' => exp(v, prec),
            _ => {
                let p = prec.max(1);
                let x = if v == 0.0 { 0 } else { exp(v, p - 1).rsplit('e').next().unwrap().parse::<i32>().unwrap() };
                let mut s = if x < -4 || x >= p as i32 {
                    exp(v, p - 1)
                } else {
                    format!("{v:.*}", (p as i32 - 1 - x) as usize)
                };
                if !alt {
                    let (num, tail) = match s.find('e') {
                        Some(k) => (s[..k].to_string(), s[k..].to_string()),
                        None => (s.clone(), String::new()),
                    };
                    let num = if num.contains('.') {
                        num.trim_end_matches('0').trim_end_matches('.').to_string()
                    } else {
                        num
                    };
                    s = num + &tail;
                }
                s
            }
        }
    };
    if upper {
        s.to_uppercase()
    } else {
        s
    }
}

/// `1.500000e+02` from `1.5e2`.
fn exp(v: f64, prec: usize) -> String {
    let s = format!("{v:.prec$e}");
    let (mant, e) = s.split_once('e').unwrap();
    let e: i32 = e.parse().unwrap();
    format!("{mant}e{}{:02}", if e < 0 { '-' } else { '+' }, e.unsigned_abs())
}
