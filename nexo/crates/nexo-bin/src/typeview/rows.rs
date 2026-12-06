use super::*;

pub(super) fn note(key: u64, text: String) -> Row {
    Row { key, text, json: None }
}

pub(super) fn le(b: &[u8]) -> u64 {
    b.iter().rev().fold(0u64, |a, x| (a << 8) | u64::from(*x))
}

pub(super) fn sext(v: u64, w: usize) -> i64 {
    let sh = 64 - 8 * w as u32;
    ((v << sh) as i64) >> sh
}

/// Elements of a scalar type, packed in rows the way `bytes --as` always showed them.
pub(super) fn table_rows(ty: &Ty, data: &[u8], addr: u64, name: &dyn Fn(u64) -> Option<String>) -> Vec<Row> {
    let w = ty.size().unwrap_or(1) as usize;
    let per = match (ty, w) {
        (Ty::Ptr { .. }, _) => 1,
        (_, 1) => 16,
        (_, 2 | 4) => 8,
        _ => 4,
    };
    let mut rows: Vec<Row> = Vec::new();
    let n = data.len() / w;
    let mut i = 0;
    while i < n {
        let k = per.min(n - i);
        let a = addr + (i * w) as u64;
        let mut cells: Vec<String> = Vec::new();
        let mut vals: Vec<Value> = Vec::new();
        for j in 0..k {
            let raw = le(&data[(i + j) * w..(i + j + 1) * w]);
            let (cell, val) = match ty {
                Ty::Float { w: 4 } => {
                    let v = f32::from_bits(raw as u32);
                    (format!("{v:>12}"), json!(v))
                }
                Ty::Float { .. } => {
                    let v = f64::from_bits(raw);
                    (format!("{v:>20}"), json!(v))
                }
                Ty::Int { signed: true, w } if *w > 1 => {
                    let v = sext(raw, *w);
                    (format!("{v:>width$}", width = [0, 0, 6, 0, 11, 0, 0, 0, 20][*w]), json!(v))
                }
                Ty::Ptr { w, .. } => (format!("{raw:#0width$x}", width = 2 + 2 * w), json!(raw)),
                _ => match w {
                    1 => (format!("{raw:02x}"), json!(raw)),
                    2 => (format!("{raw:#06x}"), json!(raw)),
                    4 => (format!("{raw:#010x}"), json!(raw)),
                    _ => (format!("{raw:#018x}"), json!(raw)),
                },
            };
            cells.push(cell);
            vals.push(val);
        }
        let mut text = format!("{a:#010x}  {}", cells.join(" "));
        let mut j = json!({"addr": a, "values": vals});
        if w == 1 {
            let ascii: String =
                data[i..i + k].iter().map(|&b| if (0x20..0x7f).contains(&b) { b as char } else { '.' }).collect();
            text.push_str(&format!("{}  |{ascii}|", " ".repeat(3 * (per - k))));
            j["ascii"] = json!(ascii);
        }
        if let Ty::Ptr { .. } = ty {
            let what = name(le(&data[i * w..(i + 1) * w]));
            if let Some(wh) = &what {
                text.push_str(&format!("  {wh}"));
            }
            j["target"] = json!(what);
        }
        rows.push(Row { key: a, text, json: Some(j) });
        i += k;
    }
    let rest = data.len() - n * w;
    if rest > 0 {
        let a = addr + (n * w) as u64;
        rows.push(Row {
            key: a,
            text: format!("{a:#010x}  ({rest} trailing bytes not shown: not a whole {})", ty.name()),
            json: None,
        });
    }
    rows
}

pub(super) fn escape(b: &[u8]) -> String {
    b.iter()
        .map(|&b| match b {
            b'"' => "\\\"".to_string(),
            b'\\' => "\\\\".to_string(),
            0x20..=0x7e => (b as char).to_string(),
            _ => format!("\\x{b:02x}"),
        })
        .collect()
}

/// `--as str`: one row per string; two or more NULs in a row are padding, not empty strings.
pub(super) fn strs_rows(data: &[u8], addr: u64) -> Vec<Row> {
    let mut rows: Vec<Row> = Vec::new();
    let mut pos = 0usize;
    while pos < data.len() {
        let nuls = data[pos..].iter().take_while(|&&b| b == 0).count();
        if nuls > 1 {
            let a = addr + pos as u64;
            rows.push(Row {
                key: a,
                text: format!("{a:#010x}  ... {nuls} NUL bytes skipped"),
                json: Some(json!({"addr": a, "nul_bytes": nuls})),
            });
            pos += nuls;
            continue;
        }
        let end = data[pos..].iter().position(|&b| b == 0).map_or(data.len(), |n| pos + n);
        // escape here, once: `shorten` would escape the backslash of a `\x0a` a second time
        let text = escape(&data[pos..end]);
        let shown = if text.chars().count() > 200 {
            format!("{}...", text.chars().take(200).collect::<String>())
        } else {
            text.clone()
        };
        let a = addr + pos as u64;
        rows.push(Row {
            key: a,
            text: format!("{a:#010x}  \"{shown}\""),
            json: Some(json!({"addr": a, "text": text})),
        });
        pos = end + 1;
    }
    rows
}

/// One value of a type that is a field row: `addr`, offset from the start of the instance, its name and what it holds.
pub(super) struct Cell {
    pub(super) addr: u64,
    pub(super) off: u64,
    pub(super) name: String,
    pub(super) ty: String,
    pub(super) val: String,
    pub(super) json: Value,
}

pub(super) fn field_row(c: &Cell, nw: usize, tw: usize) -> Row {
    let text = format!("{:#010x}  +{:#04x}  {:<nw$}  {:<tw$}  = {}", c.addr, c.off, c.name, c.ty, c.val);
    let json = json!({"addr": c.addr, "off": c.off, "name": c.name, "type": c.ty, "value": c.json});
    Row { key: c.addr, text, json: Some(json) }
}

pub(super) fn cell_of_chars(addr: u64, off: u64, name: &str, b: &[u8], ty: &Ty) -> Cell {
    let nul = b.iter().position(|&c| c == 0);
    let end = nul.unwrap_or(b.len());
    let mut val = format!("\"{}\"", escape(&b[..end]));
    if nul.is_none() {
        val.push_str(&format!(" (no NUL in the {} bytes)", b.len()));
    }
    let text = String::from_utf8_lossy(&b[..end]).into_owned();
    Cell { addr, off, name: name.to_string(), ty: ty.name(), val, json: json!(text) }
}

/// A scalar as a field value, and as JSON.
pub(super) fn scalar(ty: &Ty, b: &[u8], name: &dyn Fn(u64) -> Option<String>) -> (String, Value) {
    let raw = le(b);
    match ty {
        Ty::Float { w: 4 } => {
            let v = f32::from_bits(raw as u32);
            (v.to_string(), json!(v))
        }
        Ty::Float { .. } => {
            let v = f64::from_bits(raw);
            (v.to_string(), json!(v))
        }
        Ty::Int { signed: true, w } => {
            let v = sext(raw, *w);
            let s = if (0..10).contains(&v) { v.to_string() } else { format!("{v} ({raw:#x})") };
            (s, json!(v))
        }
        Ty::Char => {
            let c = match raw as u8 {
                0 => "\\0".to_string(),
                b'\n' => "\\n".to_string(),
                b'\t' => "\\t".to_string(),
                b'\'' => "\\'".to_string(),
                b'\\' => "\\\\".to_string(),
                x @ 0x20..=0x7e => (x as char).to_string(),
                x => format!("\\x{x:02x}"),
            };
            (format!("{} '{c}'", raw as u8 as i8), json!(raw as u8 as i8))
        }
        Ty::Bool => match raw {
            0 => ("false".into(), json!(false)),
            1 => ("true".into(), json!(true)),
            n => (format!("{n} ({n:#x})"), json!(n)),
        },
        Ty::Ptr { .. } => {
            let mut s = format!("{raw:#x}");
            let what = name(raw);
            if let Some(w) = &what {
                s.push_str(&format!("  {w}"));
            }
            (s, json!({"value": raw, "target": what}))
        }
        _ => (if raw < 10 { raw.to_string() } else { format!("{raw} ({raw:#x})") }, json!(raw)),
    }
}

pub(super) fn hex_bytes(b: &[u8]) -> String {
    let shown = b.iter().take(32).map(|x| format!("{x:02x}")).collect::<Vec<_>>().join(" ");
    if b.len() > 32 {
        format!("{shown} ... ({} bytes)", b.len())
    } else {
        shown
    }
}

pub(super) struct Walk<'a> {
    pub(super) data: &'a [u8],
    pub(super) addr: u64,
    /// Where the instance being walked starts, as an offset into `data`.
    pub(super) base: u64,
    pub(super) name: &'a dyn Fn(u64) -> Option<String>,
    pub(super) cells: Vec<Cell>,
    /// Bytes of the instance the data reaches, when a field did not fit.
    pub(super) cut: Option<u64>,
    pub(super) limit: usize,
    pub(super) full: bool,
}

impl Walk<'_> {
    pub(super) fn leaf(&mut self, off: u64, size: u64) -> Option<&[u8]> {
        let (lo, hi) = (off as usize, (off + size) as usize);
        if hi > self.data.len() {
            self.cut = Some((self.data.len() as u64).saturating_sub(self.base));
            return None;
        }
        Some(&self.data[lo..hi])
    }

    pub(super) fn push(&mut self, off: u64, name: &str, ty: String, val: String, json: Value) {
        self.cells.push(Cell { addr: self.addr + off, off: off - self.base, name: name.to_string(), ty, val, json });
    }

    /// The cells of `ty` found at offset `off` of the data, under the name `label`.
    pub(super) fn go(&mut self, ty: &Ty, off: u64, label: &str) {
        if self.cut.is_some() || self.full {
            return;
        }
        if self.cells.len() >= self.limit {
            self.full = true;
            return;
        }
        let Some(size) = ty.size() else { return };
        match ty {
            Ty::Struct(l) => {
                for m in &l.fields {
                    let child = if label.is_empty() { m.name.clone() } else { format!("{label}.{}", m.name) };
                    self.go(&m.ty, off + m.off, &child);
                }
            }
            Ty::Array { elem, n } => match &**elem {
                Ty::Char => {
                    let Some(b) = self.leaf(off, size).map(<[u8]>::to_vec) else { return };
                    let c = cell_of_chars(self.addr + off, off - self.base, label, &b, ty);
                    self.cells.push(c);
                }
                e if e.is_scalar() => {
                    let Some(b) = self.leaf(off, size).map(<[u8]>::to_vec) else { return };
                    let w = e.size().unwrap_or(1) as usize;
                    let (val, j): (String, Value) = if matches!(e, Ty::Int { w: 1, .. } | Ty::Bool) {
                        (hex_bytes(&b), json!(b))
                    } else {
                        let all: Vec<(String, Value)> = b.chunks(w).map(|c| scalar(e, c, self.name)).collect();
                        let mut s = all.iter().take(SHOWN_ELEMS).map(|x| x.0.clone()).collect::<Vec<_>>().join(", ");
                        if all.len() > SHOWN_ELEMS {
                            s.push_str(&format!(", ... ({} elements)", all.len()));
                        }
                        (format!("[{s}]"), Value::Array(all.into_iter().map(|x| x.1).collect()))
                    };
                    self.push(off, label, ty.name(), val, j);
                }
                e => {
                    let es = e.size().unwrap_or(0);
                    for i in 0..n.unwrap_or(0) {
                        self.go(e, off + i * es, &format!("{label}[{i}]"));
                    }
                }
            },
            Ty::Raw { text, size } => {
                let Some(b) = self.leaf(off, *size).map(<[u8]>::to_vec) else { return };
                let (val, j) = if matches!(size, 1 | 2 | 4 | 8) {
                    scalar(&Ty::Int { w: *size as usize, signed: false }, &b, self.name)
                } else {
                    (hex_bytes(&b), json!(b))
                };
                self.push(off, label, text.clone(), val, j);
            }
            t => {
                let Some(b) = self.leaf(off, size).map(<[u8]>::to_vec) else { return };
                let (val, j) = scalar(t, &b, self.name);
                self.push(off, label, t.name(), val, j);
            }
        }
    }
}

/// Structs, and arrays of what is not a scalar: a heading row per instance, then one row per field.
pub(super) fn composite_rows(ty: &Ty, data: &[u8], addr: u64, name: &dyn Fn(u64) -> Option<String>) -> Vec<Row> {
    // an array of structs is one instance per element; anything else is one instance
    let (elem, count, indexed): (&Ty, u64, bool) = match ty {
        Ty::Array { elem, n } if matches!(**elem, Ty::Struct(_)) => {
            let fit = (data.len() as u64).div_ceil(elem.size().unwrap_or(1).max(1)).max(1);
            (elem, n.map_or(fit, |n| n.min(fit)), true)
        }
        other => (other, 1, false),
    };
    let es = elem.size().unwrap_or(0);
    let mut rows: Vec<Row> = Vec::new();
    let mut last_key: Option<u64> = None;
    // keys never go down and never repeat, so `--from` resumes where a page was cut even when fields overlap (unions)
    let mut put = |rows: &mut Vec<Row>, mut r: Row| {
        r.key = last_key.map_or(r.key, |k| r.key.max(k + 1));
        last_key = Some(r.key);
        rows.push(r);
    };
    let mut note_at: Option<(u64, String)> = None;
    let mut cells = 0usize;
    for i in 0..count {
        let base = i * es;
        let at = addr + base;
        let mut w =
            Walk { data, addr, base, name, cells: Vec::new(), cut: None, limit: MAX_CELLS - cells, full: false };
        w.go(elem, base, "");
        cells += w.cells.len();
        let label = if indexed { format!("{}[{i}]", elem.name()) } else { ty.name() };
        let nw = w.cells.iter().map(|c| c.name.chars().count()).max().unwrap_or(0).min(24);
        let tw = w.cells.iter().map(|c| c.ty.chars().count()).max().unwrap_or(0).min(16);
        let head = format!("{at:#010x}  {label}  ({es} bytes)");
        put(&mut rows, Row { key: at, text: head, json: Some(json!({"addr": at, "type": label, "size": es})) });
        for c in &w.cells {
            put(&mut rows, field_row(c, nw, tw));
        }
        if let Some(cut) = w.cut {
            note_at = Some((
                addr + data.len() as u64,
                format!(
                    "... the bytes end {cut:#x} bytes into the {es} of {label}: the fields after that are not shown"
                ),
            ));
            break;
        }
        if w.full {
            let left = count - i - 1;
            let more = if left > 0 { format!(" and {left} more instances") } else { String::new() };
            note_at = Some((
                at + es,
                format!(
                    "... {MAX_CELLS} field rows built; the rest of {label}{more} is not shown: ask for a smaller range"
                ),
            ));
            break;
        }
    }
    if note_at.is_none() {
        let used = if indexed { count * es } else { es };
        if es > 0 && data.len() as u64 > used {
            let rest = data.len() as u64 - used;
            note_at = Some((addr + used, format!("... {rest} more bytes after the {used} of {}", ty.name())));
        }
    }
    if let Some((key, text)) = note_at {
        put(&mut rows, Row { key, text, json: None });
    }
    rows
}
