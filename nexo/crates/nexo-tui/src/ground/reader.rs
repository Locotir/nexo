//! Reads the terminal while it is asked something: takes its answers out and turns the rest into the events crossterm
//! would have made. crossterm cannot do it: it has no event for a colour, whose bytes it hands on as keys, and takes no
//! bytes back.

use std::collections::VecDeque;
use std::io::Write;
use std::os::fd::{AsRawFd, RawFd};
use std::time::{Duration, Instant};

use crossterm::event::{Event, KeyCode, KeyEvent, KeyModifiers, MouseButton, MouseEvent, MouseEventKind};

use super::Rgb;

const ESC: u8 = 0x1b;
const BEL: u8 = 0x07;
/// How long a sequence that has started may pause.
const PAUSE: Duration = Duration::from_secs(1);
/// An Esc and a character that come closer than this are Alt with it, as a terminal sends it.
const TOGETHER: Duration = Duration::from_millis(50);
/// Longer than any answer with a colour.
const LONGEST: usize = 64;

/// What the terminal sent.
#[derive(Debug, Clone, PartialEq)]
pub(super) enum Heard {
    Typed(Event),
    /// It has the kitty keyboard protocol.
    Keyboard,
    /// Its background, if the answer can be read.
    Ground(Option<Rgb>),
    /// Its attributes: the end of what was asked.
    End,
    /// Nothing more in time.
    Quiet,
    /// It is closed.
    Gone,
}

pub(super) struct Reader {
    fd: RawFd,
    /// Keeps `/dev/tty` open.
    _tty: Option<std::fs::File>,
    /// A sequence that is not whole yet, and when its last byte came.
    got: Vec<u8>,
    pub(super) last: Instant,
    ready: VecDeque<Heard>,
    /// When the terminal was asked.
    pub(super) asked: Instant,
    /// The end marks still to come.
    pub(super) ends: u8,
    /// The background was asked for and has not come: it may come after the end mark.
    pub(super) colour: bool,
    /// No reading after this, whatever keeps coming.
    pub(super) limit: Option<Instant>,
    /// Asks for one more end mark. Not when there is a limit: nobody would be there to read the answer.
    pub(super) ask_end: Option<Box<dyn FnMut() + Send>>,
    /// It did ask, so the answer comes however long ago the start was.
    pub(super) asked_again: bool,
}

impl Reader {
    /// On the descriptor crossterm reads (`use-dev-tty`): stdin when it is a terminal, else `/dev/tty`.
    pub(super) fn of_the_terminal() -> Option<Reader> {
        // SAFETY: isatty only looks at the descriptor
        let mut reader = if unsafe { libc::isatty(libc::STDIN_FILENO) } == 1 {
            Reader::on(libc::STDIN_FILENO, None)
        } else {
            let tty = std::fs::File::open("/dev/tty").ok()?;
            Reader::on(tty.as_raw_fd(), Some(tty))
        };
        reader.ask_end = Some(Box::new(|| {
            // a frame holds this lock (`frame::draw_synced`): the question is never inside one of its sequences
            let mut out = std::io::stdout().lock();
            let _ = out.write_all(b"\x1b[c").and_then(|()| out.flush());
        }));
        Some(reader)
    }

    pub(super) fn on(fd: RawFd, tty: Option<std::fs::File>) -> Reader {
        let now = Instant::now();
        let (got, ready, limit, ask_end) = (Vec::new(), VecDeque::new(), None, None);
        let (ends, colour, asked_again) = (1, false, false);
        Reader { fd, _tty: tty, got, last: now, ready, asked: now, ends, colour, limit, ask_end, asked_again }
    }

    /// Whether every answer has come, and all that was read is handed on.
    pub(super) fn done(&self) -> bool {
        self.ends == 0 && !self.colour && self.ready.is_empty()
    }

    /// Whether what came last is not whole: it may be the start of an answer.
    pub(super) fn in_answer(&self) -> bool {
        !self.got.is_empty()
    }

    /// What was read and not handed on.
    pub(super) fn rest(&mut self) -> Vec<Event> {
        let typed = |h| if let Heard::Typed(e) = h { Some(e) } else { None };
        self.ready.drain(..).filter_map(typed).collect()
    }

    /// No answer comes any more: the key that looked like the start of one.
    pub(super) fn give_up(&mut self) -> Option<Event> {
        let key = match std::mem::take(&mut self.got)[..] {
            [ESC] => KeyCode::Esc.into(),
            [ESC, c @ (b'[' | b']' | b'O')] => KeyEvent::new(KeyCode::Char(c as char), KeyModifiers::ALT),
            // a paste whose end never came
            [ESC, b'[', b'2', b'0', b'0', b'~', ref text @ ..] => {
                return Some(Event::Paste(String::from_utf8_lossy(text).into_owned()));
            }
            _ => return None,
        };
        Some(Event::Key(key))
    }

    /// The next thing the terminal sent, one byte at a time: what follows the end of the answers is left for crossterm.
    pub(super) fn next(&mut self, until: Instant) -> Heard {
        let heard = self.hear(until);
        match heard {
            Heard::End => self.ends = self.ends.saturating_sub(1),
            Heard::Ground(_) => self.colour = false,
            _ => {}
        }
        heard
    }

    fn hear(&mut self, until: Instant) -> Heard {
        loop {
            if let Some(h) = self.ready.pop_front() {
                return h;
            }
            let mut left = until.saturating_duration_since(Instant::now());
            if self.in_answer() {
                left = left.max(PAUSE.saturating_sub(self.last.elapsed()));
            }
            // a key, or the first byte of a colour that comes late? The rest of the colour comes before the answer to
            // a new question; when that answer comes first, it was the key
            if self.got == [ESC] && self.ends == 0 && self.colour && self.limit.is_none() {
                if let Some(ask) = &mut self.ask_end {
                    let wait = TOGETHER.saturating_sub(self.last.elapsed());
                    left = left.min(wait);
                    if wait.is_zero() {
                        ask();
                        (self.ends, self.asked_again) = (1, true);
                        continue;
                    }
                }
            }
            if let Some(limit) = self.limit {
                left = left.min(limit.saturating_duration_since(Instant::now()));
            }
            let over = self.limit.is_some_and(|l| Instant::now() >= l);
            if over || !crate::terminal::readable_within(self.fd, left) {
                return Heard::Quiet;
            }
            let mut byte = 0u8;
            // SAFETY: reads one byte into a valid buffer
            match unsafe { libc::read(self.fd, (&raw mut byte).cast(), 1) } {
                1 => {}
                -1 if std::io::Error::last_os_error().kind() == std::io::ErrorKind::Interrupted => continue,
                _ => return Heard::Gone,
            }
            let together = self.last.elapsed() < TOGETHER;
            self.last = Instant::now();
            self.take(byte, together);
        }
    }

    fn take(&mut self, byte: u8, together: bool) {
        // Esc by itself, then another key; `[` and `]` go on with an answer however late they come
        if self.got == [ESC] && (byte == ESC || (!together && !matches!(byte, b'[' | b']'))) {
            self.got.clear();
            self.ready.push_back(typed(KeyCode::Esc));
        }
        self.got.push(byte);
        let (heard, rest) = match parse(&self.got) {
            Parsed::More => return,
            Parsed::Whole(heard) => (heard, 0),
            Parsed::Then(heard, rest) => (heard, rest),
        };
        self.ready.extend(heard);
        let got = std::mem::take(&mut self.got);
        for b in &got[got.len() - rest..] {
            self.take(*b, true);
        }
    }
}

enum Parsed {
    More,
    /// All of it is this, or nothing nexo knows: that is dropped whole, never typed.
    Whole(Option<Heard>),
    /// It ended early: this, and that many bytes that stand by themselves.
    Then(Option<Heard>, usize),
}

fn typed(code: KeyCode) -> Heard {
    Heard::Typed(Event::Key(code.into()))
}

fn parse(got: &[u8]) -> Parsed {
    match got {
        [ESC] | [ESC, b'O'] => Parsed::More,
        [ESC, b'[', rest @ ..] => csi(rest),
        [ESC, b']', rest @ ..] => osc(rest),
        [ESC, b'O', last] => Parsed::Whole(key(b"", *last).map(Heard::Typed)),
        [ESC, rest @ ..] => match character(rest) {
            Parsed::Whole(Some(Heard::Typed(Event::Key(mut k)))) => {
                k.modifiers |= KeyModifiers::ALT;
                Parsed::Whole(Some(Heard::Typed(Event::Key(k))))
            }
            other => other,
        },
        _ => character(got),
    }
}

/// `ESC [` and `rest`: an answer, an arrow or another named key, the mouse, the focus, or a paste between its marks.
fn csi(rest: &[u8]) -> Parsed {
    const MARK: &[u8] = b"200~";
    if let Some(text) = rest.strip_prefix(MARK) {
        return match text.strip_suffix(b"\x1b[201~") {
            Some(t) => Parsed::Whole(Some(Heard::Typed(Event::Paste(String::from_utf8_lossy(t).into_owned())))),
            None => Parsed::More,
        };
    }
    // the oldest way to tell the mouse, and the first function keys of the Linux console: more follows the letter
    match *rest {
        [b'M'] | [b'M', _] | [b'M', _, _] | [b'['] => return Parsed::More,
        [b'M', button, x, y] => {
            let [button, x, y] = [button, x, y].map(|v| u16::from(v.saturating_sub(32)));
            return Parsed::Whole(mouse([button, x, y], false).map(Heard::Typed));
        }
        [b'[', f @ b'A'..=b'E'] => return Parsed::Whole(Some(typed(KeyCode::F(f - b'A' + 1)))),
        _ => {}
    }
    let Some((last, params)) = rest.split_last() else { return Parsed::More };
    match (last, params) {
        (0x20..=0x3f, _) => Parsed::More,
        (b'M' | b'm', [b'<', p @ ..]) => {
            Parsed::Whole(numbers(p).and_then(|n| mouse(n, *last == b'm')).map(Heard::Typed))
        }
        (b'M', p) => {
            let sent = numbers(p).and_then(|[b, x, y]| mouse([b.checked_sub(32)?, x, y], false));
            Parsed::Whole(sent.map(Heard::Typed))
        }
        (b'I', []) => Parsed::Whole(Some(Heard::Typed(Event::FocusGained))),
        (b'O', []) => Parsed::Whole(Some(Heard::Typed(Event::FocusLost))),
        (b'c', [b'?', ..]) => Parsed::Whole(Some(Heard::End)),
        (b'u', [b'?', ..]) => Parsed::Whole(Some(Heard::Keyboard)),
        (0x40..=0x7e, _) => Parsed::Whole(key(params, *last).map(Heard::Typed)),
        // a control character: the sequence was cut off
        _ => Parsed::Then(None, 1),
    }
}

fn numbers(params: &[u8]) -> Option<[u16; 3]> {
    let all: Vec<u16> = std::str::from_utf8(params).ok()?.split(';').map_while(|p| p.parse().ok()).collect();
    all.try_into().ok()
}

/// The mouse as crossterm tells it: the button with what is held, the column and the row, both from 1.
fn mouse([button, x, y]: [u16; 3], up: bool) -> Option<Event> {
    let which = match button & 3 {
        0 => MouseButton::Left,
        1 => MouseButton::Middle,
        _ => MouseButton::Right,
    };
    let kind = match ((button & 3) | ((button & 0xc0) >> 4), button & 0x20 != 0) {
        (0..=2, false) if up => MouseEventKind::Up(which),
        (0..=2, false) => MouseEventKind::Down(which),
        (0..=2, true) => MouseEventKind::Drag(which),
        (3, false) => MouseEventKind::Up(MouseButton::Left),
        (3..=5, true) => MouseEventKind::Moved,
        (4, false) => MouseEventKind::ScrollUp,
        (5, false) => MouseEventKind::ScrollDown,
        (6, false) => MouseEventKind::ScrollLeft,
        (7, false) => MouseEventKind::ScrollRight,
        _ => return None,
    };
    let mut modifiers = KeyModifiers::NONE;
    for (bit, m) in [(4, KeyModifiers::SHIFT), (8, KeyModifiers::ALT), (16, KeyModifiers::CONTROL)] {
        modifiers.set(m, button & bit != 0);
    }
    Some(Event::Mouse(MouseEvent { kind, column: x.checked_sub(1)?, row: y.checked_sub(1)?, modifiers }))
}

/// `ESC ]` and `rest`: the background, or Alt+] and what was typed after it.
fn osc(rest: &[u8]) -> Parsed {
    const HEAD: &[u8] = b"11;";
    let Some(body) = rest.strip_prefix(HEAD) else {
        if HEAD.starts_with(rest) {
            return Parsed::More;
        }
        let alt = KeyEvent::new(KeyCode::Char(']'), KeyModifiers::ALT);
        return Parsed::Then(Some(Heard::Typed(Event::Key(alt))), rest.len());
    };
    let ground = |b: &[u8]| Some(Heard::Ground(std::str::from_utf8(b).ok().and_then(colour)));
    match body {
        [b @ .., BEL] | [b @ .., ESC, b'\\'] => Parsed::Whole(ground(b)),
        // the end of the answer lost its second byte
        [b @ .., ESC, _] => Parsed::Then(ground(b), 2),
        _ if body.len() > LONGEST => Parsed::Whole(None),
        _ => Parsed::More,
    }
}

/// A key that types a character, or a control character.
fn character(got: &[u8]) -> Parsed {
    let ctrl = |c: u8| KeyEvent::new(KeyCode::Char(c as char), KeyModifiers::CONTROL);
    let key = match got[0] {
        b'\r' => KeyCode::Enter.into(),
        b'\t' => KeyCode::Tab.into(),
        0x7f => KeyCode::Backspace.into(),
        0 => ctrl(b' '),
        c @ 0x01..=0x1a => ctrl(c - 1 + b'a'),
        c @ 0x1c..=0x1f => ctrl(c - 0x1c + b'4'),
        _ => match std::str::from_utf8(got) {
            Ok(s) => {
                let c = s.chars().next().unwrap_or_default();
                let shift = if c.is_uppercase() { KeyModifiers::SHIFT } else { KeyModifiers::NONE };
                KeyEvent::new(KeyCode::Char(c), shift)
            }
            Err(e) if e.error_len().is_none() => return Parsed::More,
            // not text: what broke it stands by itself
            Err(_) => return Parsed::Then(None, usize::from(got.len() > 1)),
        },
    };
    Parsed::Whole(Some(Heard::Typed(Event::Key(key))))
}

/// The key of a sequence that ends in `last`, with `number;modifiers` before it. None: one nexo does not know.
fn key(params: &[u8], last: u8) -> Option<Event> {
    let mut numbers = std::str::from_utf8(params).ok()?.split(';').map(|p| p.parse::<u8>().ok());
    let (number, held) = (numbers.next().flatten(), numbers.next().flatten().unwrap_or(1).saturating_sub(1));
    let mut modifiers = KeyModifiers::NONE;
    for (bit, m) in [(1, KeyModifiers::SHIFT), (2, KeyModifiers::ALT), (4, KeyModifiers::CONTROL)] {
        modifiers.set(m, held & bit != 0);
    }
    let code = match (last, number) {
        (b'A', _) => KeyCode::Up,
        (b'B', _) => KeyCode::Down,
        (b'C', _) => KeyCode::Right,
        (b'D', _) => KeyCode::Left,
        (b'H', _) | (b'~', Some(1 | 7)) => KeyCode::Home,
        (b'F', _) | (b'~', Some(4 | 8)) => KeyCode::End,
        (b'P'..=b'S', _) => KeyCode::F(last - b'P' + 1),
        (b'~', Some(2)) => KeyCode::Insert,
        (b'~', Some(3)) => KeyCode::Delete,
        (b'~', Some(5)) => KeyCode::PageUp,
        (b'~', Some(6)) => KeyCode::PageDown,
        (b'~', Some(n @ 11..=15)) => KeyCode::F(n - 10),
        (b'~', Some(n @ 17..=21)) => KeyCode::F(n - 11),
        (b'~', Some(n @ 23..=24)) => KeyCode::F(n - 12),
        (b'Z', _) => {
            modifiers = KeyModifiers::SHIFT;
            KeyCode::BackTab
        }
        _ => return None,
    };
    Some(Event::Key(KeyEvent::new(code, modifiers)))
}

/// The colour of an answer: `rgb:RRRR/GGGG/BBBB` with 1 to 4 digits a channel, `rgba:` with an alpha that is left out,
/// or `#RRGGBB`.
fn colour(s: &str) -> Option<Rgb> {
    let channel = |h: &str| {
        if h.is_empty() || h.len() > 4 || !h.bytes().all(|b| b.is_ascii_hexdigit()) {
            return None;
        }
        let (v, most) = (u32::from_str_radix(h, 16).ok()?, (1u32 << (4 * h.len())) - 1);
        Some(((v * 255 + most / 2) / most) as u8)
    };
    let parts: Vec<&str> = if let Some(hex) = s.strip_prefix('#') {
        if !hex.is_ascii() || hex.is_empty() || hex.len() % 3 != 0 {
            return None;
        }
        let n = hex.len() / 3;
        vec![&hex[..n], &hex[n..2 * n], &hex[2 * n..]]
    } else if let Some(rgba) = s.strip_prefix("rgba:") {
        let parts: Vec<&str> = rgba.split('/').collect();
        (parts.len() == 4).then(|| parts[..3].to_vec())?
    } else {
        s.strip_prefix("rgb:")?.split('/').collect()
    };
    let [r, g, b] = parts[..] else { return None };
    Some((channel(r)?, channel(g)?, channel(b)?))
}

#[cfg(test)]
mod tests;
