//! Numbers and characters: strtol and kin, abs, the ctype functions and tables, and __assert_fail.

use super::super::mem::PAGE;
use super::super::{Machine, Stop};
use super::{a, cstr, ok_num, write, Answer, CTYPE_BASE};

pub(super) fn strtol(m: &mut Machine, call: &str) -> Answer {
    let p = a(m, 0, call)?;
    let to = call.trim_start_matches("__isoc23_");
    let (end_at, base) = if to.starts_with("ato") { (0, 10) } else { (a(m, 1, call)?, a(m, 2, call)? as u32) };
    let s = cstr(m, p, 4096, call)?;
    let mut i = s.iter().take_while(|c| c.is_ascii_whitespace()).count();
    let neg = s.get(i) == Some(&b'-');
    if matches!(s.get(i), Some(b'-' | b'+')) {
        i += 1;
    }
    let mut base = base;
    let hex = s.get(i) == Some(&b'0') && matches!(s.get(i + 1), Some(b'x' | b'X'));
    if (base == 0 || base == 16) && hex && s.get(i + 2).is_some_and(|c| c.is_ascii_hexdigit()) {
        i += 2;
        base = 16;
    } else if base == 0 {
        base = if s.get(i) == Some(&b'0') { 8 } else { 10 };
    }
    let start = i;
    let mut v: u128 = 0;
    while let Some(d) = s.get(i).and_then(|&c| (c as char).to_digit(36)).filter(|&d| d < base) {
        v = (v * base as u128 + d as u128).min(u64::MAX as u128 + 1);
        i += 1;
    }
    let used = if i == start { 0 } else { i };
    let signed = !to.contains("ul");
    let r: u64 = if signed {
        let x = if neg { -(v as i128) } else { v as i128 };
        x.clamp(i64::MIN as i128, i64::MAX as i128) as i64 as u64
    } else if v > u64::MAX as u128 {
        u64::MAX
    } else if neg {
        (v as u64).wrapping_neg()
    } else {
        v as u64
    };
    let r = if to == "atoi" { r as i32 as i64 as u64 } else { r };
    if end_at != 0 {
        write(m, end_at, &(p + used as u64).to_le_bytes(), call)?;
    }
    let shown = if signed { (r as i64).to_string() } else { r.to_string() };
    Ok((r, m.show_ptr(p), Some(shown)))
}

pub(super) fn abs(m: &mut Machine, call: &str) -> Answer {
    let v = a(m, 0, call)?;
    let r = if call == "abs" { (v as i32).wrapping_abs() as u32 as u64 } else { (v as i64).wrapping_abs() as u64 };
    ok_num(r, (v as i64).to_string())
}

/// glibc's class bits as `__ctype_b_loc` gives them (little-endian order of `_ISbit`).
fn class_bits(c: u8) -> u16 {
    let ch = c as char;
    let mut b = 0;
    let mut on = |bit: u16, yes: bool| {
        if yes {
            b |= bit
        }
    };
    on(0x100, ch.is_ascii_uppercase());
    on(0x200, ch.is_ascii_lowercase());
    on(0x400, ch.is_ascii_alphabetic());
    on(0x800, ch.is_ascii_digit());
    on(0x1000, ch.is_ascii_hexdigit());
    on(0x2000, matches!(c, b' ' | b'\t' | b'\n' | 0x0b | 0x0c | b'\r'));
    on(0x4000, (0x20..0x7f).contains(&c));
    on(0x8000, (0x21..0x7f).contains(&c));
    on(0x1, c == b' ' || c == b'\t');
    on(0x2, c < 0x20 || c == 0x7f);
    on(0x4, ch.is_ascii_punctuation());
    on(0x8, ch.is_ascii_alphanumeric());
    b
}

pub(super) fn ctype_fn(m: &mut Machine, call: &str) -> Answer {
    let v = a(m, 0, call)? as i32;
    let c = (0..=255).contains(&v).then_some(v as u8);
    let bit = match call {
        "toupper" => return ok_num(c.map(|c| c.to_ascii_uppercase() as u64).unwrap_or(v as u32 as u64), v.to_string()),
        "tolower" => return ok_num(c.map(|c| c.to_ascii_lowercase() as u64).unwrap_or(v as u32 as u64), v.to_string()),
        "isupper" => 0x100,
        "islower" => 0x200,
        "isalpha" => 0x400,
        "isdigit" => 0x800,
        "isxdigit" => 0x1000,
        "isspace" => 0x2000,
        "isprint" => 0x4000,
        "isgraph" => 0x8000,
        "iscntrl" => 0x2,
        "ispunct" => 0x4,
        _ => 0x8,
    };
    let r = c.map(|c| class_bits(c) & bit != 0).unwrap_or(false) as u64;
    ok_num(r, v.to_string())
}

/// `__ctype_b_loc()` and its kin return a pointer to a pointer into a table indexed from -128 to 255.
pub(super) fn ctype_loc(m: &mut Machine, call: &str) -> Answer {
    if !m.mem.is_mapped(CTYPE_BASE) {
        m.mem.map(CTYPE_BASE, 3 * PAGE, false, false);
        let mut b = Vec::with_capacity(384 * 2);
        let mut up = Vec::with_capacity(384 * 4);
        let mut low = Vec::with_capacity(384 * 4);
        for i in -128i32..256 {
            let c = (i as u8, i >= 0);
            b.extend_from_slice(&(if c.1 { class_bits(c.0) } else { 0 }).to_le_bytes());
            let (u, l) = if c.1 { (c.0.to_ascii_uppercase() as i32, c.0.to_ascii_lowercase() as i32) } else { (i, i) };
            up.extend_from_slice(&u.to_le_bytes());
            low.extend_from_slice(&l.to_le_bytes());
        }
        let ptrs = [CTYPE_BASE + 0x100 + 256, CTYPE_BASE + PAGE + 512, CTYPE_BASE + 2 * PAGE + 512];
        let mut cells = Vec::new();
        for p in ptrs {
            cells.extend_from_slice(&p.to_le_bytes());
        }
        let _ = m.mem.load(CTYPE_BASE, &cells);
        let _ = m.mem.load(CTYPE_BASE + 0x100, &b);
        let _ = m.mem.load(CTYPE_BASE + PAGE, &up);
        let _ = m.mem.load(CTYPE_BASE + 2 * PAGE, &low);
    }
    let k = match call {
        "__ctype_b_loc" => 0,
        "__ctype_toupper_loc" => 1,
        _ => 2,
    };
    Ok((CTYPE_BASE + 8 * k, String::new(), None))
}

pub(super) fn assert_fail(m: &mut Machine, call: &str) -> Answer {
    let (e, f, line, func) = (a(m, 0, call)?, a(m, 1, call)?, a(m, 2, call)?, a(m, 3, call)?);
    let text = |p| cstr(m, p, 256, call).map(|b| String::from_utf8_lossy(&b).into_owned());
    Err(Stop::Abort(format!("assertion failed: {} ({}:{} in {})", text(e)?, text(f)?, line as u32, text(func)?)))
}
