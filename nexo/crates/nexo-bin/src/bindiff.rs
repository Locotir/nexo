//! `diff`: two builds of one program, compared function by function. Both files are only read.
//!
//! Functions are paired by the name the file gives them. Unnamed ones (a stripped file) are paired by
//! their code, by their place in the call graph (what a pair calls and who calls it pair up too), then
//! by size and callees. Each instruction is hashed with every address replaced by what it points at:
//! the instruction it lands on inside the function, an import, a named function, a string, a data
//! symbol or a section. So code that only moved counts as the same, and a call that now goes to another
//! function counts as a change.
//!
//! AArch64 code is read the same way, from the decoder in `a64`: each instruction is hashed by its
//! mnemonic, condition and operands, but a branch, `adr` or literal load by what it points at, an
//! `adrp` by its register alone, and the `add`/load/store that finishes an `adrp` pair by the address
//! the pair reaches (not the page offset), so code that only moved counts as the same.

mod list;
mod one;
mod pair;
mod side;
use list::*;
use pair::*;

use std::collections::HashMap;

use iced_x86::{Instruction, Mnemonic, OpKind, Register};
use serde_json::{json, Value};

use crate::a64::scan::Via;
use crate::a64::{Ins, Mem, Opd};
use crate::disasm::walk;
use crate::funcs::Func;
use crate::ops::command;
use crate::page::{cut, shell_word, Output, Row};
use crate::{Error, Image, Result};

/// Rounds of pairing by code and calls; each round goes one call further from the pairs already made.
const MAX_ROUNDS: usize = 64;
/// The most edits the instruction diff of one function looks for before it stops aligning.
const MAX_EDITS: usize = 1000;
/// The most instructions (both sides, past the common start and end) the alignment takes on.
const MAX_ALIGN: usize = 20_000;
/// Bytes of one function that are compared; the rest of a larger one is not.
const MAX_FUNC: usize = 1 << 22;
/// Same instructions shown around each change in the instruction diff.
const CONTEXT: usize = 3;
/// Instructions a function needs before an added one is said to have the code of a removed one.
const TWIN_INSNS: usize = 3;

struct Fnv(u64);

impl Fnv {
    fn new() -> Fnv {
        Fnv(0xcbf2_9ce4_8422_2325)
    }
    fn byte(&mut self, b: u8) {
        self.0 ^= u64::from(b);
        self.0 = self.0.wrapping_mul(0x0000_0100_0000_01b3);
    }
    fn push(&mut self, v: u64) {
        for b in v.to_le_bytes() {
            self.byte(b);
        }
    }
    fn bytes(&mut self, s: &[u8]) {
        self.push(s.len() as u64);
        for &b in s {
            self.byte(b);
        }
    }
    fn text(&mut self, s: &str) {
        self.bytes(s.as_bytes());
    }
}

fn tagged(tag: u64, s: &str) -> u64 {
    let mut h = Fnv::new();
    h.push(tag);
    h.text(s);
    h.0
}

/// A data symbol and the offset into it.
fn label(name: &str, off: u64) -> u64 {
    let mut h = Fnv::new();
    h.push(16);
    h.text(name);
    h.push(off);
    h.0
}

/// Each data reference of one side shares a name with the one in the same place on the other.
fn same_data(x: &[Vec<u64>], y: &[Vec<u64>]) -> bool {
    x.len() == y.len() && x.iter().zip(y).all(|(u, v)| u.iter().any(|h| v.binary_search(h).is_ok()))
}

/// One decoded instruction, of either architecture.
#[allow(clippy::large_enum_variant)]
enum Code {
    X86(Instruction),
    /// With the address the instruction reaches through a register an `adrp` loaded, when known.
    A64(Ins, Option<Via>),
}

/// One instruction of a function.
struct Item {
    code: Code,
    ip: u64,
    len: u64,
    /// The first byte, for bytes that do not decode.
    byte: u8,
    bad: bool,
    /// Every byte is zero (the filler after the last instruction).
    zero: bool,
}

/// A function's instructions without padding: no-ops and int3 are left out, and so are the zero bytes
/// after the last instruction.
struct Body {
    items: Vec<Item>,
    /// Where every instruction starts, padding included.
    starts: Vec<u64>,
    /// Bytes from the start to the end of the last instruction kept.
    size: u64,
    /// The function is larger than [`MAX_FUNC`] and only its start was read.
    big: bool,
}

impl Body {
    fn new() -> Body {
        Body { items: Vec::new(), starts: Vec::new(), size: 0, big: false }
    }

    fn read(img: &Image, f: &Func) -> Body {
        let mut b = Body::new();
        b.fill(img, f);
        b
    }

    fn fill(&mut self, img: &Image, f: &Func) {
        self.items.clear();
        self.starts.clear();
        let want = usize::try_from(f.size()).unwrap_or(usize::MAX);
        self.big = want > MAX_FUNC;
        let bytes = img.read_at(f.start, want.min(MAX_FUNC)).unwrap_or(&[]);
        let (items, starts) = (&mut self.items, &mut self.starts);
        let mut off = 0u64;
        if img.arm64 {
            crate::a64::view::walk(bytes, f.start, |ins, via, raw| {
                let ip = f.start + off;
                off += raw.len() as u64;
                starts.push(ip);
                if ins.raw == 0xd503_201f {
                    return;
                }
                let zero = ins.raw == 0;
                let byte = raw.first().copied().unwrap_or(0);
                items.push(Item {
                    code: Code::A64(*ins, via),
                    ip,
                    len: raw.len() as u64,
                    byte,
                    bad: !ins.is_decoded(),
                    zero,
                });
            });
        } else {
            walk(bytes, f.start, |ins, raw| {
                let ip = f.start + off;
                off += raw.len() as u64;
                starts.push(ip);
                let bad = ins.is_invalid();
                if !bad && matches!(ins.mnemonic(), Mnemonic::Nop | Mnemonic::Int3) {
                    return;
                }
                let zero = raw.iter().all(|&b| b == 0);
                let byte = raw.first().copied().unwrap_or(0);
                items.push(Item { code: Code::X86(*ins), ip, len: raw.len() as u64, byte, bad, zero });
            });
        }
        while self.items.last().is_some_and(|i| i.zero) {
            self.items.pop();
        }
        self.size = self.items.last().map_or(0, |i| i.ip + i.len - f.start);
    }

    /// The instruction a target inside the function lands on: the next one kept when it lands on
    /// padding (`items.len()` past the last one); `None` when it lands inside an instruction.
    fn at(&self, v: u64) -> Option<usize> {
        self.starts.binary_search(&v).ok()?;
        Some(self.items.partition_point(|i| i.ip < v))
    }
}

/// What one function's code points at, collected while it is hashed.
#[derive(Default)]
struct Refs {
    /// Functions (indices), in instruction order.
    funcs: Vec<usize>,
    /// Imports and named functions it points at (hashes of their names).
    named: Vec<u64>,
    /// Data symbols, in instruction order: every name the address has (hashes, sorted), since several
    /// symbols can sit at one address and which of them is listed first moves with the layout.
    data: Vec<Vec<u64>>,
}

/// One function, summed up.
struct Sum {
    hash: u64,
    size: u64,
    insns: usize,
    refs: Vec<usize>,
    /// [`Refs::named`], sorted, no repeats.
    named: Vec<u64>,
    data: Vec<Vec<u64>>,
    bad: usize,
    big: bool,
}

/// One build, read for the diff.
struct Side<'a> {
    img: &'a Image,
    funcs: &'a [Func],
    /// The name the file gives each function: `None` for `sub_` and for names that come from signatures.
    names: Vec<Option<&'a str>>,
    /// Addresses written in the code as plain numbers point into the file (it is not position
    /// independent), so they are read as places too.
    fixed: bool,
    /// The names of the symbols at each address (hashes).
    labels: HashMap<u64, Vec<u64>>,
    sums: Vec<Sum>,
    /// The functions that point at each one.
    callers: Vec<Vec<usize>>,
}

/// Compare two builds of one program: with no `target`, the functions that changed, were added or
/// removed (`all` adds the same ones); with one, its instructions side by side. `target` is a name, an
/// address in `a`, or `b:` and an address (or name) in `b`.
pub fn diff_window(
    a: &Image,
    b: &Image,
    target: Option<&str>,
    grep: Option<&str>,
    all: bool,
    from: Option<u64>,
    budget: usize,
) -> Result<Output> {
    if a.arm64 != b.arm64 {
        let arch = |i: &Image| if i.arm64 { "arm64" } else { "x86" };
        return Err(Error::Bad(format!(
            "{} is {} and {} is {}: diff compares two builds of one program for the same architecture",
            a.path.display(),
            arch(a),
            b.path.display(),
            arch(b)
        )));
    }
    if !a.arm64 {
        a.require_x86("diff")?;
        b.require_x86("diff")?;
    }
    if a.format != b.format {
        return Err(Error::Bad(format!(
            "{} is {} and {} is {}: diff compares two builds of one program for the same format",
            a.path.display(),
            a.format.name(),
            b.path.display(),
            b.format.name()
        )));
    }
    if target.is_some() && grep.is_some() {
        return Err(Error::Usage("--grep filters the list of functions; leave it out when naming one function".into()));
    }
    let re = grep.map(regex::Regex::new).transpose().map_err(|e| Error::Bad(format!("bad regular expression: {e}")))?;
    let (sa, sb) = (Side::new(a), Side::new(b));
    let p = pair_up(&sa, &sb);
    let base = command(a, "diff", &shell_word(&b.path.display().to_string()));
    match target {
        Some(t) => one::show(&sa, &sb, &p, t, all, &base, from, budget),
        None => list(&sa, &sb, &p, re.as_ref(), grep, all, &base, from, budget),
    }
}

fn text_row(t: String) -> Row {
    Row { key: 0, text: t, json: None }
}
