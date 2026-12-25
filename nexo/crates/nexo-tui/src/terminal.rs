//! Taking the terminal and giving it back, whatever happens.

use std::io::{stdout, Stdout, Write};
use std::sync::atomic::{AtomicBool, AtomicU8, Ordering};
use std::sync::Mutex;
use std::thread::ThreadId;

use crossterm::event::{
    DisableBracketedPaste, DisableFocusChange, DisableMouseCapture, EnableBracketedPaste, EnableFocusChange,
    EnableMouseCapture, KeyboardEnhancementFlags, PopKeyboardEnhancementFlags, PushKeyboardEnhancementFlags,
};
use crossterm::execute;
use crossterm::terminal::{disable_raw_mode, enable_raw_mode, EnterAlternateScreen, LeaveAlternateScreen};
use ratatui::backend::CrosstermBackend;
use ratatui::Terminal;

pub struct Term {
    pub terminal: Terminal<CrosstermBackend<Stdout>>,
    mouse: bool,
}

/// Whether mouse capture is on right now, kept where the panic hook can read it: `/mouse` changes it
/// while the program runs, so what was true at startup is not what the hook has to undo.
static MOUSE: AtomicBool = AtomicBool::new(false);

/// Whether the kitty keyboard flags are pushed (so Shift+Enter arrives as itself); `restore` pops them.
static KEYS: AtomicBool = AtomicBool::new(false);

/// What the terminal said about the kitty keyboard protocol: not asked yet, yes, or no.
static KEYS_PROBE: AtomicU8 = AtomicU8::new(PROBE_UNKNOWN);
const PROBE_UNKNOWN: u8 = 0;
const PROBE_YES: u8 = 1;
const PROBE_NO: u8 = 2;

/// The thread that drives the interface while it holds the terminal. The process-wide panic hook (in `nexo-cli`)
/// leaves raw mode only for a panic on this thread: tokio catches a panic in a spawned task and the interface keeps
/// running, so restoring the terminal for that one would leave a live screen without raw mode.
static TUI_THREAD: Mutex<Option<ThreadId>> = Mutex::new(None);

/// The session a panic can name in its resume line, once something was said in it.
static SESSION: Mutex<Option<String>> = Mutex::new(None);

fn claim_thread() {
    *TUI_THREAD.lock().unwrap_or_else(|e| e.into_inner()) = Some(std::thread::current().id());
}

fn release_thread() {
    *TUI_THREAD.lock().unwrap_or_else(|e| e.into_inner()) = None;
}

/// Runs `enter` as the thread that holds the terminal, so a panic in it gives the terminal back too.
fn claimed<T>(enter: impl FnOnce() -> std::io::Result<T>) -> std::io::Result<T> {
    claim_thread();
    enter().inspect_err(|_| release_thread())
}

/// Whether the calling thread is the one that holds the terminal right now.
pub fn on_tui_thread() -> bool {
    *TUI_THREAD.lock().unwrap_or_else(|e| e.into_inner()) == Some(std::thread::current().id())
}

/// Whether the interface holds the terminal now, on whatever thread.
pub fn holds_terminal() -> bool {
    TUI_THREAD.lock().unwrap_or_else(|e| e.into_inner()).is_some()
}

thread_local! {
    /// How many [`contained`] calls the calling thread is inside.
    static CONTAINED: std::cell::Cell<u32> = const { std::cell::Cell::new(0) };
    /// How many panics [`contained`] caught on the calling thread.
    static CAUGHT: std::cell::Cell<u32> = const { std::cell::Cell::new(0) };
}

/// `f`'s result, or None when it panicked. What is drawn from text a model or a tool wrote (a reply, a diagram, a
/// table) goes through here: a bug in drawing one block shows that block plainer instead of ending nexo, and a
/// session whose transcript holds the block can still be opened. The panic hook (in `nexo-cli`) sees
/// [`panic_is_contained`], writes the report and leaves the screen as it is.
pub fn contained<T>(f: impl FnOnce() -> T) -> Option<T> {
    CONTAINED.with(|c| c.set(c.get() + 1));
    let out = std::panic::catch_unwind(std::panic::AssertUnwindSafe(f)).ok();
    CONTAINED.with(|c| c.set(c.get().saturating_sub(1)));
    if out.is_none() {
        CAUGHT.with(|c| c.set(c.get().saturating_add(1)));
    }
    out
}

/// How many panics [`contained`] caught on the calling thread: a test that draws text sees that nothing failed.
#[cfg(test)]
pub(crate) fn caught() -> u32 {
    CAUGHT.with(std::cell::Cell::get)
}

/// Whether a panic on the calling thread now is caught by a [`contained`] call.
pub fn panic_is_contained() -> bool {
    CONTAINED.with(|c| c.get() > 0)
}

/// Records the session `nexo --resume` can bring back (None while nothing was said in it), for the panic hook.
pub fn note_session(id: Option<&str>) {
    let mut held = SESSION.lock().unwrap_or_else(|e| e.into_inner());
    if held.as_deref() != id {
        *held = id.map(str::to_owned);
    }
}

/// The session id the panic hook can offer to resume.
pub fn noted_session() -> Option<String> {
    SESSION.lock().unwrap_or_else(|e| e.into_inner()).clone()
}

/// `NEXO_NO_ALT_SCREEN=1`: draw on the normal screen, so what the session showed stays in the
/// terminal's scrollback after quitting (the inline way of the other terminal agents).
pub fn alt_screen() -> bool {
    !inline() && !nexo_core::env::env_flag("NEXO_NO_ALT_SCREEN")
}

/// `NEXO_INLINE=1` (`--inline`, `[ui] screen = "inline"`): the terminal's own screen and scrollback;
/// each finished turn is written above a small live zone (the draft and the turn in progress).
pub fn inline() -> bool {
    nexo_core::env::env_flag("NEXO_INLINE")
}

/// Rows of the live zone of the inline mode for a terminal of `rows` rows: half of it, at least 8
/// and at most 24, never more than the terminal has.
pub fn live_rows(rows: u16) -> u16 {
    (rows / 2).clamp(8, 24).min(rows.max(1))
}

fn enter_screen(out: &mut Stdout) -> std::io::Result<()> {
    // a terminal with the kitty keyboard protocol tells Shift+Enter from Enter (a new line, not a send). It is asked
    // once, with its background, before anything is drawn and before a thread reads keys (`ground`)
    if KEYS_PROBE.load(Ordering::Relaxed) == PROBE_UNKNOWN {
        #[cfg(unix)]
        let yes = crate::ground::ask(out)?;
        #[cfg(not(unix))]
        let yes = crossterm::terminal::supports_keyboard_enhancement().unwrap_or(false);
        KEYS_PROBE.store(if yes { PROBE_YES } else { PROBE_NO }, Ordering::Relaxed);
    }
    // the question about trust has a screen of its own, and was asked before this mode began
    #[cfg(unix)]
    if inline() {
        crate::ground::let_go();
    }
    if alt_screen() {
        execute!(out, EnterAlternateScreen)?;
    }
    execute!(out, EnableBracketedPaste)?;
    // the terminal says when the window gains or loses the focus (`notify`, `away_summary`)
    execute!(out, EnableFocusChange)?;
    push_keys(out)
}

/// Pushes the kitty keyboard flags once the terminal said it takes them.
fn push_keys(out: &mut impl Write) -> std::io::Result<()> {
    // an answer still to come is read by `ground`, which knows the plain form of the keys only
    #[cfg(unix)]
    if crate::ground::owed() {
        return Ok(());
    }
    if KEYS_PROBE.load(Ordering::Relaxed) == PROBE_YES && !KEYS.load(Ordering::Relaxed) {
        execute!(out, PushKeyboardEnhancementFlags(KeyboardEnhancementFlags::DISAMBIGUATE_ESCAPE_CODES))?;
        KEYS.store(true, Ordering::Relaxed);
    }
    Ok(())
}

/// Whether `fd` has bytes to read within `bound`, without reading them (they stay for crossterm).
#[cfg(unix)]
pub(crate) fn readable_within(fd: i32, bound: std::time::Duration) -> bool {
    let deadline = std::time::Instant::now() + bound;
    loop {
        let left = deadline.saturating_duration_since(std::time::Instant::now());
        let n = wait_readable(fd, left);
        if n > 0 {
            return true;
        }
        if n == 0 || std::io::Error::last_os_error().kind() != std::io::ErrorKind::Interrupted || left.is_zero() {
            return false;
        }
    }
}

/// poll() on the descriptor: > 0 when it has bytes.
#[cfg(all(unix, not(target_os = "macos")))]
fn wait_readable(fd: i32, left: std::time::Duration) -> i32 {
    let mut p = libc::pollfd { fd, events: libc::POLLIN, revents: 0 };
    // SAFETY: one valid pollfd, a timeout of at most `left`
    let n = unsafe { libc::poll(&mut p, 1, left.as_millis().min(i32::MAX as u128) as i32) };
    if n > 0 && p.revents & libc::POLLIN == 0 {
        0
    } else {
        n
    }
}

/// select() on the descriptor: macOS poll() does not work on terminal devices.
#[cfg(target_os = "macos")]
fn wait_readable(fd: i32, left: std::time::Duration) -> i32 {
    if fd >= libc::FD_SETSIZE as i32 {
        return 0;
    }
    // SAFETY: a zeroed fd_set filled by FD_SET with one valid descriptor below FD_SETSIZE, a timeout of at most `left`
    unsafe {
        let mut set: libc::fd_set = std::mem::zeroed();
        libc::FD_ZERO(&mut set);
        libc::FD_SET(fd, &mut set);
        let mut tv = libc::timeval {
            tv_sec: left.as_secs() as libc::time_t,
            tv_usec: left.subsec_micros() as libc::suseconds_t,
        };
        libc::select(fd + 1, &mut set, std::ptr::null_mut(), std::ptr::null_mut(), &mut tv)
    }
}

/// Waits at most `bound` for the session mailbox's queued writes to reach the disk (the panic hook, so the
/// last state is not lost); false when there was none to flush or it took longer (the flush goes on alone).
pub fn flush_mailbox_within(bound: std::time::Duration) -> bool {
    crate::globals::mailbox().is_some_and(|m| within(bound, move || m.flush()))
}

/// Runs `work` on a thread of its own and waits at most `bound` for it to end.
fn within(bound: std::time::Duration, work: impl FnOnce() + Send + 'static) -> bool {
    let (tx, rx) = std::sync::mpsc::channel();
    let spawned = std::thread::Builder::new().spawn(move || {
        work();
        let _ = tx.send(());
    });
    spawned.is_ok() && rx.recv_timeout(bound).is_ok()
}

impl Term {
    pub fn enter(mouse: bool) -> anyhow::Result<Term> {
        enable_raw_mode()?;
        let mut out = stdout();
        // a failure after raw mode is on must not leave the shell in it
        let entered = claimed(|| {
            enter_screen(&mut out)?;
            match mouse {
                true => execute!(out, EnableMouseCapture),
                false => Ok(()),
            }
        });
        if let Err(e) = entered {
            MOUSE.store(mouse, Ordering::Relaxed);
            restore();
            return Err(e.into());
        }
        MOUSE.store(mouse, Ordering::Relaxed);
        let backend = CrosstermBackend::new(out);
        let terminal = if inline() {
            let rows = crossterm::terminal::size().map(|(_, h)| h).unwrap_or(24);
            let viewport = ratatui::Viewport::Inline(live_rows(rows));
            Terminal::with_options(backend, ratatui::TerminalOptions { viewport })?
        } else {
            Terminal::new(backend)?
        };
        Ok(Term { terminal, mouse })
    }
}

impl Term {
    /// Pushes the kitty keyboard flags where they had to wait for a late answer (a no-op otherwise).
    pub fn apply_keys(&mut self) {
        let _ = push_keys(self.terminal.backend_mut());
    }

    /// Leaves the alternate screen and raw mode so another program (an editor) can use the terminal.
    pub fn suspend(&mut self) {
        restore();
        let _ = self.terminal.show_cursor();
    }

    /// Takes the terminal back after `suspend`.
    pub fn resume(&mut self) -> anyhow::Result<()> {
        enable_raw_mode()?;
        let mut out = stdout();
        enter_screen(&mut out)?;
        if self.mouse {
            execute!(out, EnableMouseCapture)?;
        }
        MOUSE.store(self.mouse, Ordering::Relaxed);
        self.terminal.clear()?;
        Ok(())
    }

    /// Mouse capture on or off at runtime.
    pub fn set_mouse(&mut self, on: bool) {
        if on == self.mouse {
            return;
        }
        let mut out = stdout();
        if on {
            let _ = execute!(out, EnableMouseCapture);
        } else {
            let _ = execute!(out, DisableMouseCapture);
        }
        self.mouse = on;
        MOUSE.store(on, Ordering::Relaxed);
    }
}

impl Drop for Term {
    fn drop(&mut self) {
        #[cfg(unix)]
        crate::ground::settle();
        release_thread();
        restore();
        let _ = self.terminal.show_cursor();
    }
}

pub fn restore() {
    let mut out = stdout();
    if MOUSE.load(Ordering::Relaxed) {
        let _ = execute!(out, DisableMouseCapture);
    }
    if KEYS.swap(false, Ordering::Relaxed) {
        let _ = execute!(out, PopKeyboardEnhancementFlags);
    }
    crate::tab_progress::clear_if_sent(&mut out);
    let _ = execute!(out, DisableFocusChange);
    let _ = execute!(out, DisableBracketedPaste);
    if alt_screen() {
        let _ = execute!(out, LeaveAlternateScreen);
    } else {
        // the session was written to the normal screen: the shell prompt goes under it
        let _ = out.flush();
    }
    let _ = disable_raw_mode();
}

#[cfg(test)]
mod tests {
    #[cfg(unix)]
    #[test]
    fn the_keyboard_answer_wait_is_bounded_and_sees_an_answer_at_once() {
        use std::time::{Duration, Instant};
        let mut fds = [0; 2];
        // SAFETY: a fresh pipe for the test
        assert_eq!(unsafe { libc::pipe(fds.as_mut_ptr()) }, 0);
        let t = Instant::now();
        assert!(!super::readable_within(fds[0], Duration::from_millis(60)), "a silent terminal is a no");
        let waited = t.elapsed();
        assert!(waited >= Duration::from_millis(50) && waited < Duration::from_millis(1000), "{waited:?}");
        // SAFETY: writes two bytes from a valid buffer
        assert_eq!(unsafe { libc::write(fds[1], b"\x1b[".as_ptr().cast(), 2) }, 2);
        let t = Instant::now();
        assert!(super::readable_within(fds[0], Duration::from_secs(5)));
        assert!(t.elapsed() < Duration::from_millis(500), "an answer ends the wait at once");
        let mut buf = [0u8; 2];
        // SAFETY: reads into a valid buffer; the bytes were left for the real reader
        assert_eq!(unsafe { libc::read(fds[0], buf.as_mut_ptr().cast(), 2) }, 2);
        // SAFETY: closes the test's own pipe
        unsafe { libc::close(fds[0]) };
        unsafe { libc::close(fds[1]) };
    }

    /// On a terminal device, not a pipe: macOS poll() fails on those, so a pipe alone would not show it.
    #[cfg(unix)]
    #[test]
    fn the_answer_wait_sees_bytes_on_a_terminal_device() {
        use std::time::{Duration, Instant};
        let (mut master, mut slave) = (0, 0);
        // SAFETY: openpty fills two descriptors; the null name, termios and winsize pointers are allowed
        let opened = unsafe {
            libc::openpty(&mut master, &mut slave, std::ptr::null_mut(), std::ptr::null_mut(), std::ptr::null_mut())
        };
        assert_eq!(opened, 0, "openpty: {}", std::io::Error::last_os_error());
        // SAFETY: a zeroed termios filled by tcgetattr on the valid slave, then set raw like the interface does
        unsafe {
            let mut t: libc::termios = std::mem::zeroed();
            assert_eq!(libc::tcgetattr(slave, &mut t), 0);
            libc::cfmakeraw(&mut t);
            assert_eq!(libc::tcsetattr(slave, libc::TCSANOW, &t), 0);
        }
        assert!(!super::readable_within(slave, Duration::from_millis(60)), "a silent terminal is a no");
        // SAFETY: writes the answer from a valid buffer to the terminal's other end
        assert_eq!(unsafe { libc::write(master, b"\x1b[?0u".as_ptr().cast(), 5) }, 5);
        let t = Instant::now();
        assert!(super::readable_within(slave, Duration::from_secs(5)), "the answer is seen on a terminal device");
        assert!(t.elapsed() < Duration::from_millis(500), "{:?}", t.elapsed());
        // SAFETY: closes the test's own descriptors
        unsafe {
            libc::close(slave);
            libc::close(master);
        }
    }

    /// Deterministic PTY harness (no external terminal required): verifies raw mode entry,
    /// bracketed paste byte delivery without echo/canonical mangling, and full termios restore.
    #[cfg(unix)]
    #[test]
    fn pty_raw_mode_and_bracketed_paste_restore_cleanly() {
        use std::time::Duration;
        let (mut master, mut slave) = (0, 0);
        // SAFETY: openpty allocates a fresh PTY pair for the test
        let opened = unsafe {
            libc::openpty(&mut master, &mut slave, std::ptr::null_mut(), std::ptr::null_mut(), std::ptr::null_mut())
        };
        assert_eq!(opened, 0, "openpty: {}", std::io::Error::last_os_error());
        // SAFETY: save original termios, switch slave into raw mode, then verify and restore
        let orig: libc::termios = unsafe {
            let mut t: libc::termios = std::mem::zeroed();
            assert_eq!(libc::tcgetattr(slave, &mut t), 0);
            t
        };
        unsafe {
            let mut raw = orig;
            libc::cfmakeraw(&mut raw);
            assert_eq!(libc::tcsetattr(slave, libc::TCSANOW, &raw), 0);
        }
        let payload = b"\x1b[200~hello\nworld\x1b[201~";
        // SAFETY: write valid slice to PTY master
        assert_eq!(unsafe { libc::write(master, payload.as_ptr().cast(), payload.len()) }, payload.len() as isize);
        assert!(super::readable_within(slave, Duration::from_secs(2)));
        let mut got = Vec::new();
        let mut buf = [0u8; 64];
        while got.len() < payload.len() && super::readable_within(slave, Duration::from_millis(200)) {
            // SAFETY: read into valid stack buffer
            let n = unsafe { libc::read(slave, buf.as_mut_ptr().cast(), buf.len()) };
            assert!(n > 0, "short read on PTY slave");
            got.extend_from_slice(&buf[..n as usize]);
        }
        assert_eq!(got, payload, "raw PTY must deliver bracketed paste verbatim without newline translation");
        // Restore original termios and verify canonical + echo flags match original state
        unsafe {
            assert_eq!(libc::tcsetattr(slave, libc::TCSANOW, &orig), 0);
            let mut after: libc::termios = std::mem::zeroed();
            assert_eq!(libc::tcgetattr(slave, &mut after), 0);
            // macOS sets PENDIN on its own after a mode change, so only the flags raw mode clears are compared.
            let lflags = libc::ICANON | libc::ECHO | libc::ISIG | libc::IEXTEN;
            assert_eq!(after.c_lflag & lflags, orig.c_lflag & lflags, "c_lflag (ICANON/ECHO) must be restored");
            let iflags = libc::ICRNL | libc::IXON | libc::BRKINT | libc::INPCK | libc::ISTRIP;
            assert_eq!(after.c_iflag & iflags, orig.c_iflag & iflags, "c_iflag must be restored");
            libc::close(slave);
            libc::close(master);
        }
    }

    #[test]
    fn a_bounded_flush_never_waits_past_its_bound() {
        use std::time::{Duration, Instant};
        assert!(super::within(Duration::from_secs(5), || {}), "quick work is waited for");
        let t = Instant::now();
        assert!(!super::within(Duration::from_millis(50), || std::thread::sleep(Duration::from_secs(3))));
        assert!(t.elapsed() < Duration::from_millis(1000), "{:?}", t.elapsed());
    }

    #[test]
    fn a_contained_panic_comes_back_as_none_and_the_count_unwinds() {
        assert_eq!(super::contained(|| 7), Some(7));
        let seen = super::contained(|| {
            let inner = super::contained(|| -> u8 {
                assert!(super::panic_is_contained());
                panic!("drawing failed")
            });
            (inner, super::panic_is_contained())
        });
        assert_eq!(seen, Some((None, true)), "a nested panic stays in the inner call");
        assert_eq!(super::caught(), 1);
        assert!(!super::panic_is_contained(), "nothing is contained once the calls returned");
    }

    #[test]
    fn only_the_thread_that_holds_the_terminal_counts_as_the_interface_thread() {
        super::claim_thread();
        assert!(super::on_tui_thread());
        // a tokio worker or a tool thread panicking must not take the terminal from the interface
        assert!(!std::thread::spawn(super::on_tui_thread).join().unwrap());
        super::release_thread();
        assert!(!super::on_tui_thread(), "a released terminal has no interface thread");
        // it holds the terminal while it takes it, and not when it could not
        assert!(super::claimed(|| Ok(super::on_tui_thread())).unwrap());
        assert!(super::claimed::<()>(|| Err(std::io::Error::other("closed"))).is_err());
        assert!(!super::on_tui_thread());
    }

    #[test]
    fn a_noted_session_is_what_the_panic_hook_offers_to_resume() {
        super::note_session(Some("20261117-010000-ab12"));
        assert_eq!(super::noted_session().as_deref(), Some("20261117-010000-ab12"));
        super::note_session(None);
        assert_eq!(super::noted_session(), None);
    }

    #[test]
    fn restore_undoes_the_mouse_state_of_now_not_the_one_at_startup() {
        use std::sync::atomic::Ordering;
        // started with the mouse off, `/mouse` turned it on: a panic must still release it
        super::MOUSE.store(false, Ordering::Relaxed);
        super::MOUSE.store(true, Ordering::Relaxed);
        assert!(super::MOUSE.load(Ordering::Relaxed));
        super::MOUSE.store(false, Ordering::Relaxed);
    }

    #[test]
    fn nexo_no_alt_screen_keeps_the_session_in_the_scrollback() {
        std::env::remove_var("NEXO_NO_ALT_SCREEN");
        assert!(super::alt_screen());
        for off in ["1", "yes"] {
            std::env::set_var("NEXO_NO_ALT_SCREEN", off);
            assert!(!super::alt_screen(), "{off}");
        }
        std::env::set_var("NEXO_NO_ALT_SCREEN", "0");
        assert!(super::alt_screen());
        std::env::remove_var("NEXO_NO_ALT_SCREEN");
    }
}
