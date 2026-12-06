//! Expressions for conditions, `print` and addresses: registers, numbers, names, C operators,
//! casts and reads of memory: `rax == 0`, `*(u32*)(rdi+8) > 3`, `main+0x10`, `rsp & 0xf`.
//! The gdb spellings work too: `$rbp-0x310`, `(void*)($rbp-8)`, `*(void**)$v`, `$v+8`, `$k = *(long*)$rsp`.

mod lex;
mod parse;
#[cfg(test)]
mod tests;

use crate::{fail, Result};
use lex::{is_cast_before, lex, Tok};

/// What an expression may ask the program.
pub trait Env {
    /// A register by name (`rax`, `eax`, `pc`).
    fn reg(&mut self, name: &str) -> Option<u64>;
    /// An address for a name in the program (a function, a symbol).
    fn sym(&mut self, name: &str) -> Option<u64>;
    /// `size` bytes at `addr`, little-endian; `None` when they cannot be read.
    fn load(&mut self, addr: u64, size: usize) -> Option<u64>;
    /// A convenience variable (`$v`, name given without the `$`) set earlier.
    fn var(&mut self, _name: &str) -> Option<Val> {
        None
    }
    /// Keep a convenience variable; false when this environment keeps none.
    fn set_var(&mut self, _name: &str, _v: Val) -> bool {
        false
    }
    /// Why a register has no value here (a caller's frame, where the call may have changed it); `None` when it has
    /// one or is no register.
    fn missing(&mut self, _name: &str) -> Option<String> {
        None
    }
    /// Run the function at `target` in the program with these arguments and give back what it returns in rax.
    fn call(&mut self, _target: u64, _args: &[Arg]) -> Result<u64> {
        fail("a call into the program runs from `call <expr>` and `print <expr>`, not from here")
    }
    /// Bytes of a pointer in the program: 8, or 4 in a 32-bit program. `long`, `size_t` and the other
    /// pointer-wide C types, and a word read through a plain number (`*esp`), have this size too.
    fn ptr_bytes(&mut self) -> u8 {
        8
    }
}

/// An argument of a call into the program: a number, or text in quotes that the call gets the address of.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Arg {
    Num(u64),
    Text(Vec<u8>),
}

/// A C type as far as an address calculation needs it: the size of what is at the end of the pointers.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Ty {
    /// Bytes of the base type (1 for `void`).
    pub bytes: u8,
    pub signed: bool,
    /// How many `*` are on the type: 0 is a plain number, 1 a pointer to the base type, 2 a pointer to a pointer.
    pub stars: u8,
    /// The base type is a character type, so a pointer to it points at text.
    pub ch: bool,
}

impl Ty {
    /// Bytes one step of pointer arithmetic moves: the base size for one star, a pointer (`ptr` bytes) for more, 1
    /// for a plain number (a plain number is not scaled).
    pub fn step(self, ptr: u8) -> u64 {
        match self.stars {
            0 => 1,
            1 => u64::from(self.bytes),
            _ => u64::from(ptr),
        }
    }

    /// The type of `*p`.
    pub fn pointee(self) -> Ty {
        Ty { stars: self.stars.saturating_sub(1), ..self }
    }

    pub fn is_ptr(self) -> bool {
        self.stars > 0
    }
}

const U64: Ty = Ty { bytes: 8, signed: false, stars: 0, ch: false };

#[derive(Debug, Clone, Copy)]
pub struct Val {
    pub v: u64,
    pub ty: Ty,
}

fn plain(v: u64) -> Val {
    Val { v, ty: U64 }
}

/// The type of a plain word of memory in a program whose pointers are `ptr` bytes.
fn word_ty(ptr: u8) -> Ty {
    Ty { bytes: ptr, ..U64 }
}

/// A type written with one word, or a few (`unsigned long long`, `const char`): its base size and signedness,
/// and whether it is a character type. `long` and the pointer-wide types (`size_t`, `intptr_t`) are `ptr` bytes,
/// the size of a pointer in the program. `None` when a word is not a C type.
pub fn base_type(words: &[&str], ptr: u8) -> Option<(u8, bool, bool)> {
    let w: Vec<&str> =
        words.iter().copied().filter(|w| !matches!(*w, "const" | "volatile" | "struct" | "union" | "enum")).collect();
    let unsigned = w.contains(&"unsigned");
    let signed = w.contains(&"signed");
    let rest: Vec<&str> = w.iter().copied().filter(|w| !matches!(*w, "unsigned" | "signed")).collect();
    let (bytes, sign, ch) = match rest.as_slice() {
        [] => (4, true, false),
        ["char"] => (1, signed, true),
        ["short"] | ["short", "int"] => (2, true, false),
        ["int"] => (4, true, false),
        ["long"] | ["long", "int"] => (ptr, true, false),
        ["long", "long"] | ["long", "long", "int"] => (8, true, false),
        ["void"] => (1, false, false),
        ["bool"] | ["_Bool"] => (1, false, false),
        [one] => {
            let (b, s, c) = match *one {
                "u8" | "uint8_t" | "byte" | "i8" | "int8_t" => (1, *one == "i8" || *one == "int8_t", true),
                "u16" | "uint16_t" | "word" => (2, false, false),
                "u32" | "uint32_t" | "dword" | "uint" => (4, false, false),
                "u64" | "uint64_t" | "qword" => (8, false, false),
                "ptr" | "usize" | "size_t" | "uintptr_t" => (ptr, false, false),
                "i16" | "int16_t" => (2, true, false),
                "i32" | "int32_t" | "wchar_t" => (4, true, false),
                "i64" | "int64_t" => (8, true, false),
                "isize" | "ssize_t" | "intptr_t" | "ptrdiff_t" | "off_t" => (ptr, true, false),
                _ => return None,
            };
            if unsigned || signed {
                return None;
            }
            return Some((b, s, c));
        }
        _ => return None,
    };
    Some((bytes, if unsigned { false } else { sign }, ch))
}

fn is_type_word(w: &str) -> bool {
    matches!(
        w,
        "unsigned"
            | "signed"
            | "const"
            | "volatile"
            | "struct"
            | "union"
            | "enum"
            | "char"
            | "short"
            | "int"
            | "long"
            | "void"
            | "bool"
            | "_Bool"
            | "u8"
            | "uint8_t"
            | "byte"
            | "i8"
            | "int8_t"
            | "u16"
            | "uint16_t"
            | "word"
            | "u32"
            | "uint32_t"
            | "dword"
            | "uint"
            | "u64"
            | "uint64_t"
            | "qword"
            | "ptr"
            | "usize"
            | "size_t"
            | "uintptr_t"
            | "i16"
            | "int16_t"
            | "i32"
            | "int32_t"
            | "wchar_t"
            | "i64"
            | "int64_t"
            | "isize"
            | "ssize_t"
            | "intptr_t"
            | "ptrdiff_t"
            | "off_t"
    )
}

/// The expression calls a function of the program (`f(1)`, `(*p)(2)`, `0x401000(3)`) or has text in quotes, so
/// working it out runs code of the program. False when it cannot be read at all.
pub fn has_call(src: &str) -> bool {
    let Ok(t) = lex(src) else { return false };
    if t.iter().any(|x| matches!(x, Tok::Str(_))) {
        return true;
    }
    t.windows(2).enumerate().any(|(i, w)| {
        if w[1] != Tok::Op("(") {
            return false;
        }
        match &w[0] {
            Tok::Id(n) => n != "sizeof",
            Tok::Num(_) | Tok::Op("]") => true,
            // `(char*)(p)` is a cast; `(f)(1)` and `(*p)(2)` are calls
            Tok::Op(")") => !is_cast_before(&t, i),
            _ => false,
        }
    })
}

struct P<'a> {
    t: Vec<Tok>,
    i: usize,
    env: &'a mut dyn Env,
    /// Bytes of a pointer in the program (see [`Env::ptr_bytes`]).
    ptr: u8,
}

pub fn eval(src: &str, env: &mut dyn Env) -> Result<Val> {
    let t = lex(src)?;
    if t.is_empty() {
        return fail("the expression is empty");
    }
    let ptr = env.ptr_bytes();
    let mut p = P { t, i: 0, env, ptr };
    // `$v = expr` keeps a convenience variable
    if let (Some(Tok::Id(n)), Some(Tok::Op("="))) = (p.t.first().cloned(), p.t.get(1)) {
        if let Some(name) = n.strip_prefix('$').filter(|x| !x.is_empty()) {
            if p.env.reg(name).is_some() || p.env.missing(name).is_some() {
                return fail(format!("{n} is a register: `setreg {name} <value>` changes it"));
            }
            p.i = 2;
            let v = p.ternary()?;
            if p.i < p.t.len() {
                return fail(format!("unexpected {:?} after the expression", p.t[p.i]));
            }
            if !p.env.set_var(name, v) {
                return fail("this place keeps no convenience variables");
            }
            return Ok(v);
        }
    }
    let v = p.ternary()?;
    if p.i < p.t.len() {
        return fail(format!("unexpected {:?} after the expression", p.t[p.i]));
    }
    Ok(v)
}

/// The value of an expression as a number.
pub fn value(src: &str, env: &mut dyn Env) -> Result<u64> {
    Ok(eval(src, env)?.v)
}

/// A place in the program's memory: where it starts and how many bytes the expression's type has there.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Place {
    pub addr: u64,
    pub size: usize,
}

/// The place an expression names, without reading it: `*E` (the pointer's value, the size of what it points at)
/// and `E[i]`. `None` for other forms, which the caller reads as plain addresses or as variables. An operator
/// after the place (`*p + 1`) is no place and says so.
pub fn place(src: &str, env: &mut dyn Env) -> Result<Option<Place>> {
    let t = lex(src)?;
    if t.is_empty() {
        return fail("the expression is empty");
    }
    let ptr = env.ptr_bytes();
    let not_one =
        || fail(format!("{:?} is not one place in memory: the result of an operator has no address", src.trim()));
    // the `[` that matches the `]` ending the expression
    let mut open = None;
    if matches!(t.last(), Some(Tok::Op("]"))) {
        let mut depth = 0usize;
        for (k, tok) in t.iter().enumerate().rev() {
            match tok {
                Tok::Op("]") => depth += 1,
                Tok::Op("[") => {
                    depth = depth.saturating_sub(1);
                    if depth == 0 {
                        open = Some(k);
                        break;
                    }
                }
                _ => {}
            }
        }
    }
    if let Some(k) = open.filter(|k| *k > 0) {
        let mut b = P { t: t[..k].to_vec(), i: 0, env: &mut *env, ptr };
        let base = b.ternary()?;
        if b.i < b.t.len() {
            return not_one();
        }
        let mut q = P { t: t[k + 1..t.len() - 1].to_vec(), i: 0, env: &mut *env, ptr };
        let idx = q.ternary()?;
        if q.i < q.t.len() {
            return not_one();
        }
        let (step, ty) = if base.ty.is_ptr() {
            (base.ty.step(ptr), base.ty.pointee().with_plain(base.ty, ptr))
        } else {
            (u64::from(ptr), word_ty(ptr))
        };
        return Ok(Some(Place { addr: base.v.wrapping_add(idx.v.wrapping_mul(step)), size: ty.target_bytes_of(ptr) }));
    }
    if matches!(t.first(), Some(Tok::Op("*"))) {
        let mut p = P { t, i: 1, env, ptr };
        let v = p.unary()?;
        if p.i < p.t.len() {
            return not_one();
        }
        let ty = v.ty.pointee().with_plain(v.ty, ptr);
        return Ok(Some(Place { addr: v.v, size: ty.target_bytes_of(ptr) }));
    }
    Ok(None)
}
