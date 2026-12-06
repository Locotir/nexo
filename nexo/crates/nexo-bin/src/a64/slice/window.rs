//! The backward walk itself: from the instruction that reads a value back to the ones that made it.

use std::collections::BTreeSet;

use serde_json::json;

use super::super::scan::Via;
use super::super::{view, Flow, Ins};
use super::{
    call_name, covers, effects, loc_text, overlaps, parse_mem, parse_reg, reg_name, resolve, Loc, Sp, ARG_REGS, FP, LR,
    SP,
};
use crate::ops::command;
use crate::page::{cut, Output, Row};
use crate::place::addr_in;
use crate::{Error, Image, Result};

#[derive(Clone, Copy)]
struct Want {
    loc: Loc,
    /// The instruction that needs it (a branch landing after the definition and before this one makes the step inferred).
    need: u64,
}

struct Step {
    ip: u64,
    text: String,
    why: String,
    certainty: &'static str,
}

struct Stop {
    at: u64,
    what: String,
    why: String,
    certainty: &'static str,
}

/// The slice of what the instruction at `at` reads (a register, a stack slot, or the arguments of a call).
pub(crate) fn slice_window(
    img: &Image,
    at: &str,
    reg: Option<&str>,
    arg: Option<usize>,
    mem: Option<&str>,
    from: Option<u64>,
    budget: usize,
) -> Result<Output> {
    let at_addr = addr_in(img, at)?;
    let f = img
        .func_at(at_addr)
        .ok_or_else(|| Error::Bad(format!("{at_addr:#x} is not inside a function found in this file")))?;
    let (fstart, fend, fname) = (f.start, f.end, img.func_name(f).to_string());
    let bytes = img
        .read_at(fstart, (fend - fstart) as usize)
        .ok_or_else(|| Error::Bad("the function's bytes are not in the file".into()))?;
    let mut insns: Vec<Ins> = Vec::new();
    let mut vias: Vec<Option<Via>> = Vec::new();
    view::walk(bytes, fstart, |i, v, _| {
        insns.push(*i);
        vias.push(v);
    });
    let at_idx = insns
        .iter()
        .position(|i| i.pc == at_addr)
        .ok_or_else(|| Error::Bad(format!("{at_addr:#x} is inside an instruction of {fname}, not at its start")))?;
    let targets: BTreeSet<u64> = insns
        .iter()
        .filter(|i| matches!(i.flow, Flow::Jump | Flow::Cond))
        .filter_map(|i| i.target)
        .filter(|t| (fstart..fend).contains(t))
        .collect();
    let branch_between = |lo: u64, hi: u64| hi > lo && targets.range(lo + 1..=hi).next().is_some();
    let use_ins = insns[at_idx];

    // what to slice
    let mut tracked: Vec<Want> = Vec::new();
    let what_text;
    let push = |t: &mut Vec<Want>, loc: Loc, need: u64| {
        if !t.iter().any(|w| overlaps(&w.loc, &loc)) {
            t.push(Want { loc, need });
        }
    };
    if let Some(m) = mem {
        let l = parse_mem(m)?;
        what_text = loc_text(img, &l);
        push(&mut tracked, l, at_addr);
    } else if let Some(r) = reg {
        let n = parse_reg(r)?;
        what_text = if r.trim().to_ascii_lowercase().starts_with('w') {
            format!("{} (w{n} is its low half)", reg_name(n))
        } else {
            reg_name(n)
        };
        push(&mut tracked, Loc::Reg(n), at_addr);
    } else if matches!(use_ins.flow, Flow::Call | Flow::CallReg) {
        // arguments are the registers set since the previous call (those not set are left alone)
        let mut set: u32 = 0;
        for j in (0..at_idx).rev() {
            let i = &insns[j];
            if matches!(i.flow, Flow::Call | Flow::CallReg) {
                break;
            }
            set |= i.writes;
        }
        let picked: Vec<u8> = match arg {
            Some(a) if a == 0 || a > usize::from(ARG_REGS) => {
                return Err(Error::Bad(format!(
                    "--arg {a}: AArch64 passes the first {ARG_REGS} integer arguments in x0..x7; give 1..={ARG_REGS}"
                )))
            }
            Some(a) => vec![(a - 1) as u8],
            None => (0..ARG_REGS).filter(|n| set >> u32::from(*n) & 1 == 1).collect(),
        };
        if picked.is_empty() {
            return Err(Error::Bad("no argument register is set since the previous call; give --reg or --mem".into()));
        }
        what_text = format!(
            "arguments of the call to {} ({})",
            call_name(img, &use_ins),
            picked.iter().map(|r| reg_name(*r)).collect::<Vec<_>>().join(", ")
        );
        for r in picked {
            push(&mut tracked, Loc::Reg(r), at_addr);
        }
    } else {
        let fx = effects(&use_ins, vias[at_idx]);
        for r in &fx.reads {
            push(&mut tracked, Loc::Reg(*r), at_addr);
        }
        for m in fx.refs.iter().filter(|m| !m.store) {
            if let Some(l) = resolve(m, false) {
                push(&mut tracked, l, at_addr);
            }
        }
        if tracked.is_empty() {
            return Err(Error::Bad(
                "that instruction reads no register or stack slot to follow; give --reg or --mem".into(),
            ));
        }
        what_text = tracked.iter().map(|w| loc_text(img, &w.loc)).collect::<Vec<_>>().join(", ");
    }

    // whether the address of a slot or global was taken before instruction `before`
    let escaped = |loc: &Loc, before: usize| -> bool {
        (0..before).any(|k| match loc {
            Loc::Slot(b, d, s) => insns[k].addimm.is_some_and(|(_, rn, imm)| {
                rn == *b && overlaps(&Loc::Slot(*b, imm as i64, 1), &Loc::Slot(*b, *d, *s))
            }),
            Loc::Global(a, s) => matches!(vias[k], Some(Via::Addr(x)) if (*a..*a + u64::from(*s)).contains(&x)),
            Loc::Reg(_) => false,
        })
    };

    let mut steps: Vec<Step> = Vec::new();
    let mut stops: Vec<Stop> = Vec::new();
    for j in (0..at_idx).rev() {
        if tracked.is_empty() {
            break;
        }
        let ins = &insns[j];
        if matches!(ins.flow, Flow::Call | Flow::CallReg) {
            let name = call_name(img, ins);
            for w in tracked.clone() {
                let cert = if branch_between(ins.pc, w.need) { "inferred" } else { "proven" };
                match w.loc {
                    Loc::Reg(0) => {
                        stops.push(Stop {
                            at: ins.pc,
                            what: format!("x0 is the result of the call to {name}"),
                            why: "a call result: the callee decides the value".into(),
                            certainty: cert,
                        });
                        steps.push(Step {
                            ip: ins.pc,
                            text: ins.text(),
                            why: format!("call to {name}: its return value is x0"),
                            certainty: cert,
                        });
                        tracked.retain(|x| !overlaps(&x.loc, &w.loc));
                    }
                    Loc::Reg(LR) => {
                        stops.push(Stop {
                            at: ins.pc,
                            what: format!("x30 is the return address set by the call to {name}"),
                            why: "the call writes the address after it into x30".into(),
                            certainty: cert,
                        });
                        steps.push(Step {
                            ip: ins.pc,
                            text: ins.text(),
                            why: format!("call to {name}: x30 becomes {:#x}", ins.pc + 4),
                            certainty: cert,
                        });
                        tracked.retain(|x| !overlaps(&x.loc, &w.loc));
                    }
                    Loc::Reg(r) if r <= 18 => {
                        stops.push(Stop {
                            at: ins.pc,
                            what: format!("{} is changed by the call to {name}", reg_name(r)),
                            why: "the value before the call is lost; this register is not preserved across calls"
                                .into(),
                            certainty: "inferred",
                        });
                        tracked.retain(|x| !overlaps(&x.loc, &w.loc));
                    }
                    Loc::Reg(_) => {}
                    l => {
                        let why = if escaped(&l, j) {
                            Some("its address was taken earlier, so the callee can write it")
                        } else if matches!(l, Loc::Global(..)) {
                            Some("a global is visible to every function")
                        } else {
                            None
                        };
                        if let Some(why) = why {
                            stops.push(Stop {
                                at: ins.pc,
                                what: format!("{} may be written by the call to {name}", loc_text(img, &l)),
                                why: why.into(),
                                certainty: "inferred",
                            });
                            tracked.retain(|x| !overlaps(&x.loc, &l));
                        }
                    }
                }
            }
            continue;
        }
        let fx = effects(ins, vias[j]);
        if let Some(why) = &fx.opaque {
            for w in &tracked {
                stops.push(Stop {
                    at: ins.pc,
                    what: format!("{} cannot be followed past {:#x}", loc_text(img, &w.loc), ins.pc),
                    why: why.clone(),
                    certainty: "inferred",
                });
            }
            tracked.clear();
            break;
        }
        // which tracked locations does this instruction write? (pure: the old value is gone)
        let mut hit: Vec<(Want, bool)> = Vec::new();
        for w in &tracked {
            if let Loc::Reg(r) = w.loc {
                if fx.defs.contains(&r) {
                    hit.push((*w, true));
                } else if fx.rmw.contains(&r) {
                    hit.push((*w, false));
                }
            }
        }
        let mut blind: Vec<u8> = Vec::new();
        for m in fx.refs.iter().filter(|m| m.store) {
            match resolve(m, true) {
                Some(l) => {
                    for w in tracked.iter().filter(|w| overlaps(&w.loc, &l)) {
                        hit.push((*w, covers(&l, &w.loc)));
                    }
                }
                None if m.base == SP || m.base == FP => blind.push(m.base),
                None => {}
            }
        }
        let mut cert = "proven";
        for (w, _) in &hit {
            if branch_between(ins.pc, w.need) || matches!(w.loc, Loc::Slot(SP, ..)) {
                cert = "inferred";
            }
        }
        let defined: Vec<String> = hit.iter().map(|(w, _)| loc_text(img, &w.loc)).collect();
        // new needs, as offsets from sp before this instruction
        let mut needs: Vec<Loc> = Vec::new();
        let mut loaded_blind = false;
        if !hit.is_empty() {
            needs.extend(fx.reads.iter().map(|r| Loc::Reg(*r)));
            for m in fx.refs.iter().filter(|m| !m.store) {
                match resolve(m, false) {
                    Some(l) => needs.push(l),
                    None => {
                        loaded_blind = true;
                        stops.push(Stop {
                            at: ins.pc,
                            what: format!("load through a pointer at {:#x}", ins.pc),
                            why: "memory reached through a register is not tracked; the registers that form the address are followed".into(),
                            certainty: "inferred",
                        });
                    }
                }
            }
            for (w, pure) in &hit {
                if *pure {
                    tracked.retain(|x| !overlaps(&x.loc, &w.loc));
                }
            }
        }
        // a store whose place is not known, through sp or x29, may land on a tracked slot
        for b in blind {
            for w in tracked.clone() {
                if matches!(w.loc, Loc::Slot(wb, ..) if wb == b) {
                    stops.push(Stop {
                        at: ins.pc,
                        what: format!("{} may be written at {:#x}", loc_text(img, &w.loc), ins.pc),
                        why: "a store through this base with an offset that is not a constant".into(),
                        certainty: "inferred",
                    });
                    tracked.retain(|x| !overlaps(&x.loc, &w.loc));
                }
            }
        }
        // sp moves: slots held relative to sp follow it
        match fx.sp {
            Sp::Same => {}
            Sp::By(d) => {
                for w in tracked.iter_mut() {
                    if let Loc::Slot(SP, off, s) = w.loc {
                        w.loc = Loc::Slot(SP, off + d, s);
                    }
                }
            }
            Sp::Unknown => {
                for w in tracked.clone() {
                    if matches!(w.loc, Loc::Slot(SP, ..)) {
                        stops.push(Stop {
                            at: ins.pc,
                            what: format!("{} cannot be followed past {:#x}", loc_text(img, &w.loc), ins.pc),
                            why: "sp changes here by an amount that is not a constant".into(),
                            certainty: "inferred",
                        });
                        tracked.retain(|x| !overlaps(&x.loc, &w.loc));
                    }
                }
            }
        }
        if hit.is_empty() {
            continue;
        }
        needs.dedup();
        for n in &needs {
            push(&mut tracked, *n, ins.pc);
        }
        let defined_text = defined.join(", ");
        let why = if fx.zeroing {
            format!("sets {defined_text} to zero")
        } else if let (Some(a), true) = (fx.addr, needs.is_empty()) {
            format!("sets {defined_text} to the address {a:#x}")
        } else if needs.is_empty() && !loaded_blind && fx.refs.iter().all(|m| m.store) {
            format!("sets {defined_text} to a constant")
        } else if needs.is_empty() {
            format!("defines {defined_text}")
        } else {
            format!(
                "defines {defined_text}; needs {}",
                needs.iter().map(|l| loc_text(img, l)).collect::<Vec<_>>().join(", ")
            )
        };
        steps.push(Step { ip: ins.pc, text: ins.text(), why, certainty: cert });
    }
    // what is still wanted at the start of the function
    for w in &tracked {
        let cert = if branch_between(fstart, w.need) { "inferred" } else { "proven" };
        let (what, why) = match w.loc {
            Loc::Reg(r) if r < ARG_REGS => (
                format!("{} is argument {} of {fname}", reg_name(r), r + 1),
                "not written before this point: the caller supplies it".to_string(),
            ),
            Loc::Reg(r) => (
                format!("{} is not written in {fname} before this point", reg_name(r)),
                "it holds what the caller left (a preserved register or an uninitialised value)".to_string(),
            ),
            Loc::Slot(b, d, _) if (b == SP && d >= 0) || (b == FP && d >= 16) => (
                format!("{} is above the frame", loc_text(img, &w.loc)),
                "a stack argument or the caller's area: set by the caller".to_string(),
            ),
            l @ Loc::Slot(..) => (
                format!("{} is never written in {fname} before this point", loc_text(img, &l)),
                "uninitialised, or written through a pointer that is not tracked".to_string(),
            ),
            l @ Loc::Global(..) => (
                format!("{} is not written in {fname} before this point", loc_text(img, &l)),
                "a global: other functions may write it, look at its references with xref".to_string(),
            ),
        };
        stops.push(Stop { at: fstart, what, why, certainty: cert });
    }
    steps.sort_by_key(|s| s.ip);
    stops.sort_by_key(|s| std::cmp::Reverse(s.at));

    let mut items: Vec<Row> = Vec::new();
    let row = |text: String, j: Option<serde_json::Value>| Row { key: 0, text, json: j };
    items.push(row(
        format!(
            "slice of {what_text} at {at_addr:#x} ({}) in {fname} {fstart:#x}  ; {} instruction{}, {} stop{}",
            use_ins.text(),
            steps.len(),
            if steps.len() == 1 { "" } else { "s" },
            stops.len(),
            if stops.len() == 1 { "" } else { "s" }
        ),
        None,
    ));
    for s in &steps {
        items.push(row(
            format!("{:#010x}  {:<34} ; {} [{}]", s.ip, s.text, s.why, s.certainty),
            Some(json!({"kind": "step", "addr": s.ip, "text": s.text, "why": s.why, "certainty": s.certainty})),
        ));
    }
    if stops.is_empty() {
        items.push(row("stops: none; every place that was followed ended in a constant".into(), None));
    } else {
        items.push(row("stops:".into(), None));
        for s in &stops {
            items.push(row(
                format!("  {}  ; {} [{}]", s.what, s.why, s.certainty),
                Some(json!({"kind": "stop", "addr": s.at, "what": s.what, "why": s.why, "certainty": s.certainty})),
            ));
        }
    }
    items.push(row(
        "proven: no branch lands between the definition and its use; inferred: another path may also set it (or the slot is sp-relative). The walk is linear over the function's code; a w register is the low half of its x register, flags and vector registers are not followed.".into(),
        None,
    ));
    let (rows, tail) = cut(&items, from, budget, |r| r.clone());
    let mut rest = crate::page::shell_word(at.trim());
    if let Some(r) = reg {
        rest.push_str(&format!(" --reg {r}"));
    }
    if let Some(a) = arg {
        rest.push_str(&format!(" --arg {a}"));
    }
    if let Some(m) = mem {
        rest.push_str(&format!(" --mem {}", crate::page::shell_word(m)));
    }
    let meta = json!({"function": fstart, "at": at_addr, "steps": steps.len(), "stops": stops.len()});
    Ok(Output { op: "slice", meta, rows, tail, command: command(img, "slice", &rest) })
}
