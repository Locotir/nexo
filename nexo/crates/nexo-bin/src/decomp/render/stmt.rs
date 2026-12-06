//! Statements and the structured tree: assignments, labels, ifs, loops, switches and returns.

use super::super::ir::*;
use super::super::structure::Node;
use super::{hex, op_text, Line, Printer};

impl Printer<'_> {
    pub(super) fn push(&mut self, addr: Option<u64>, text: String) {
        self.lines.push(Line { addr, indent: self.indent, text });
    }

    pub(super) fn assign_text(&self, lhs: String, rhs: &Expr, for_step: bool) -> String {
        if let Expr::Bin(op, a, c) = rhs {
            if let Expr::Var(v, _) = &**a {
                if self.var_text(*v, 0) == lhs
                    && matches!(
                        op,
                        Bin::Add | Bin::Sub | Bin::Mul | Bin::And | Bin::Or | Bin::Xor | Bin::Shl | Bin::Shr | Bin::Sar
                    )
                {
                    if matches!(op, Bin::Add | Bin::Sub) && c.as_const() == Some(1) {
                        return format!("{lhs}{}", if *op == Bin::Add { "++" } else { "--" });
                    }
                    let _ = for_step;
                    return format!("{lhs} {}= {}", op_text(*op), self.expr(c, 1));
                }
            }
        }
        format!("{lhs} = {}", self.expr(rhs, 0))
    }

    pub(super) fn stmt_text(&self, st: &Stmt, for_step: bool) -> Option<String> {
        Some(match st {
            Stmt::Assign(v, e) => {
                // an assignment of an undefined value says nothing
                if matches!(e, Expr::Unknown(_)) {
                    return None;
                }
                self.assign_text(self.var_text(*v, 0), e, for_step)
            }
            Stmt::Store(a, b, v) => {
                let lhs = self.mem_text(a, *b);
                self.assign_text(lhs, v, for_step)
            }
            Stmt::Eval(e) => self.expr(e, 0),
            Stmt::Clobber(_) => return None,
            Stmt::Raw { text, .. } => format!("/* not lifted: {text} */"),
        })
    }

    pub(super) fn label(&self, b: usize) -> String {
        format!("loc_{:x}", self.block_addr.get(b).copied().unwrap_or(0))
    }

    pub fn nodes(&mut self, v: &[Node]) {
        for n in v {
            self.node(n);
        }
    }

    pub(super) fn block(&mut self, v: &[Node]) {
        self.indent += 1;
        self.nodes(v);
        self.indent -= 1;
    }

    pub(super) fn node(&mut self, n: &Node) {
        match n {
            Node::Stmt(a, st) => {
                if let Some(t) = self.stmt_text(st, false) {
                    self.push(Some(*a), format!("{t};"));
                }
            }
            Node::If(a, c, t, e) => {
                self.push(Some(*a), format!("if ({}) {{", self.expr(c, 0)));
                self.block(t);
                let mut e = e.as_slice();
                // else-if chains
                loop {
                    match e {
                        [] => {
                            self.push(None, "}".into());
                            break;
                        }
                        [Node::If(a2, c2, t2, e2)] => {
                            self.push(Some(*a2), format!("}} else if ({}) {{", self.expr(c2, 0)));
                            self.block(t2);
                            e = e2.as_slice();
                        }
                        _ => {
                            self.push(None, "} else {".into());
                            self.block(e);
                            self.push(None, "}".into());
                            break;
                        }
                    }
                }
            }
            Node::Loop(b) => {
                self.push(None, "while (1) {".into());
                self.block(b);
                self.push(None, "}".into());
            }
            Node::While(c, b) => {
                self.push(None, format!("while ({}) {{", self.expr(c, 0)));
                self.block(b);
                self.push(None, "}".into());
            }
            Node::DoWhile(b, c) => {
                self.push(None, "do {".into());
                self.block(b);
                self.push(None, format!("}} while ({});", self.expr(c, 0)));
            }
            Node::For(i, c, s, b) => {
                let init = if let Node::Stmt(_, st) = &**i {
                    self.stmt_text(st, false).unwrap_or_default()
                } else {
                    String::new()
                };
                let step = if let Node::Stmt(_, st) = &**s {
                    self.stmt_text(st, true).unwrap_or_default()
                } else {
                    String::new()
                };
                let a = if let Node::Stmt(a, _) = &**i { Some(*a) } else { None };
                self.push(a, format!("for ({init}; {}; {step}) {{", self.expr(c, 0)));
                self.block(b);
                self.push(None, "}".into());
            }
            Node::Switch(a, v, arms, d) => {
                self.push(Some(*a), format!("switch ({}) {{", self.expr(v, 0)));
                self.indent += 1;
                for (vals, body) in arms {
                    let labels: Vec<String> = vals.iter().map(|x| format!("case {}:", hex(*x))).collect();
                    self.push(None, labels.join(" "));
                    self.block(body);
                    if !super::super::structure::ends_terminal(body) {
                        self.indent += 1;
                        self.push(None, "break;".into());
                        self.indent -= 1;
                    }
                }
                if let Some(d) = d {
                    self.push(None, "default:".into());
                    self.block(d);
                }
                self.indent -= 1;
                self.push(None, "}".into());
            }
            Node::Break => self.push(None, "break;".into()),
            Node::Continue => self.push(None, "continue;".into()),
            Node::Goto(b) => {
                let l = self.label(*b);
                self.push(None, format!("goto {l};"))
            }
            Node::Label(b) => {
                let l = self.label(*b);
                let i = self.indent;
                self.indent = 0;
                self.push(None, format!("{l}:"));
                self.indent = i;
            }
            Node::Return(a, e) => match e {
                Some(e) => self.push(Some(*a), format!("return {};", self.expr(e, 0))),
                None => self.push(Some(*a), "return;".into()),
            },
            Node::TailCall(a, e) => {
                self.push(Some(*a), format!("return {};", self.expr(e, 0)));
            }
            Node::Indirect(a, e) => {
                self.push(Some(*a), format!("goto *{}; /* jump not resolved */", self.expr(e, 11)));
            }
            Node::Stop(a) => self.push(Some(*a), "/* does not return */".into()),
        }
    }
}
