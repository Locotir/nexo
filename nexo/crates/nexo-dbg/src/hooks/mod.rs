//! Calls into libraries (`ltrace`) and declared hooks on functions (`hook`): a breakpoint at the
//! entry reads the arguments with their types, a breakpoint at the return address reads the result.
//! A call is written down when it returns; one that never returned says so.

mod cmd;
mod read;

use std::collections::BTreeMap;

use nexo_bin::{Output, Place};
use serde_json::json;

use crate::argshape::{agg_text, Agg, Shape, Sig};
use crate::callargs::{conversions, first_stack_arg, format_kind, int_regs, Abi, Class, Conv, Half, Loc, Sizes, SysV};
use crate::cmds::Args;
use crate::engine::{rows, Session, Why};
use crate::platform::{Os, Tid};
use crate::regs::Regs;
use crate::trace::Kind;
use crate::vector::{f64_to_f80, f80_to_f64, float_text, parse_float, Vector};
use crate::{fail, usage, Result};

/// Calls in flight at once (deeper recursion is not followed to its return).
const PENDING_MAX: usize = 4096;
/// Arguments read off a format string at most; a longer list ends in `...`.
const VARARGS_MAX: usize = 24;
/// Bytes of a format string read at most.
const FORMAT_MAX: usize = 1024;

/// A library function as the program reaches it.
#[derive(Debug, Clone)]
pub struct Site {
    pub name: String,
    /// `None`: a stub entered by a call. `Some(len)`: a `call [slot]` of this length.
    pub call_len: Option<u8>,
}

/// `ltrace` is on: the sites it watches (memory address) and the names it keeps.
#[derive(Debug, Clone, Default)]
pub struct Lib {
    pub sites: BTreeMap<u64, Site>,
    pub names: Vec<String>,
}

/// A declared hook.
#[derive(Debug, Clone)]
pub struct Hook {
    pub id: u32,
    /// Memory address of the entry.
    pub addr: u64,
    pub name: String,
    /// The prototype, with what each of its types is as the call passes it.
    pub sig: Option<Sig>,
    /// The hook sits on a `call [slot]` and not on the function.
    pub call_len: Option<u8>,
    pub bt: usize,
    pub stop: bool,
    /// (argument position, value) set at the entry.
    pub set: Vec<(usize, u64)>,
    /// The value the function returns instead of its own.
    pub ret: Option<u64>,
    pub hits: u64,
    pub returns: u64,
    /// On the program's own stub for an import: the stubs and `call [slot]` sites for the same import in libraries
    /// loaded later, which reach the function without passing the program's stub. `None` elsewhere.
    pub also: Option<Vec<(u64, Option<u8>)>>,
    /// A hook of the heap check (`heap on`): it follows this allocation function and writes no trace line.
    pub heap: Option<crate::heap::HeapFn>,
}

/// An allocation call of the heap check whose entry was seen, waiting for its return.
#[derive(Debug, Clone)]
pub struct HeapCall {
    pub f: crate::heap::HeapFn,
    /// The pointer given to `realloc`, else 0.
    pub old: u64,
    /// The bytes asked for.
    pub size: u64,
    /// Where `posix_memalign` stores the block's address.
    pub out: u64,
    /// The caller frames at the entry.
    pub bt: Vec<u64>,
}

/// A call whose entry was seen, waiting for its return.
#[derive(Debug, Clone)]
pub struct Pending {
    pub tid: Tid,
    pub ret_addr: u64,
    /// The stack pointer right after the return.
    pub sp_after: u64,
    pub kind: Kind,
    pub hook: Option<u32>,
    pub name: String,
    pub text: String,
    /// What the function returns, from its prototype.
    pub ret: Option<Shape>,
    /// The call is the heap check's.
    pub heap: Option<HeapCall>,
}

fn is_float(ty: &str) -> bool {
    let t = ty.trim();
    !t.contains('*') && (t.contains("double") || t.contains("float"))
}

/// The kinds of floating point value. A value of each is handed around as bits: a `float`'s 32, the others as a
/// double's 64 (an x87 `long double` is read as the nearest double).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Fp {
    Single,
    Double,
    Extended,
}

fn fp(ty: &str) -> Option<Fp> {
    if !is_float(ty) {
        None
    } else if ty.contains("long") {
        Some(Fp::Extended)
    } else if ty.contains("double") {
        Some(Fp::Double)
    } else {
        Some(Fp::Single)
    }
}

/// How an argument of type `ty` travels in a 64-bit call. Win64 has no x87 `long double`: MSVC's is a double.
fn class_of(ty: &str, os: Os) -> Class {
    match fp(ty) {
        None => Class::Int,
        Some(Fp::Extended) if os != Os::Windows => Class::X87,
        Some(_) => Class::Float,
    }
}

/// A float written by a person as the bits a value of type `ty` is handed around as.
fn float_bits(ty: &str, s: &str) -> Option<u64> {
    let x = parse_float(s)?;
    Some(if fp(ty) == Some(Fp::Single) { u64::from((x as f32).to_bits()) } else { x.to_bits() })
}

/// Bits as `float_bits` gives them, as the nearest double.
fn bits_f64(ty: &str, v: u64) -> f64 {
    if fp(ty) == Some(Fp::Single) {
        f64::from(f32::from_bits(v as u32))
    } else {
        f64::from_bits(v)
    }
}

/// The value in `b` as `typed` takes it: up to 8 little-endian bytes, or a 10-byte x87 value as a double's bits.
fn value_of(b: &[u8]) -> u64 {
    if let Ok(x) = <[u8; 10]>::try_from(&b[..b.len().min(10)]) {
        return f80_to_f64(x).to_bits();
    }
    let mut w = [0u8; 8];
    let n = b.len().min(8);
    w[..n].copy_from_slice(&b[..n]);
    u64::from_le_bytes(w)
}

/// The low `bytes` of `v` as a signed or an unsigned number.
fn int_text(v: u64, bytes: u32, unsigned: bool) -> String {
    let mask = if bytes >= 8 { u64::MAX } else { (1u64 << (bytes * 8)) - 1 };
    let x = v & mask;
    if unsigned {
        x.to_string()
    } else {
        let shift = 64 - bytes.min(8) * 8;
        (((x << shift) as i64) >> shift).to_string()
    }
}

/// `name=value` for a hook, `value` for the library trace.
fn label(named: bool, name: &str, shown: String) -> String {
    if named && !name.is_empty() {
        format!("{name}={shown}")
    } else {
        shown
    }
}

/// Why the arguments from some point on have no known place: the first of them says why, the rest show `?`.
#[derive(Default)]
struct Lost {
    why: Option<String>,
    told: bool,
}

impl Lost {
    fn text(&mut self) -> Option<String> {
        let why = self.why.as_ref()?;
        Some(if std::mem::replace(&mut self.told, true) { "?".into() } else { format!("? ({why})") })
    }
}

/// Where one 64-bit call's arguments are read from: its registers, its vector registers (read the first time an
/// argument needs them) and its first stack argument.
struct Entry<'a> {
    tid: Tid,
    r: &'a Regs,
    stack: u64,
    vec: Option<Option<Vector>>,
}

/// How a call passes a value of shape `s`; `None` when that is not known.
fn class(s: &Shape, os: Os) -> Option<Class> {
    match s {
        Shape::Scalar(t) => Some(class_of(t, os)),
        Shape::Agg(a) => Some(Class::Agg { size: a.size, align: a.align, sysv: a.sysv }),
        Shape::Unknown(_) => None,
    }
}

/// Why no argument from one of shape `s` on has a known place.
fn unplaced(s: &Shape) -> String {
    let t = match s {
        Shape::Unknown(t) | Shape::Scalar(t) => t.as_str(),
        Shape::Agg(a) => a.text.as_str(),
    };
    format!("{t} is passed by value and the file does not describe it: where it and the arguments after it are is not known (`nexo bin struct` names its fields)")
}

/// Why no argument has a known place when the function returns `ret`.
fn unplaced_ret(ret: &Shape) -> String {
    let t = match ret {
        Shape::Unknown(t) | Shape::Scalar(t) => t.as_str(),
        Shape::Agg(a) => a.text.as_str(),
    };
    format!("it returns a {t} the file does not describe: whether the caller passes a hidden pointer for it first, and so where any argument is, is not known (`nexo bin struct` names its fields)")
}

/// The caller of a function that returns `ret` through memory passes where as a hidden first argument.
fn hidden(sig: Option<&Sig>, os: Os, x32: bool) -> std::result::Result<bool, String> {
    match sig {
        None => Ok(false),
        Some(s) => s.ret.hidden_return(os, x32).ok_or_else(|| unplaced_ret(&s.ret)),
    }
}

/// Where argument `n` of a 64-bit call is, with its class and its shape (`None` past the prototype's arguments or
/// with none, where it is taken as an integer of the `...`). `Err`: why that is not known.
fn arg_place(sig: Option<&Sig>, n: usize, os: Os) -> std::result::Result<(Class, Loc, Option<&Shape>), String> {
    let mut abi = Abi::new(os);
    if hidden(sig, os, false)? {
        abi.next(Class::Int, false);
    }
    let mut at = (Class::Int, Loc::Gp(0), None);
    for i in 0..=n {
        let s = sig.and_then(|s| s.args.get(i));
        let c = match s {
            Some(s) => class(s, os).ok_or_else(|| unplaced(s))?,
            None => Class::Int,
        };
        at = (c, abi.next(c, s.is_none()), s);
    }
    Ok(at)
}

/// The bytes before argument `n` of a 32-bit call, past the hidden pointer for a result returned through memory.
/// `Err`: why that is not known.
fn pushed_offset(sig: Option<&Sig>, n: usize, os: Os) -> std::result::Result<u64, String> {
    let mut at = if hidden(sig, os, true)? { 4 } else { 0 };
    for i in 0..n {
        at += match sig.and_then(|s| s.args.get(i)) {
            Some(s) => pushed_bytes(s).ok_or_else(|| unplaced(s))?,
            None => 4,
        };
    }
    Ok(at)
}

/// The bytes a 32-bit caller pushes for a value of shape `s`; `None` when that is not known.
fn pushed_bytes(s: &Shape) -> Option<u64> {
    match s {
        Shape::Scalar(t) => Some(pushed_size(t)),
        Shape::Agg(a) => Some(a.size.next_multiple_of(4)),
        Shape::Unknown(_) => None,
    }
}

fn is_ptr(ty: &str) -> bool {
    ty.contains('*')
}

fn is_text(ty: &str) -> bool {
    let t = ty.replace(' ', "");
    t == "constchar*" || t == "charconst*"
}

/// Integer types by how many bytes they have and whether they carry a sign; `x32`: in a 32-bit program, where
/// `long`, `size_t` and `intptr_t` have 4.
fn int_kind(ty: &str, x32: bool) -> (u32, bool) {
    let t = ty.trim();
    // the debug info's own spelling: `u8`, `i32`
    if let Some(bits) =
        t.strip_prefix(['i', 'u']).and_then(|b| b.parse::<u32>().ok()).filter(|b| [8, 16, 32, 64].contains(b))
    {
        return (bits / 8, t.starts_with('u'));
    }
    let unsigned = t.contains("unsigned") || t.starts_with("size_t") || t.starts_with("uint") || t == "bool";
    let wide = t.contains("long long") || t.contains("64");
    let bytes = if wide || !x32 && (t.contains("long") || t.contains("size_t") || t == "intptr_t") {
        8
    } else if t.contains("short") || t.contains("16") {
        2
    } else if t == "char" || t.contains("int8") || t == "bool" || t.ends_with(" char") {
        1
    } else {
        4
    };
    (bytes, unsigned)
}

/// An 8-byte integer, which a 32-bit program returns in edx:eax.
fn wide32(ty: Option<&str>) -> bool {
    ty.is_some_and(|t| !is_ptr(t) && !is_float(t) && int_kind(t, true).0 == 8)
}

/// The bytes a 32-bit program's caller pushes for an argument of type `ty`: a whole number of 4-byte slots.
fn pushed_size(ty: &str) -> u64 {
    let t = ty.trim();
    let n = if is_ptr(t) {
        4
    } else if is_float(t) {
        if t.contains("long") {
            12
        } else if t.contains("double") {
            8
        } else {
            4
        }
    } else {
        u64::from(int_kind(t, true).0)
    };
    n.max(4)
}
