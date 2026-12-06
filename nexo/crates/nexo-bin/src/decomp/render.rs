//! Pseudo-C text from the structured tree.

use std::collections::{BTreeMap, HashMap};

use super::flow::{Facts, ENTRY};
use super::ir::*;
use super::lift::Lifted;
use super::structure::Node;

mod expr;
mod stmt;
mod webs;

pub use webs::make_webs;

/// What the printer asks the file about.
pub trait Names {
    fn func(&self, addr: u64) -> Option<String>;
    fn import(&self, i: usize) -> String;
    fn string(&self, addr: u64) -> Option<String>;
    fn global(&self, addr: u64) -> Option<String>;
    /// User names for variables: key like `a1`, `v3`, `local_18`.
    fn var_name(&self, _key: &str) -> Option<String> {
        None
    }
    /// Where the debugger saw the indirect call at `site` go, as a comment body.
    fn call_note(&self, _site: u64) -> Option<String> {
        None
    }
    /// The field at this offset of the struct the variable points to.
    fn field(&self, _key: &str, _off: u64) -> Option<String> {
        None
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Line {
    pub addr: Option<u64>,
    pub indent: usize,
    pub text: String,
}

pub struct WebInfo {
    pub names: HashMap<u32, String>,
    pub bits: HashMap<u32, Bits>,
    pub signed: HashMap<u32, bool>,
    pub float: HashMap<u32, bool>,
    pub args: Vec<(String, u32)>,
}

pub struct Printer<'a> {
    pub names: &'a dyn Names,
    pub web: &'a WebInfo,
    pub abi_stack_arg: i64,
    /// AArch64 register names (x0..x30, sp, v0..) instead of the x86 ones.
    pub a64: bool,
    pub block_addr: Vec<u64>,
    pub lines: Vec<Line>,
    pub indent: usize,
    pub slots: BTreeMap<i64, Bits>,
}

fn hex(v: u64) -> String {
    if v < 10 {
        v.to_string()
    } else {
        format!("0x{v:x}")
    }
}

fn prec(op: Bin) -> u8 {
    match op {
        Bin::LOr => 1,
        Bin::LAnd => 2,
        Bin::Or => 3,
        Bin::Xor => 4,
        Bin::And => 5,
        Bin::Shl | Bin::Shr | Bin::Sar => 8,
        Bin::Add | Bin::Sub | Bin::FAdd | Bin::FSub => 9,
        _ => 10,
    }
}

fn op_text(op: Bin) -> &'static str {
    match op {
        Bin::Add | Bin::FAdd => "+",
        Bin::Sub | Bin::FSub => "-",
        Bin::Mul | Bin::FMul => "*",
        Bin::And => "&",
        Bin::Or => "|",
        Bin::Xor => "^",
        Bin::Shl => "<<",
        Bin::Shr | Bin::Sar => ">>",
        Bin::UDiv | Bin::SDiv | Bin::FDiv => "/",
        Bin::UMod | Bin::SMod => "%",
        Bin::LAnd => "&&",
        Bin::LOr => "||",
    }
}

fn utype(b: Bits) -> &'static str {
    match b {
        1 => "bool",
        8 => "u8",
        16 => "u16",
        32 => "u32",
        128 => "u128",
        _ => "u64",
    }
}

fn itype(b: Bits) -> &'static str {
    match b {
        1 => "bool",
        8 => "i8",
        16 => "i16",
        32 => "i32",
        128 => "i128",
        _ => "i64",
    }
}

/// The whole function: signature, locals, body.
pub fn render(
    f: &Lifted,
    facts: &Facts,
    web: &WebInfo,
    body: &[Node],
    names: &dyn Names,
    name: &str,
    proto: Option<&super::types::Proto>,
) -> Vec<Line> {
    let mut pr = Printer {
        names,
        web,
        abi_stack_arg: f.abi.stack_arg_base(),
        a64: f.abi == super::lift::Abi::Aapcs64,
        block_addr: f.blocks.iter().map(|b| b.addr).collect(),
        lines: Vec::new(),
        indent: 0,
        slots: BTreeMap::new(),
    };
    let ty = |w: u32| -> String {
        let b = web.bits.get(&w).copied().unwrap_or(64);
        if web.float.get(&w).copied().unwrap_or(false) {
            return "double".into();
        }
        if web.signed.get(&w).copied().unwrap_or(true) { itype(b) } else { utype(b) }.to_string()
    };
    let ret = match facts.ret {
        _ if proto.is_some() => proto.map(|p| p.ret.clone()).unwrap_or_default(),
        None => "void".to_string(),
        Some(Var::Xmm(_)) => "double".to_string(),
        Some(_) => {
            // the width the returned expression has
            let mut b = 0;
            fn ret_bits(v: &[Node], b: &mut Bits) {
                for n in v {
                    match n {
                        Node::Return(_, Some(e)) => {
                            let inner = match e {
                                Expr::Zext(x, _) | Expr::Sext(x, _) => x.bits(),
                                other => other.bits(),
                            };
                            *b = (*b).max(inner);
                        }
                        Node::If(_, _, x, y) => {
                            ret_bits(x, b);
                            ret_bits(y, b);
                        }
                        Node::Loop(x) | Node::While(_, x) | Node::DoWhile(x, _) | Node::For(_, _, _, x) => {
                            ret_bits(x, b)
                        }
                        Node::Switch(_, _, arms, d) => {
                            arms.iter().for_each(|a| ret_bits(&a.1, b));
                            if let Some(d) = d {
                                ret_bits(d, b);
                            }
                        }
                        _ => {}
                    }
                }
            }
            ret_bits(body, &mut b);
            if b == 0 {
                "i64".into()
            } else {
                itype(b.max(8)).to_string()
            }
        }
    };
    let args: Vec<String> = web
        .args
        .iter()
        .map(|(n, w)| {
            let t = match proto.and_then(|p| n[1..].parse::<usize>().ok().and_then(|i| p.args.get(i.wrapping_sub(1)))) {
                Some((t, _)) => t.clone(),
                None if *w == 0 => "i64".to_string(),
                None => ty(*w),
            };
            let n = names.var_name(n).unwrap_or_else(|| n.clone());
            if t.ends_with('*') {
                format!("{t}{n}")
            } else {
                format!("{t} {n}")
            }
        })
        .collect();
    let sig = format!("{ret} {name}({})", if args.is_empty() { "void".to_string() } else { args.join(", ") });
    pr.push(Some(f.start), sig);
    pr.push(None, "{".into());
    pr.indent = 1;
    // locals
    let mut ids: Vec<(&u32, &String)> = web.names.iter().filter(|(_, n)| n.starts_with('v')).collect();
    ids.sort_by_key(|(w, _)| **w);
    let mut declared: Vec<(String, String)> = ids.iter().map(|(w, n)| (ty(**w), (*n).clone())).collect();
    declared.sort_by_key(|d| d.1[1..].parse::<u32>().unwrap_or(0));
    for (t, n) in &declared {
        let n2 = names.var_name(n).unwrap_or_else(|| n.clone());
        pr.push(None, format!("{t} {n2};"));
    }
    if !declared.is_empty() {
        pr.push(None, String::new());
    }
    let mut body = body.to_vec();
    // a `return;` at the very end of a void function says nothing
    if facts.ret.is_none() {
        if let Some(Node::Return(_, None)) = body.last() {
            body.pop();
        }
    }
    pr.nodes(&body);
    pr.indent = 0;
    pr.push(None, "}".into());
    let _ = ENTRY;
    pr.lines
}
