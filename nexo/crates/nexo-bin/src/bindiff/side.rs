//! One build read for the diff: every function hashed with its addresses replaced by what they point at.

use super::*;

impl<'a> Side<'a> {
    pub(super) fn new(img: &'a Image) -> Side<'a> {
        let funcs = img.funcs();
        let names =
            funcs.iter().map(|f| (f.sig.is_none() && !f.name.starts_with("sub_")).then_some(f.name.as_str())).collect();
        let low = img.sections.iter().filter(|s| s.alloc && s.size > 0).map(|s| s.addr).min();
        let mut s = Side {
            img,
            funcs,
            names,
            fixed: low.is_some_and(|a| a >= 0x10000),
            labels: HashMap::new(),
            sums: Vec::with_capacity(funcs.len()),
            callers: vec![Vec::new(); funcs.len()],
        };
        for sym in &img.symbols {
            s.labels.entry(sym.addr).or_default().push(label(&sym.name, 0));
        }
        let mut body = Body::new();
        for f in funcs {
            body.fill(img, f);
            let mut refs = Refs::default();
            let mut h = Fnv::new();
            for it in &body.items {
                let (k, local) = s.key(f, &body, it, &mut refs);
                h.push(k);
                h.push(local.map_or(u64::MAX, |l| l as u64));
            }
            refs.named.sort_unstable();
            refs.named.dedup();
            let bad = body.items.iter().filter(|i| i.bad).count();
            let (size, insns, big) = (body.size, body.items.len(), body.big);
            s.sums.push(Sum { hash: h.0, size, insns, refs: refs.funcs, named: refs.named, data: refs.data, bad, big });
        }
        for (i, sum) in s.sums.iter().enumerate() {
            for &r in &sum.refs {
                s.callers[r].push(i);
            }
        }
        for c in &mut s.callers {
            c.sort_unstable();
            c.dedup();
        }
        s
    }

    pub(super) fn name(&self, i: usize) -> &str {
        self.img.func_name(&self.funcs[i])
    }

    /// In a section or just past the end of one (where markers such as `_end` sit).
    pub(super) fn inside(&self, v: u64) -> bool {
        self.img.section_at(v).is_some()
            || self.img.sections.iter().any(|s| s.alloc && s.size > 0 && s.addr + s.size == v)
    }

    /// The key of one instruction (equal in both builds when the instruction does the same) and the
    /// instruction a branch inside the function goes to.
    pub(super) fn key(&self, f: &Func, body: &Body, it: &Item, refs: &mut Refs) -> (u64, Option<usize>) {
        if it.bad {
            let mut t = Fnv::new();
            t.push(0xbad);
            match &it.code {
                Code::X86(_) => t.push(u64::from(it.byte)),
                Code::A64(ins, _) => t.push(u64::from(ins.raw)),
            }
            return (t.0, None);
        }
        match &it.code {
            Code::X86(ins) => self.key_x86(f, body, ins, refs),
            Code::A64(ins, via) => self.key_a64(f, body, ins, *via, refs),
        }
    }

    /// [`Side::key`] of an AArch64 instruction: the mnemonic, condition and every operand, except that a
    /// branch, `adr` or literal load is hashed as what it points at, an `adrp` keeps only its register,
    /// and an instruction that finishes an `adrp` pair (`add`, load, store) keeps the address the pair
    /// reaches instead of its low 12 bits.
    pub(super) fn key_a64(
        &self,
        f: &Func,
        body: &Body,
        ins: &Ins,
        via: Option<Via>,
        refs: &mut Refs,
    ) -> (u64, Option<usize>) {
        let mut t = Fnv::new();
        let mut local = None;
        t.push(3);
        t.text(ins.mn.as_str());
        t.push(u64::from(ins.cc));
        let reached = via.is_some();
        let resolved = reached || ins.adrp.is_some();
        for o in &ins.ops {
            match *o {
                Opd::None => {}
                Opd::Gpr { n, x, sp } => {
                    t.push(1);
                    t.push(u64::from(n));
                    t.push(u64::from(x) | (u64::from(sp) << 1));
                }
                Opd::Fp { n, sz } => {
                    t.push(2);
                    t.push(u64::from(n));
                    t.push(u64::from(sz));
                }
                Opd::List { n, count, arr } => {
                    t.push(3);
                    t.push(u64::from(n));
                    t.push(u64::from(count));
                    t.push(u64::from(arr));
                }
                Opd::Imm(v) => {
                    t.push(4);
                    if !reached || ins.addimm.is_none() {
                        t.push(v as u64);
                    }
                }
                Opd::Dec(v) => {
                    t.push(5);
                    t.push(v as u64);
                }
                Opd::UImm(v) => {
                    t.push(6);
                    t.push(v);
                }
                Opd::FImm(v) => {
                    t.push(7);
                    t.push(v.to_bits());
                }
                Opd::Target(a) => {
                    t.push(8);
                    if !resolved {
                        if let Some(l) = self.place(f, body, a, 0, &mut t, refs) {
                            local = Some(l);
                        }
                    }
                }
                Opd::Mem(m) => match m {
                    Mem::Off { base, off } => {
                        t.push(9);
                        t.push(u64::from(base));
                        if !reached {
                            t.push(off as u64);
                        }
                    }
                    Mem::Pre { base, off } => {
                        t.push(10);
                        t.push(u64::from(base));
                        t.push(off as u64);
                    }
                    Mem::Post { base, off } => {
                        t.push(11);
                        t.push(u64::from(base));
                        t.push(off as u64);
                    }
                    Mem::Reg { base, idx, ext, shift } => {
                        t.push(12);
                        for v in [base, idx, ext, shift] {
                            t.push(u64::from(v));
                        }
                    }
                    Mem::PostReg { base, idx } => {
                        t.push(13);
                        t.push(u64::from(base));
                        t.push(u64::from(idx));
                    }
                },
                Opd::Cond(c) => {
                    t.push(14);
                    t.push(u64::from(c));
                }
                Opd::Shift { kind, amt } => {
                    t.push(15);
                    t.push(u64::from(kind));
                    t.push(u64::from(amt));
                }
                Opd::Ext { kind, amt, show } => {
                    t.push(16);
                    t.push(u64::from(kind));
                    t.push(u64::from(amt));
                    t.push(u64::from(show));
                }
                Opd::Name(s) => {
                    t.push(17);
                    t.text(s);
                }
                Opd::Sys(k) => {
                    t.push(18);
                    t.push(u64::from(k));
                }
            }
        }
        if let Some(Via::Addr(a) | Via::Read(a) | Via::Write(a)) = via {
            // a literal load reads 8 bytes at most; the other reaches carry no size
            let size = if ins.literal.is_some() { 8 } else { 0 };
            if let Some(l) = self.place(f, body, a, size, &mut t, refs) {
                local = Some(l);
            }
        }
        (t.0, local)
    }

    /// [`Side::key`] of an x86 instruction.
    pub(super) fn key_x86(&self, f: &Func, body: &Body, ins: &Instruction, refs: &mut Refs) -> (u64, Option<usize>) {
        let mut t = Fnv::new();
        let mut local = None;
        // a short and a near jump are one instruction written two ways
        if ins.op_count() > 0 && ins.op0_kind() == OpKind::NearBranch64 {
            t.push(1);
            t.push(ins.mnemonic() as u64);
        } else {
            t.push(2);
            t.push(ins.code() as u64);
        }
        t.push(
            u64::from(ins.has_rep_prefix())
                | u64::from(ins.has_repne_prefix()) << 1
                | u64::from(ins.has_lock_prefix()) << 2,
        );
        for i in 0..ins.op_count() {
            let k = ins.op_kind(i);
            t.push(k as u64);
            let at = match k {
                OpKind::Register => {
                    t.push(ins.op_register(i) as u64);
                    None
                }
                OpKind::NearBranch16 | OpKind::NearBranch32 | OpKind::NearBranch64 => {
                    Some((ins.near_branch_target(), 0))
                }
                OpKind::Memory => {
                    let seg = ins.segment_prefix();
                    t.push(ins.memory_base() as u64);
                    t.push(ins.memory_index() as u64);
                    t.push(u64::from(ins.memory_index_scale()));
                    t.push(seg as u64);
                    t.push(ins.memory_size() as u64);
                    let size = ins.memory_size().size();
                    if ins.is_ip_rel_memory_operand() {
                        Some((ins.ip_rel_memory_address(), size))
                    } else {
                        let d = ins.memory_displacement64();
                        let tls = matches!(seg, Register::FS | Register::GS);
                        if self.fixed && !tls && self.inside(d) {
                            Some((d, size))
                        } else {
                            t.push(d);
                            None
                        }
                    }
                }
                OpKind::Immediate32 | OpKind::Immediate64 | OpKind::Immediate32to64 => {
                    let v = ins.immediate(i);
                    if self.fixed && self.inside(v) {
                        Some((v, 0))
                    } else {
                        t.push(v);
                        None
                    }
                }
                OpKind::Immediate8
                | OpKind::Immediate8_2nd
                | OpKind::Immediate16
                | OpKind::Immediate8to16
                | OpKind::Immediate8to32
                | OpKind::Immediate8to64 => {
                    t.push(ins.immediate(i));
                    None
                }
                _ => None,
            };
            if let Some((v, size)) = at {
                if let Some(l) = self.place(f, body, v, size, &mut t, refs) {
                    local = Some(l);
                }
            }
        }
        (t.0, local)
    }

    /// Hash what the address `v` is, never the number itself when it is a known place: the instruction
    /// it lands on inside this function (returned), an import, a function, a string, a data symbol or
    /// a section. `size` is how many bytes a memory operand reads there (0 when unknown).
    pub(super) fn place(
        &self,
        f: &Func,
        body: &Body,
        v: u64,
        size: usize,
        t: &mut Fnv,
        refs: &mut Refs,
    ) -> Option<usize> {
        let img = self.img;
        if v >= f.start && v < f.end {
            return match body.at(v) {
                Some(i) => {
                    t.push(10);
                    Some(i)
                }
                None => {
                    t.push(11);
                    t.push(v - f.start);
                    None
                }
            };
        }
        if let Some(&i) = img.slots.get(&v) {
            let name = &img.imports[i].name;
            t.push(12);
            t.text(name);
            refs.named.push(tagged(12, name));
            return None;
        }
        let n = self.funcs.partition_point(|x| x.start <= v);
        if let Some(g) = n.checked_sub(1).filter(|&g| v < self.funcs[g].end) {
            refs.funcs.push(g);
            let off = v - self.funcs[g].start;
            match self.names[g] {
                Some(name) => {
                    t.push(13);
                    t.text(name);
                    t.push(off);
                    if off == 0 {
                        refs.named.push(tagged(13, name));
                    }
                }
                None => {
                    t.push(14);
                    t.push(off);
                }
            }
            return None;
        }
        if let Some((s, off)) = img.string_at(v) {
            t.push(15);
            t.push(u64::from(s.wide));
            t.text(&s.text);
            t.push(off);
            return None;
        }
        // a data symbol: the names are compared as sets (see `same_data`), not hashed
        let mut names = self.labels.get(&v).cloned().unwrap_or_default();
        if let Some((name, off)) = img.symbol_covering(v) {
            names.push(label(name, off));
        }
        if !names.is_empty() {
            names.sort_unstable();
            names.dedup();
            t.push(16);
            refs.data.push(names);
            return None;
        }
        match img.section_at(v) {
            // a constant read from a read-only section is part of what the code does; its address is not
            Some(sec) if !sec.write => {
                t.push(17);
                t.text(&sec.name);
                if (1..=16).contains(&size) {
                    if let Some(b) = img.read_at(v, size).filter(|b| b.len() == size) {
                        let word = <[u8; 8]>::try_from(b).ok().map(u64::from_le_bytes);
                        if self.fixed && word.is_some_and(|w| img.section_at(w).is_some()) {
                            t.push(18);
                        } else {
                            t.bytes(b);
                        }
                    }
                }
            }
            // which global an unnamed writable address is moves with the layout (.data and .bss trade
            // places, a marker sits just past the end), so only "writable data" is kept
            Some(_) => t.push(22),
            None if img.sections.iter().any(|s| s.alloc && s.write && s.addr + s.size == v) => t.push(22),
            None => {
                t.push(19);
                t.push(v);
            }
        }
        None
    }
}
