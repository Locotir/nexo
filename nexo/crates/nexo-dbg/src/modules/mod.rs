//! The files loaded into the program, opened lazily with `nexo-bin`, and the arithmetic between
//! addresses in memory and addresses in a file. Also the call chain (`.eh_frame` first, the frame
//! pointer when a file has no unwind table).

use std::collections::HashMap;
use std::path::{Path, PathBuf};

use nexo_bin::{Image, Place};

use crate::platform::Target;
use crate::rebuild::{self, Kind};

mod names;
#[cfg(test)]
mod tests;
mod unwind;

use names::demangled_hits;
pub use unwind::Frame;

pub struct Module {
    pub path: String,
    pub base: u64,
    pub end: u64,
}

pub struct Mods {
    pub list: Vec<Module>,
    main: Image,
    main_idx: usize,
    others: HashMap<String, Option<Image>>,
    /// How far the code of each library read from memory reaches (0 when none could be read there), by path.
    from_memory: HashMap<String, u64>,
    lines: HashMap<usize, Option<crate::lines::Lines>>,
    /// The program's variables and types, built on first use.
    vars: Option<Option<crate::vars::Vars>>,
}

/// DWARF register number to the index in `Regs::gp`.
pub(crate) const DW2GP: [usize; 16] = [0, 3, 2, 1, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15];

/// The same for 32-bit x86, whose DWARF numbers are eax, ecx, edx, ebx, esp, ebp, esi, edi; 8 is eip, the return
/// address column.
pub(crate) const DW2GP32: [usize; 8] = [0, 2, 3, 1, 7, 6, 4, 5];

/// How many bytes from `base` the image loaded there reaches, from its headers in memory (ELF program headers, PE
/// `SizeOfImage`); `None` when they cannot be read there.
fn span_at(t: &mut dyn Target, base: u64) -> Option<u64> {
    let mut head = vec![0u8; 0x1000];
    let n = t.read(base, &mut head);
    head.truncate(n);
    match rebuild::kind(&head) {
        Kind::Elf => rebuild::elf_span(&head).map(|(_, n)| n),
        Kind::Pe => rebuild::pe_span(&head),
        Kind::Other => None,
    }
}

/// The files a list of mappings (`/proc/PID/maps`, sorted by address) shows loaded, one per file, each at the start
/// of its load. A file the program maps again by itself (to read it) is a piece at offset 0 that no code follows, so
/// a load starts at the first piece at offset 0 from which the file's next pieces (each right after the last, at a
/// later offset) reach code, or at the file's first piece at offset 0 when none does.
#[cfg(any(target_os = "linux", test))]
pub(crate) fn loads(maps: &[crate::platform::Map]) -> Vec<crate::platform::Module> {
    use crate::platform::Module as Loaded;
    let reaches_code = |i: usize| {
        let mut j = i;
        loop {
            if maps[j].exec {
                return true;
            }
            match maps.get(j + 1) {
                Some(n) if n.start == maps[j].end && n.path == maps[i].path && n.offset != 0 => j += 1,
                _ => return false,
            }
        }
    };
    let mut out: Vec<(Loaded, bool)> = Vec::new();
    for (i, m) in maps.iter().enumerate() {
        if !m.path.starts_with('/') || m.offset != 0 {
            continue;
        }
        let code = reaches_code(i);
        match out.iter_mut().find(|(o, _)| o.path == m.path) {
            None => out.push((Loaded { path: m.path.clone(), base: m.start }, code)),
            Some((o, had)) if code && !*had => {
                o.base = m.start;
                *had = true;
            }
            Some(_) => {}
        }
    }
    out.into_iter().map(|(m, _)| m).collect()
}

impl Mods {
    pub fn new(main: Image) -> Mods {
        Mods {
            list: Vec::new(),
            main,
            main_idx: 0,
            others: HashMap::new(),
            from_memory: HashMap::new(),
            lines: HashMap::new(),
            vars: None,
        }
    }

    /// The program's image, with the names and notes kept for it.
    pub fn main_image(&self) -> &Image {
        &self.main
    }

    /// The name of the program's import whose slot is at memory address `slot` (a [`Place::ImportSlot`]), the
    /// name its library exports. A slot may be written `puts`, `puts@got`, `__imp_puts` or as a number, so the
    /// library is searched by this name, never by the text typed.
    pub fn import_of_slot(&self, slot: u64) -> Option<String> {
        let fa = slot.wrapping_sub(self.main_bias());
        self.main.imports.iter().find(|i| i.slot == Some(fa)).map(|i| i.name.clone())
    }

    /// A range of the program's file (`A+LEN`'s whole function or section forms of `nexo_bin::range_in`) as the
    /// addresses it has in memory.
    pub fn file_range(&mut self, text: &str) -> crate::Result<(u64, u64)> {
        let (lo, hi) = nexo_bin::range_in(&self.main, text)?;
        let bias = self.main_bias();
        Ok((lo.wrapping_add(bias), hi.wrapping_add(bias)))
    }

    /// Read the names and notes kept for the program again (after `name` or `note`). A reason when they cannot be read.
    pub fn reload_names(&mut self, dir: &Path) -> Option<String> {
        nexo_bin::attach_names(&mut self.main, dir)
    }

    pub fn exe_path(&self) -> &Path {
        &self.main.path
    }

    /// Read the list of loaded files again (after a stop where a library may have come in).
    pub fn refresh(&mut self, t: &mut dyn Target) {
        let maps = t.maps().unwrap_or_default();
        let mods = t.modules().unwrap_or_default();
        let canon = |p: &str| std::fs::canonicalize(p).unwrap_or_else(|_| PathBuf::from(p));
        let me = canon(&self.main.path.display().to_string());
        self.list = mods
            .iter()
            .map(|m| {
                let end = maps
                    .iter()
                    .filter(|x| x.path == m.path && x.start >= m.base)
                    .map(|x| x.end)
                    .max()
                    .unwrap_or(m.base);
                // the same file mapped again above its load (a program reading its own file) is not part of the load:
                // the headers in memory say how far the load reaches
                let end = span_at(t, m.base).map_or(end, |n| end.min(m.base.saturating_add(n)));
                Module { path: m.path.clone(), base: m.base, end }
            })
            .collect();
        if t.os() == crate::platform::Os::MacOS {
            self.read_cached(t);
        }
        self.main_idx = self.list.iter().position(|m| canon(&m.path) == me).unwrap_or(0);
    }

    /// macOS keeps its system libraries in the dyld shared cache, with no file of their own on disk and with no
    /// mapping named after them: such a library is read once from memory, for its exports and for how far its code
    /// reaches.
    fn read_cached(&mut self, t: &mut dyn Target) {
        for m in self.list.iter_mut().filter(|m| m.end == m.base) {
            let span = match self.from_memory.get(&m.path) {
                Some(&n) => n,
                None if Path::new(&m.path).exists() => continue,
                None => {
                    let mut rd = |a: u64, b: &mut [u8]| t.read(a, b);
                    let read = crate::memimage::read(&mut rd, m.base, &m.path);
                    let n = read.as_ref().map_or(0, |r| r.1);
                    self.others.insert(m.path.clone(), read.map(|r| r.0));
                    self.from_memory.insert(m.path.clone(), n);
                    n
                }
            };
            m.end = m.base.saturating_add(span);
        }
    }

    pub fn main_base(&self) -> u64 {
        self.list.get(self.main_idx).map_or(0, |m| m.base)
    }

    /// Add this to a file address of the program to get its address in memory.
    pub fn main_bias(&self) -> u64 {
        self.main_base().wrapping_sub(self.main.image_base)
    }

    /// The file address (the ones `nexo bin` prints) of a memory address inside the program's own image.
    pub fn in_main(&self, addr: u64) -> Option<u64> {
        let i = self.locate(addr)?;
        (i == self.main_idx).then(|| addr.wrapping_sub(self.main_bias()))
    }

    pub fn locate(&self, addr: u64) -> Option<usize> {
        self.list.iter().position(|m| addr >= m.base && addr < m.end)
    }

    fn ensure(&mut self, idx: usize) {
        if idx == self.main_idx {
            return;
        }
        if let Some(m) = self.list.get(idx) {
            if !self.others.contains_key(&m.path) {
                let img = Image::open_arch(Path::new(&m.path), crate::platform::NATIVE_SLICE).ok();
                self.others.insert(m.path.clone(), img);
            }
        }
    }

    fn image(&self, idx: usize) -> Option<&Image> {
        if idx == self.main_idx {
            return Some(&self.main);
        }
        self.others.get(&self.list.get(idx)?.path)?.as_ref()
    }

    fn bias(&self, idx: usize) -> u64 {
        match (self.list.get(idx), self.image(idx)) {
            (Some(m), Some(i)) => m.base.wrapping_sub(i.image_base),
            _ => 0,
        }
    }

    /// The image of loaded file `idx`, read on first use, and what to add to its file addresses.
    pub fn image_bias(&mut self, idx: usize) -> Option<(&Image, u64)> {
        self.ensure(idx);
        let bias = self.bias(idx);
        Some((self.image(idx)?, bias))
    }

    /// The short file name of a module.
    pub fn short(&self, idx: usize) -> String {
        self.list.get(idx).map(|m| m.path.rsplit(['/', '\\']).next().unwrap_or(&m.path).to_string()).unwrap_or_default()
    }

    /// `name+0x4` for code, or a few words for data; `None` when the address is in no known file.
    pub fn label(&mut self, addr: u64, memory: bool) -> Option<String> {
        let idx = self.locate(addr)?;
        self.ensure(idx);
        let bias = self.bias(idx);
        let img = self.image(idx)?;
        let fa = addr.wrapping_sub(bias);
        if idx == self.main_idx {
            return nexo_bin::describe_addr(img, fa, memory);
        }
        let short = self.short(idx);
        Some(match nexo_bin::nearest_symbol(img, fa).map(|(n, off)| (nexo_bin::demangle(&n), off)) {
            Some((n, 0)) => format!("{short}!{n}"),
            Some((n, off)) => format!("{short}!{n}+{off:#x}"),
            None => format!("{short}+{:#x}", addr - self.list[idx].base),
        })
    }

    /// Where the function or symbol that holds `addr` starts, from the same symbols that name addresses.
    pub fn symbol_start(&mut self, addr: u64) -> Option<u64> {
        let idx = self.locate(addr)?;
        self.ensure(idx);
        let bias = self.bias(idx);
        let img = self.image(idx)?;
        let (_, off) = nexo_bin::nearest_symbol(img, addr.wrapping_sub(bias))?;
        addr.checked_sub(off)
    }

    /// The line table of the program itself, built once, with the bias to add to its addresses.
    pub fn main_lines(&mut self) -> Option<(&crate::lines::Lines, u64)> {
        let (idx, bias) = (self.main_idx, self.main_bias());
        if !self.lines.contains_key(&idx) {
            let t = crate::lines::Lines::of(&self.main);
            self.lines.insert(idx, t);
        }
        Some((self.lines.get(&idx)?.as_ref()?, bias))
    }

    /// The program's variables, built once, with the bias to add to its addresses.
    pub fn main_vars(&mut self) -> Option<(&crate::vars::Vars, u64)> {
        let bias = self.main_bias();
        if self.vars.is_none() {
            self.vars = Some(crate::vars::Vars::of(&self.main));
        }
        Some((self.vars.as_ref()?.as_ref()?, bias))
    }

    /// The program's variables and its line table together (each built once), with the bias to add to their
    /// addresses; the line table is `None` when the program has none.
    pub fn main_vars_lines(&mut self) -> Option<(&crate::vars::Vars, Option<&crate::lines::Lines>, u64)> {
        let _ = self.main_lines();
        self.main_vars()?;
        let lines = self.lines.get(&self.main_idx).and_then(Option::as_ref);
        Some((self.vars.as_ref()?.as_ref()?, lines, self.main_bias()))
    }

    /// The text of the source line of the code at `addr`, when the file is on this machine.
    pub fn source_text(&mut self, addr: u64) -> Option<String> {
        let idx = self.locate(addr)?;
        let bias = self.bias(idx);
        let w = self.lines.get(&idx)?.as_ref()?.at(addr.wrapping_sub(bias))?;
        let (file, line) = w.inside.clone().unwrap_or((w.file.clone(), w.line));
        crate::lines::source_text(&file, line).map(|t| format!("{line}  {t}"))
    }

    /// `src/main.rs:42` for the code at `addr`, when the file that holds it carries line info.
    pub fn source(&mut self, addr: u64) -> Option<String> {
        let idx = self.locate(addr)?;
        self.ensure(idx);
        let bias = self.bias(idx);
        if !self.lines.contains_key(&idx) {
            let t = self.image(idx).and_then(crate::lines::Lines::of);
            self.lines.insert(idx, t);
        }
        Some(self.lines.get(&idx)?.as_ref()?.at(addr.wrapping_sub(bias))?.text())
    }

    /// What a person typed as a place: a number, a name, or `name+off`. A number inside a section of
    /// the program is a file address (the ones `nexo bin` prints); any other number is a memory address.
    pub fn resolve(&mut self, text: &str) -> crate::Result<Place> {
        let t = text.trim();
        let bias = self.main_bias();
        if let Ok(a) = nexo_bin::parse_addr(t) {
            return Ok(match self.main.section_at(a) {
                Some(_) => match nexo_bin::place_of(&self.main, t)? {
                    Place::Code(x) => Place::Code(x.wrapping_add(bias)),
                    Place::ImportSlot(x) => Place::ImportSlot(x.wrapping_add(bias)),
                    Place::Data(x) => Place::Data(x.wrapping_add(bias)),
                },
                None => Place::Data(a),
            });
        }
        match nexo_bin::place_of(&self.main, t) {
            Ok(Place::Code(x)) => Ok(Place::Code(x.wrapping_add(bias))),
            Ok(Place::ImportSlot(x)) => Ok(Place::ImportSlot(x.wrapping_add(bias))),
            Ok(Place::Data(x)) => Ok(Place::Data(x.wrapping_add(bias))),
            Err(first) => {
                // a name from a library: `libc.so.6!puts` or just `puts`
                let (only, name) = match t.split_once('!') {
                    Some((m, n)) => (Some(m), n),
                    None => (None, t),
                };
                for idx in 0..self.list.len() {
                    if idx == self.main_idx || only.is_some_and(|o| !self.short(idx).starts_with(o)) {
                        continue;
                    }
                    self.ensure(idx);
                    let bias = self.bias(idx);
                    if let Some(img) = self.image(idx) {
                        let hit = img
                            .exports
                            .iter()
                            .find(|e| e.name == name)
                            .map(|e| e.addr)
                            .or_else(|| img.symbols.iter().find(|s| s.name == name && s.func).map(|s| s.addr));
                        if let Some(a) = hit {
                            return Ok(Place::Code(a.wrapping_add(bias)));
                        }
                    }
                }
                self.resolve_demangled(only, name).unwrap_or_else(|| Err(first.into()))
            }
        }
    }

    /// A function whose demangled name is `want` (`Foo::bar`, `mycrate::parse`; the Rust hash and a C++ argument
    /// list do not count), in the program or in the loaded files (all of them, or the one `only` names). `None`
    /// when no symbol has it; an error when several do.
    fn resolve_demangled(&mut self, only: Option<&str>, want: &str) -> Option<crate::Result<Place>> {
        let mut hits: Vec<(String, u64)> = Vec::new();
        if only.is_none() {
            let bias = self.main_bias();
            demangled_hits(&self.main, bias, want, "", &mut hits);
        }
        for idx in 0..self.list.len() {
            if idx == self.main_idx || only.is_some_and(|o| !self.short(idx).starts_with(o)) {
                continue;
            }
            self.ensure(idx);
            let bias = self.bias(idx);
            let short = self.short(idx);
            if let Some(img) = self.image(idx) {
                demangled_hits(img, bias, want, &short, &mut hits);
            }
        }
        hits.sort_by_key(|h| h.1);
        hits.dedup_by_key(|h| h.1);
        match hits.len() {
            0 => None,
            1 => Some(Ok(Place::Code(hits[0].1))),
            n => {
                const SHOWN: usize = 5;
                let mut l: Vec<String> = hits.iter().take(SHOWN).map(|(s, a)| format!("{s} ({a:#x})")).collect();
                if n > SHOWN {
                    l.push(format!("{} more", n - SHOWN));
                }
                Some(Err(crate::Error::Fail(format!(
                    "{want}: {n} functions have that name: {}; break at one by its address",
                    l.join(", ")
                ))))
            }
        }
    }
}
