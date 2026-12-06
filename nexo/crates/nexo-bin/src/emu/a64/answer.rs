//! The answer of an AArch64 run: where it stopped, the registers and the trace.

use super::*;

pub(super) fn report(img: &Image, spec: &EmuSpec, m: &Machine, c: &Arm, d: &Done) -> Output {
    let at = |a: u64| match img.label(a) {
        Some(l) => format!("{a:#x} {l}"),
        None => format!("{a:#x}"),
    };
    let pc = c.pc;
    let cur = || {
        let mut buf = [0u8; 15];
        match m.mem.fetch(pc, &mut buf) {
            Ok(n) if n >= 4 => {
                format!("`{}`", decode(u32::from_le_bytes([buf[0], buf[1], buf[2], buf[3]]), pc).text())
            }
            _ => "(no code there)".to_string(),
        }
    };
    let words = || {
        let mut w = vec![shell_word(&spec.target)];
        w.extend(spec.args.iter().map(|a| shell_word(a)));
        w.join(" ")
    };
    let rerun = |extra: &str| format!("{} {extra}", crate::ops::command(img, "emu", &words()));
    let steps = d.steps;
    let stop_text = match &d.stop {
        Stop::Returned => "returned to the caller".to_string(),
        Stop::Reached(a) => format!("reached --to {}", at(*a)),
        Stop::Steps => format!(
            "step cap ({steps} steps) at {}: a loop that does not end, or a long one (raise it: {})",
            at(pc),
            rerun(&format!("--steps {}", (spec.steps.saturating_mul(10)).min(MAX_STEPS)))
        ),
        Stop::Time => format!("time cap ({} s) at {} after {steps} steps", spec.secs, at(pc)),
        Stop::UnknownImport { name, site } => format!(
            "call to import `{name}` (no stub) from {}; give it a return value: {}",
            at(*site),
            rerun(&format!("--stub {name}=0"))
        ),
        Stop::Unsupported(t) => {
            format!("unsupported on arm64: {t} at {} (stopped before it; nothing was skipped)", at(pc))
        }
        Stop::Undecodable => {
            format!("a word that does not decode as an instruction at {}: {}", at(pc), cur())
        }
        Stop::Fault(f) => fault_text(m, f, &at(pc), &cur()),
        Stop::Trap(t) => format!("{t} at {}: the program traps here", at(pc)),
        Stop::Break(a) => format!("reached --break {}", at(*a)),
        Stop::Syscall(n) => format!(
            "system call {n} ({}) at {}: emu does not emulate it (it does read, write, exit, exit_group, brk, mmap, munmap, mprotect, getpid, gettid, clock_gettime, gettimeofday, getrandom)",
            sys::name_of_a64(*n),
            at(pc)
        ),
        Stop::Exit(code) => format!("the program called exit({code})"),
        Stop::Abort(why) => why.clone(),
        Stop::LibFault { call, fault } => format!(
            "{call}: {} {:#x} ({}), {}",
            fault.access.word(),
            fault.addr,
            m.place(fault.addr),
            if fault.mapped { "not allowed there" } else { "nothing mapped there" }
        ),
        other => format!("stopped: {}", other.kind()),
    };
    let mut rows = Rows(Vec::new());
    rows.push(format!(
        "emu {} from {}  arch arm64  abi aapcs64  {steps} steps  {:.1} ms",
        img.path.display(),
        at(d.start),
        d.t0.elapsed().as_secs_f64() * 1000.0
    ));
    if !d.args.is_empty() {
        rows.push(format!("in        {}", d.args.join("  ")));
    }
    rows.push(format!("stop      {stop_text}"));
    let returned = d.stop == Stop::Returned;
    let x0 = c.x[0];
    if returned {
        let w0 = x0 & 0xffff_ffff;
        let signed = w0 as u32 as i32;
        let w = if signed < 0 { format!("{w0:#x} (as int {signed})") } else { num(w0) };
        rows.push(format!("return    x0={} w0={w}", num(x0)));
    } else {
        rows.push(format!("at        {} {}", at(pc), cur()));
    }
    let now = c.regs();
    let changed: Vec<String> = (0..31)
        .filter(|&r| now[r] != d.initial[r] || !returned)
        .filter(|&r| now[r] != 0 || d.initial[r] != 0)
        .map(|r| format!("x{r}={:#x}", now[r]))
        .collect();
    if !changed.is_empty() {
        let head = if returned { "regs out " } else { "regs     " };
        rows.push(format!("{head} {}", changed.join(" ")));
    }
    if matches!(d.stop, Stop::Break(_)) {
        let names: Vec<&str> =
            [(c.n, "N"), (c.z, "Z"), (c.c, "C"), (c.v, "V")].iter().filter(|(set, _)| *set).map(|(_, n)| *n).collect();
        rows.push(format!(
            "flags     nzcv={:#x} {}",
            c.nzcv(),
            if names.is_empty() { "(none set)".to_string() } else { names.join(" ") }
        ));
        rows.push(format!("stack top sp={:#x} (8 qwords)", c.sp));
        for k in 0..8u64 {
            match m.mem.read_u(c.sp.wrapping_add(8 * k), 8) {
                Ok(v) => rows.push(format!("  sp+{:#04x}  {v:#018x}", 8 * k)),
                Err(_) => {
                    rows.push(format!("  sp+{:#04x}  (not mapped)", 8 * k));
                    break;
                }
            }
        }
    }
    body_rows(img, spec, m, &mut rows);
    if !d.trace.is_empty() {
        rows.push(format!("trace     last {} of {steps} steps", d.trace.len()));
        for (ins, ch) in &d.trace {
            let mut line = format!("  {}  {}", at(ins.pc), ins.text());
            if !ch.is_empty() {
                let regs: Vec<String> = ch.iter().map(|(r, v)| format!("{}={v:#x}", reg_name(*r))).collect();
                line.push_str(&format!("  -> {}", regs.join(" ")));
            }
            rows.push(line);
        }
    }
    let exit_code = match d.stop {
        Stop::Exit(code) => Some(code),
        _ => None,
    };
    let mut regs = serde_json::Map::new();
    for (r, v) in now.iter().enumerate() {
        regs.insert(reg_name(r), json!(v));
    }
    let meta = json!({
        "file": img.path.display().to_string(),
        "arch": "arm64",
        "start": d.start,
        "abi": "aapcs64",
        "steps": steps,
        "stop": {"kind": d.stop.kind(), "text": stop_text, "pc": pc, "place": img.label(pc)},
        "return": returned.then_some(x0),
        "exit": exit_code,
        "nzcv": c.nzcv(),
        "calls_total": m.calls_total,
        "calls_not_listed": m.unlogged,
        "hooks_total": m.hooks.total,
        "hooks": m.hooks.log.iter().map(|h| json!({"addr": h.addr, "lines": h.lines})).collect::<Vec<_>>(),
        "regs": regs,
        "stdout": String::from_utf8_lossy(&m.stdout),
        "stderr": String::from_utf8_lossy(&m.stderr),
        "calls": m.calls.iter().map(|k| json!({"site": k.site, "call": k.text})).collect::<Vec<_>>(),
    });
    let rows = rows.0;
    Output { op: "emu", meta, rows, tail: 0, command: crate::ops::command(img, "emu", &words()) }
}
