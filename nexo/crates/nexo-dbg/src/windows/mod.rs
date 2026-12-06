//! The Windows x86-64 backend: the Win32 Debug API (`CreateProcessW` with `DEBUG_ONLY_THIS_PROCESS`,
//! `WaitForDebugEvent`, `ContinueDebugEvent`, thread contexts, `ReadProcessMemory`). It never hides itself
//! from the program: `IsDebuggerPresent` answers true and the program's own checks are left alone.
//!
//! Tested through wine (tests/dbg_windows.rs) and by CI on windows-latest.

mod target;
#[cfg(test)]
mod tests;

use std::collections::BTreeMap;
use std::ffi::c_void;
use std::os::windows::ffi::OsStrExt;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use windows_sys::Win32::Foundation::{
    CloseHandle, GetLastError, SetHandleInformation, DBG_CONTINUE, DBG_EXCEPTION_NOT_HANDLED, ERROR_SEM_TIMEOUT,
    HANDLE, HANDLE_FLAG_INHERIT, INVALID_HANDLE_VALUE, NTSTATUS, WAIT_TIMEOUT,
};
use windows_sys::Win32::Security::SECURITY_ATTRIBUTES;
use windows_sys::Win32::Storage::FileSystem::{GetFinalPathNameByHandleW, ReadFile, WriteFile};
use windows_sys::Win32::System::Diagnostics::Debug::*;
use windows_sys::Win32::System::Memory::{
    VirtualProtectEx, VirtualQueryEx, MEMORY_BASIC_INFORMATION, MEM_COMMIT, MEM_IMAGE, PAGE_EXECUTE, PAGE_EXECUTE_READ,
    PAGE_EXECUTE_READWRITE, PAGE_NOACCESS, PAGE_PROTECTION_FLAGS, PAGE_READONLY, PAGE_READWRITE,
};
use windows_sys::Win32::System::Pipes::CreatePipe;
use windows_sys::Win32::System::Threading::*;

use crate::platform::{Access, Event, Fault, HwSlot, Launch, Map, Module, Os, Resume, Stop, Target, Tid, Touch};
use crate::regs::Regs;
use crate::{fail, Result};

const EXC_BREAKPOINT: u32 = 0x8000_0003;
const EXC_SINGLE_STEP: u32 = 0x8000_0004;
const EXC_ACCESS_VIOLATION: u32 = 0xC000_0005;
const TF: u64 = 0x100;
const KEEP_OUTPUT: usize = 1 << 20;

#[repr(C, align(16))]
struct Ctx(CONTEXT);

fn ctx(flags: u32) -> Ctx {
    // SAFETY: CONTEXT is plain data; all zero is a valid value.
    let mut c: Ctx = unsafe { std::mem::zeroed() };
    c.0.ContextFlags = flags;
    c
}

const CTX_REGS: u32 = CONTEXT_CONTROL_AMD64 | CONTEXT_INTEGER_AMD64 | CONTEXT_SEGMENTS_AMD64;
const CTX_DEBUG: u32 = CONTEXT_DEBUG_REGISTERS_AMD64;

/// A handle that may be moved to the thread reading a pipe.
struct Sendable(usize);

pub struct Windows {
    pid: u32,
    process: HANDLE,
    launched: bool,
    threads: BTreeMap<Tid, HANDLE>,
    modules: Vec<Module>,
    entry: Option<u64>,
    watch: [Option<HwSlot>; 4],
    /// The event the program is stopped at: it is answered when the program goes on.
    pending: Option<(u32, u32, NTSTATUS)>,
    /// Threads held back while one steps.
    held: Vec<HANDLE>,
    stepping: Option<Tid>,
    seen_first_break: bool,
    /// Report each DLL load and unload as a stop (`Target::stop_at_loads`).
    stop_loads: bool,
    interrupting: bool,
    exited: bool,
    /// The code the program ended with, once its exit event has been seen.
    exit_code: Option<i32>,
    stdin: Option<HANDLE>,
    out: Arc<Mutex<Vec<u8>>>,
    /// Set by the reader of the output pipe when it has seen the end.
    out_done: Arc<AtomicBool>,
}

/// Whether `WaitForDebugEvent` failing with this error just means "no event yet". Windows reports a timeout of
/// the wait as ERROR_SEM_TIMEOUT (121); wine reports WAIT_TIMEOUT (258). Both are "still running", never an error.
fn is_timeout(err: u32) -> bool {
    err == ERROR_SEM_TIMEOUT || err == WAIT_TIMEOUT
}

fn wide(s: &std::ffi::OsStr) -> Vec<u16> {
    s.encode_wide().chain(std::iter::once(0)).collect()
}

fn quote(a: &str) -> String {
    if !a.is_empty() && !a.contains([' ', '\t', '"']) {
        return a.to_string();
    }
    let mut out = String::from("\"");
    let mut slashes = 0;
    for c in a.chars() {
        match c {
            '\\' => slashes += 1,
            '"' => {
                out.push_str(&"\\".repeat(slashes * 2 + 1));
                out.push('"');
                slashes = 0;
            }
            _ => {
                out.push_str(&"\\".repeat(slashes));
                out.push(c);
                slashes = 0;
            }
        }
    }
    out.push_str(&"\\".repeat(slashes * 2));
    out.push('"');
    out
}

fn last_error(what: &str) -> crate::Error {
    // SAFETY: reads the calling thread's last error.
    crate::Error::Fail(format!("{what} failed (Windows error {})", unsafe { GetLastError() }))
}

impl Windows {
    pub fn launch(l: &Launch) -> Result<Windows> {
        // a 32-bit program would run under WOW64, whose threads this debugger does not read: refused before it starts
        if let Some(why) = crate::platform::foreign_program(&l.exe) {
            return fail(why);
        }
        // standard input and output as pipes
        let sa = SECURITY_ATTRIBUTES {
            nLength: std::mem::size_of::<SECURITY_ATTRIBUTES>() as u32,
            lpSecurityDescriptor: std::ptr::null_mut(),
            bInheritHandle: 1,
        };
        let (mut in_r, mut in_w, mut out_r, mut out_w): (HANDLE, HANDLE, HANDLE, HANDLE) =
            (std::ptr::null_mut(), std::ptr::null_mut(), std::ptr::null_mut(), std::ptr::null_mut());
        // SAFETY: plain Win32 calls with valid out-pointers; handles are closed below.
        unsafe {
            if CreatePipe(&mut in_r, &mut in_w, &sa, 0) == 0 || CreatePipe(&mut out_r, &mut out_w, &sa, 0) == 0 {
                return Err(last_error("CreatePipe"));
            }
            SetHandleInformation(in_w, HANDLE_FLAG_INHERIT, 0);
            SetHandleInformation(out_r, HANDLE_FLAG_INHERIT, 0);
        }
        // The image is named by `lpApplicationName` when `argv[0]` is changed: the first word of the command line is
        // then only what the program reads as its own name.
        let mut cmd = quote(&l.argv0.clone().unwrap_or_else(|| l.exe.display().to_string()));
        let app = l.argv0.as_ref().map(|_| wide(l.exe.as_os_str()));
        for a in &l.args {
            cmd.push(' ');
            cmd.push_str(&quote(a));
        }
        let mut cmdw: Vec<u16> = cmd.encode_utf16().chain(std::iter::once(0)).collect();
        let mut env: Vec<u16> = Vec::new();
        let same = |a: &str, b: &str| a.eq_ignore_ascii_case(b);
        let inherited = std::env::vars()
            .filter(|(k, _)| !l.env.iter().any(|(n, _)| same(n, k)) && !l.unset.iter().any(|n| same(n, k)));
        for (k, v) in l.env.iter().cloned().chain(inherited) {
            env.extend(format!("{k}={v}").encode_utf16());
            env.push(0);
        }
        env.push(0);
        let cwd = l.cwd.as_ref().map(|d| wide(d.as_os_str()));
        // SAFETY: zeroed STARTUPINFOW / PROCESS_INFORMATION are valid before the call fills them.
        let (mut si, mut pi): (STARTUPINFOW, PROCESS_INFORMATION) = unsafe { std::mem::zeroed() };
        si.cb = std::mem::size_of::<STARTUPINFOW>() as u32;
        si.dwFlags = STARTF_USESTDHANDLES;
        si.hStdInput = in_r;
        si.hStdOutput = out_w;
        si.hStdError = out_w;
        // SAFETY: every pointer is valid for the call; the buffers outlive it.
        let ok = unsafe {
            CreateProcessW(
                app.as_ref().map_or(std::ptr::null(), |a| a.as_ptr()),
                cmdw.as_mut_ptr(),
                std::ptr::null(),
                std::ptr::null(),
                1,
                DEBUG_ONLY_THIS_PROCESS | CREATE_UNICODE_ENVIRONMENT,
                env.as_ptr() as *const c_void,
                cwd.as_ref().map_or(std::ptr::null(), |c| c.as_ptr()),
                &si,
                &mut pi,
            )
        };
        // SAFETY: the child holds its own copies of these ends.
        unsafe {
            CloseHandle(in_r);
            CloseHandle(out_w);
        }
        if ok == 0 {
            let e = last_error(&format!("starting {}", l.exe.display()));
            // SAFETY: closing handles made above.
            unsafe {
                CloseHandle(in_w);
                CloseHandle(out_r);
            }
            return Err(e);
        }
        // SAFETY: the process is ours; it dies with this debugger.
        unsafe {
            DebugSetProcessKillOnExit(1);
            CloseHandle(pi.hThread);
        }
        let out = Arc::new(Mutex::new(Vec::new()));
        let (sink, h) = (out.clone(), Sendable(out_r as usize));
        let done = Arc::new(AtomicBool::new(false));
        let flag = done.clone();
        std::thread::spawn(move || {
            let h = h.0 as HANDLE;
            let mut buf = [0u8; 4096];
            loop {
                let mut n = 0u32;
                // SAFETY: reading into a local buffer from a pipe handle this thread owns.
                let ok = unsafe { ReadFile(h, buf.as_mut_ptr(), buf.len() as u32, &mut n, std::ptr::null_mut()) };
                if ok == 0 || n == 0 {
                    break;
                }
                let mut o = sink.lock().unwrap_or_else(|e| e.into_inner());
                o.extend_from_slice(&buf[..n as usize]);
                if o.len() > KEEP_OUTPUT {
                    let cut = o.len() - KEEP_OUTPUT;
                    o.drain(..cut);
                }
            }
            // SAFETY: the pipe's read end is closed once.
            unsafe { CloseHandle(h) };
            flag.store(true, Ordering::SeqCst);
        });
        let mut w = Windows::blank(pi.dwProcessId, pi.hProcess, true, out);
        w.out_done = done;
        w.stdin = Some(in_w);
        w.until_created()?;
        Ok(w)
    }

    pub fn attach(pid: u32) -> Result<Windows> {
        // SAFETY: opening a process by id with the rights the debugger needs.
        let process = unsafe {
            OpenProcess(
                PROCESS_VM_READ
                    | PROCESS_VM_WRITE
                    | PROCESS_VM_OPERATION
                    | PROCESS_QUERY_INFORMATION
                    | PROCESS_SUSPEND_RESUME
                    | PROCESS_TERMINATE,
                0,
                pid,
            )
        };
        if process.is_null() {
            return Err(last_error(&format!("opening process {pid} (is it yours?)")));
        }
        let mut wow64 = 0;
        // SAFETY: a process handle opened above with query rights, and a local to write into.
        if unsafe { IsWow64Process(process, &mut wow64) } != 0 && wow64 != 0 {
            // SAFETY: the handle opened above, closed once.
            unsafe { CloseHandle(process) };
            return fail(format!(
                "process {pid} is a 32-bit program running under WOW64; this debugger reads and sets the registers of \
                 64-bit Windows threads only, so it does not attach"
            ));
        }
        // SAFETY: attaches as a debugger; the program is let go, not killed, at the end.
        unsafe {
            if DebugActiveProcess(pid) == 0 {
                let e = last_error(&format!("attaching to {pid}"));
                CloseHandle(process);
                return Err(e);
            }
            DebugSetProcessKillOnExit(0);
        }
        let mut w = Windows::blank(pid, process, false, Arc::new(Mutex::new(Vec::new())));
        w.until_created()?;
        Ok(w)
    }

    fn blank(pid: u32, process: HANDLE, launched: bool, out: Arc<Mutex<Vec<u8>>>) -> Windows {
        Windows {
            pid,
            process,
            launched,
            threads: BTreeMap::new(),
            modules: Vec::new(),
            entry: None,
            watch: [None; 4],
            pending: None,
            held: Vec::new(),
            stepping: None,
            seen_first_break: false,
            stop_loads: false,
            interrupting: false,
            exited: false,
            exit_code: None,
            stdin: None,
            out,
            out_done: Arc::new(AtomicBool::new(true)),
        }
    }

    /// Wait for the program's creation event (and, when attached, the break the system makes), leaving it stopped.
    fn until_created(&mut self) -> Result<()> {
        let mut ev = DEBUG_EVENT::default();
        let until = Instant::now() + Duration::from_secs(10);
        let mut created = false;
        while Instant::now() < until {
            // SAFETY: ev is a valid out-structure.
            if unsafe { WaitForDebugEvent(&mut ev, 200) } == 0 {
                // SAFETY: reads the last error of this thread.
                let e = unsafe { GetLastError() };
                if is_timeout(e) {
                    continue;
                }
                return Err(last_error("WaitForDebugEvent"));
            }
            self.book(&ev);
            if ev.dwDebugEventCode == CREATE_PROCESS_DEBUG_EVENT {
                created = true;
                if self.launched {
                    self.pending = Some((ev.dwProcessId, ev.dwThreadId, DBG_CONTINUE));
                    return Ok(());
                }
            }
            if created && ev.dwDebugEventCode == EXCEPTION_DEBUG_EVENT {
                // attached: the system's break is the stop; it is answered when the program goes on
                self.seen_first_break = true;
                self.pending = Some((ev.dwProcessId, ev.dwThreadId, DBG_CONTINUE));
                return Ok(());
            }
            // SAFETY: answering the event just received.
            unsafe { ContinueDebugEvent(ev.dwProcessId, ev.dwThreadId, DBG_CONTINUE) };
        }
        fail("the program did not report in 10 seconds")
    }

    /// Keep the lists of threads and files up to date for an event.
    fn book(&mut self, ev: &DEBUG_EVENT) {
        // SAFETY: the union member read matches the event code.
        unsafe {
            match ev.dwDebugEventCode {
                CREATE_PROCESS_DEBUG_EVENT => {
                    let i = ev.u.CreateProcessInfo;
                    self.threads.insert(ev.dwThreadId, i.hThread);
                    self.modules.insert(0, Module { path: handle_path(i.hFile), base: i.lpBaseOfImage as u64 });
                    self.entry = i.lpStartAddress.map(|f| f as usize as u64);
                    if !i.hFile.is_null() {
                        CloseHandle(i.hFile);
                    }
                }
                CREATE_THREAD_DEBUG_EVENT => {
                    let h = ev.u.CreateThread.hThread;
                    self.threads.insert(ev.dwThreadId, h);
                    let w = self.watch;
                    let _ = self.put_watch(h, &w);
                }
                EXIT_THREAD_DEBUG_EVENT => {
                    self.threads.remove(&ev.dwThreadId);
                }
                LOAD_DLL_DEBUG_EVENT => {
                    let i = ev.u.LoadDll;
                    self.modules.push(Module { path: handle_path(i.hFile), base: i.lpBaseOfDll as u64 });
                    if !i.hFile.is_null() {
                        CloseHandle(i.hFile);
                    }
                }
                UNLOAD_DLL_DEBUG_EVENT => {
                    let b = ev.u.UnloadDll.lpBaseOfDll as u64;
                    self.modules.retain(|m| m.base != b);
                }
                _ => {}
            }
        }
    }

    fn thread(&self, tid: Tid) -> Result<HANDLE> {
        match self.threads.get(&tid) {
            Some(h) => Ok(*h),
            None => fail(format!("no thread {tid}")),
        }
    }

    fn put_watch(&self, h: HANDLE, slots: &[Option<HwSlot>; 4]) -> Result<()> {
        let mut c = ctx(CTX_DEBUG);
        // SAFETY: c is aligned and sized for CONTEXT; h is a thread of the program, stopped.
        unsafe {
            if GetThreadContext(h, &mut c.0) == 0 {
                return Err(last_error("GetThreadContext"));
            }
        }
        let mut dr7 = 0u64;
        let mut addrs = [0u64; 4];
        for (i, s) in slots.iter().enumerate() {
            let Some(s) = s else { continue };
            addrs[i] = s.addr;
            let rw = match s.access {
                Access::Exec => 0,
                Access::Write => 1,
                Access::ReadWrite => 3,
            };
            let len = match s.len {
                1 => 0,
                2 => 1,
                8 => 2,
                _ => 3,
            };
            dr7 |= 1 << (2 * i);
            dr7 |= (rw | (len << 2)) << (16 + 4 * i);
        }
        c.0.Dr0 = addrs[0];
        c.0.Dr1 = addrs[1];
        c.0.Dr2 = addrs[2];
        c.0.Dr3 = addrs[3];
        c.0.Dr6 = 0;
        c.0.Dr7 = dr7;
        // SAFETY: as above.
        if unsafe { SetThreadContext(h, &c.0) } == 0 {
            return Err(last_error("SetThreadContext"));
        }
        Ok(())
    }

    fn release_held(&mut self) {
        for h in self.held.drain(..) {
            // SAFETY: threads suspended by `resume` for a single step.
            unsafe { ResumeThread(h) };
        }
        self.stepping = None;
    }

    fn stop_of(&mut self, ev: &DEBUG_EVENT) -> Option<Event> {
        // SAFETY: the member read matches the event code.
        let (code, rec, first) = unsafe {
            let e = ev.u.Exception;
            (e.ExceptionRecord.ExceptionCode as u32, e.ExceptionRecord, e.dwFirstChance != 0)
        };
        let tid = ev.dwThreadId;
        self.pending = Some((ev.dwProcessId, tid, DBG_CONTINUE));
        match code {
            EXC_BREAKPOINT => {
                if !self.seen_first_break {
                    // the loader's own break, before the program's first instruction
                    self.seen_first_break = true;
                    return None;
                }
                if std::mem::take(&mut self.interrupting) {
                    return Some(Event::Stopped { tid, stop: Stop::Interrupt });
                }
                Some(Event::Stopped { tid, stop: Stop::Breakpoint })
            }
            EXC_SINGLE_STEP => {
                if self.stepping == Some(tid) {
                    return Some(Event::Stopped { tid, stop: Stop::Step });
                }
                let h = self.threads.get(&tid).copied()?;
                let mut c = ctx(CTX_DEBUG);
                // SAFETY: as in put_watch.
                let bits = if unsafe { GetThreadContext(h, &mut c.0) } != 0 { (c.0.Dr6 & 0xf) as u8 } else { 0 };
                Some(Event::Stopped { tid, stop: if bits != 0 { Stop::Watch(bits) } else { Stop::Step } })
            }
            _ => {
                self.pending = Some((ev.dwProcessId, tid, DBG_EXCEPTION_NOT_HANDLED));
                let is_av = code == EXC_ACCESS_VIOLATION && rec.NumberParameters >= 2;
                let touch = is_av.then(|| match rec.ExceptionInformation[0] {
                    0 => Touch::Read,
                    1 => Touch::Write,
                    _ => Touch::Exec,
                });
                let addr = if is_av { Some(rec.ExceptionInformation[1] as u64) } else { None };
                Some(Event::Stopped {
                    tid,
                    stop: Stop::Fault(Fault { number: code, code: 0, addr, touch, first_chance: first }),
                })
            }
        }
    }
}

fn handle_path(h: HANDLE) -> String {
    if h.is_null() || h == INVALID_HANDLE_VALUE {
        return String::new();
    }
    let mut buf = [0u16; 1024];
    // SAFETY: buf is valid for its length; h is a file handle from a debug event.
    let n = unsafe { GetFinalPathNameByHandleW(h, buf.as_mut_ptr(), buf.len() as u32, 0) } as usize;
    let s = String::from_utf16_lossy(&buf[..n.min(buf.len())]);
    s.strip_prefix(r"\\?\").unwrap_or(&s).to_string()
}
