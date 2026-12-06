//! The C string and memory functions: lengths, compares, copies, fills and searches.

use super::super::{Machine, Stop};
use super::{a, big, cstr, ok_num, ok_ptr, read, write, Answer, STR_MAX};

pub(super) fn strlen(m: &mut Machine, call: &str) -> Answer {
    let p = a(m, 0, call)?;
    let max = if call == "strnlen" { a(m, 1, call)?.min(STR_MAX as u64) as usize } else { STR_MAX };
    let s = cstr(m, p, max, call)?;
    ok_num(s.len() as u64, m.show_ptr(p))
}

pub(super) fn strcmp(m: &mut Machine, call: &str) -> Answer {
    let (x, y) = (a(m, 0, call)?, a(m, 1, call)?);
    let n = if call.contains('n') && call != "strcoll" { a(m, 2, call)?.min(STR_MAX as u64) as usize } else { STR_MAX };
    let (mut s1, mut s2) = (cstr(m, x, n, call)?, cstr(m, y, n, call)?);
    if call.contains("case") || call.contains("icmp") {
        s1.make_ascii_lowercase();
        s2.make_ascii_lowercase();
    }
    // compare with the terminating NUL, as C does
    let (k1, k2) = (s1.iter().chain(&[0]).copied(), s2.iter().chain(&[0]).copied());
    let r = k1.zip(k2).take(n).find(|(p, q)| p != q).map(|(p, q)| p as i64 - q as i64).unwrap_or(0);
    ok_num(r as i32 as u32 as u64, format!("{}, {}", m.show_ptr(x), m.show_ptr(y)))
        .map(|(v, s, _)| (v, s, Some(r.to_string())))
}

pub(super) fn memcmp(m: &mut Machine, call: &str) -> Answer {
    let (x, y, n) = (a(m, 0, call)?, a(m, 1, call)?, a(m, 2, call)?);
    let (b1, b2) = (read(m, x, n, call)?, read(m, y, n, call)?);
    let r = b1.iter().zip(&b2).find(|(p, q)| p != q).map(|(&p, &q)| p as i64 - q as i64).unwrap_or(0);
    Ok((r as i32 as u32 as u64, format!("{x:#x}, {y:#x}, {n}"), Some(r.to_string())))
}

pub(super) fn memcpy(m: &mut Machine, call: &str) -> Answer {
    let (d, s, n) = (a(m, 0, call)?, a(m, 1, call)?, a(m, 2, call)?);
    if call.ends_with("_chk") && n > a(m, 3, call)? {
        return Err(Stop::Abort(format!("{call}: {n} bytes into a buffer of {} (buffer overflow)", a(m, 3, call)?)));
    }
    let b = read(m, s, n, call)?;
    write(m, d, &b, call)?;
    let r = if call.contains("mempcpy") { d + n } else { d };
    Ok((r, format!("{d:#x}, {}, {n}", m.show_ptr(s)), None))
}

pub(super) fn memset(m: &mut Machine, call: &str) -> Answer {
    let (d, c, n) = (a(m, 0, call)?, a(m, 1, call)?, a(m, 2, call)?);
    let b = vec![c as u8; big(n, call)?];
    write(m, d, &b, call)?;
    Ok((d, format!("{d:#x}, {:#x}, {n}", c as u8), None))
}

pub(super) fn bzero(m: &mut Machine, call: &str) -> Answer {
    let (d, n) = (a(m, 0, call)?, a(m, 1, call)?);
    let b = vec![0; big(n, call)?];
    write(m, d, &b, call)?;
    Ok((0, format!("{d:#x}, {n}"), Some(String::new())))
}

pub(super) fn memchr(m: &mut Machine, call: &str) -> Answer {
    let (p, c, n) = (a(m, 0, call)?, a(m, 1, call)? as u8, a(m, 2, call)?);
    let b = read(m, p, n, call)?;
    let at = if call == "memrchr" { b.iter().rposition(|&x| x == c) } else { b.iter().position(|&x| x == c) };
    ok_ptr(m, at.map(|i| p + i as u64).unwrap_or(0), format!("{p:#x}, {c:#x}, {n}"))
}

pub(super) fn strcpy(m: &mut Machine, call: &str) -> Answer {
    let (d, s) = (a(m, 0, call)?, a(m, 1, call)?);
    let mut b = cstr(m, s, STR_MAX, call)?;
    let len = b.len() as u64;
    b.push(0);
    if call.ends_with("_chk") && b.len() as u64 > a(m, 2, call)? {
        return Err(Stop::Abort(format!(
            "{call}: {} bytes into a buffer of {} (buffer overflow)",
            b.len(),
            a(m, 2, call)?
        )));
    }
    write(m, d, &b, call)?;
    let r = if call.contains("stpcpy") { d + len } else { d };
    Ok((r, format!("{d:#x}, {}", m.show_ptr(s)), None))
}

pub(super) fn strncpy(m: &mut Machine, call: &str) -> Answer {
    let (d, s, n) = (a(m, 0, call)?, a(m, 1, call)?, a(m, 2, call)?);
    let n = big(n, call)?;
    let mut b = cstr(m, s, n, call)?;
    b.resize(n, 0);
    write(m, d, &b, call)?;
    Ok((d, format!("{d:#x}, {}, {n}", m.show_ptr(s)), None))
}

pub(super) fn strcat(m: &mut Machine, call: &str) -> Answer {
    let (d, s) = (a(m, 0, call)?, a(m, 1, call)?);
    let n = if call.contains("ncat") { a(m, 2, call)?.min(STR_MAX as u64) as usize } else { STR_MAX };
    let end = d + cstr(m, d, STR_MAX, call)?.len() as u64;
    let mut b = cstr(m, s, n, call)?;
    b.push(0);
    write(m, end, &b, call)?;
    Ok((d, format!("{d:#x}, {}", m.show_ptr(s)), None))
}

pub(super) fn strchr(m: &mut Machine, call: &str) -> Answer {
    let (p, c) = (a(m, 0, call)?, a(m, 1, call)? as u8);
    let mut s = cstr(m, p, STR_MAX, call)?;
    s.push(0);
    let at = if call.contains('r') { s.iter().rposition(|&x| x == c) } else { s.iter().position(|&x| x == c) };
    ok_ptr(m, at.map(|i| p + i as u64).unwrap_or(0), format!("{}, {:?}", m.show_ptr(p), c as char))
}

pub(super) fn strstr(m: &mut Machine, call: &str) -> Answer {
    let (p, q) = (a(m, 0, call)?, a(m, 1, call)?);
    let (h, n) = (cstr(m, p, STR_MAX, call)?, cstr(m, q, STR_MAX, call)?);
    let at = if n.is_empty() { Some(0) } else { h.windows(n.len()).position(|w| w == n.as_slice()) };
    ok_ptr(m, at.map(|i| p + i as u64).unwrap_or(0), format!("{}, {}", m.show_ptr(p), m.show_ptr(q)))
}

pub(super) fn strdup(m: &mut Machine, call: &str) -> Answer {
    let p = a(m, 0, call)?;
    let n = if call == "strndup" { a(m, 1, call)?.min(STR_MAX as u64) as usize } else { STR_MAX };
    let mut b = cstr(m, p, n, call)?;
    b.push(0);
    let Some(d) = m.alloc(b.len() as u64) else { return ok_ptr(m, 0, m.show_ptr(p)) };
    write(m, d, &b, call)?;
    ok_ptr(m, d, m.show_ptr(p))
}
