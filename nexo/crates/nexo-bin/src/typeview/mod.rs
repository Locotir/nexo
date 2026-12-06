//! One type view: `--as <C type>` reads bytes as a type, the same way in `nexo bin bytes` and in the debugger's
//! `mem`, `print` and `ptype`.
//!
//! A type is text: a base type (`u8`..`u64`, `i8`..`i64`, `f32`, `f64`, `char`, `bool`, `ptr`, C spellings such as
//! `unsigned int` or `uint32_t`), a pointer (`item*`, as wide as the file's pointers), an array (`u32[4]`, `char[16]`,
//! `item[3]`, `item[]` for as many as the bytes hold), a struct the person named with `struct` or one the file's
//! DWARF or PDB describes, or `str` (the strings in the bytes). Scalars print as the packed table `bytes` always
//! had; structs and arrays of them print as rows with an address, an offset and a field name each.

use serde_json::{json, Value};

use crate::decomp::types::{parse_struct, Field};
use crate::page::Row;
use crate::{Error, Image, Result};
mod parse;
use parse::*;
mod rows;
use rows::*;
#[cfg(test)]
mod tests;

/// How deep structs may nest inside structs before a field is shown as raw bytes.
const MAX_DEPTH: usize = 6;
/// The most field rows one answer builds; past it a line says how many instances were not shown.
const MAX_CELLS: usize = 4000;
/// Array elements shown in one field row before `...`.
const SHOWN_ELEMS: usize = 16;
/// The longest array a type may name.
const MAX_ELEMS: u64 = 1 << 24;

/// What a type is.
#[derive(Debug, Clone, PartialEq)]
pub enum Ty {
    Int {
        w: usize,
        signed: bool,
    },
    Char,
    Bool,
    Float {
        w: usize,
    },
    /// A pointer `w` bytes wide; `to` is what it points at as written (empty for `ptr` and `void*`).
    Ptr {
        w: usize,
        to: String,
    },
    /// `str`: the NUL-separated strings in the bytes.
    Strs,
    /// `n` elements, or as many as the bytes hold when `n` is `None`.
    Array {
        elem: Box<Ty>,
        n: Option<u64>,
    },
    Struct(Box<Layout>),
    /// A member whose type the file names but this view cannot read (an enum, a `long double`): its bytes, as a number
    /// when it is 1, 2, 4 or 8 of them.
    Raw {
        text: String,
        size: u64,
    },
}

/// A struct laid out: from the person's `struct` or from the file's debug info.
#[derive(Debug, Clone, PartialEq)]
pub struct Layout {
    pub name: String,
    pub size: u64,
    pub fields: Vec<Member>,
    /// Named by the person (`struct`), not read from the file's debug info.
    pub named: bool,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Member {
    pub off: u64,
    pub name: String,
    pub ty: Ty,
}

impl Ty {
    /// The bytes one value takes; `None` for `str` and `T[]`.
    pub fn size(&self) -> Option<u64> {
        match self {
            Ty::Int { w, .. } | Ty::Float { w } | Ty::Ptr { w, .. } => Some(*w as u64),
            Ty::Char | Ty::Bool => Some(1),
            Ty::Strs => None,
            Ty::Array { elem, n } => Some(elem.size()?.checked_mul((*n)?)?),
            Ty::Struct(l) => Some(l.size),
            Ty::Raw { size, .. } => Some(*size),
        }
    }

    /// The alignment the value has in memory (a member that is not a base type or a struct counts by its size).
    pub fn align(&self) -> u64 {
        match self {
            Ty::Array { elem, .. } => elem.align(),
            Ty::Struct(l) => l.fields.iter().map(|m| m.ty.align()).max().unwrap_or(1),
            Ty::Raw { size, .. } => (*size).clamp(1, 8).next_power_of_two().min(8),
            other => other.size().unwrap_or(1).clamp(1, 8),
        }
    }

    /// A type that is one value, shown in the packed table.
    fn is_scalar(&self) -> bool {
        matches!(self, Ty::Int { .. } | Ty::Char | Ty::Bool | Ty::Float { .. } | Ty::Ptr { .. })
    }

    pub fn name(&self) -> String {
        match self {
            Ty::Int { w, signed } => format!("{}{}", if *signed { 'i' } else { 'u' }, w * 8),
            Ty::Char => "char".into(),
            Ty::Bool => "bool".into(),
            Ty::Float { w } => format!("f{}", w * 8),
            Ty::Ptr { to, .. } if to.is_empty() => "ptr".into(),
            Ty::Ptr { to, .. } => format!("{to}*"),
            Ty::Strs => "str".into(),
            Ty::Array { .. } => {
                let mut dims = String::new();
                let mut t = self;
                while let Ty::Array { elem, n } = t {
                    dims.push_str(&n.map_or("[]".to_string(), |n| format!("[{n}]")));
                    t = elem;
                }
                format!("{}{dims}", t.name())
            }
            Ty::Struct(l) => l.name.clone(),
            Ty::Raw { text, .. } => text.clone(),
        }
    }
}

/// A type the question could not resolve: a name nothing knows, or text that is not a type.
enum Miss {
    Unknown(String),
    Syntax(String),
}

/// A resolved `--as` text.
#[derive(Debug, Clone)]
pub struct TypeView {
    ty: Ty,
}

/// The type `text` names in `img`: base types first, then the structs the person named with `struct`, then the
/// file's DWARF or PDB types. An unknown type says what was looked at and what is there.
pub fn resolve(img: &Image, text: &str) -> Result<TypeView> {
    let t = text.split_whitespace().collect::<Vec<_>>().join(" ");
    if t.is_empty() {
        return Err(Error::Bad("--as needs a type: u32, char[16], item[4], a struct named with `struct`".into()));
    }
    match parse_ty(img, &t, 0) {
        Ok(ty) => Ok(TypeView { ty }),
        Err(Miss::Unknown(name)) => Err(Error::Bad(unknown(img, &name))),
        Err(Miss::Syntax(why)) => Err(Error::Bad(format!("{t:?} is not a type: {why}"))),
    }
}

impl TypeView {
    pub fn ty(&self) -> &Ty {
        &self.ty
    }

    /// The type as the answers write it (`unsigned int` is `u32`).
    pub fn name(&self) -> String {
        self.ty.name()
    }

    /// The bytes a struct or an array of `n` elements takes; `None` for a scalar, `str` and `T[]`, which read as many
    /// bytes as they are given.
    pub fn fixed_size(&self) -> Option<u64> {
        match &self.ty {
            Ty::Struct(_) | Ty::Array { .. } => self.ty.size(),
            _ => None,
        }
    }

    /// The bytes one value of this type takes (a scalar's width too); `None` for `str` and `T[]`.
    pub fn value_size(&self) -> Option<u64> {
        self.ty.size()
    }

    /// The type as rows with addresses: the packed table for scalars (and arrays of them), one row per field for
    /// structs. `data` starts at `addr`; `name` says what a pointer value points at.
    pub fn rows(&self, data: &[u8], addr: u64, name: &dyn Fn(u64) -> Option<String>) -> Vec<Row> {
        match &self.ty {
            Ty::Strs => strs_rows(data, addr),
            Ty::Array { elem, n } if elem.is_scalar() => {
                let w = elem.size().unwrap_or(1) as usize;
                let want = n.map(|n| (n as usize).saturating_mul(w));
                let mut rows = if **elem == Ty::Char && n.is_some() {
                    // a `char[N]` is one string
                    vec![field_row(
                        &cell_of_chars(addr, 0, "", &data[..want.unwrap_or(0).min(data.len())], &self.ty),
                        0,
                        0,
                    )]
                } else {
                    table_rows(elem, &data[..want.map_or(data.len(), |w| w.min(data.len()))], addr, name)
                };
                if let Some(want) = want {
                    if data.len() < want && **elem != Ty::Char {
                        let a = addr + (data.len() - data.len() % w.max(1)) as u64;
                        rows.push(note(
                            a,
                            format!(
                                "... the bytes hold {} of the {} elements of {}",
                                data.len() / w.max(1),
                                n.unwrap_or(0),
                                self.name()
                            ),
                        ));
                    } else if data.len() > want {
                        rows.push(note(
                            addr + want as u64,
                            format!("... {} more bytes after the {want} of {}", data.len() - want, self.name()),
                        ));
                    }
                }
                rows
            }
            t if t.is_scalar() => table_rows(t, data, addr, name),
            t => composite_rows(t, data, addr, name),
        }
    }

    /// What `ptype` shows: the type, its size and, for a struct (or a pointer to one), the fields.
    pub fn describe(&self, img: &Image) -> Vec<Row> {
        let mut out: Vec<String> = Vec::new();
        describe_ty(img, &self.ty, &mut out, 0);
        out.into_iter()
            .enumerate()
            .map(|(i, text)| Row { key: i as u64, json: Some(json!({"line": text})), text })
            .collect()
    }
}
