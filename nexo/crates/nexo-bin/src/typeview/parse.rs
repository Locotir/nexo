use super::*;

pub(super) fn describe_ty(img: &Image, ty: &Ty, out: &mut Vec<String>, depth: usize) {
    match ty {
        Ty::Struct(l) => {
            let from = if l.named { "named with `struct`" } else { "from the file's debug info" };
            out.push(format!("struct {} ({} bytes, {from})", l.name, l.size));
            let w = l.fields.iter().map(|m| m.name.len()).max().unwrap_or(0).min(24);
            for m in &l.fields {
                let size = m.ty.size().map_or(String::new(), |s| format!("  {s} bytes"));
                out.push(format!("  +{:#04x}  {:<w$}  {}{size}", m.off, m.name, m.ty.name()));
            }
        }
        Ty::Ptr { to, .. } if !to.is_empty() && depth == 0 => {
            out.push(format!("{}: a {}-byte pointer to {to}", ty.name(), ty.size().unwrap_or(8)));
            if let Ok(t) = parse_ty(img, to, 1) {
                if matches!(t, Ty::Struct(_)) {
                    describe_ty(img, &t, out, depth + 1);
                }
            }
        }
        Ty::Array { elem, n } if matches!(**elem, Ty::Struct(_)) && depth == 0 => {
            let size = ty.size().map_or(String::new(), |s| format!(", {s} bytes"));
            out.push(format!(
                "{}: {} of {}{size}",
                ty.name(),
                n.map_or("as many as fit".to_string(), |n| format!("{n} elements")),
                elem.name()
            ));
            describe_ty(img, elem, out, depth + 1);
        }
        other => {
            let kind = match other {
                Ty::Int { signed: true, .. } => "signed integer",
                Ty::Int { .. } => "unsigned integer",
                Ty::Char => "character",
                Ty::Bool => "boolean",
                Ty::Float { .. } => "floating point",
                Ty::Ptr { .. } => "pointer",
                Ty::Strs => "the NUL-separated strings in the bytes",
                Ty::Array { .. } => "array",
                Ty::Raw { .. } => "a type this view cannot read, shown as bytes",
                Ty::Struct(_) => "struct",
            };
            let size = other.size().map_or(String::new(), |s| format!(", {s} bytes"));
            out.push(format!("{}: {kind}{size}", other.name()));
        }
    }
}

// ---- resolving ----

pub(super) fn parse_ty(img: &Image, text: &str, depth: usize) -> std::result::Result<Ty, Miss> {
    let (head, dims) = split_dims(text)?;
    let head = head.trim();
    let stars = head.chars().rev().take_while(|c| *c == '*' || c.is_whitespace()).filter(|c| *c == '*').count();
    let base = head.trim_end_matches(|c: char| c == '*' || c.is_whitespace());
    let base = base
        .split_whitespace()
        .filter(|w| !matches!(*w, "const" | "volatile" | "restrict"))
        .collect::<Vec<_>>()
        .join(" ");
    let (kw, name) = match base.split_once(' ') {
        Some(("struct" | "union" | "enum" | "class", rest)) => (true, rest.trim().to_string()),
        _ => (false, base.clone()),
    };
    if name.is_empty() {
        return Err(Miss::Syntax("no type name".into()));
    }
    let pw = img.ptr_size();
    if name == "str" && (stars > 0 || !dims.is_empty()) {
        return Err(Miss::Syntax(
            "`str` is every string in the bytes; it has no pointer or array form (use char* or char[N])".into(),
        ));
    }
    let mut ty = if stars > 0 {
        let void = matches!(name.as_str(), "void" | "ptr");
        // at the top, a pointer to a name nothing knows is a typo, not a pointer
        let known = void
            || (!kw && (base_ty(&name, pw).is_some() || img.dwarf().typedefs.contains_key(&name)))
            || layout(img, &name, depth)?.is_some();
        if depth == 0 && !known {
            return Err(Miss::Unknown(name));
        }
        let to = if void { String::new() } else { name.clone() };
        Ty::Ptr { w: pw, to: format!("{to}{}", "*".repeat(stars - 1)) }
    } else if let (false, Some(t)) = (kw, base_ty(&name, pw)) {
        t
    } else if let Some(l) = layout(img, &name, depth)? {
        Ty::Struct(Box::new(l))
    } else if let Some(t) = img.dwarf().typedefs.get(&name).filter(|_| !kw && depth <= MAX_DEPTH) {
        // a typedef is the type it stands for (the map holds it with every typedef on the way resolved)
        parse_ty(img, t, depth + 1)?
    } else {
        return Err(Miss::Unknown(name));
    };
    for d in dims.iter().rev() {
        ty = Ty::Array { elem: Box::new(ty), n: *d };
    }
    Ok(ty)
}

/// `u32[4][2]` into (`u32`, [Some(4), Some(2)]); `[]` is `None`.
pub(super) fn split_dims(text: &str) -> std::result::Result<(&str, Vec<Option<u64>>), Miss> {
    let mut rest = text.trim_end();
    let mut dims = Vec::new();
    while let Some(r) = rest.strip_suffix(']') {
        let Some(open) = r.rfind('[') else { return Err(Miss::Syntax("a `]` with no `[`".into())) };
        let inner = r[open + 1..].trim();
        dims.push(if inner.is_empty() {
            None
        } else {
            let n = crate::parse_addr(inner)
                .map_err(|_| Miss::Syntax(format!("the array length {inner:?} is not a number")))?;
            if n == 0 || n > MAX_ELEMS {
                return Err(Miss::Syntax(format!("an array has 1 to {MAX_ELEMS} elements; {n} was asked")));
            }
            Some(n)
        });
        rest = r[..open].trim_end();
    }
    dims.reverse();
    Ok((rest, dims))
}

pub(super) fn int(w: usize, signed: bool) -> Option<Ty> {
    Some(Ty::Int { w, signed })
}

pub(super) fn base_ty(name: &str, pw: usize) -> Option<Ty> {
    match name {
        "u8" | "uint8_t" | "uchar" | "unsigned char" | "byte" => int(1, false),
        "i8" | "int8_t" | "signed char" => int(1, true),
        "u16" | "uint16_t" | "ushort" | "unsigned short" | "unsigned short int" => int(2, false),
        "i16" | "int16_t" | "short" | "short int" | "signed short" => int(2, true),
        "u32" | "uint32_t" | "uint" | "unsigned" | "unsigned int" => int(4, false),
        "i32" | "int32_t" | "int" | "signed int" | "signed" => int(4, true),
        "u64" | "uint64_t" | "unsigned long long" | "unsigned long long int" => int(8, false),
        "i64" | "int64_t" | "long long" | "long long int" => int(8, true),
        "usize" | "size_t" | "uintptr_t" => int(pw, false),
        "isize" | "ssize_t" | "intptr_t" | "ptrdiff_t" => int(pw, true),
        "f32" | "float" => Some(Ty::Float { w: 4 }),
        "f64" | "double" => Some(Ty::Float { w: 8 }),
        "char" => Some(Ty::Char),
        "bool" | "_Bool" => Some(Ty::Bool),
        "ptr" => Some(Ty::Ptr { w: pw, to: String::new() }),
        "str" => Some(Ty::Strs),
        _ => None,
    }
}

/// Where a struct's fields are written: the person's `struct` first (it replaces the file's by name), then DWARF or
/// PDB.
pub(super) fn struct_text<'a>(img: &'a Image, name: &str) -> Option<(&'a str, bool)> {
    if let Some(t) = img.user.structs.get(name) {
        return Some((t, true));
    }
    img.dwarf().structs.get(name).map(|t| (t.as_str(), false))
}

/// The layout of the struct `name`, `None` when nothing by that name is known.
pub(super) fn layout(img: &Image, name: &str, depth: usize) -> std::result::Result<Option<Layout>, Miss> {
    let Some((text, named)) = struct_text(img, name) else { return Ok(None) };
    if depth > MAX_DEPTH {
        return Err(Miss::Unknown(name.to_string()));
    }
    let mut fields: Vec<Field> = parse_struct(text).map_err(|e| {
        Miss::Syntax(format!("struct {name} is stored as {text:?}, which is not offset:type:name: {e}"))
    })?;
    fields.sort_by_key(|f| f.off);
    let known = if named { None } else { img.dwarf().struct_sizes.get(name).copied() };
    let mut members: Vec<Member> = Vec::new();
    for (i, f) in fields.iter().enumerate() {
        let ty = match parse_ty(img, &f.ty, depth + 1) {
            Ok(t) if !matches!(t, Ty::Strs) => t,
            Ok(_) | Err(Miss::Unknown(_)) => {
                // the bytes up to the next field (or the end of the struct) are what it is
                let next = fields[i + 1..].iter().map(|n| n.off).find(|o| *o > f.off).or(known);
                let Some(end) = next else {
                    return Err(Miss::Syntax(format!(
                        "field {} of struct {name} has the type {:?}, which is not a base type or a struct, and it is the last field of a struct whose size is not known",
                        f.name, f.ty
                    )));
                };
                Ty::Raw { text: f.ty.clone(), size: end.saturating_sub(f.off) }
            }
            Err(e) => return Err(e),
        };
        members.push(Member { off: f.off, name: f.name.clone(), ty });
    }
    let end = members.iter().map(|m| m.off + m.ty.size().unwrap_or(0)).max().unwrap_or(0);
    let align = members.iter().map(|m| m.ty.align()).max().unwrap_or(1);
    let size = known.unwrap_or(end.div_ceil(align) * align);
    Ok(Some(Layout { name: name.to_string(), size, fields: members, named }))
}

/// The answer for a type nothing knows: what was looked at, and what the file does have.
pub(super) fn unknown(img: &Image, name: &str) -> String {
    let named: Vec<&str> = img.user.structs.keys().map(String::as_str).collect();
    let dw = img.dwarf();
    let named_part = if named.is_empty() { String::new() } else { format!(" (named: {})", list(&named, 5)) };
    let debug_part = if dw.structs.is_empty() && dw.protos.is_empty() {
        "the file has no debug info".to_string()
    } else if dw.structs.is_empty() {
        "the file's debug info has no struct types".to_string()
    } else {
        let all: Vec<&str> = dw.structs.keys().map(String::as_str).collect();
        format!("the file's debug info has no type of that name (it has {}: {})", all.len(), list(&all, 5))
    };
    let want = name.to_ascii_lowercase();
    let close: Vec<&str> = img
        .user
        .structs
        .keys()
        .chain(dw.structs.keys())
        .map(String::as_str)
        .filter(|n| {
            let l = n.to_ascii_lowercase();
            l != want && (l.contains(&want) || want.contains(&l))
        })
        .take(3)
        .collect();
    let close = if close.is_empty() { String::new() } else { format!("; close: {}", close.join(", ")) };
    format!("no type `{name}`: not a base type, not named with `struct`{named_part}, and {debug_part}{close}")
}

pub(super) fn list(names: &[&str], max: usize) -> String {
    let mut s = names.iter().take(max).copied().collect::<Vec<_>>().join(", ");
    if names.len() > max {
        s.push_str(&format!(" and {} more", names.len() - max));
    }
    s
}

// ---- rows ----
