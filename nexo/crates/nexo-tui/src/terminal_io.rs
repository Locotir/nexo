//! The terminal's own side of the interface: the thread that reads its events, the hangup
//! signals, the bell and desktop notification, and the external editor.

use std::io::Write as _;
use std::time::Duration;

use crate::trace;

/// A paste that came as keys, whole: into the draft as one paste.
/// Terminal events read on a thread of their own, with a level-triggered `poll`:
/// crossterm's async stream stalls on unix after the first KiB of a big paste
/// until the next key. Paused while an editor has the terminal.
pub(crate) struct Keys {
    rx: tokio::sync::mpsc::UnboundedReceiver<std::io::Result<crossterm::event::Event>>,
    paused: std::sync::Arc<std::sync::atomic::AtomicBool>,
    /// Typed before the thread existed: comes first.
    early: std::collections::VecDeque<crate::ground::Early>,
}

/// How long the reader sleeps in `poll` when nothing comes. `poll` returns at once for a key, a paste or a
/// resize, so this only bounds how soon the thread sees a pause or a closed channel: one wake a second at rest.
const IDLE_POLL: Duration = Duration::from_millis(1000);

impl Keys {
    pub(crate) fn spawn(early: Vec<crate::ground::Early>) -> Self {
        let (tx, rx) = tokio::sync::mpsc::unbounded_channel();
        let paused = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let flag = paused.clone();
        std::thread::spawn(move || {
            // an answer of the terminal that is late: no byte of it may reach crossterm
            #[cfg(unix)]
            if !crate::ground::finish(&flag, |e| Self::send(&tx, Ok(e))) {
                return;
            }
            Self::read_loop(&flag, &tx);
        });
        Keys { rx, paused, early: early.into() }
    }

    fn read_loop(
        flag: &std::sync::atomic::AtomicBool,
        tx: &tokio::sync::mpsc::UnboundedSender<std::io::Result<crossterm::event::Event>>,
    ) {
        use std::sync::atomic::Ordering;
        // once nobody listens the next key is for another reader, and stays unread
        while !tx.is_closed() {
            if flag.load(Ordering::Acquire) {
                std::thread::sleep(Duration::from_millis(50));
                continue;
            }
            let read = match crossterm::event::poll(IDLE_POLL) {
                Ok(true) if !flag.load(Ordering::Acquire) && !tx.is_closed() => crossterm::event::read(),
                Ok(_) => continue,
                Err(e) => Err(e),
            };
            if !Self::send(tx, read) {
                break;
            }
        }
    }

    /// Hands one read on; false when the reading must stop (a failed read, or nobody listens).
    fn send(
        tx: &tokio::sync::mpsc::UnboundedSender<std::io::Result<crossterm::event::Event>>,
        read: std::io::Result<crossterm::event::Event>,
    ) -> bool {
        if let Ok(e) = &read {
            trace::event(e);
        }
        let failed = read.is_err();
        tx.send(read).is_ok() && !failed
    }

    pub(crate) async fn next(&mut self) -> Option<std::io::Result<crossterm::event::Event>> {
        if let Some((e, _)) = self.early.pop_front() {
            return Some(Ok(e));
        }
        self.rx.recv().await
    }

    /// The next one, unless it was typed early and by itself.
    async fn next_in_burst(&mut self) -> Option<std::io::Result<crossterm::event::Event>> {
        match self.early.front() {
            Some((_, true)) => None,
            _ => self.next().await,
        }
    }

    /// Probe raw-key pastes without holding the UI until the input goes quiet. Startup
    /// work can queue ordinary typing into a burst; a held key must not hide agent events.
    pub(crate) async fn paste_batch(
        &mut self,
        first: crossterm::event::Event,
        after_paste: bool,
    ) -> Vec<crossterm::event::Event> {
        let mut batch = vec![first];
        let until = tokio::time::Instant::now() + Duration::from_millis(8);
        let first_wait = if cfg!(windows) { Duration::from_millis(8) } else { Duration::from_millis(2) };
        let mut wait = if after_paste { crate::event::PASTE_GAP } else { first_wait };
        while let Ok(Some(Ok(next))) =
            tokio::time::timeout_at(until.min(tokio::time::Instant::now() + wait), self.next_in_burst()).await
        {
            let stop = matches!(&next, crossterm::event::Event::Key(_)) && !crate::event::may_start_paste(&next);
            batch.push(next);
            if stop || tokio::time::Instant::now() >= until {
                break;
            }
            if crate::event::presses(&batch) >= crate::event::PASTE_KEYS {
                wait = crate::event::PASTE_GAP;
            }
        }
        batch
    }

    pub(crate) fn pause(&self, on: bool) {
        self.paused.store(on, std::sync::atomic::Ordering::Release);
    }
}

/// SIGTERM and SIGHUP (`kill`, the window closed): the run loop ends the normal way, so the
/// terminal is given back (raw mode, alternate screen, mouse capture, bracketed paste).
/// On Windows the closed console, logoff and shutdown take their place. Elsewhere it never fires.
pub(crate) struct Hangup {
    #[cfg(unix)]
    signals: Option<(tokio::signal::unix::Signal, tokio::signal::unix::Signal)>,
    #[cfg(windows)]
    signals: Option<(
        tokio::signal::windows::CtrlClose,
        tokio::signal::windows::CtrlShutdown,
        tokio::signal::windows::CtrlLogoff,
    )>,
}

/// The signal came while the trust question was open: the interface that starts after it ends at once.
static ENDING: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

impl Hangup {
    /// The next one sees the signal too.
    pub(crate) fn pass_on() {
        ENDING.store(true, std::sync::atomic::Ordering::Release);
    }

    pub(crate) fn new() -> Self {
        #[cfg(unix)]
        {
            use tokio::signal::unix::{signal, SignalKind};
            Hangup { signals: signal(SignalKind::terminate()).ok().zip(signal(SignalKind::hangup()).ok()) }
        }
        #[cfg(windows)]
        {
            use tokio::signal::windows::{ctrl_close, ctrl_logoff, ctrl_shutdown};
            Hangup {
                signals: ctrl_close()
                    .ok()
                    .zip(ctrl_shutdown().ok())
                    .zip(ctrl_logoff().ok())
                    .map(|((c, s), l)| (c, s, l)),
            }
        }
        #[cfg(not(any(unix, windows)))]
        Hangup {}
    }

    pub(crate) async fn wait(&mut self) {
        if ENDING.load(std::sync::atomic::Ordering::Acquire) {
            return;
        }
        #[cfg(unix)]
        if let Some((term, hup)) = self.signals.as_mut() {
            let got = tokio::select! { t = term.recv() => t, h = hup.recv() => h };
            if got.is_some() {
                return;
            }
            // the signal driver is gone: nothing more will come
            self.signals = None;
        }
        #[cfg(windows)]
        if let Some((close, shutdown, logoff)) = self.signals.as_mut() {
            // Windows ends the process a few seconds after the close event, so the caller must leave at once
            let got = tokio::select! { c = close.recv() => c, s = shutdown.recv() => s, l = logoff.recv() => l };
            if got.is_some() {
                return;
            }
            // the signal driver is gone: nothing more will come
            self.signals = None;
        }
        std::future::pending::<()>().await
    }
}

/// What a long turn's end writes to the terminal: the bell, then the desktop notification in
/// the two forms terminals take (OSC 9: iTerm2, WezTerm, kitty, Windows Terminal, foot;
/// OSC 777: GNOME Terminal, Konsole and other VTE ones). A terminal that knows neither
/// ignores them. Control characters in the text are dropped so it cannot end the sequence.
pub fn notification(text: &str) -> String {
    let clean: String = text.chars().filter(|c| !c.is_control()).collect();
    format!("\x07\x1b]9;{clean}\x07\x1b]777;notify;nexo;{clean}\x07")
}

/// Emulator-specific desktop notification escape sequence:
/// - Kitty (`KITTY_WINDOW_ID` or `TERM=*kitty*`): OSC 99 with title + body.
/// - iTerm2, WezTerm, Ghostty, Windows Terminal (`WT_SESSION`): OSC 9 alone.
/// - VTE (GNOME Terminal, Ptyxis, etc.), Konsole, foot, rxvt: OSC 777 alone.
/// - Any other terminal: [`notification`] (bell + OSC 9 + OSC 777).
pub fn notification_for(
    text: &str,
    term_program: Option<&str>,
    term: Option<&str>,
    kitty_window_id: Option<&str>,
    wt_session: Option<&str>,
    vte_version: Option<&str>,
    konsole_version: Option<&str>,
) -> String {
    let clean: String = text.chars().filter(|c| !c.is_control()).collect();
    if kitty_window_id.is_some_and(|v| !v.is_empty()) || term.is_some_and(|t| t.contains("kitty")) {
        return format!("\x07\x1b]99;i=1:d=0;nexo\x1b\\\x1b]99;i=1:d=1:p=body;{clean}\x1b\\");
    }
    if wt_session.is_some_and(|v| !v.is_empty()) || matches!(term_program, Some("iTerm.app" | "WezTerm" | "ghostty")) {
        return format!("\x07\x1b]9;{clean}\x07");
    }
    if vte_version.is_some_and(|v| !v.is_empty())
        || konsole_version.is_some_and(|v| !v.is_empty())
        || term.is_some_and(|t| t.starts_with("foot") || t.contains("rxvt"))
    {
        return format!("\x07\x1b]777;notify;nexo;{clean}\x07");
    }
    notification(text)
}

/// On a Mac, the program that shows the desktop notification for terminals that read neither OSC 9 nor OSC 777
/// (Terminal.app and VS Code's terminal), or `None` where the sequences of [`notification`] do. The text is the last
/// argument and never part of the script, so it cannot be taken for code.
pub fn notify_command(term_program: Option<&str>, text: &str) -> Option<(&'static str, Vec<String>)> {
    if !matches!(term_program, Some("Apple_Terminal" | "vscode")) {
        return None;
    }
    let clean: String = text.chars().filter(|c| !c.is_control()).collect();
    let script = ["on run argv", "display notification (item 1 of argv) with title \"nexo\"", "end run"];
    let mut args: Vec<String> = script.iter().flat_map(|l| ["-e".to_string(), l.to_string()]).collect();
    args.push(clean);
    Some(("osascript", args))
}

/// What to say once the editor closed: a file left as it was is not "saved".
pub(crate) fn edit_notice(path: &str, before: Option<Vec<u8>>, after: Option<Vec<u8>>) -> String {
    if before == after {
        format!("{path} not changed")
    } else {
        format!("{path} saved; it applies from the next request")
    }
}

/// Opens `path` in `$VISUAL`, else `$EDITOR`, else Notepad on Windows and `nano`, else `vi`,
/// elsewhere, and waits.
pub(crate) fn edit_file(path: &std::path::Path) -> anyhow::Result<()> {
    let mut last = None;
    for words in nexo_core::shell::editors() {
        let Some((bin, args)) = words.split_first() else { continue };
        // the screen is the terminal's own while the editor runs: say where nexo went and how to return
        let name =
            std::path::Path::new(bin).file_name().map_or_else(|| bin.clone(), |n| n.to_string_lossy().into_owned());
        let _ = writeln!(
            std::io::stdout(),
            "nexo: opening {} in {name}; save and quit {name} to come back",
            path.display()
        );
        let status = std::process::Command::new(nexo_core::shell::program(bin)).args(args).arg(path).status();
        match status {
            Ok(s) if s.success() => return Ok(()),
            Ok(s) => anyhow::bail!("{bin} exited with {s}"),
            Err(e) => last = Some(format!("{bin}: {e}")),
        }
    }
    anyhow::bail!(last.unwrap_or_else(|| "no editor found: set $VISUAL or $EDITOR".into()))
}

#[cfg(test)]
mod tests {
    use crossterm::event::{Event, KeyCode, KeyEvent, KeyModifiers};

    fn key(code: KeyCode) -> Event {
        Event::Key(KeyEvent::new(code, KeyModifiers::NONE))
    }

    fn keys() -> (tokio::sync::mpsc::UnboundedSender<std::io::Result<Event>>, super::Keys) {
        let (tx, rx) = tokio::sync::mpsc::unbounded_channel();
        let paused = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        (tx, super::Keys { rx, paused, early: Default::default() })
    }

    #[tokio::test]
    async fn paste_probe_stops_at_an_edit_key_and_keeps_the_rest_queued() {
        let (tx, mut keys) = keys();
        for code in [KeyCode::Char('b'), KeyCode::Backspace, KeyCode::Char('c')] {
            tx.send(Ok(key(code))).unwrap();
        }
        let batch = keys.paste_batch(key(KeyCode::Char('a')), false).await;
        assert_eq!(batch, vec![key(KeyCode::Char('a')), key(KeyCode::Char('b')), key(KeyCode::Backspace)]);
        assert_eq!(keys.next().await.unwrap().unwrap(), key(KeyCode::Char('c')));
        assert!(crate::event::paste_burst(&batch, false).is_none());
    }

    #[tokio::test]
    async fn continuous_paste_keys_yield_before_the_stream_ends() {
        let (tx, mut keys) = keys();
        let producer = tokio::spawn(async move {
            loop {
                for _ in 0..64 {
                    if tx.send(Ok(key(KeyCode::Char('a')))).is_err() {
                        return;
                    }
                }
                tokio::task::yield_now().await;
            }
        });
        let batch =
            tokio::time::timeout(std::time::Duration::from_secs(1), keys.paste_batch(key(KeyCode::Char('a')), true))
                .await
                .expect("continuous typing must not hold the UI until the input goes quiet");
        producer.abort();
        assert!(crate::event::paste_burst(&batch, true).is_some());
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn a_hangup_or_a_terminate_signal_ends_the_wait() {
        // the handlers are in place before the signal is sent, so the test process lives on
        for sig in ["-HUP", "-TERM"] {
            let mut h = super::Hangup::new();
            let pid = std::process::id().to_string();
            // the shell's own `kill`: other tests change PATH while this one runs
            let kill = format!("kill {sig} {pid}");
            assert!(std::process::Command::new("/bin/sh").args(["-c", &kill]).status().unwrap().success());
            let ended = tokio::time::timeout(std::time::Duration::from_secs(10), h.wait()).await;
            assert!(ended.is_ok(), "{sig} did not end the wait");
        }
    }

    #[test]
    fn an_editor_closed_without_a_change_does_not_say_saved() {
        let (a, b) = (Some(b"x".to_vec()), Some(b"y".to_vec()));
        assert_eq!(super::edit_notice("f", a.clone(), a.clone()), "f not changed");
        assert_eq!(super::edit_notice("f", None, None), "f not changed");
        assert!(super::edit_notice("f", a, b.clone()).contains("saved"));
        assert!(super::edit_notice("f", None, b).contains("saved"));
    }

    #[test]
    fn the_notification_is_the_bell_and_both_desktop_forms() {
        assert_eq!(
            super::notification("nexo: done after 20s"),
            "\x07\x1b]9;nexo: done after 20s\x07\x1b]777;notify;nexo;nexo: done after 20s\x07"
        );
        assert!(!super::notification("a\x07b\x1bc").contains("a\x07"), "the text cannot close the sequence");
    }

    #[test]
    fn notification_for_picks_the_emulators_native_osc_protocol() {
        let kitty = super::notification_for("done", None, Some("xterm-kitty"), Some("1"), None, None, None);
        assert_eq!(kitty, "\x07\x1b]99;i=1:d=0;nexo\x1b\\\x1b]99;i=1:d=1:p=body;done\x1b\\");
        let ghostty = super::notification_for("done", Some("ghostty"), None, None, None, None, None);
        assert_eq!(ghostty, "\x07\x1b]9;done\x07");
        let wt = super::notification_for("done", None, None, None, Some("guid"), None, None);
        assert_eq!(wt, "\x07\x1b]9;done\x07");
        let vte = super::notification_for("done", None, Some("xterm-256color"), None, None, Some("7600"), None);
        assert_eq!(vte, "\x07\x1b]777;notify;nexo;done\x07");
        let fallback = super::notification_for("done", None, Some("xterm-256color"), None, None, None, None);
        assert_eq!(fallback, super::notification("done"));
    }

    #[test]
    fn terminal_app_gets_a_system_notification_and_iterm_keeps_the_sequences() {
        let (prog, args) = super::notify_command(Some("Apple_Terminal"), "done \"x\"; quit\n").unwrap();
        assert_eq!(prog, "osascript");
        assert_eq!(args.last().unwrap(), "done \"x\"; quit", "the text is one argument, control characters dropped");
        assert!(args[..args.len() - 1].iter().all(|a| !a.contains("quit")));
        assert!(super::notify_command(Some("iTerm.app"), "x").is_none());
        assert!(super::notify_command(None, "x").is_none());
    }
}
