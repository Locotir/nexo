//! Renaming registers into variables: webs of definitions and uses, their names, widths and signedness.

use std::collections::HashMap;

use super::super::flow::{analyze, Facts, Key};
use super::super::ir::*;
use super::super::lift::Lifted;
use super::WebInfo;

fn find(p: &mut [usize], x: usize) -> usize {
    let mut r = x;
    while p[r] != r {
        r = p[r];
    }
    let mut c = x;
    while p[c] != r {
        let n = p[c];
        p[c] = r;
        c = n;
    }
    r
}

fn renamable(v: Var) -> bool {
    matches!(v, Var::Reg(_) | Var::Xmm(_) | Var::Tmp(_))
}

/// Give every live range of a register its own variable.
pub fn make_webs(f: &mut Lifted, facts: &Facts) -> WebInfo {
    let an = analyze(f);
    let nd = an.defs.len();
    let mut p: Vec<usize> = (0..nd).collect();
    for u in &an.uses {
        let Key::V(v) = u.key else { continue };
        if !renamable(v) {
            continue;
        }
        for w in u.reach.windows(2) {
            let (a, b) = (find(&mut p, w[0]), find(&mut p, w[1]));
            if a != b {
                p[a] = b;
            }
        }
    }
    // numbering in order of first definition
    let mut id_of: HashMap<usize, u32> = HashMap::new();
    let mut next = 0u32;
    let mut web_of = |p: &mut Vec<usize>, d: usize| -> u32 {
        let r = find(p, d);
        *id_of.entry(r).or_insert_with(|| {
            next += 1;
            next
        })
    };
    // entry definitions that are arguments come first
    let abi = f.abi;
    let mut arg_webs: Vec<(String, u32)> = Vec::new();
    let mut entry_name: HashMap<u32, String> = HashMap::new();
    for pos in 0..facts.argc {
        let reg = abi.arg_regs()[pos];
        if let Some(&ki) = an.key_ix.get(&Key::V(Var::Reg(reg))) {
            let w = web_of(&mut p, ki);
            let n = format!("a{}", pos + 1);
            entry_name.insert(w, n.clone());
            arg_webs.push((n, w));
        } else {
            arg_webs.push((format!("a{}", pos + 1), 0));
        }
    }
    for x in &facts.float_args {
        if let Some(&ki) = an.key_ix.get(&Key::V(Var::Xmm(*x))) {
            let w = web_of(&mut p, ki);
            let n = format!("f{}", x + 1);
            entry_name.insert(w, n.clone());
            arg_webs.push((n, w));
        }
    }
    // rewrite statements
    for bi in 0..f.blocks.len() {
        for si in 0..=f.blocks[bi].stmts.len() {
            let mut map: HashMap<Var, Var> = HashMap::new();
            for &u in &an.use_at[bi][si] {
                let ur = &an.uses[u];
                let Key::V(v) = ur.key else { continue };
                if !renamable(v) {
                    continue;
                }
                if let Some(&d) = ur.reach.first() {
                    map.insert(v, Var::Web(web_of(&mut p, d)));
                }
            }
            let rn = |e: &mut Expr| {
                if let Expr::Var(v, b) = e {
                    if let Some(&w) = map.get(v) {
                        *e = Expr::Var(w, *b);
                    }
                }
            };
            if si < f.blocks[bi].stmts.len() {
                let mut dnew: Option<Var> = None;
                if let Stmt::Assign(v, _) = &f.blocks[bi].stmts[si].st {
                    if renamable(*v) {
                        let d = an.stmt_defs[bi][si].iter().copied().find(|&d| an.defs[d].key == Key::V(*v));
                        if let Some(d) = d {
                            dnew = Some(Var::Web(web_of(&mut p, d)));
                        }
                    }
                }
                let st = &mut f.blocks[bi].stmts[si].st;
                for e in st.exprs_mut() {
                    e.rewrite(&mut { rn });
                }
                if let (Stmt::Assign(v, _), Some(n)) = (st, dnew) {
                    *v = n;
                }
            } else {
                for e in f.blocks[bi].term.exprs_mut() {
                    e.rewrite(&mut { rn });
                }
            }
        }
    }
    // names and widths
    let mut names: HashMap<u32, String> = HashMap::new();
    let mut counter = 0;
    let mut bits: HashMap<u32, Bits> = HashMap::new();
    let mut signed: HashMap<u32, i32> = HashMap::new();
    let mut float: HashMap<u32, bool> = HashMap::new();
    for (i, id) in id_of.values().enumerate() {
        let _ = i;
        let _ = id;
    }
    fn note(e: &Expr, bits: &mut HashMap<u32, Bits>, signed: &mut HashMap<u32, i32>) {
        e.visit(&mut |x| match x {
            Expr::Var(Var::Web(w), b) => {
                let c = bits.entry(*w).or_insert(0);
                *c = (*c).max(*b);
            }
            Expr::Cmp(op, a, c) => {
                for s in [a, c] {
                    if let Expr::Var(Var::Web(w), _) = &**s {
                        if op.is_signed() {
                            *signed.entry(*w).or_insert(0) += 1;
                        } else if op.is_unsigned() {
                            *signed.entry(*w).or_insert(0) -= 1;
                        }
                    }
                }
            }
            _ => {}
        })
    }
    for bl in &f.blocks {
        for s in &bl.stmts {
            for e in s.st.exprs() {
                note(e, &mut bits, &mut signed);
            }
            if let Stmt::Assign(Var::Web(w), e) = &s.st {
                let c = bits.entry(*w).or_insert(0);
                *c = (*c).max(e.bits());
                if matches!(e, Expr::Bin(Bin::FAdd | Bin::FSub | Bin::FMul | Bin::FDiv, ..)) {
                    float.insert(*w, true);
                }
            }
        }
        for e in bl.term.exprs() {
            note(e, &mut bits, &mut signed);
        }
    }
    let mut ids: Vec<u32> = bits.keys().copied().collect();
    ids.extend(entry_name.keys().copied());
    ids.sort();
    ids.dedup();
    for w in ids {
        if let Some(n) = entry_name.get(&w) {
            names.insert(w, n.clone());
        } else {
            counter += 1;
            names.insert(w, format!("v{counter}"));
        }
    }
    WebInfo { names, bits, signed: signed.into_iter().map(|(k, v)| (k, v >= 0)).collect(), float, args: arg_webs }
}
