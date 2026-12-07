//! The call chain: `.eh_frame` first, `.pdata`, the PLT and Mach-O prologues, the frame pointer when a file
//! has no unwind table.

use super::{Mods, DW2GP, DW2GP32};
use crate::regs::Regs;

/// One frame of a call chain.
#[derive(Debug, Clone, Copy)]
pub struct Frame {
    pub pc: u64,
    /// The stack pointer in this frame.
    pub sp: u64,
    /// Where the caller's stack pointer will be after the return, when known.
    pub cfa: Option<u64>,
    /// The general registers as they are in this frame, in the order of `Regs::gp`.
    pub gp: [u64; 16],
    /// The registers whose value in this frame is not known (bits by `Regs::gp` index, [`LOST_FLAGS`] for eflags):
    /// in a caller's frame, those the call may have changed that no unwind rule gave back. Zero in the innermost.
    pub lost: u32,
    /// How this frame was found from the one it called (`.eh_frame`, `.pdata`, ...); empty for the innermost.
    pub how: &'static str,
}

/// The bit of [`Frame::lost`] for eflags, which every call may change and nothing saves.
pub const LOST_FLAGS: u32 = 1 << 16;

/// Registers a call may change without saving them (by `Regs::gp` index): rax, rcx, rdx, rsi, rdi and r8 to r11 in
/// the System V ABI (Linux, macOS); Windows x64 keeps rsi and rdi for the caller.
const SYSV_VOLATILE: u32 = 1 | 1 << 2 | 1 << 3 | 1 << 4 | 1 << 5 | 0xf << 8;
const WIN_VOLATILE: u32 = 1 | 1 << 2 | 1 << 3 | 0xf << 8;
/// eax, ecx and edx: what a call may change in a 32-bit program (cdecl, stdcall, fastcall alike).
const I386_VOLATILE: u32 = 1 | 1 << 2 | 1 << 3;
/// rbp and rsp: the two registers a frame pointer chain gives back.
const FP_KNOWN: u32 = 1 << 6 | 1 << 7;
/// How a frame found by the saved frame pointers is described.
const FP_CHAIN: &str = "the frame pointer chain (no unwind table covers the callee)";

/// One step out of a frame: the caller's pc and registers, the CFA, how the step was made, and which registers
/// (bits by `Regs::gp` index) an unwind rule set.
#[derive(Debug, Clone, Copy)]
struct Out {
    pc: u64,
    gp: [u64; 16],
    cfa: Option<u64>,
    how: &'static str,
    set: u32,
    /// Registers a rule says have no value in the caller.
    gone: u32,
}

impl Out {
    fn new((pc, gp, cfa): (u64, [u64; 16], Option<u64>), how: &'static str, set: u32) -> Out {
        Out { pc, gp, cfa, how, set: set | 1 << 7, gone: 0 }
    }
}

impl Mods {
    /// The call chain from these registers: at most `max` frames. `rd` reads 8 bytes of the program; a 32-bit
    /// program's frames use the low 4 of them.
    pub fn backtrace(&mut self, regs: &Regs, rd: &mut dyn FnMut(u64) -> Option<u64>, max: usize) -> Vec<Frame> {
        let x32 = self.x32();
        let volatile = if x32 {
            I386_VOLATILE
        } else if self.main.format == nexo_bin::Format::Pe {
            WIN_VOLATILE
        } else {
            SYSV_VOLATILE
        };
        let mut word = |a: u64| rd(a).map(|v| if x32 { v & 0xffff_ffff } else { v });
        let rd: &mut dyn FnMut(u64) -> Option<u64> = &mut word;
        let mut gp = regs.gp;
        let mut pc = regs.rip;
        let mut lost = 0u32;
        let mut how = "";
        let mut frames: Vec<Frame> = Vec::new();
        while frames.len() < max {
            let first = frames.is_empty();
            let next = self.unwind_one(pc, &gp, first, rd);
            frames.push(Frame { pc, sp: gp[7], cfa: next.and_then(|o| o.cfa), gp, lost, how });
            let Some(o) = next else { break };
            if o.pc == 0 || o.gp[7] <= gp[7] {
                break;
            }
            // A register no rule set keeps its value through the call only when the ABI makes the callee keep it;
            // the chain of frame pointers has no rules, so only rbp and rsp are known past it.
            lost = if o.how == FP_CHAIN {
                (0xffff & !FP_KNOWN) | LOST_FLAGS
            } else {
                ((lost | volatile) & !o.set) | o.gone | LOST_FLAGS
            };
            (pc, gp, how) = (o.pc, o.gp, o.how);
        }
        frames
    }

    /// The program is 32-bit x86 code: 4-byte stack slots, eax .. edi.
    fn x32(&self) -> bool {
        self.main.bits == 32
    }

    fn unwind_one(
        &mut self,
        pc: u64,
        gp: &[u64; 16],
        first: bool,
        rd: &mut dyn FnMut(u64) -> Option<u64>,
    ) -> Option<Out> {
        let look = if first { pc } else { pc.wrapping_sub(1) };
        let slot = if self.x32() { 4 } else { 8 };
        if let Some(idx) = self.locate(look) {
            self.ensure(idx);
            if let Some(img) = self.image(idx).filter(|i| i.format == nexo_bin::Format::Pe) {
                // The registers the codes restore are not told apart here, so a register unknown in the callee stays
                // unknown; the callee-saved ones it never touched keep their value as the ABI says.
                if let Some(s) = crate::pe_unwind::unwind(img, self.bias(idx), look, gp, rd) {
                    return Some(Out::new(s, ".pdata", 0));
                }
            }
            if let Some(r) = self.unwind_cfi(idx, look, gp, rd) {
                return r;
            }
            if first && self.in_plt(idx, look) {
                let ra = rd(gp[7])?;
                let mut n = *gp;
                n[7] += slot;
                return Some(Out::new((ra, n, Some(gp[7] + slot)), "the PLT stub's return address", 0));
            }
            if first {
                if let Some(s) = self.macho_prologue(idx, look, gp, rd) {
                    return Some(Out::new(s, "the return address at the function's entry", 1 << 6));
                }
            }
        }
        // the frame pointer chain
        let bp = gp[6];
        if bp == 0 || bp < gp[7] || bp & (slot - 1) != 0 {
            return None;
        }
        // the saved frame pointer, then the return address, one slot each
        let ra = rd(bp.checked_add(slot)?)?;
        let obp = rd(bp)?;
        let mut n = *gp;
        n[6] = obp;
        n[7] = bp + 2 * slot;
        Some(Out::new((ra, n, Some(bp + 2 * slot)), FP_CHAIN, FP_KNOWN))
    }

    /// A Mach-O program stopped on the first instruction of a function, or on the second after `push rbp`: its frame
    /// is not made yet, so the return address sits on top of the stack (under the pushed rbp on the second). Past
    /// `mov rbp, rsp` the frame pointer chain is right, as clang keeps frame pointers on macOS. The compact unwind
    /// table (`__unwind_info`), which functions without a frame pointer need, is not read.
    #[allow(clippy::type_complexity)]
    fn macho_prologue(
        &self,
        idx: usize,
        pc: u64,
        gp: &[u64; 16],
        rd: &mut dyn FnMut(u64) -> Option<u64>,
    ) -> Option<(u64, [u64; 16], Option<u64>)> {
        let img = self.image(idx).filter(|i| i.format == nexo_bin::Format::MachO)?;
        let (_, off) = nexo_bin::nearest_symbol(img, pc.wrapping_sub(self.bias(idx)))?;
        let (sp, mut n) = (gp[7], *gp);
        match off {
            0 => {
                n[7] = sp + 8;
                Some((rd(sp)?, n, Some(sp + 8)))
            }
            // 0x55 is `push rbp`
            1 if rd(pc - 1)? & 0xff == 0x55 => {
                n[6] = rd(sp)?;
                n[7] = sp + 16;
                Some((rd(sp + 8)?, n, Some(sp + 16)))
            }
            _ => None,
        }
    }

    fn in_plt(&self, idx: usize, addr: u64) -> bool {
        let Some(img) = self.image(idx) else { return false };
        let fa = addr.wrapping_sub(self.bias(idx));
        img.section_at(fa).is_some_and(|s| s.name.starts_with(".plt"))
    }

    /// `Some(None)`: the table says this is the outermost frame. `None`: no table covers the address.
    fn unwind_cfi(
        &self,
        idx: usize,
        look: u64,
        gp: &[u64; 16],
        rd: &mut dyn FnMut(u64) -> Option<u64>,
    ) -> Option<Option<Out>> {
        use gimli::{CfaRule, RegisterRule, UnwindSection};
        let img = self.image(idx)?;
        let sec = img.sections.iter().find(|s| s.name == ".eh_frame")?;
        let mut eh = gimli::EhFrame::new(img.section_bytes(sec), gimli::LittleEndian);
        // a 32-bit file's table holds 4-byte addresses
        let size: u8 = if img.bits == 32 { 4 } else { 8 };
        eh.set_address_size(size);
        let mut bases = gimli::BaseAddresses::default().set_eh_frame(sec.addr);
        for (name, set) in [(".text", 0), (".got", 1)] {
            if let Some(s) = img.sections.iter().find(|s| s.name == name) {
                bases = if set == 0 { bases.set_text(s.addr) } else { bases.set_got(s.addr) };
            }
        }
        let fa = look.wrapping_sub(self.bias(idx));
        let mut ctx = gimli::UnwindContext::new();
        let row = eh.unwind_info_for_address(&bases, &mut ctx, fa, gimli::EhFrame::cie_from_offset).ok()?;
        let (map, ra_col, mask): (&[usize], u16, u64) =
            if self.x32() { (&DW2GP32, 8, 0xffff_ffff) } else { (&DW2GP, 16, u64::MAX) };
        let reg = |r: u16| map.get(r as usize).and_then(|&i| gp.get(i).copied());
        let cfa = match row.cfa() {
            CfaRule::RegisterAndOffset { register, offset } => reg(register.0)?.wrapping_add_signed(*offset) & mask,
            // a function that realigns its stack (a 32-bit `main`) reads the CFA back from where it saved it
            CfaRule::Expression(x) => cfi_expr(x.get(&eh).ok()?, size, None, &reg, rd)? & mask,
        };
        let mut n = *gp;
        let (mut set, mut gone) = (0u32, 0u32);
        for (dw, &slot) in map.iter().enumerate() {
            match row.register(gimli::Register(dw as u16)) {
                Some(RegisterRule::Offset(o)) => n[slot] = rd(cfa.wrapping_add_signed(o) & mask)?,
                Some(RegisterRule::ValOffset(o)) => n[slot] = cfa.wrapping_add_signed(o) & mask,
                Some(RegisterRule::Register(r)) => n[slot] = *gp.get(*map.get(r.0 as usize)?)?,
                Some(RegisterRule::Expression(x)) => {
                    let at = cfi_expr(x.get(&eh).ok()?, size, Some(cfa), &reg, rd)? & mask;
                    n[slot] = rd(at)?
                }
                Some(RegisterRule::ValExpression(x)) => {
                    n[slot] = cfi_expr(x.get(&eh).ok()?, size, Some(cfa), &reg, rd)? & mask
                }
                Some(RegisterRule::Undefined) => {
                    gone |= 1 << slot;
                    continue;
                }
                _ => continue,
            }
            set |= 1 << slot;
        }
        let ra = match row.register(gimli::Register(ra_col)) {
            Some(RegisterRule::Offset(o)) => rd(cfa.wrapping_add_signed(o) & mask)?,
            Some(RegisterRule::Expression(x)) => {
                let at = cfi_expr(x.get(&eh).ok()?, size, Some(cfa), &reg, rd)? & mask;
                rd(at)?
            }
            Some(RegisterRule::Undefined) | None => return Some(None),
            _ => return None,
        };
        n[7] = cfa;
        Some(Some(Out { gone, ..Out::new((ra, n, Some(cfa)), ".eh_frame", set) }))
    }
}

/// A DWARF expression of an unwind rule, run against a frame's registers (`reg`, by DWARF number) and memory: the
/// CFA itself, or, with the CFA pushed first, where a register was saved. `size`: the program's address size.
fn cfi_expr(
    x: gimli::Expression<gimli::EndianSlice<'_, gimli::LittleEndian>>,
    size: u8,
    cfa: Option<u64>,
    reg: &dyn Fn(u16) -> Option<u64>,
    rd: &mut dyn FnMut(u64) -> Option<u64>,
) -> Option<u64> {
    use gimli::{EvaluationResult, Location, Value};
    let mut e = x.evaluation(gimli::Encoding { address_size: size, format: gimli::Format::Dwarf32, version: 4 });
    if let Some(c) = cfa {
        e.set_initial_value(c);
    }
    let mut res = e.evaluate().ok()?;
    loop {
        res = match res {
            EvaluationResult::Complete => break,
            EvaluationResult::RequiresMemory { address, size, .. } => {
                let v = rd(address)?;
                let v = if size >= 8 { v } else { v & ((1u64 << (u32::from(size) * 8)) - 1) };
                e.resume_with_memory(Value::Generic(v)).ok()?
            }
            EvaluationResult::RequiresRegister { register, .. } => {
                e.resume_with_register(Value::Generic(reg(register.0)?)).ok()?
            }
            _ => return None,
        };
    }
    match e.result().as_slice() {
        [p] => match p.location {
            Location::Address { address } => Some(address),
            _ => None,
        },
        _ => None,
    }
}
