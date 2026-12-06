//! The AArch64 lifter: one instruction at a time to the same IR the x86 lifter produces.
//!
//! Registers are `Reg(0..=30)` for x0..x30 and `Reg(31)` for sp. The stack pointer and a frame pointer set
//! from it are tracked as offsets from the entry sp, like rsp and rbp on x86. A write to a w register zeroes
//! the upper half. Flags follow the x86 model (`FlagOps` and `FlagRes`); the arm conditions are mapped onto
//! x86 condition codes, see [`A64::cond`]. What is not lifted becomes a `Stmt::Raw`, exactly as on x86.

use super::*;
use crate::a64::switch::{self as a64_switch, Table};
use crate::a64::{decode as decode_word, Flow as AFlow, Ins, Mem, Opd, Why};

mod emit;
mod insn;
mod raw;

#[derive(Clone, Copy)]
struct State {
    sp: Option<i64>,
    fp: Option<i64>,
    /// The flags come from an add-like or logic instruction (carry is a carry, not a NOT-borrow).
    add_flags: bool,
}

struct A64<'a> {
    env: &'a dyn Env,
    pc: u64,
    stmts: Vec<S>,
    st: State,
    saves: BTreeSet<i64>,
    escapes: BTreeSet<i64>,
    raw: usize,
    in_prologue: bool,
    /// Registers holding a known constant inside the current block (adrp, mov, add of those).
    known: [Option<u64>; 32],
    /// Registers holding the pointer stored in an import slot.
    imp: [Option<usize>; 32],
}

const NOPS: &[&str] = &[
    "nop", "hint", "yield", "wfe", "wfi", "sev", "sevl", "bti", "paciasp", "pacibsp", "autiasp", "autibsp", "xpaclri",
    "prfm", "prfum", "dmb", "dsb", "isb", "csdb", "sb",
];

fn width(o: Opd) -> Bits {
    match o {
        Opd::Gpr { x: true, .. } => 64,
        _ => 32,
    }
}

fn fit32(e: Expr) -> Expr {
    if e.bits() > 32 {
        e.trunc(32)
    } else {
        e
    }
}

fn dec(o: Opd) -> Option<i64> {
    match o {
        Opd::Dec(i) | Opd::Imm(i) => Some(i),
        Opd::UImm(u) => Some(u as i64),
        _ => None,
    }
}

fn is_gpr(o: Opd) -> bool {
    matches!(o, Opd::Gpr { .. })
}

fn is_src(o: Opd) -> bool {
    matches!(o, Opd::Gpr { .. } | Opd::Imm(_) | Opd::UImm(_) | Opd::Dec(_))
}

fn noreturn_bl(env: &dyn Env, i: &Ins) -> bool {
    i.target.and_then(|t| env.name_of(t)).is_some_and(|n| is_noreturn(&n))
}

/// A `br` that picks its target out of a table: a load with a register index shortly before it.
fn through_table(ins: &[Ins], k: usize, first: usize) -> bool {
    (first..k).rev().take(8).any(|j| {
        ins[j].mn.as_str().starts_with("ldr") && ins[j].ops.iter().any(|o| matches!(o, Opd::Mem(Mem::Reg { .. })))
    })
}

pub(super) fn lift(env: &dyn Env, start: u64, end: u64) -> Lifted {
    let len = (end.saturating_sub(start) as usize) & !3;
    let mut ins: Vec<Ins> = Vec::new();
    if let Some(bytes) = env.read(start, len) {
        for (k, w) in bytes.as_chunks::<4>().0.iter().enumerate() {
            ins.push(decode_word(u32::from_le_bytes(*w), start.wrapping_add(4 * k as u64)));
        }
    }
    let at = |a: u64| -> Option<usize> {
        if a < start || a >= end || !(a - start).is_multiple_of(4) {
            return None;
        }
        let k = ((a - start) / 4) as usize;
        (k < ins.len()).then_some(k)
    };
    let in_fn = |a: u64| a >= start && a < end;
    // 1. blocks: leaders by recursive descent
    let mut leaders: BTreeSet<u64> = BTreeSet::new();
    leaders.insert(start);
    let mut externs: BTreeSet<u64> = BTreeSet::new();
    let mut seen: HashSet<usize> = HashSet::new();
    let mut work = vec![start];
    let read = |a: u64, n: usize| env.read(a, n).map(<[u8]>::to_vec);
    // the `br` instructions that dispatch through a table of this function, by instruction number
    let mut switches: HashMap<usize, Table> = HashMap::new();
    while let Some(a) = work.pop() {
        let Some(mut k) = at(a) else { continue };
        loop {
            if !seen.insert(k) {
                break;
            }
            let Some(i) = ins.get(k) else { break };
            if matches!(i.undecoded, Some(Why::Reserved)) {
                break;
            }
            match i.flow {
                AFlow::Seq | AFlow::CallReg => k += 1,
                AFlow::Call => {
                    if noreturn_bl(env, i) {
                        break;
                    }
                    k += 1;
                }
                AFlow::Jump => {
                    if let Some(t) = i.target {
                        if in_fn(t) && leaders.insert(t) {
                            work.push(t);
                        }
                    }
                    break;
                }
                AFlow::Cond => {
                    if let Some(t) = i.target {
                        if in_fn(t) {
                            if leaders.insert(t) {
                                work.push(t);
                            }
                        } else {
                            externs.insert(t);
                        }
                    }
                    let nxt = i.pc.wrapping_add(4);
                    if leaders.insert(nxt) {
                        work.push(nxt);
                    }
                    break;
                }
                AFlow::JumpReg => {
                    if let Some(sw) = a64_switch::find(&ins, k, start, end, &read) {
                        for &t in &sw.targets {
                            if leaders.insert(t) {
                                work.push(t);
                            }
                        }
                        switches.insert(k, sw);
                    }
                    break;
                }
                AFlow::Ret | AFlow::Trap => break,
            }
        }
    }
    // what a switch only computes the jump with: not lifted
    let hidden: HashSet<usize> = switches.values().flat_map(|s| s.hidden.iter().copied()).collect();
    let ids: BTreeMap<u64, usize> = leaders.iter().enumerate().map(|(i, &a)| (a, i)).collect();
    let n_local = ids.len();
    let ext_ids: BTreeMap<u64, usize> = externs.iter().enumerate().map(|(i, &a)| (a, n_local + i)).collect();
    let mut blocks: Vec<Option<Block>> = vec![None; n_local + ext_ids.len()];
    for (&a, &id) in &ext_ids {
        blocks[id] = Some(Block {
            addr: a,
            stmts: Vec::new(),
            term: Term::TailCall(Expr::Call(Box::new(Call {
                target: Target::Direct(a),
                args: Vec::new(),
                addr: a,
                known: false,
            }))),
            term_addr: a,
        });
    }
    let mut lf = A64 {
        env,
        pc: start,
        stmts: Vec::new(),
        st: State { sp: Some(0), fp: None, add_flags: false },
        saves: BTreeSet::new(),
        escapes: BTreeSet::new(),
        raw: 0,
        in_prologue: true,
        known: [None; 32],
        imp: [None; 32],
    };
    let mut states: HashMap<usize, State> = HashMap::new();
    states.insert(0, State { sp: Some(0), fp: None, add_flags: false });
    let mut queue = vec![0usize];
    let leader_list: Vec<u64> = leaders.iter().copied().collect();
    let mut unresolved = 0;
    let mut tables = 0;
    while let Some(id) = queue.pop() {
        if blocks[id].is_some() {
            continue;
        }
        let Some(&st0) = states.get(&id) else { continue };
        let baddr = leader_list[id];
        let Some(first) = at(baddr) else {
            blocks[id] = Some(Block { addr: baddr, stmts: Vec::new(), term: Term::Stop, term_addr: baddr });
            continue;
        };
        lf.begin(st0, id == 0);
        let mut k = first;
        let term: (Term, u64);
        let id_of = |a: u64| ids.get(&a).copied().or_else(|| ext_ids.get(&a).copied());
        let mut succ_states: Vec<(usize, State)> = Vec::new();
        loop {
            let Some(i) = ins.get(k) else {
                term = (Term::Stop, baddr);
                break;
            };
            let pc = i.pc;
            lf.pc = pc;
            if k != first && leaders.contains(&pc) {
                let t = ids[&pc];
                succ_states.push((t, lf.st));
                term = (Term::Jump(t), pc);
                break;
            }
            if matches!(i.undecoded, Some(Why::Reserved)) {
                term = (Term::Stop, pc);
                break;
            }
            if hidden.contains(&k) {
                k += 1;
                continue;
            }
            match i.flow {
                AFlow::Cond => {
                    let Some(c) = lf.branch_cond(i) else {
                        term = (Term::Stop, pc);
                        break;
                    };
                    let target = i
                        .target
                        .or_else(|| i.ops.iter().find_map(|o| if let Opd::Target(t) = o { Some(*t) } else { None }));
                    let tid = target.and_then(id_of).unwrap_or(0);
                    let fid = ids.get(&pc.wrapping_add(4)).copied().unwrap_or(0);
                    succ_states.push((tid, lf.st));
                    succ_states.push((fid, lf.st));
                    term = (Term::Branch(c, tid, fid), pc);
                    break;
                }
                AFlow::Jump => {
                    match i.target {
                        Some(t) if in_fn(t) => {
                            let tid = ids[&t];
                            succ_states.push((tid, lf.st));
                            term = (Term::Jump(tid), pc);
                        }
                        Some(t) => {
                            term = (Term::TailCall(lf.call_expr(Target::Direct(t))), pc);
                        }
                        None => term = (Term::Stop, pc),
                    }
                    break;
                }
                AFlow::JumpReg => {
                    let Opd::Gpr { n, .. } = i.ops[0] else {
                        term = (Term::Stop, pc);
                        break;
                    };
                    if let Some(sw) = switches.get(&k) {
                        let idx = lf.rd(sw.idx, sw.wide, false);
                        lf.assign(Var::Tmp(1), idx.zext(64));
                        let scr = Expr::Var(Var::Tmp(1), if sw.wide { 64 } else { 32 });
                        let mut cases: Vec<(u64, BlockId)> = Vec::new();
                        for (v, t) in sw.targets.iter().enumerate() {
                            cases.push((v as u64, ids[t]));
                            succ_states.push((ids[t], lf.st));
                        }
                        tables += 1;
                        term = (Term::Switch(scr, cases, None), pc);
                        break;
                    }
                    let target = lf.reg_target(n);
                    if matches!(target, Target::Import(_)) {
                        term = (Term::TailCall(lf.call_expr(target)), pc);
                        break;
                    }
                    // Only a frame known to be gone makes the jump a tail call, and only when the target is not
                    // picked from a table of this function.
                    let frame_gone = lf.st.sp.is_some_and(|s| s >= 0);
                    if frame_gone && !through_table(&ins, k, first) {
                        term = (Term::TailCall(lf.call_expr(target)), pc);
                        break;
                    }
                    unresolved += 1;
                    term = (Term::Indirect(lf.rd(n, true, false)), pc);
                    break;
                }
                AFlow::Ret => {
                    term = (Term::Return(Some(Expr::Var(Var::Reg(0), 64))), pc);
                    break;
                }
                AFlow::Trap => {
                    term = (Term::Stop, pc);
                    break;
                }
                AFlow::Seq | AFlow::Call | AFlow::CallReg => {
                    let stop = lf.lift_ins(i);
                    k += 1;
                    if stop {
                        term = (Term::Stop, pc);
                        break;
                    }
                }
            }
        }
        for (s, st) in succ_states {
            states.entry(s).or_insert(st);
            queue.push(s);
        }
        blocks[id] = Some(Block { addr: baddr, stmts: std::mem::take(&mut lf.stmts), term: term.0, term_addr: term.1 });
    }
    let blocks: Vec<Block> = blocks
        .into_iter()
        .enumerate()
        .map(|(i, x)| {
            x.unwrap_or(Block {
                addr: leader_list.get(i).copied().unwrap_or(0),
                stmts: Vec::new(),
                term: Term::Stop,
                term_addr: 0,
            })
        })
        .collect();
    let mut out = Lifted {
        start,
        end,
        abi: Abi::Aapcs64,
        blocks,
        saves: lf.saves.clone(),
        tables,
        unresolved_jumps: unresolved,
        raw: lf.raw,
        instructions: ins.len(),
    };
    promote_slots(&mut out, &lf.escapes);
    out
}
