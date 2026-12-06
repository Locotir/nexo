//! The integer core: registers, flags and the instructions compiled C uses. An instruction this file does
//! not know is never skipped: it comes back as [`Event::Unsupported`] and the run stops before it.

use iced_x86::{ConditionCode, Instruction, Mnemonic, OpKind, Register};

use super::mem::{Fault, Mem};
mod exec;
mod ops;

pub(crate) const CF: u64 = 1;
pub(crate) const PF: u64 = 1 << 2;
pub(crate) const AF: u64 = 1 << 4;
pub(crate) const ZF: u64 = 1 << 6;
pub(crate) const SF: u64 = 1 << 7;
pub(crate) const DF: u64 = 1 << 10;
pub(crate) const OF: u64 = 1 << 11;
const ARITH: u64 = CF | PF | AF | ZF | SF | OF;

/// The names of the 16 general registers in encoding order.
pub(crate) const GPR_NAMES: [&str; 16] =
    ["rax", "rcx", "rdx", "rbx", "rsp", "rbp", "rsi", "rdi", "r8", "r9", "r10", "r11", "r12", "r13", "r14", "r15"];
pub(crate) const RAX: usize = 0;
pub(crate) const RCX: usize = 1;
pub(crate) const RDX: usize = 2;
pub(crate) const RSP: usize = 4;
pub(crate) const RBP: usize = 5;
pub(crate) const RSI: usize = 6;
pub(crate) const RDI: usize = 7;

/// Why an instruction did not run. The program counter is left on the instruction.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Event {
    Fault(Fault),
    /// An instruction (or a form of one) the emulator does not run.
    Unsupported(String),
    DivideError,
    /// `hlt`, `int3`, `ud2`, `int n`: the program asked to stop or trap.
    Trap(&'static str),
    /// A system call, with the number in rax.
    Syscall(u64),
    /// The step budget ran out inside a `rep` string instruction.
    Budget,
}

impl From<Fault> for Event {
    fn from(f: Fault) -> Event {
        Event::Fault(f)
    }
}

type R<T> = Result<T, Event>;

#[derive(Debug, Clone)]
pub(crate) struct Cpu {
    pub gpr: [u64; 16],
    pub rip: u64,
    pub flags: u64,
    pub xmm: [u128; 16],
    /// The high 128 bits of each ymm register (AVX).
    pub ymmh: [u128; 16],
    pub fs_base: u64,
    pub gs_base: u64,
    /// Steps a `rep` instruction may still take (each repetition counts as one step).
    pub budget: u64,
    /// Repetitions taken by the last `rep` instruction beyond the first.
    pub extra_steps: u64,
}

pub(crate) fn mask(size: usize) -> u64 {
    if size >= 8 {
        u64::MAX
    } else {
        (1u64 << (size * 8)) - 1
    }
}

fn msb(size: usize) -> u64 {
    1u64 << (size * 8 - 1)
}

fn sext(v: u64, size: usize) -> i64 {
    let sh = 64 - size * 8;
    ((v << sh) as i64) >> sh
}

pub(crate) fn gpr_index(r: Register) -> usize {
    r.full_register().number()
}

fn is_high8(r: Register) -> bool {
    matches!(r, Register::AH | Register::CH | Register::DH | Register::BH)
}

impl Cpu {
    pub(crate) fn new() -> Cpu {
        Cpu {
            gpr: [0; 16],
            rip: 0,
            flags: 0x202,
            xmm: [0; 16],
            ymmh: [0; 16],
            fs_base: 0,
            gs_base: 0,
            budget: 0,
            extra_steps: 0,
        }
    }

    fn flag(&self, f: u64) -> bool {
        self.flags & f != 0
    }

    fn set(&mut self, f: u64, on: bool) {
        if on {
            self.flags |= f
        } else {
            self.flags &= !f
        }
    }

    pub(crate) fn reg(&self, r: Register) -> R<u64> {
        if r.is_gpr() {
            let v = self.gpr[gpr_index(r)];
            return Ok(if is_high8(r) { (v >> 8) & 0xff } else { v & mask(r.size()) });
        }
        match r {
            Register::RIP => Ok(self.rip),
            Register::FS => Ok(self.fs_base),
            Register::GS => Ok(self.gs_base),
            Register::ES | Register::CS | Register::SS | Register::DS | Register::None => Ok(0),
            _ => Err(Event::Unsupported(format!("register {r:?}").to_lowercase())),
        }
    }

    pub(crate) fn set_reg(&mut self, r: Register, v: u64) -> R<()> {
        if !r.is_gpr() {
            return Err(Event::Unsupported(format!("write to register {r:?}").to_lowercase()));
        }
        let i = gpr_index(r);
        let old = self.gpr[i];
        self.gpr[i] = match r.size() {
            1 if is_high8(r) => (old & !0xff00) | ((v & 0xff) << 8),
            1 => (old & !0xff) | (v & 0xff),
            2 => (old & !0xffff) | (v & 0xffff),
            4 => v & 0xffff_ffff,
            _ => v,
        };
        Ok(())
    }

    /// The address a memory operand points at (segment base included).
    pub(crate) fn addr(&self, ins: &Instruction, op: u32) -> u64 {
        ins.virtual_address(op, 0, |r, _, _| self.reg(r).ok()).unwrap_or(0)
    }

    /// The size in bytes of operand `op`.
    pub(crate) fn opsize(ins: &Instruction, op: u32) -> usize {
        match ins.op_kind(op) {
            OpKind::Register => ins.op_register(op).size(),
            OpKind::Memory => ins.memory_size().size(),
            _ => 8,
        }
    }

    pub(crate) fn read(&self, mem: &Mem, ins: &Instruction, op: u32, size: usize) -> R<u64> {
        match ins.op_kind(op) {
            OpKind::Register => self.reg(ins.op_register(op)).map(|v| v & mask(size)),
            OpKind::Memory => Ok(mem.read_u(self.addr(ins, op), size)?),
            OpKind::Immediate8
            | OpKind::Immediate8_2nd
            | OpKind::Immediate16
            | OpKind::Immediate32
            | OpKind::Immediate64
            | OpKind::Immediate8to16
            | OpKind::Immediate8to32
            | OpKind::Immediate8to64
            | OpKind::Immediate32to64 => Ok(ins.immediate(op) & mask(size)),
            k => Err(Event::Unsupported(format!("operand kind {k:?}"))),
        }
    }

    pub(crate) fn write(&mut self, mem: &mut Mem, ins: &Instruction, op: u32, size: usize, v: u64) -> R<()> {
        match ins.op_kind(op) {
            OpKind::Register => self.set_reg(ins.op_register(op), v & mask(size)),
            OpKind::Memory => Ok(mem.write_u(self.addr(ins, op), size, v)?),
            k => Err(Event::Unsupported(format!("write to operand kind {k:?}"))),
        }
    }

    pub(crate) fn push(&mut self, mem: &mut Mem, v: u64) -> R<()> {
        let sp = self.gpr[RSP].wrapping_sub(8);
        mem.write_u(sp, 8, v)?;
        self.gpr[RSP] = sp;
        Ok(())
    }

    pub(crate) fn pop(&mut self, mem: &Mem) -> R<u64> {
        let v = mem.read_u(self.gpr[RSP], 8)?;
        self.gpr[RSP] = self.gpr[RSP].wrapping_add(8);
        Ok(v)
    }

    fn szp(&mut self, r: u64, size: usize) {
        let r = r & mask(size);
        self.set(ZF, r == 0);
        self.set(SF, r & msb(size) != 0);
        self.set(PF, (r as u8).count_ones().is_multiple_of(2));
    }

    fn logic(&mut self, r: u64, size: usize) {
        self.flags &= !(CF | OF | AF);
        self.szp(r, size);
    }

    fn add_flags(&mut self, a: u64, b: u64, carry: u64, size: usize) -> u64 {
        let m = mask(size);
        let full = (a & m) as u128 + (b & m) as u128 + carry as u128;
        let r = full as u64 & m;
        self.set(CF, full > m as u128);
        self.set(OF, (a ^ r) & (b ^ r) & msb(size) != 0);
        self.set(AF, (a ^ b ^ r) & 0x10 != 0);
        self.szp(r, size);
        r
    }

    fn sub_flags(&mut self, a: u64, b: u64, borrow: u64, size: usize) -> u64 {
        let m = mask(size);
        let (a, b) = (a & m, b & m);
        let r = a.wrapping_sub(b).wrapping_sub(borrow) & m;
        self.set(CF, (a as u128) < b as u128 + borrow as u128);
        self.set(OF, (a ^ b) & (a ^ r) & msb(size) != 0);
        self.set(AF, (a ^ b ^ r) & 0x10 != 0);
        self.szp(r, size);
        r
    }

    pub(crate) fn cond(&self, cc: ConditionCode) -> bool {
        let (c, z, s, o, p) = (self.flag(CF), self.flag(ZF), self.flag(SF), self.flag(OF), self.flag(PF));
        match cc {
            ConditionCode::o => o,
            ConditionCode::no => !o,
            ConditionCode::b => c,
            ConditionCode::ae => !c,
            ConditionCode::e => z,
            ConditionCode::ne => !z,
            ConditionCode::be => c || z,
            ConditionCode::a => !c && !z,
            ConditionCode::s => s,
            ConditionCode::ns => !s,
            ConditionCode::p => p,
            ConditionCode::np => !p,
            ConditionCode::l => s != o,
            ConditionCode::ge => s == o,
            ConditionCode::le => z || s != o,
            ConditionCode::g => !z && s == o,
            ConditionCode::None => true,
        }
    }
}
