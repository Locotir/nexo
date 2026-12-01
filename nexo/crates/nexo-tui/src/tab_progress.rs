//! Progress in the terminal's tab or taskbar (OSC 9;4, from ConEmu): indeterminate while a turn runs, a
//! percentage when the to-do list has counts, red for a moment after a failure, cleared when idle.
//! Windows Terminal, WezTerm, Ghostty, iTerm2 and ConEmu draw it; others may show a notification or garbage,
//! so `[ui] tab_progress = "auto"` sends it only where the terminal is known to understand it.

use std::io::Write;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use nexo_core::config::TabProgress as Mode;

/// How long the error state stays after a failed turn.
pub const ERROR_FOR: Duration = Duration::from_secs(2);

/// Set once a non-clear state was written, so `terminal::restore` (panic hook included) clears it.
static SENT: AtomicBool = AtomicBool::new(false);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum State {
    Clear,
    Indeterminate,
    Percent(u8),
    Error,
}

impl State {
    /// The escape sequence for the state (ST terminated).
    pub fn seq(self) -> String {
        match self {
            State::Clear => "\x1b]9;4;0;0\x1b\\".into(),
            State::Indeterminate => "\x1b]9;4;3;0\x1b\\".into(),
            State::Percent(p) => format!("\x1b]9;4;1;{}\x1b\\", p.min(100)),
            State::Error => "\x1b]9;4;2;100\x1b\\".into(),
        }
    }
}

/// What the tab should show: `busy`, the to-do counts `(done, total)` and when the last turn failed.
pub fn wanted(busy: bool, todo: (usize, usize), failed_at: Option<Instant>, now: Instant) -> State {
    if failed_at.is_some_and(|t| now.saturating_duration_since(t) < ERROR_FOR) {
        return State::Error;
    }
    match (busy, todo) {
        (false, _) => State::Clear,
        (true, (done, total)) if total > 0 => State::Percent((done * 100 / total).min(100) as u8),
        (true, _) => State::Indeterminate,
    }
}

fn version_at_least(v: Option<&str>, want: (u32, u32, u32)) -> bool {
    let mut n = v
        .unwrap_or("")
        .split(|c: char| !c.is_ascii_digit())
        .filter(|s| !s.is_empty())
        .map(|s| s.parse::<u32>().unwrap_or(0));
    let got = (n.next().unwrap_or(0), n.next().unwrap_or(0), n.next().unwrap_or(0));
    got >= want
}

/// Whether the terminal named by the environment is known to draw OSC 9;4 (`get` reads a variable).
pub fn known_terminal(get: &dyn Fn(&str) -> Option<String>) -> bool {
    if get("WT_SESSION").is_some() || get("ConEmuPID").is_some() {
        return true;
    }
    let version = get("TERM_PROGRAM_VERSION");
    match get("TERM_PROGRAM").as_deref() {
        Some("WezTerm") => true,
        Some("ghostty") => version_at_least(version.as_deref(), (1, 2, 0)),
        Some("iTerm.app") => version_at_least(version.as_deref(), (3, 6, 6)),
        _ => false,
    }
}

pub struct Tab {
    on: bool,
    sent: State,
}

impl Tab {
    pub fn new(mode: Mode, get: &dyn Fn(&str) -> Option<String>) -> Tab {
        let on = match mode {
            Mode::On => true,
            Mode::Off => false,
            Mode::Auto => known_terminal(get),
        };
        Tab { on, sent: State::Clear }
    }

    /// Writes the state when it differs from the last one written; never twice for the same.
    pub fn set<W: Write>(&mut self, out: &mut W, state: State) -> std::io::Result<()> {
        if !self.on || state == self.sent {
            return Ok(());
        }
        out.write_all(state.seq().as_bytes())?;
        out.flush()?;
        self.sent = state;
        SENT.store(state != State::Clear, Ordering::Relaxed);
        Ok(())
    }

    /// The terminal was given back (suspend) and cleared by `restore`: nothing is shown any more.
    pub fn forget(&mut self) {
        self.sent = State::Clear;
    }

    pub fn clear<W: Write>(&mut self, out: &mut W) -> std::io::Result<()> {
        self.set(out, State::Clear)
    }
}

/// Clears the tab if something was shown (exit, suspend, panic).
pub fn clear_if_sent<W: Write>(out: &mut W) {
    if SENT.swap(false, Ordering::Relaxed) {
        let _ = out.write_all(State::Clear.seq().as_bytes());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn env<'a>(pairs: &'a [(&'a str, &'a str)]) -> impl Fn(&str) -> Option<String> + 'a {
        move |k| pairs.iter().find(|(n, _)| *n == k).map(|(_, v)| v.to_string())
    }

    #[test]
    fn each_state_has_its_sequence() {
        assert_eq!(State::Indeterminate.seq(), "\x1b]9;4;3;0\x1b\\");
        assert_eq!(State::Percent(31).seq(), "\x1b]9;4;1;31\x1b\\");
        assert_eq!(State::Error.seq(), "\x1b]9;4;2;100\x1b\\");
        assert_eq!(State::Clear.seq(), "\x1b]9;4;0;0\x1b\\");
    }

    #[test]
    fn the_wanted_state_follows_the_turn_and_the_todo_counts() {
        let now = Instant::now();
        assert_eq!(wanted(false, (3, 4), None, now), State::Clear);
        assert_eq!(wanted(true, (0, 0), None, now), State::Indeterminate);
        assert_eq!(wanted(true, (7, 22), None, now), State::Percent(31));
        assert_eq!(wanted(false, (0, 0), Some(now), now), State::Error);
        assert_eq!(wanted(false, (0, 0), Some(now), now + ERROR_FOR), State::Clear);
    }

    #[test]
    fn a_repeated_state_is_not_written_again() {
        let mut tab = Tab::new(Mode::On, &env(&[]));
        let mut out = Vec::new();
        tab.set(&mut out, State::Indeterminate).unwrap();
        tab.set(&mut out, State::Indeterminate).unwrap();
        tab.set(&mut out, State::Percent(10)).unwrap();
        tab.set(&mut out, State::Percent(10)).unwrap();
        tab.clear(&mut out).unwrap();
        tab.clear(&mut out).unwrap();
        let text = String::from_utf8(out).unwrap();
        assert_eq!(text, "\x1b]9;4;3;0\x1b\\\x1b]9;4;1;10\x1b\\\x1b]9;4;0;0\x1b\\");
    }

    #[test]
    fn off_writes_nothing_and_auto_needs_a_known_terminal() {
        let mut out = Vec::new();
        Tab::new(Mode::Off, &env(&[("WT_SESSION", "x")])).set(&mut out, State::Indeterminate).unwrap();
        Tab::new(Mode::Auto, &env(&[("TERM_PROGRAM", "Apple_Terminal")])).set(&mut out, State::Indeterminate).unwrap();
        assert!(out.is_empty());
        Tab::new(Mode::Auto, &env(&[("WT_SESSION", "x")])).set(&mut out, State::Indeterminate).unwrap();
        assert!(!out.is_empty());
    }

    #[test]
    fn detection_by_environment() {
        assert!(known_terminal(&env(&[("TERM_PROGRAM", "WezTerm")])));
        assert!(known_terminal(&env(&[("ConEmuPID", "12")])));
        assert!(known_terminal(&env(&[("TERM_PROGRAM", "ghostty"), ("TERM_PROGRAM_VERSION", "1.2.3")])));
        assert!(!known_terminal(&env(&[("TERM_PROGRAM", "ghostty"), ("TERM_PROGRAM_VERSION", "1.1.0")])));
        assert!(known_terminal(&env(&[("TERM_PROGRAM", "iTerm.app"), ("TERM_PROGRAM_VERSION", "3.6.6")])));
        assert!(!known_terminal(&env(&[("TERM_PROGRAM", "iTerm.app"), ("TERM_PROGRAM_VERSION", "3.5.0")])));
        assert!(!known_terminal(&env(&[])));
    }
}
