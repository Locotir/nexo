//! gdb `x/FMT`: the count, format and unit size, and how one unit is shown.

/// What a gdb `x/FMT` asks for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct XFmt {
    pub count: usize,
    pub fmt: char,
    /// Bytes per unit.
    pub size: usize,
}

/// Parse `20bx`, `s`, `4gx`, `3i`, `-4x` (the text after the slash). Letters: x d u o t a c f s i z; sizes b h w g.
pub fn parse_xfmt(spec: &str) -> Result<XFmt, String> {
    let digits: String = spec.chars().take_while(|c| c.is_ascii_digit()).collect();
    let count = if digits.is_empty() { 1 } else { digits.parse::<usize>().map_err(|_| "the count is too big")? };
    let (mut fmt, mut size) = (None, None);
    for ch in spec[digits.len()..].chars() {
        match ch {
            'x' | 'd' | 'u' | 'o' | 't' | 'a' | 'c' | 'f' | 's' | 'i' | 'z' => fmt = Some(ch),
            'b' => size = Some(1),
            'h' => size = Some(2),
            'w' => size = Some(4),
            'g' => size = Some(8),
            other => return Err(format!("{other:?} is not an x/FMT letter: x d u o t a c f s i z and sizes b h w g")),
        }
    }
    let fmt = fmt.unwrap_or('x');
    let size = size.unwrap_or(match fmt {
        'a' => 8,
        'c' | 's' | 'i' => 1,
        'f' => 8,
        _ => 4,
    });
    Ok(XFmt { count: count.max(1), fmt, size })
}

/// One number as `x/FMT` shows it.
pub fn show_unit(fmt: char, size: usize, v: u64) -> String {
    let bits = (size * 8) as u32;
    let mask = if bits >= 64 { u64::MAX } else { (1u64 << bits) - 1 };
    let u = v & mask;
    let signed = {
        let sh = 64 - bits.min(64);
        ((u << sh) as i64) >> sh
    };
    match fmt {
        'd' => signed.to_string(),
        'u' => u.to_string(),
        'o' => format!("0{u:o}"),
        't' => format!("{u:0w$b}", w = bits as usize),
        'c' => {
            let b = (u & 0xff) as u8;
            let shown = match b {
                b'\n' => "\\n".to_string(),
                b'\t' => "\\t".to_string(),
                b'\r' => "\\r".to_string(),
                0 => "\\000".to_string(),
                0x20..=0x7e => (b as char).to_string(),
                _ => format!("\\{b:03o}"),
            };
            format!("{} '{shown}'", signed as i8)
        }
        'f' => match size {
            4 => format!("{}", f32::from_bits(u as u32)),
            8 => format!("{}", f64::from_bits(u)),
            _ => signed.to_string(),
        },
        'z' => format!("0x{u:0w$x}", w = size * 2),
        _ => format!("0x{u:0w$x}", w = size * 2),
    }
}

/// Where `x/FMT` rows break: units per line, as gdb does.
pub fn per_line(fmt: char, size: usize) -> usize {
    match (fmt, size) {
        ('c', _) => 8,
        ('t', 1) => 8,
        ('t', 2) => 8,
        ('t', 4) => 4,
        ('t', 8) => 2,
        (_, 1) => 8,
        (_, 2) => 8,
        (_, 4) => 4,
        _ => 2,
    }
}
