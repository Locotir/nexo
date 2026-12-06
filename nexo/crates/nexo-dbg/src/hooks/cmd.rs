//! The hooks and the library trace at work: where they stop, what a stop writes down, and their commands.

use super::*;

impl Session {
    /// Entry and return addresses the trace and the hooks need in memory now.
    pub(crate) fn hook_addrs(&self) -> Vec<u64> {
        let mut v: Vec<u64> = self.tr.pending.iter().map(|p| p.ret_addr).collect();
        if let Some(l) = &self.tr.lib {
            v.extend(l.sites.keys());
        }
        v.extend(self.tr.hooks.iter().map(|h| h.addr).filter(|&a| a != 0));
        v.extend(self.tr.hooks.iter().flat_map(|h| h.also.iter().flatten().map(|s| s.0)));
        v.extend(self.cover_addrs());
        v
    }

    /// A thread is at an address the trace or a hook watches. `Some`: a hook stops the program.
    pub(crate) fn hook_hit(&mut self, tid: Tid, addr: u64) -> Result<Option<(Tid, Why)>> {
        let mut verdict = None;
        self.cover_hit(addr);
        // a return first: the same address may also be an entry
        if self.tr.pending.iter().any(|p| p.tid == tid && p.ret_addr == addr) {
            let mut r = self.t.regs(tid)?;
            let sp = r.rsp();
            if let Some(i) =
                self.tr.pending.iter().rposition(|p| p.tid == tid && p.ret_addr == addr && p.sp_after == sp)
            {
                let p = self.tr.pending.remove(i);
                if let Some(call) = &p.heap {
                    if let Some(h) = p.hook.and_then(|id| self.tr.hooks.iter_mut().find(|h| h.id == id)) {
                        h.returns += 1;
                    }
                    if let Some(why) = self.heap_returned(&r, call) {
                        verdict = Some((tid, why));
                    }
                } else {
                    let ty = p.ret.as_ref().and_then(Shape::scalar);
                    let mut ret = match &p.ret {
                        Some(Shape::Agg(a)) => match self.returned_agg(tid, a, &r) {
                            Ok(b) => agg_text(a, &b),
                            Err(why) => format!("? ({why})"),
                        },
                        Some(Shape::Unknown(t)) => format!("? (a {t} the file does not describe)"),
                        _ => match self.returned(tid, ty, &r) {
                            Ok(got) => self.ret_text(ty, got),
                            Err(why) => format!("? ({why})"),
                        },
                    };
                    if let Some(h) = p.hook.and_then(|id| self.tr.hooks.iter_mut().find(|h| h.id == id)) {
                        h.returns += 1;
                        if let Some(v) = h.ret {
                            match self.set_returned(tid, ty, &mut r, v) {
                                Ok(()) => {
                                    let now = self.ret_text(ty, v);
                                    ret = format!("{ret}, changed to {now}");
                                }
                                Err(e) => ret = format!("{ret}, not changed: {e}"),
                            }
                        }
                    }
                    self.tr.push(p.kind, &p.name, format!("{} = {ret}", p.text));
                }
            }
        }
        let site = self
            .tr
            .lib
            .as_ref()
            .and_then(|l| l.sites.get(&addr).filter(|s| l.names.is_empty() || l.names.contains(&s.name)).cloned());
        if let Some(s) = site {
            let r = self.t.regs(tid)?;
            let sig = nexo_bin::libc_proto(&s.name).map(|p| Sig::new(None, p));
            let (text, ret) = self.call_args(tid, &s.name, sig.as_ref(), &r, false, s.call_len);
            self.pend(tid, &r, s.call_len, Kind::Lib, None, &s.name, text, ret, None)?;
        }
        let ids: Vec<(u32, Option<u8>)> = self
            .tr
            .hooks
            .iter()
            .filter_map(|h| match h.also.iter().flatten().find(|s| s.0 == addr) {
                Some(s) => Some((h.id, s.1)),
                None => (h.addr == addr).then_some((h.id, h.call_len)),
            })
            .collect();
        for (id, call_len) in ids {
            let Some(i) = self.tr.hooks.iter().position(|h| h.id == id) else { continue };
            if let Some(f) = self.tr.hooks[i].heap {
                self.tr.hooks[i].hits += 1;
                let r = self.t.regs(tid)?;
                if let Some(why) = self.heap_entry(tid, id, f, &r, call_len)? {
                    if verdict.is_none() {
                        verdict = Some((tid, why));
                    }
                }
                continue;
            }
            let h = Hook { call_len, ..self.tr.hooks[i].clone() };
            self.tr.hooks[i].hits += 1;
            let mut r = self.t.regs(tid)?;
            let (mut text, ret) = self.call_args(tid, &h.name, h.sig.as_ref(), &r, true, h.call_len);
            text = format!("#{id} {text}");
            if !h.set.is_empty() {
                let done: Vec<String> =
                    h.set.iter().map(|&(n, v)| self.set_arg(tid, h.sig.as_ref(), &mut r, h.call_len, n, v)).collect();
                if !r.x32 {
                    self.t.set_regs(tid, &r)?;
                }
                text.push_str(&format!(" [changed {}]", done.join(" ")));
            }
            if h.bt > 0 {
                let frames = {
                    let Session { t, mods, .. } = self;
                    let mut rd = |a: u64| {
                        let mut b = [0u8; 8];
                        (t.read(a, &mut b) == 8).then(|| u64::from_le_bytes(b))
                    };
                    mods.backtrace(&r, &mut rd, h.bt + 1)
                };
                let names: Vec<String> = frames
                    .iter()
                    .skip(1)
                    .map(|f| self.mods.label(f.pc.wrapping_sub(1), false).unwrap_or_else(|| format!("{:#x}", f.pc)))
                    .collect();
                if !names.is_empty() {
                    text.push_str(&format!(" from {}", names.join(" <- ")));
                }
            }
            text.push_str(&format!(" [hit {}]", h.hits + 1));
            self.pend(tid, &r, h.call_len, Kind::Hook, Some(id), &h.name, text.clone(), ret, None)?;
            if h.stop && verdict.is_none() {
                verdict = Some((tid, Why::Hook(id, text)));
            }
        }
        Ok(verdict)
    }

    #[allow(clippy::too_many_arguments)]
    pub(crate) fn pend(
        &mut self,
        tid: Tid,
        r: &Regs,
        call_len: Option<u8>,
        kind: Kind,
        hook: Option<u32>,
        name: &str,
        text: String,
        ret: Option<Shape>,
        heap: Option<HeapCall>,
    ) -> Result<()> {
        let (ret_addr, sp_after) = match call_len {
            None => {
                // a 32-bit program's return address has 4 bytes
                let n = if r.x32 { 4 } else { 8 };
                let Some(back) = self.word_at(r.rsp(), n) else {
                    if heap.is_none() {
                        self.tr.push(kind, name, format!("{text} = ? (return address unreadable)"));
                    }
                    return Ok(());
                };
                (back, r.rsp() + n as u64)
            }
            Some(len) => (r.rip + len as u64, r.rsp()),
        };
        if self.tr.pending.len() >= PENDING_MAX {
            if heap.is_none() {
                self.tr.push(kind, name, format!("{text} = ? (too many calls in flight to follow this one)"));
            }
            return Ok(());
        }
        // an i386 System V function pops the hidden pointer for a result it returns through memory
        let os = self.t.os();
        let popped =
            r.x32 && os != Os::Windows && ret.as_ref().is_some_and(|s| s.hidden_return(os, true) == Some(true));
        let sp_after = sp_after + if popped { 4 } else { 0 };
        self.tr.pending.push(Pending { tid, ret_addr, sp_after, kind, hook, name: name.into(), text, ret, heap });
        Ok(())
    }

    /// The program ended: calls still in flight never returned.
    pub(crate) fn hooks_end(&mut self) {
        for p in std::mem::take(&mut self.tr.pending).into_iter().filter(|p| p.heap.is_none()) {
            self.tr.push(p.kind, &p.name, format!("{} = ? (its return was not seen)", p.text));
        }
    }

    /// The import calls of the program, by memory address.
    pub(crate) fn lib_sites(&self) -> BTreeMap<u64, Site> {
        let bias = self.mods.main_bias();
        nexo_bin::import_sites(self.mods.main_image())
            .into_iter()
            .map(|s| (s.addr.wrapping_add(bias), Site { name: s.name, call_len: s.call_len }))
            .collect()
    }

    /// `ltrace [names]` | `ltrace off` | `ltrace show [names]`.
    pub(crate) fn cmd_ltrace(&mut self, a: &Args) -> Result<Output> {
        match a.pos.first().map(String::as_str) {
            Some("off") => {
                self.tr.lib = None;
                self.tr.pending.retain(|p| p.kind != Kind::Lib);
                Ok(rows("ltrace", vec!["library call trace off (`ltrace show` keeps the lines)".into()], json!({})))
            }
            Some("show") => {
                let names: Vec<String> = a.pos[1..].iter().flat_map(|w| w.split(',')).map(str::to_string).collect();
                Ok(self.show(
                    Kind::Lib,
                    &|n: &str| names.is_empty() || names.iter().any(|x| x == n),
                    "`ltrace` turns it on",
                ))
            }
            _ => {
                self.need_stopped()?;
                let names: Vec<String> = a.pos.iter().flat_map(|w| w.split(',')).map(str::to_string).collect();
                let sites = self.lib_sites();
                if sites.is_empty() {
                    return fail("this program calls no library function through an import (a static program?): `hook <function>` follows one");
                }
                let known: Vec<&str> = sites.values().map(|s| s.name.as_str()).collect();
                let later = self.loads_libraries();
                if let Some(bad) = names.iter().find(|n| !known.contains(&n.as_str())).filter(|_| !later) {
                    let mut k = known.clone();
                    k.sort();
                    k.dedup();
                    return usage(format!("the program imports no {bad:?}; it imports: {}", k.join(" ")));
                }
                let n = sites.values().filter(|s| names.is_empty() || names.contains(&s.name)).count();
                self.tr.lib = Some(crate::hooks::Lib { sites, names: names.clone() });
                let what = if names.is_empty() { "every imported function".to_string() } else { names.join(",") };
                let mut l = vec![format!(
                    "tracing library calls: {what} ({n} call sites); `cont`, then `ltrace show`; a call is written when it returns"
                )];
                if later {
                    l.push("a library the program loads from now on adds its own import calls to the trace".into());
                }
                Ok(rows("ltrace", l, json!({"sites": n})))
            }
        }
    }

    /// `hook <place> [bt N] [stop] [set argN V] [ret V]` | `hook del <id>|all` | `hook show [name]` | `hooks`.
    pub(crate) fn cmd_hook(&mut self, words: &[String]) -> Result<Output> {
        let w: Vec<&str> = words.iter().map(String::as_str).collect();
        match w.first().copied() {
            None | Some("list") => Ok(self.hook_list()),
            Some("show") => {
                let names: Vec<String> = w[1..].iter().map(|s| s.to_string()).collect();
                Ok(self.show(
                    Kind::Hook,
                    &|n: &str| names.is_empty() || names.iter().any(|x| x == n),
                    "`hook <function>` sets one",
                ))
            }
            Some("del") | Some("delete") => {
                // the heap check's own hooks go with `heap off`
                let before = self.tr.hooks.iter().filter(|h| h.heap.is_none()).count();
                match w.get(1).copied() {
                    Some("all") => self.tr.hooks.retain(|h| h.heap.is_some()),
                    Some(x) => {
                        let id: u32 = x
                            .trim_start_matches('#')
                            .parse()
                            .map_err(|_| crate::Error::Usage("hook del <id>|all".into()))?;
                        self.tr.hooks.retain(|h| h.id != id || h.heap.is_some());
                    }
                    None => return usage("hook del <id>|all"),
                }
                let gone = before - self.tr.hooks.iter().filter(|h| h.heap.is_none()).count();
                if gone == 0 {
                    return fail("no such hook: `hooks` lists them");
                }
                self.tr.pending.retain(|p| p.hook.is_none_or(|id| self.tr.hooks.iter().any(|h| h.id == id)));
                Ok(rows("hook", vec![format!("{gone} hook(s) deleted")], json!({})))
            }
            Some(place) => self.hook_add(place, &w[1..]),
        }
    }

    fn hook_add(&mut self, place: &str, rest: &[&str]) -> Result<Output> {
        let (mut bt, mut stop, mut set_words, mut ret_word) = (0usize, false, Vec::new(), None);
        let num = |s: Option<&&str>, what: &str| -> Result<u64> {
            let s = s.ok_or_else(|| crate::Error::Usage(format!("{what} needs a value")))?;
            if let Some(n) = s.strip_prefix('-') {
                let v = nexo_bin::parse_addr(n).map_err(|_| crate::Error::Usage(format!("{s:?} is not a number")))?;
                return Ok((v as i64).wrapping_neg() as u64);
            }
            nexo_bin::parse_addr(s).map_err(|_| crate::Error::Usage(format!("{s:?} is not a number")))
        };
        let mut i = 0;
        while i < rest.len() {
            match rest[i] {
                "bt" => {
                    bt = num(rest.get(i + 1), "bt")?.min(16) as usize;
                    i += 1;
                }
                "stop" => stop = true,
                "set" => {
                    let which = rest.get(i + 1).copied().unwrap_or("");
                    let n: usize =
                        which.strip_prefix("arg").and_then(|d| d.parse().ok()).filter(|&n| n < 64).ok_or_else(
                            || crate::Error::Usage(format!("set arg<N> <value>: {which:?} is not arg0, arg1, ...")),
                        )?;
                    let v = rest.get(i + 2).ok_or_else(|| crate::Error::Usage("set needs a value".into()))?;
                    set_words.push((n, *v));
                    i += 2;
                }
                "ret" => {
                    ret_word = Some(*rest.get(i + 1).ok_or_else(|| crate::Error::Usage("ret needs a value".into()))?);
                    i += 1;
                }
                w => {
                    return usage(format!(
                        "unexpected {w:?}: after the place come `bt N`, `stop`, `set argN V`, `ret V`"
                    ))
                }
            }
            i += 1;
        }
        let (addr, call_len, name, file_addr) = self.hook_place(place)?;
        let proto = file_addr
            .and_then(|fa| nexo_bin::proto_at(self.mods.main_image(), fa))
            .or_else(|| nexo_bin::libc_proto(&name));
        // the program's debug info says what each type name of the prototype is
        let sig = proto.map(|p| Sig::new(Some(self.mods.main_image()), p));
        let (os, x32) = (self.t.os(), self.bits() == 32);
        // a value for a float argument or result is a float (`2.5`), any other a number
        let value = |ty: Option<&str>, w: &str, what: &str| -> Result<u64> {
            match ty {
                Some(t) if is_float(t) => float_bits(t, w).ok_or_else(|| {
                    crate::Error::Usage(format!("{what} {w:?}: the {t} there takes a float such as 2.5"))
                }),
                _ => num(Some(&w), what),
            }
        };
        // `set` writes one register or stack slot: a scalar whose place is known
        let arg_ty = |n: usize| -> Result<Option<&str>> {
            let place = if x32 {
                pushed_offset(sig.as_ref(), n, os).map(|_| ())
            } else {
                arg_place(sig.as_ref(), n, os).map(|_| ())
            };
            place.map_err(|why| crate::Error::Usage(format!("set arg{n}: {why}")))?;
            match sig.as_ref().and_then(|s| s.args.get(n)) {
                Some(Shape::Agg(a)) => Err(crate::Error::Usage(format!(
                    "set arg{n}: it is a {} passed by value ({} bytes), and `set` writes one number",
                    a.text, a.size
                ))),
                s => Ok(s.and_then(Shape::scalar)),
            }
        };
        let set = set_words.iter().map(|&(n, w)| Ok((n, value(arg_ty(n)?, w, "set")?))).collect::<Result<Vec<_>>>()?;
        let ret = match (ret_word, sig.as_ref().map(|s| &s.ret)) {
            (Some(_), Some(Shape::Agg(Agg { text, .. }) | Shape::Unknown(text))) => {
                return usage(format!("ret: the function returns a {text}, and `ret` writes one number"))
            }
            (w, s) => w.map(|w| value(s.and_then(Shape::scalar), w, "ret")).transpose()?,
        };
        let id = self.new_id();
        let typed = match &sig {
            Some(Sig { proto: p, .. }) => format!(
                "{} {}({})",
                p.ret,
                p.name,
                p.args.iter().map(|(t, n)| format!("{t} {n}")).collect::<Vec<_>>().join(", ")
            ),
            None => "no prototype: raw registers (`nexo bin proto` gives one)".into(),
        };
        let mut l = vec![if addr == 0 {
            format!(
                "hook #{id} pending on {name}: no loaded file has it (loaded: {}); it is set when a library that has it loads: {typed}",
                self.loaded_names()
            )
        } else {
            format!("hook #{id} at {addr:#x} {name}: {typed}")
        }];
        if !set.is_empty() || ret.is_some() {
            l.push("this hook changes the program: arguments are set at the entry, the result at the return".into());
        }
        l.push("`cont`, then `hook show`; `hooks` lists the counters".into());
        let also = (addr != 0 && call_len.is_none() && self.lib_sites().contains_key(&addr)).then(Vec::new);
        self.tr.hooks.push(Hook {
            id,
            addr,
            name,
            sig,
            call_len,
            bt,
            stop,
            set,
            ret,
            hits: 0,
            returns: 0,
            also,
            heap: None,
        });
        Ok(rows("hook", l, json!({"id": id, "addr": addr})))
    }

    /// Where a hook goes: (memory address, call length when on a `call [slot]`, name, file address in the program).
    pub(crate) fn hook_place(&mut self, place: &str) -> Result<(u64, Option<u8>, String, Option<u64>)> {
        let bias = self.mods.main_bias();
        match self.resolve_place(place) {
            Ok(Place::Code(x)) => {
                let fa = x.wrapping_sub(bias);
                let in_main = self.mods.main_image().section_at(fa).is_some();
                let name = self
                    .mods
                    .label(x, false)
                    .map(|l| {
                        let base = l.split('+').next().unwrap_or(&l);
                        // a stub is the import itself: `atoi@plt` takes atoi's prototype
                        base.strip_suffix("@plt").unwrap_or(base).to_string()
                    })
                    .unwrap_or_else(|| place.to_string());
                Ok((x, None, name, in_main.then_some(fa)))
            }
            Ok(Place::ImportSlot(slot)) => {
                // the import's own name: the stubs and the library know it by that, not by `puts@got`
                let bare = self.mods.import_of_slot(slot).unwrap_or_else(|| place.trim_start_matches('!').into());
                let bare = bare.as_str();
                // the program's way into the import: its stub, or each `call [slot]`
                let s = self.lib_sites().into_iter().find(|(_, s)| s.name == bare);
                match s {
                    Some((a, s)) if s.call_len.is_none() => Ok((a, None, bare.to_string(), None)),
                    _ => match self.resolve_place(&format!("!{bare}")) {
                        Ok(Place::Code(x)) => Ok((x, None, bare.to_string(), None)),
                        // pending: set when its library loads
                        _ => Ok((0, None, bare.to_string(), None)),
                    },
                }
            }
            Ok(Place::Data(x)) => fail(format!("{place} ({x:#x}) is data, not code")),
            Err(_) if crate::libs::may_load_later(place) => Ok((0, None, place.to_string(), None)),
            Err(e) => Err(e),
        }
    }

    fn hook_list(&mut self) -> Output {
        let mut l = Vec::new();
        for h in self.tr.hooks.iter().filter(|h| h.heap.is_none()) {
            let mut what = Vec::new();
            if h.bt > 0 {
                what.push(format!("bt {}", h.bt));
            }
            if h.stop {
                what.push("stop".into());
            }
            // a float as it was written, any other value in hex
            let shown = |ty: Option<&str>, v: u64| match ty {
                Some(t) if is_float(t) => float_text(bits_f64(t, v)),
                _ => format!("{v:#x}"),
            };
            for &(n, v) in &h.set {
                let ty = h.sig.as_ref().and_then(|s| s.args.get(n)).and_then(Shape::scalar);
                what.push(format!("set arg{n} {}", shown(ty, v)));
            }
            if let Some(v) = h.ret {
                what.push(format!("ret {}", shown(h.sig.as_ref().and_then(|s| s.ret.scalar()), v)));
            }
            l.push(format!(
                "hook #{} {} {} entries {} returns {}{}",
                h.id,
                if h.addr == 0 { "pending".to_string() } else { format!("{:#x}", h.addr) },
                h.name,
                h.hits,
                h.returns,
                if what.is_empty() { String::new() } else { format!(" [{}]", what.join(", ")) }
            ));
        }
        if l.is_empty() {
            l.push("no hooks: `hook <function> [bt N] [stop] [set argN V] [ret V]`".into());
        }
        rows("hooks", l, json!({}))
    }
}
