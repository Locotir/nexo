//! The `Target` interface over the Win32 Debug API, and the cleanup when the session ends.

use super::*;

impl Target for Windows {
    fn os(&self) -> Os {
        Os::Windows
    }

    fn pid(&self) -> u32 {
        self.pid
    }

    fn launched(&self) -> bool {
        self.launched
    }

    fn threads(&self) -> Vec<Tid> {
        self.threads.keys().copied().collect()
    }

    fn regs(&mut self, tid: Tid) -> Result<Regs> {
        let h = self.thread(tid)?;
        let mut c = ctx(CTX_REGS);
        // SAFETY: c is aligned and sized for CONTEXT; the thread is stopped.
        if unsafe { GetThreadContext(h, &mut c.0) } == 0 {
            return Err(last_error("GetThreadContext"));
        }
        let x = &c.0;
        Ok(Regs {
            gp: [
                x.Rax, x.Rbx, x.Rcx, x.Rdx, x.Rsi, x.Rdi, x.Rbp, x.Rsp, x.R8, x.R9, x.R10, x.R11, x.R12, x.R13, x.R14,
                x.R15,
            ],
            rip: x.Rip,
            eflags: x.EFlags as u64,
            seg: [x.SegCs as u64, x.SegSs as u64, x.SegDs as u64, x.SegEs as u64, x.SegFs as u64, x.SegGs as u64],
            fs_base: 0,
            gs_base: 0,
            orig_rax: 0,
            has_bases: false,
            lost: 0,
            // a WOW64 thread is not attached to
            x32: false,
        })
    }

    fn set_regs(&mut self, tid: Tid, r: &Regs) -> Result<()> {
        let h = self.thread(tid)?;
        let mut c = ctx(CTX_REGS);
        // SAFETY: as in `regs`.
        if unsafe { GetThreadContext(h, &mut c.0) } == 0 {
            return Err(last_error("GetThreadContext"));
        }
        let x = &mut c.0;
        [
            x.Rax, x.Rbx, x.Rcx, x.Rdx, x.Rsi, x.Rdi, x.Rbp, x.Rsp, x.R8, x.R9, x.R10, x.R11, x.R12, x.R13, x.R14,
            x.R15,
        ] = r.gp;
        x.Rip = r.rip;
        x.EFlags = r.eflags as u32;
        // SAFETY: as above.
        if unsafe { SetThreadContext(h, &c.0) } == 0 {
            return Err(last_error("SetThreadContext"));
        }
        Ok(())
    }

    fn vector_state(&mut self, tid: Tid) -> Option<Vec<u8>> {
        let h = self.thread(tid).ok()?;
        let mut c = ctx(CONTEXT_FLOATING_POINT_AMD64);
        // SAFETY: as in `regs`.
        if unsafe { GetThreadContext(h, &mut c.0) } == 0 {
            return None;
        }
        // SAFETY: CONTEXT is plain data; its bytes are read while `c` lives.
        let bytes =
            unsafe { std::slice::from_raw_parts((&raw const c.0).cast::<u8>(), std::mem::size_of::<CONTEXT>()) };
        Some(bytes.to_vec())
    }

    fn set_vector_state(&mut self, tid: Tid, state: &[u8]) -> Result<()> {
        if state.len() != std::mem::size_of::<CONTEXT>() {
            return fail("the saved vector registers do not fit a CONTEXT");
        }
        let h = self.thread(tid)?;
        let mut c = ctx(0);
        // SAFETY: `state` holds exactly the bytes of a CONTEXT, copied into an aligned one.
        unsafe { std::ptr::copy_nonoverlapping(state.as_ptr(), (&raw mut c.0).cast::<u8>(), state.len()) };
        c.0.ContextFlags = CONTEXT_FLOATING_POINT_AMD64;
        // SAFETY: as in `set_regs`.
        if unsafe { SetThreadContext(h, &c.0) } == 0 {
            return Err(last_error("SetThreadContext"));
        }
        Ok(())
    }

    fn take_signal(&mut self, tid: Tid) -> u64 {
        // the exception the thread stopped on is not passed to the program when it runs again
        match &mut self.pending {
            Some((_, t, status)) if *t == tid && *status != DBG_CONTINUE => {
                std::mem::replace(status, DBG_CONTINUE) as u32 as u64
            }
            _ => 0,
        }
    }

    fn read(&mut self, addr: u64, buf: &mut [u8]) -> usize {
        let mut done = 0usize;
        while done < buf.len() {
            // never across a page edge in one call: a failed call still says how far it got
            let a = addr.wrapping_add(done as u64);
            let to_edge = (0x1000 - (a & 0xfff)) as usize;
            let want = to_edge.min(buf.len() - done);
            let mut got = 0usize;
            // SAFETY: the destination is a live slice of at least `want` bytes.
            let ok = unsafe {
                ReadProcessMemory(self.process, a as *const c_void, buf[done..].as_mut_ptr().cast(), want, &mut got)
            };
            done += got;
            if ok == 0 || got < want {
                break;
            }
        }
        done
    }

    fn write(&mut self, addr: u64, bytes: &[u8]) -> Result<()> {
        let mut put = 0usize;
        // SAFETY: the source is a live slice; the target process is stopped.
        let ok = unsafe {
            WriteProcessMemory(self.process, addr as *const c_void, bytes.as_ptr().cast(), bytes.len(), &mut put)
        };
        if ok == 0 || put != bytes.len() {
            return Err(last_error(&format!("writing {} bytes at {addr:#x}", bytes.len())));
        }
        // SAFETY: tells the processor that code may have changed.
        unsafe { FlushInstructionCache(self.process, addr as *const c_void, bytes.len()) };
        Ok(())
    }

    fn maps(&mut self) -> Result<Vec<Map>> {
        let mut out: Vec<Map> = Vec::new();
        let mut at = 0u64;
        loop {
            // SAFETY: a zeroed MEMORY_BASIC_INFORMATION is valid before the call fills it.
            let mut m: MEMORY_BASIC_INFORMATION = unsafe { std::mem::zeroed() };
            // SAFETY: m is a valid out-structure of the size given.
            let n = unsafe {
                VirtualQueryEx(
                    self.process,
                    at as *const c_void,
                    &mut m,
                    std::mem::size_of::<MEMORY_BASIC_INFORMATION>(),
                )
            };
            if n == 0 {
                break;
            }
            let (start, size) = (m.BaseAddress as u64, m.RegionSize as u64);
            if m.State == MEM_COMMIT {
                let p = m.Protect & 0xff;
                let exec = matches!(p, 0x10 | 0x20 | 0x40 | 0x80);
                let write = matches!(p, 0x04 | 0x08 | 0x40 | 0x80);
                let read = p != 0x01 && p != 0;
                let path = if m.Type == MEM_IMAGE {
                    self.modules
                        .iter()
                        .find(|x| x.base == m.AllocationBase as u64)
                        .map(|x| x.path.clone())
                        .unwrap_or_default()
                } else {
                    String::new()
                };
                out.push(Map { start, end: start + size, read, write, exec, offset: 0, path });
            }
            let next = start.saturating_add(size);
            if next <= at || next >= 0x8000_0000_0000 {
                break;
            }
            at = next;
        }
        Ok(out)
    }

    fn modules(&mut self) -> Result<Vec<Module>> {
        Ok(self.modules.clone())
    }

    fn entry(&mut self) -> Option<u64> {
        self.entry
    }

    fn set_watch(&mut self, slots: &[Option<HwSlot>; 4]) -> Result<()> {
        self.watch = *slots;
        for h in self.threads.values() {
            self.put_watch(*h, slots)?;
        }
        Ok(())
    }

    fn protect(&mut self, addr: u64, len: u64, prot: u8) -> Result<()> {
        use crate::platform::{PROT_R, PROT_W, PROT_X};
        let (r, w, x) = (prot & PROT_R != 0, prot & PROT_W != 0, prot & PROT_X != 0);
        // Windows has no write-only page: a write bit carries the read bit with it, as on x86 itself
        let want: PAGE_PROTECTION_FLAGS = match (r || w, w, x) {
            (false, _, false) => PAGE_NOACCESS,
            (false, _, true) => PAGE_EXECUTE,
            (true, false, false) => PAGE_READONLY,
            (true, true, false) => PAGE_READWRITE,
            (true, false, true) => PAGE_EXECUTE_READ,
            (true, true, true) => PAGE_EXECUTE_READWRITE,
        };
        let mut old: PAGE_PROTECTION_FLAGS = 0;
        // SAFETY: the process handle is ours; `old` is a valid place for the old protection.
        if unsafe { VirtualProtectEx(self.process, addr as *const c_void, len as usize, want, &mut old) } == 0 {
            return Err(last_error("VirtualProtectEx"));
        }
        Ok(())
    }

    fn resume(&mut self, how: Resume) -> Result<()> {
        let Some((pid, tid, status)) = self.pending.take() else { return fail("the program is not stopped") };
        if let Resume::Step(t) = how {
            let h = self.thread(t)?;
            let mut c = ctx(CTX_REGS);
            // SAFETY: as in `regs`: set the trap flag so one instruction runs.
            unsafe {
                if GetThreadContext(h, &mut c.0) == 0 {
                    return Err(last_error("GetThreadContext"));
                }
                c.0.EFlags |= TF as u32;
                if SetThreadContext(h, &c.0) == 0 {
                    return Err(last_error("SetThreadContext"));
                }
            }
            for (&other, &oh) in &self.threads {
                if other != t {
                    // SAFETY: held for the one step, released when it ends.
                    unsafe { SuspendThread(oh) };
                    self.held.push(oh);
                }
            }
            self.stepping = Some(t);
        }
        // SAFETY: answers the event the program is stopped at.
        if unsafe { ContinueDebugEvent(pid, tid, status) } == 0 {
            return Err(last_error("ContinueDebugEvent"));
        }
        Ok(())
    }

    fn wait(&mut self, timeout: Duration) -> Result<Vec<Event>> {
        // the exit event was taken by an earlier wait: nothing is left to wait on, and what there is to say is the end
        if self.exited {
            return match self.exit_code {
                Some(code) => Ok(vec![Event::Exited { code }]),
                None => fail("the program is no longer being debugged"),
            };
        }
        let until = Instant::now() + timeout;
        loop {
            let left = until.saturating_duration_since(Instant::now());
            let ms = left.as_millis().min(u32::MAX as u128 - 1) as u32;
            let mut ev = DEBUG_EVENT::default();
            // SAFETY: ev is a valid out-structure.
            if unsafe { WaitForDebugEvent(&mut ev, ms) } == 0 {
                // SAFETY: reads the last error of this thread.
                let e = unsafe { GetLastError() };
                // a timeout is "still running"; the system may also give the wait back a tick before the time is up
                if is_timeout(e) || Instant::now() >= until {
                    return Ok(Vec::new());
                }
                return Err(last_error("WaitForDebugEvent"));
            }
            self.book(&ev);
            match ev.dwDebugEventCode {
                EXIT_PROCESS_DEBUG_EVENT => {
                    // SAFETY: the member read matches the event code.
                    let code = unsafe { ev.u.ExitProcess.dwExitCode } as i32;
                    self.exited = true;
                    self.exit_code = Some(code);
                    self.held.clear();
                    // what the program wrote last is still on its way through the pipe: give it a moment
                    let by = Instant::now() + Duration::from_millis(500);
                    while !self.out_done.load(Ordering::SeqCst) && Instant::now() < by {
                        std::thread::sleep(Duration::from_millis(5));
                    }
                    // SAFETY: the last event of the program is answered.
                    unsafe { ContinueDebugEvent(ev.dwProcessId, ev.dwThreadId, DBG_CONTINUE) };
                    return Ok(vec![Event::Exited { code }]);
                }
                EXCEPTION_DEBUG_EVENT => {
                    self.release_held();
                    if let Some(e) = self.stop_of(&ev) {
                        return Ok(vec![e]);
                    }
                    self.pending = None;
                    // SAFETY: the loader's break is answered and the program goes on.
                    unsafe { ContinueDebugEvent(ev.dwProcessId, ev.dwThreadId, DBG_CONTINUE) };
                }
                // every thread is held until the event is answered, so a breakpoint can go into the new DLL first;
                // the start-up DLLs come before the loader's first break, and a single step is left alone
                LOAD_DLL_DEBUG_EVENT | UNLOAD_DLL_DEBUG_EVENT
                    if self.stop_loads && self.seen_first_break && self.stepping.is_none() =>
                {
                    self.pending = Some((ev.dwProcessId, ev.dwThreadId, DBG_CONTINUE));
                    return Ok(vec![Event::Stopped { tid: ev.dwThreadId, stop: Stop::Load }]);
                }
                _ => {
                    // SAFETY: bookkeeping events are answered at once.
                    unsafe { ContinueDebugEvent(ev.dwProcessId, ev.dwThreadId, DBG_CONTINUE) };
                }
            }
        }
    }

    fn stop_at_loads(&mut self, on: bool) -> bool {
        self.stop_loads = on;
        true
    }

    fn interrupt(&mut self) -> Result<()> {
        self.interrupting = true;
        // SAFETY: makes the system start a thread in the program that breaks into the debugger.
        if unsafe { DebugBreakProcess(self.process) } == 0 {
            self.interrupting = false;
            return Err(last_error("DebugBreakProcess"));
        }
        Ok(())
    }

    fn stdin(&mut self, bytes: Option<&[u8]>) -> Result<usize> {
        let Some(b) = bytes else {
            if let Some(h) = self.stdin.take() {
                // SAFETY: closing the write end once tells the program its input is over.
                unsafe { CloseHandle(h) };
            }
            return Ok(0);
        };
        let Some(h) = self.stdin else { return fail("standard input is closed") };
        let mut n = 0u32;
        // SAFETY: the source is a live slice.
        if unsafe { WriteFile(h, b.as_ptr(), b.len() as u32, &mut n, std::ptr::null_mut()) } == 0 {
            return Err(last_error("writing to standard input"));
        }
        Ok(n as usize)
    }

    fn output(&mut self) -> Vec<u8> {
        std::mem::take(&mut *self.out.lock().unwrap_or_else(|e| e.into_inner()))
    }

    fn detach(&mut self) -> Result<()> {
        // a watch left in a thread's debug registers would end the program with a single-step exception nobody
        // handles once it is let go
        if self.pending.is_some() && self.watch.iter().any(Option::is_some) {
            for h in self.threads.values() {
                let _ = self.put_watch(*h, &[None; 4]);
            }
            self.watch = [None; 4];
        }
        self.release_held();
        if let Some((pid, tid, status)) = self.pending.take() {
            // SAFETY: the stopped event is answered before the program is let go.
            unsafe { ContinueDebugEvent(pid, tid, status) };
        }
        // SAFETY: stops debugging; the program lives on.
        unsafe {
            DebugSetProcessKillOnExit(0);
            if DebugActiveProcessStop(self.pid) == 0 {
                return Err(last_error("DebugActiveProcessStop"));
            }
        }
        self.exited = true;
        Ok(())
    }

    fn kill(&mut self) -> Result<()> {
        if self.exited {
            return Ok(());
        }
        self.release_held();
        // SAFETY: ends the program, then its last events are drained.
        unsafe { TerminateProcess(self.process, 1) };
        if let Some((pid, tid, status)) = self.pending.take() {
            // SAFETY: as above.
            unsafe { ContinueDebugEvent(pid, tid, status) };
        }
        let until = Instant::now() + Duration::from_secs(3);
        while Instant::now() < until {
            let mut ev = DEBUG_EVENT::default();
            // SAFETY: ev is a valid out-structure.
            if unsafe { WaitForDebugEvent(&mut ev, 100) } == 0 {
                // SAFETY: reads the last error of this thread.
                if is_timeout(unsafe { GetLastError() }) {
                    continue;
                }
                break; // not a timeout: there is no program left to drain
            }
            let last = ev.dwDebugEventCode == EXIT_PROCESS_DEBUG_EVENT;
            // SAFETY: draining events of a dying program.
            unsafe { ContinueDebugEvent(ev.dwProcessId, ev.dwThreadId, DBG_CONTINUE) };
            if last {
                break;
            }
        }
        self.exited = true;
        Ok(())
    }
}

impl Drop for Windows {
    fn drop(&mut self) {
        if !self.exited {
            let _ = if self.launched { self.kill() } else { self.detach() };
        }
        if let Some(h) = self.stdin.take() {
            // SAFETY: closing our write end once.
            unsafe { CloseHandle(h) };
        }
        // SAFETY: the process handle was opened or given to us and is closed once.
        unsafe { CloseHandle(self.process) };
    }
}
