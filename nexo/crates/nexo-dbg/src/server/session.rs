//! Opening a session on a target and the reports that start and end it.

use super::*;

/// The session, how the program died (a core file), and a fact about its debug info for the first answer.
pub(super) type Made = (Session, Option<crate::corefile::Death>, Option<String>);

pub(super) fn make_session(kind: &Kind) -> Result<Made> {
    if let Kind::Core { file, exe } = kind {
        if crate::minidump::is_minidump(file) {
            let mut dump = crate::minidump::Minidump::open(file)?;
            let death = dump.death();
            let Some(path) = exe.clone().or_else(|| dump.exe()) else {
                return fail("the minidump does not name its program: give it with `--exe <path>`");
            };
            dump.exe_first();
            let img = Image::open(&path)
                .map_err(|e| Error::Fail(format!("cannot read {} as a program: {e}", path.display())))?;
            return Ok((Session::new(Box::new(dump), img), death, None));
        }
        let core = crate::corefile::Core::open(file)?;
        let death = core.death();
        let Some(path) = exe.clone().or_else(|| core.exe()) else {
            return fail("the core file does not name its program: give it with `--exe <path>`");
        };
        let img =
            Image::open(&path).map_err(|e| Error::Fail(format!("cannot read {} as a program: {e}", path.display())))?;
        return Ok((Session::new(Box::new(core), img), death, None));
    }
    if let Kind::Remote { addr, exe } = kind {
        let mut r = crate::remote::Remote::connect(addr)?;
        let path = match exe {
            Some(p) => p.clone(),
            None => {
                let p = PathBuf::from(r.exe_path());
                if !p.is_file() {
                    return fail(format!(
                        "the stub runs {:?} and that file is not here: give the local copy with `--exe <path>`",
                        r.exe_path()
                    ));
                }
                p
            }
        };
        let img =
            Image::open(&path).map_err(|e| Error::Fail(format!("cannot read {} as a program: {e}", path.display())))?;
        r.locate(img.entry, img.image_base);
        return Ok((Session::new(Box::new(r), img), None, None));
    }
    let t = match kind {
        Kind::Run { .. } | Kind::RunWith { .. } => {
            let Some((exe, args, opts)) = kind.program() else { return fail("unreachable") };
            if !exe.is_file() {
                return fail(format!("{} is not a file", exe.display()));
            }
            if let Some(why) = platform::foreign_program(exe) {
                return fail(why);
            }
            if let Some(dir) = &opts.cwd {
                if !dir.is_dir() {
                    return fail(format!("the working folder {} is not a folder", dir.display()));
                }
            }
            platform::launch(&opts.launch(exe, args))?
        }
        Kind::Attach(pid) => platform::attach(*pid)?,
        Kind::Core { .. } | Kind::Remote { .. } => return fail("unreachable"),
    };
    let mut t = t;
    let mods = t.modules().unwrap_or_default();
    let path = match kind {
        Kind::Run { exe, .. } | Kind::RunWith { exe, .. } => exe.clone(),
        _ => PathBuf::from(mods.first().map(|m| m.path.clone()).unwrap_or_default()),
    };
    let mut img = match Image::open_arch(&path, platform::NATIVE_SLICE) {
        Ok(i) => i,
        Err(e) => {
            let _ = t.kill();
            return fail(format!("cannot read {} as a program: {e}", path.display()));
        }
    };
    // a macOS debug map gathered by dsymutil, or the separate debug file an ELF program was stripped of
    let debug = platform::gather_dwarf(&mut img).or_else(|| img.debug_info_line());
    Ok((Session::new(t, img), None, debug))
}

/// Start the program and take it to its first stop. The caller owns the result and must stay on this thread.
pub fn open(kind: &Kind) -> Result<(Session, Output)> {
    let (mut sess, death, debug) = make_session(kind)?;
    let mut first = match kind {
        Kind::Run { .. } | Kind::RunWith { .. } => run_to_entry(&mut sess, kind.program().and_then(|p| p.2.fact())),
        Kind::Attach(pid) => attach_report(&mut sess, *pid),
        Kind::Core { file, .. } => core_report(&mut sess, file, death),
        Kind::Remote { addr, .. } => remote_report(&mut sess, addr),
    };
    if let Some(text) = debug {
        first.rows.insert(first.rows.len().min(1), Row { key: 0, text, json: None });
    }
    // what earlier sessions kept for this binary comes with the first answer
    let known = nexo_bin::names_brief(sess.mods.main_image(), 8);
    if !known.is_empty() {
        let key = first.rows.len() as u64;
        first.rows.push(nexo_bin::Row {
            key,
            text: "known about this binary (kept by earlier sessions; `name` and `note` add):".into(),
            json: None,
        });
        for (i, k) in known.into_iter().enumerate() {
            first.rows.push(nexo_bin::Row { key: key + 1 + i as u64, text: format!("  {k}"), json: None });
        }
    }
    Ok((sess, first))
}

pub(super) fn run_to_entry(s: &mut Session, launch: Option<String>) -> Output {
    let Some(entry) = s.t.entry() else {
        return rows("stop", vec!["started; the entry point is unknown".into()], json!({}));
    };
    let run = crate::engine::Run {
        step: None,
        temp: Some(crate::engine::Temp { addr: entry, min_sp: 0, kind: crate::engine::TempKind::Entry }),
    };
    match s.go(run, Duration::from_secs(20)) {
        Ok(o) => {
            let mut o = o;
            let pid = s.t.pid();
            o.rows.insert(0, Row { key: 0, text: format!("started pid {pid}"), json: None });
            if let Some(note) = s.t.note() {
                o.rows.insert(1, Row { key: 0, text: note, json: None });
            }
            if let Some(text) = launch {
                o.rows.insert(1, Row { key: 0, text, json: None });
            }
            for (i, r) in o.rows.iter_mut().enumerate() {
                r.key = i as u64;
            }
            o
        }
        Err(e) => rows("stop", vec![format!("started, but cannot run to the entry: {e}")], json!({})),
    }
}

pub(super) fn core_report(s: &mut Session, file: &Path, death: Option<crate::corefile::Death>) -> Output {
    let tid = s.t.threads().first().copied().unwrap_or(0);
    let why = match death {
        Some(d) => crate::engine::Why::Signal(crate::Fault {
            number: d.signal,
            code: d.code,
            addr: d.addr,
            touch: d.touch,
            first_chance: false,
        }),
        None => crate::engine::Why::Interrupt,
    };
    let mut o = s.stopped(tid, why);
    let n = s.t.threads().len();
    let text = format!(
        "core file {}: the program died here ({n} thread{}); nothing can run",
        file.display(),
        if n == 1 { "" } else { "s" }
    );
    o.rows.insert(0, Row { key: 0, text, json: None });
    for (i, r) in o.rows.iter_mut().enumerate() {
        r.key = i as u64;
    }
    o
}

pub(super) fn remote_report(s: &mut Session, addr: &str) -> Output {
    let tid = s.t.threads().first().copied().unwrap_or(0);
    let mut o = s.stopped(tid, crate::engine::Why::Interrupt);
    o.rows.insert(
        0,
        Row { key: 0, text: format!("connected to the stub at {addr}; the program is stopped"), json: None },
    );
    for (i, r) in o.rows.iter_mut().enumerate() {
        r.key = i as u64;
    }
    o
}

pub(super) fn attach_report(s: &mut Session, pid: u32) -> Output {
    let tid = s.t.threads().first().copied().unwrap_or(pid);
    let mut o = s.stopped(tid, crate::engine::Why::Interrupt);
    o.rows.insert(0, Row { key: 0, text: format!("attached to pid {pid}; the program is stopped"), json: None });
    for (i, r) in o.rows.iter_mut().enumerate() {
        r.key = i as u64;
    }
    o
}

pub(super) fn teardown(s: &mut Session) {
    match s.state {
        State::Exited => {}
        State::Running => {
            let _ = s.t.interrupt();
            let _ = s.t.wait(Duration::from_secs(2));
            s.uninsert_all();
            end_target(s);
        }
        State::Stopped => {
            s.uninsert_all();
            end_target(s);
        }
    }
}

pub(super) fn end_target(s: &mut Session) {
    if s.t.launched() {
        let _ = s.t.kill();
    } else {
        let _ = s.t.detach();
    }
}
