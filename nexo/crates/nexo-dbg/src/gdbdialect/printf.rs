//! gdb `printf`: its format pieces and how each conversion shows a value.

use super::{split_args, unescape};

/// A piece of a `printf` format.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Piece {
    Lit(String),
    Conv(Conv),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Conv {
    pub spec: char,
    pub left: bool,
    pub zero: bool,
    pub plus: bool,
    pub alt: bool,
    pub width: usize,
    pub prec: Option<usize>,
    /// `l`, `ll`, `z`, `j`, `t`: 64 bits.
    pub wide: bool,
    /// `hh` or `h`.
    pub short: u8,
}

/// The pieces of an already unescaped format: text and conversions (`%d`, `%08x`, `%-4s`, `%lu`, `%p`, `%%`).
pub fn parse_format(fmt: &str) -> Result<Vec<Piece>, String> {
    let c: Vec<char> = fmt.chars().collect();
    let (mut out, mut lit, mut i) = (Vec::new(), String::new(), 0);
    while i < c.len() {
        if c[i] != '%' {
            lit.push(c[i]);
            i += 1;
            continue;
        }
        i += 1;
        if c.get(i) == Some(&'%') {
            lit.push('%');
            i += 1;
            continue;
        }
        let mut v = Conv {
            spec: 'd',
            left: false,
            zero: false,
            plus: false,
            alt: false,
            width: 0,
            prec: None,
            wide: false,
            short: 0,
        };
        while let Some(&f) = c.get(i) {
            match f {
                '-' => v.left = true,
                '0' => v.zero = true,
                '+' => v.plus = true,
                '#' => v.alt = true,
                ' ' => {}
                _ => break,
            }
            i += 1;
        }
        while let Some(d) = c.get(i).and_then(|c| c.to_digit(10)) {
            v.width = v.width * 10 + d as usize;
            i += 1;
        }
        if c.get(i) == Some(&'.') {
            i += 1;
            let mut p = 0;
            while let Some(d) = c.get(i).and_then(|c| c.to_digit(10)) {
                p = p * 10 + d as usize;
                i += 1;
            }
            v.prec = Some(p);
        }
        while let Some(&m) = c.get(i) {
            match m {
                'l' | 'z' | 'j' | 't' | 'q' | 'L' => v.wide = true,
                'h' => v.short += 1,
                _ => break,
            }
            i += 1;
        }
        let Some(&s) = c.get(i) else { return Err("the format ends inside a `%` conversion".into()) };
        if !matches!(s, 'd' | 'i' | 'u' | 'x' | 'X' | 'o' | 'c' | 's' | 'p' | 'f' | 'F' | 'e' | 'E' | 'g' | 'G') {
            return Err(format!("`%{s}` is not a conversion printf knows (d i u x X o c s p f e g)"));
        }
        v.spec = if s == 'i' { 'd' } else { s };
        i += 1;
        if !lit.is_empty() {
            out.push(Piece::Lit(std::mem::take(&mut lit)));
        }
        out.push(Piece::Conv(v));
    }
    if !lit.is_empty() {
        out.push(Piece::Lit(lit));
    }
    Ok(out)
}

/// How many arguments a format takes.
pub fn conversions(pieces: &[Piece]) -> usize {
    pieces.iter().filter(|p| matches!(p, Piece::Conv(_))).count()
}

/// The format and the arguments of `printf "fmt", a, b` when the words came from `split_words` (the quotes are
/// already gone, a comma may be stuck to the format). `rest` is the words after `printf` joined with spaces. The
/// format is the shortest start that takes as many arguments as there are after it.
pub fn printf_parts(rest: &str) -> Result<(String, Vec<String>), String> {
    let rest = rest.trim();
    if rest.is_empty() {
        return Err("usage: printf \"format\", arg, ...".into());
    }
    // the quotes may still be there when the text comes straight from a script
    if let Some(body) = rest.strip_prefix('"') {
        let mut esc = false;
        for (i, ch) in body.char_indices() {
            match ch {
                '\\' if !esc => esc = true,
                '"' if !esc => {
                    let fmt = &body[..i];
                    let tail = body[i + 1..].trim();
                    let args = match tail.strip_prefix(',') {
                        Some(a) => split_args(a),
                        None if tail.is_empty() => Vec::new(),
                        None => return Err("after the format comes `, arg, ...`".into()),
                    };
                    return Ok((fmt.to_string(), args));
                }
                _ => esc = false,
            }
        }
        return Err("the format string has no closing quote".into());
    }
    let parts = split_args(rest);
    for j in 0..parts.len() {
        let fmt = parts[..=j].join(", ");
        let args = &parts[j + 1..];
        if let Ok(p) = parse_format(&unescape(&fmt)) {
            if conversions(&p) == args.len() {
                return Ok((fmt, args.to_vec()));
            }
        }
    }
    Err(format!(
        "the format needs a different number of arguments than the {} given: printf \"%d %s\\n\", n, p",
        parts.len().saturating_sub(1)
    ))
}

/// Apply width and fill to text.
fn pad(c: &Conv, s: String, numeric: bool) -> String {
    let n = s.chars().count();
    if n >= c.width {
        return s;
    }
    let fill = c.width - n;
    if c.left {
        format!("{s}{}", " ".repeat(fill))
    } else if c.zero && numeric {
        // zeros go after a sign or a 0x prefix
        let (head, body) = if let Some(b) = s.strip_prefix("0x").or_else(|| s.strip_prefix("0X")) {
            (&s[..2], b)
        } else if let Some(b) = s.strip_prefix('-').or_else(|| s.strip_prefix('+')) {
            (&s[..1], b)
        } else {
            ("", s.as_str())
        };
        format!("{head}{}{body}", "0".repeat(fill))
    } else {
        format!("{}{s}", " ".repeat(fill))
    }
}

/// An integer conversion of the 64-bit value `v`.
pub fn render_int(c: &Conv, v: u64) -> String {
    let bits = if c.wide {
        64
    } else if c.short == 1 {
        16
    } else if c.short >= 2 {
        8
    } else {
        32
    };
    let mask = if bits == 64 { u64::MAX } else { (1u64 << bits) - 1 };
    let u = v & mask;
    let signed = {
        let sh = 64 - bits;
        ((u << sh) as i64) >> sh
    };
    let mut s = match c.spec {
        'd' => {
            let t = signed.to_string();
            if c.plus && signed >= 0 {
                format!("+{t}")
            } else {
                t
            }
        }
        'u' => u.to_string(),
        'x' => format!("{}{u:x}", if c.alt && u != 0 { "0x" } else { "" }),
        'X' => format!("{}{u:X}", if c.alt && u != 0 { "0X" } else { "" }),
        'o' => format!("{}{u:o}", if c.alt { "0" } else { "" }),
        'c' => char::from_u32((v & 0xff) as u32).map(String::from).unwrap_or_default(),
        'p' => {
            if v == 0 {
                "(nil)".to_string()
            } else {
                format!("{v:#x}")
            }
        }
        _ => v.to_string(),
    };
    if let Some(p) = c.prec.filter(|_| matches!(c.spec, 'd' | 'u' | 'x' | 'X' | 'o')) {
        let neg = s.starts_with('-');
        let digits = s.trim_start_matches('-').to_string();
        if digits.len() < p {
            s = format!("{}{}{digits}", if neg { "-" } else { "" }, "0".repeat(p - digits.len()));
        }
    }
    pad(c, s, !matches!(c.spec, 'c' | 'p'))
}

/// A string conversion.
pub fn render_str(c: &Conv, text: &str) -> String {
    let cut: String = match c.prec {
        Some(p) => text.chars().take(p).collect(),
        None => text.to_string(),
    };
    pad(c, cut, false)
}

/// A floating conversion.
pub fn render_float(c: &Conv, v: f64) -> String {
    let p = c.prec.unwrap_or(6);
    let s = match c.spec {
        'e' | 'E' => format!("{v:.p$e}"),
        'g' | 'G' => format!("{v}"),
        _ => format!("{v:.p$}"),
    };
    pad(c, s, true)
}
