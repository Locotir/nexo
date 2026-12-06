//! The AArch64 side of `nexo bin emu`: the registers x0..x30, sp, pc and NZCV, and the integer
//! instructions that pure functions are made of (arithmetic and logic, bitfields, conditional select,
//! multiply and divide, loads and stores, pairs, literals and branches). It runs the decoder's `Ins`
//! by mnemonic and operand shape, shares the memory, the library stubs, `--stub`, the limits and the
//! answer format with the x86 emulator, runs `svc #0` as the Linux system calls of `sys.rs` (no effect on the
//! host), and stops by name on what it does not run (other `svc`, SIMD and floating point, atomics, system
//! registers other than `tpidr_el0`): it never guesses.

use std::collections::{HashMap, VecDeque};
use std::time::Instant;

use serde_json::json;

use super::mem::Mem;
use super::report::{body_rows, fault_text, num, num_at};
use super::{
    configure, hook, libc, start_of, sys, value_in, EmuSpec, Machine, Rows, Stop, MAX_SECS, MAX_STEPS, MAX_TRACE,
    RET_MAGIC, STACK_TOP,
};
use crate::a64::{decode, Flow, Ins, Mem as AMem, Opd, Why};
use crate::page::{shell_word, Output};
use crate::{Error, Image};

mod answer;
mod ops;
mod step;
use answer::report;

type Res<T> = std::result::Result<T, Stop>;

/// `tpidr_el0` as the decoder numbers system registers (o0 op1 CRn CRm op2): the thread pointer.
const TPIDR_EL0: u16 = (1 << 14) | (3 << 11) | (13 << 7) | 2;

/// Where a library stub finds its arguments (AAPCS64: x0..x7, then the stack at sp).
#[derive(Clone, Copy)]
pub(super) struct Abi {
    pub(super) x: [u64; 8],
    pub(super) sp: u64,
}

/// The processor.
struct Arm {
    x: [u64; 31],
    sp: u64,
    pc: u64,
    n: bool,
    z: bool,
    c: bool,
    v: bool,
}

/// An instruction whose operands are not a shape this emulator runs (the caller names the instruction).
fn shape() -> Stop {
    Stop::Unsupported(String::new())
}

fn mask(v: u64, x: bool) -> u64 {
    if x {
        v
    } else {
        v & 0xffff_ffff
    }
}

/// The low `w` bits set.
fn low(w: u32) -> u64 {
    if w >= 64 {
        u64::MAX
    } else {
        (1u64 << w) - 1
    }
}

/// Sign-extend the low `w` bits of `v` to 64.
fn sext(v: u64, w: u32) -> u64 {
    if w >= 64 || w == 0 {
        v
    } else {
        let s = 64 - w;
        (((v << s) as i64) >> s) as u64
    }
}

fn is_x(o: &Opd) -> bool {
    matches!(*o, Opd::Gpr { x: true, .. })
}

fn shift_amt(o: &Opd) -> u32 {
    match *o {
        Opd::Shift { amt, .. } => u32::from(amt),
        _ => 0,
    }
}

/// For a single load or store mnemonic: (load, size in bytes or 0 for the register's width, sign-extend).
fn single_kind(mn: &str) -> Option<(bool, u8, bool)> {
    let (load, rest) = match mn.strip_prefix("ld") {
        Some(r) => (true, r),
        None => (false, mn.strip_prefix("st")?),
    };
    let rest = rest.strip_prefix("ur").or_else(|| rest.strip_prefix("tr")).or_else(|| rest.strip_prefix('r'))?;
    let (size, signed) = match rest {
        "" => (0, false),
        "b" => (1, false),
        "h" => (2, false),
        "sb" => (1, true),
        "sh" => (2, true),
        "sw" => (4, true),
        _ => return None,
    };
    Some((load, size, signed))
}

impl Machine<'_> {
    /// Run the stub of import `i` for a call made with the AArch64 registers in `c`: the result goes in x0
    /// and the run goes on at the return address in x30.
    fn call_import_a64(&mut self, c: &mut Arm, i: usize) -> Res<()> {
        let name = self.imports[i].clone();
        let site = c.x[30].wrapping_sub(4);
        let mut x = [0u64; 8];
        x.copy_from_slice(&c.x[..8]);
        self.a64 = Some(Abi { x, sp: c.sp });
        let (x0, text) = if let Some(&v) = self.overrides.get(&name) {
            (v, format!("{name}(...) = {v:#x} (--stub)"))
        } else {
            match libc::call(self, &name) {
                Some(Ok((v, args, shown))) => {
                    let shown = shown.unwrap_or_else(|| format!("{v:#x}"));
                    (v, format!("{name}({args}) = {shown}"))
                }
                Some(Err(stop)) => {
                    self.log_call(site, format!("{name}(...) stopped the run"));
                    return Err(stop);
                }
                None => return Err(Stop::UnknownImport { name, site }),
            }
        };
        self.log_call(site, text);
        c.x[0] = x0;
        c.pc = c.x[30];
        Ok(())
    }
}

/// `x0`..`x30` (also `fp`, `lr`) as an index.
fn reg_index(name: &str) -> Option<usize> {
    let n = name.trim().to_ascii_lowercase();
    match n.as_str() {
        "fp" => Some(29),
        "lr" => Some(30),
        _ => n.strip_prefix('x').and_then(|d| d.parse::<usize>().ok()).filter(|&k| k < 31),
    }
}

/// What the run left behind, for the answer.
struct Done {
    stop: Stop,
    start: u64,
    steps: u64,
    t0: Instant,
    initial: [u64; 32],
    args: Vec<String>,
    trace: VecDeque<(Ins, Vec<(usize, u64)>)>,
}

/// How `--hook` names the registers here: x0..x30 and sp.
const A64_REGS: hook::Regs =
    hook::Regs { find: reg_index, name: reg_name, pc: "pc", range: "x0..x30", sp: 31, count: 32 };

impl Arm {
    /// `svc #0`: a Linux system call. The number is in x8, the arguments in x0..x5 and the answer goes in x0
    /// (a negative errno on error). Any other `svc` immediate is not a Linux system call and stops the run.
    fn svc(&mut self, m: &mut Machine, ins: &Ins) -> Res<()> {
        if !matches!(ins.ops[0], Opd::Imm(0) | Opd::UImm(0)) {
            return Err(Stop::Unsupported(ins.text()));
        }
        self.pc = ins.pc.wrapping_add(4);
        let a = [self.x[0], self.x[1], self.x[2], self.x[3], self.x[4], self.x[5]];
        self.x[0] = m.syscall_a64(self.x[8], a, ins.pc)?;
        Ok(())
    }
}

fn reg_name(r: usize) -> String {
    if r == 31 {
        "sp".to_string()
    } else {
        format!("x{r}")
    }
}

/// Run the function or stretch of AArch64 code `spec` names and describe what happened.
pub(super) fn emulate(img: &Image, spec: &EmuSpec) -> crate::Result<Output> {
    if spec.abi.is_some() {
        return Err(Error::Usage("--abi does not apply to arm64: it always uses AAPCS64 (x0..x7)".into()));
    }
    let t0 = Instant::now();
    let start = start_of(img, &spec.target)?;
    let mut m = Machine::new(img, false)?;
    configure(img, spec, &mut m)?;
    let mut c = Arm::new();
    let mut stack_args = Vec::new();
    let mut shown = Vec::new();
    for (i, s) in spec.args.iter().enumerate() {
        let (v, what) = value_in(&mut m, s, format!("arg{}", i + 1))?;
        let at = if i < 8 {
            c.x[i] = v;
            format!("x{i}")
        } else {
            stack_args.push(v);
            format!("stack arg {}", stack_args.len())
        };
        shown.push(match what {
            Some(w) => format!("{at}={v:#x} ({w})"),
            None => format!("{at}={}", num_at(img, v)),
        });
    }
    for s in &spec.regs {
        let (n, v) = s
            .split_once('=')
            .ok_or_else(|| Error::Usage(format!("--reg {s:?}: write NAME=VALUE, like --reg x19=5")))?;
        let r = reg_index(n)
            .ok_or_else(|| Error::Usage(format!("--reg {s:?}: {n} is not a 64-bit general register (x0..x30)")))?;
        let (v, what) = value_in(&mut m, v, format!("x{r}"))?;
        c.x[r] = v;
        shown.push(match what {
            Some(w) => format!("x{r}={v:#x} ({w})"),
            None => format!("x{r}={}", num_at(img, v)),
        });
    }
    for s in &spec.hooks {
        let (a, act) = hook::parse(img, &mut m, s, &A64_REGS)?;
        m.hooks.at.entry(a).or_default().push(act);
    }
    // the stack: arguments past x7 at sp, and the return address in x30
    let mut sp = STACK_TOP - 0x4000;
    sp -= 8 * stack_args.len() as u64;
    sp &= !15;
    for (k, v) in stack_args.iter().enumerate() {
        let _ = m.mem.load(sp + 8 * k as u64, &v.to_le_bytes());
    }
    c.sp = sp;
    c.x[30] = RET_MAGIC;
    c.pc = start;
    m.rsp0 = sp;
    m.a64 = Some(Abi { x: [0; 8], sp });
    let initial = c.regs();

    let budget = spec.steps.clamp(1, MAX_STEPS);
    let limit = std::time::Duration::from_secs(spec.secs.clamp(1, MAX_SECS));
    let trace_n = spec.trace.min(MAX_TRACE);
    let mut trace: VecDeque<(Ins, Vec<(usize, u64)>)> = VecDeque::with_capacity(trace_n + 1);
    let mut cache: HashMap<u64, Ins> = HashMap::new();
    let mut steps: u64 = 0;
    let mut next_clock: u64 = 0;
    let stop = loop {
        let pc = c.pc;
        if pc == RET_MAGIC {
            break Stop::Returned;
        }
        if Some(pc) == spec.to && steps > 0 {
            break Stop::Reached(pc);
        }
        if !m.hooks.at.is_empty() && m.hooks.at.contains_key(&pc) {
            let mut r = c.regs();
            m.run_hooks(pc, &mut r, &A64_REGS);
            c.x.copy_from_slice(&r[..31]);
            c.sp = r[31];
        }
        if !m.hooks.breaks.is_empty() && m.hooks.breaks.contains(&pc) {
            break Stop::Break(pc);
        }
        if let Some(i) = m.import_at(pc) {
            match m.call_import_a64(&mut c, i) {
                Ok(()) => continue,
                Err(s) => break s,
            }
        }
        if steps >= budget {
            break Stop::Steps;
        }
        if steps >= next_clock {
            next_clock = steps + 4096;
            if t0.elapsed() > limit {
                break Stop::Time;
            }
        }
        if pc & 3 != 0 {
            break Stop::Abort(format!("the program counter {pc:#x} is not a multiple of 4"));
        }
        if m.mem.code_written {
            cache.clear();
            m.mem.code_written = false;
        }
        let ins = match cache.get(&pc) {
            Some(i) => *i,
            None => {
                let mut buf = [0u8; 15];
                let n = match m.mem.fetch(pc, &mut buf) {
                    Ok(n) => n,
                    Err(f) => break Stop::Fault(f),
                };
                if n < 4 {
                    break Stop::Undecodable;
                }
                let ins = decode(u32::from_le_bytes([buf[0], buf[1], buf[2], buf[3]]), pc);
                cache.insert(pc, ins);
                ins
            }
        };
        if let Some(why) = ins.undecoded {
            break match why {
                Why::Reserved => Stop::Undecodable,
                other => Stop::Unsupported(format!("{} ({})", ins.text(), other.word())),
            };
        }
        if matches!(ins.flow, Flow::Call | Flow::CallReg) {
            m.last_call = pc;
        }
        let before = c.regs();
        let done = if ins.mn.as_str() == "svc" { c.svc(&mut m, &ins) } else { c.exec(&mut m.mem, &ins) };
        steps += 1;
        if trace_n > 0 {
            let now = c.regs();
            let changed = (0..31).filter(|&r| now[r] != before[r]).map(|r| (r, now[r])).collect();
            if trace.len() == trace_n {
                trace.pop_front();
            }
            trace.push_back((ins, changed));
        }
        if let Err(e) = done {
            c.pc = pc;
            break e;
        }
    };
    let d = Done { stop, start, steps, t0, initial, args: shown, trace };
    Ok(report(img, spec, &m, &c, &d))
}
