//! The terminal's own background. nexo asks for it once, when it first takes the terminal: before a thread reads keys
//! and before anything is drawn. The answer comes back among what the person types, so the descriptor is read here byte
//! by byte ([`reader`]) until every answer has come, in any order, or none can come any more (`LATE`): no byte of an
//! answer is a key, and what was typed meanwhile goes to the interface first, in order.

#[cfg(unix)]
mod reader;

use crossterm::event::Event;

type Rgb = (u8, u8, u8);

/// The background the terminal said it has.
#[cfg(all(unix, not(test)))]
pub fn known() -> Option<Rgb> {
    asking::GROUND.get().copied()
}

/// A Windows console is not asked.
#[cfg(all(not(unix), not(test)))]
pub fn known() -> Option<Rgb> {
    None
}

#[cfg(test)]
thread_local! {
    /// Tests share the process, so each has the ground of its own thread: the one `nexo` was drawn on, or what it sets.
    pub(crate) static KNOWN: std::cell::Cell<Option<Rgb>> = const { std::cell::Cell::new(Some((0x27, 0x28, 0x22))) };
}

#[cfg(test)]
pub fn known() -> Option<Rgb> {
    KNOWN.get()
}

/// A key or a paste typed while the terminal was asked, and whether it came by itself: a hand's pace, not a paste's.
pub(crate) type Early = (Event, bool);

#[cfg(unix)]
pub(crate) use asking::{ask, finish, has_input, let_go, owed, settle, take_typed};

#[cfg(not(unix))]
pub(crate) fn take_typed() -> Vec<Early> {
    Vec::new()
}

#[cfg(not(unix))]
pub(crate) fn has_input() -> bool {
    false
}

#[cfg(unix)]
mod asking {
    use std::io::Write;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::{Mutex, MutexGuard, OnceLock};
    use std::time::{Duration, Instant};

    use super::reader::{Heard, Reader};
    use super::{Early, Event, Rgb};

    /// Whether the terminal has the kitty keyboard protocol, then its attributes. Every terminal answers the second one,
    /// so that answer is the end of the first.
    const KEYBOARD: &[u8] = b"\x1b[?u\x1b[c";
    /// The background, with the same end. BEL and not `ESC \`: a terminal answers with the end it was asked with, and
    /// rxvt-unicode 9.31 cuts the other one short.
    const BACKGROUND: &[u8] = b"\x1b]11;?\x07\x1b[c";
    /// How long the first answer may take: a terminal that says nothing is not asked for its background.
    const FIRST: Duration = Duration::from_millis(200);
    /// How long the start waits for the second one, on a terminal that has just answered.
    const SECOND: Duration = Duration::from_secs(1);
    /// The longest start in all, even when bytes keep coming in: what comes later is read by the thread of the keys.
    const WHOLE: Duration = Duration::from_millis(1500);
    /// How long after the question an answer may still come, in any order. Until then what is typed is read here, after that by
    /// crossterm, which would type an answer. An Esc may be the first byte of one: it waits for the next key, for an
    /// answer (when only the colour is missing, `Reader` asks for a new end mark) or for the end of this time.
    const LATE: Duration = Duration::from_secs(5);
    /// A nexo that ends this long after the question does not wait for an answer.
    const ENDING: Duration = Duration::from_secs(3);
    /// Nor longer than this for a colour once the end mark has come: only a few terminals send it after that.
    const AFTER: Duration = Duration::from_millis(100);
    /// Keys closer than this are one burst, as for the run loop (`Keys::paste_batch`).
    const BURST: Duration = Duration::from_millis(8);

    pub(super) static GROUND: OnceLock<Rgb> = OnceLock::new();
    /// What the person typed while the terminal was asked.
    static TYPED: Mutex<Vec<Early>> = Mutex::new(Vec::new());
    /// An answer that is still to come: the thread of the keys reads through it, and crossterm not before its end.
    static OWED: AtomicBool = AtomicBool::new(false);
    static READER: Mutex<Option<Reader>> = Mutex::new(None);
    /// `settle` reads: the thread of the keys stops.
    static LEAVING: AtomicBool = AtomicBool::new(false);
    /// Typed when the one who asked for the keys had gone (the question about trust): for the next one.
    static LEFT: Mutex<Vec<Event>> = Mutex::new(Vec::new());

    fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
        m.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Asks the terminal, in raw mode, and gives back whether it has the kitty keyboard protocol. Called once.
    pub(crate) fn ask(out: &mut impl Write) -> std::io::Result<bool> {
        let Some(mut reader) = Reader::of_the_terminal() else { return Ok(false) };
        reader.limit = Some(reader.asked + WHOLE);
        let (mut keyboard, mut typed, mut last) = (false, Vec::new(), Instant::now());
        let mut hear = |reader: &mut Reader, wait: Duration| {
            let until = Instant::now() + wait;
            loop {
                match reader.next(until) {
                    Heard::Typed(e) => {
                        typed.push((e, last.elapsed() > BURST));
                        last = Instant::now();
                    }
                    Heard::Keyboard => keyboard = true,
                    Heard::Ground(None) => {}
                    Heard::Ground(Some(g)) => _ = GROUND.set(g),
                    end => return end,
                }
            }
        };
        out.write_all(KEYBOARD)?;
        out.flush()?;
        let mut end = hear(&mut reader, FIRST);
        let var = |k: &str| std::env::var(k).unwrap_or_default();
        if end == Heard::End && !nexo_core::env::no_color() && answers_in_order(var) {
            out.write_all(BACKGROUND)?;
            out.flush()?;
            reader.ends += 1;
            reader.colour = true;
            end = hear(&mut reader, SECOND);
        }
        reader.limit = None;
        // the inline mode asks where the cursor is, now and at each new size: that answer is for crossterm, so nothing
        // may read beside it. It comes after the ones asked for here, and crossterm drops an end mark by itself
        let inline = crate::terminal::inline();
        if inline {
            typed.extend(reader.give_up().map(|e| (e, true)));
        }
        let owed = !inline && end != Heard::Gone && !reader.done();
        *lock(&TYPED) = typed;
        *lock(&READER) = owed.then_some(reader);
        OWED.store(owed, Ordering::Release);
        Ok(keyboard)
    }

    /// Whether the question about the background is safe here: its answer must come before the end mark. The Linux
    /// console prints what it does not know. GNU screen answers the end mark itself and hands the question on, so the
    /// answer comes after it; so may a Windows console under a terminal other than its own.
    fn answers_in_order(var: impl Fn(&str) -> String) -> bool {
        let (term, is_set) = (var("TERM"), |k: &str| !var(k).is_empty());
        let screen =
            if is_set("STY") { !term.starts_with("tmux") } else { term.starts_with("screen") && !is_set("TMUX") };
        let foreign_console = is_set("WSL_DISTRO_NAME") && !is_set("WT_SESSION") && !is_set("TMUX");
        !matches!(term.as_str(), "" | "linux" | "dumb") && !screen && !foreign_console
    }

    /// What was typed while the terminal was asked, in order.
    pub(crate) fn take_typed() -> Vec<Early> {
        std::mem::take(&mut lock(&TYPED))
    }

    /// Whether crossterm must not read the terminal yet, or keys wait that come before what it would read.
    pub(crate) fn has_input() -> bool {
        owed() || !lock(&TYPED).is_empty() || !lock(&LEFT).is_empty()
    }

    /// Whether an answer is still to come.
    pub(crate) fn owed() -> bool {
        OWED.load(Ordering::Acquire)
    }

    /// On the thread that reads keys: hands them to `forward` up to the end of an answer that is still to come. A
    /// background that comes this late is not used. False when `forward` wants no more; no reading while `paused`.
    pub(crate) fn finish(paused: &AtomicBool, mut forward: impl FnMut(Event) -> bool) -> bool {
        // what is not wanted any more stays for the next one, in order
        let mut hand_on = |keys: Vec<Event>| {
            let mut wanted = true;
            for e in keys {
                wanted = wanted && forward(e.clone());
                if !wanted {
                    lock(&LEFT).push(e);
                }
            }
            wanted
        };
        // crossterm tells a new size of the window only while it reads
        let size = || crossterm::terminal::window_size().ok().map(|s| (s.columns, s.rows));
        let mut seen = size();
        while owed() {
            if LEAVING.load(Ordering::Acquire) {
                return false;
            }
            if paused.load(Ordering::Acquire) {
                std::thread::sleep(Duration::from_millis(50));
                continue;
            }
            let mut held = lock(&READER);
            let Some(reader) = held.as_mut() else { break };
            let mut keys = take_left();
            let heard = reader.next(Instant::now() + AFTER);
            // never in the middle of a paste or of an answer, unless it stopped there
            let stops = heard == Heard::Quiet || !reader.in_answer();
            let end = heard == Heard::Gone || reader.done() || (stops && reader.asked.elapsed() >= LATE);
            if let Heard::Typed(e) = heard {
                keys.push(e);
            }
            if end {
                keys.extend(reader.give_up());
                keys.extend(reader.rest());
            }
            let now = size();
            if let Some((columns, rows)) = now.filter(|_| now != seen) {
                keys.push(Event::Resize(columns, rows));
            }
            seen = now;
            let wanted = hand_on(keys);
            if end {
                *held = None;
                OWED.store(false, Ordering::Release);
            }
            if !wanted {
                return false;
            }
        }
        let left = take_left();
        hand_on(left)
    }

    /// The inline mode asks where the cursor is, and that answer is for crossterm: a reader that the question about trust
    /// left behind reads no more, and what it held back is the first key.
    pub(crate) fn let_go() {
        let mut held = lock(&READER);
        if let Some(mut reader) = held.take() {
            let mut left = lock(&LEFT);
            left.extend(reader.give_up());
            left.extend(reader.rest());
        }
        OWED.store(false, Ordering::Release);
    }

    fn take_left() -> Vec<Event> {
        std::mem::take(&mut lock(&LEFT))
    }

    /// Before the terminal goes back to the shell: a moment for an answer still to come, or the shell would get it.
    /// It reads by itself, and the thread of the keys no more.
    pub(crate) fn settle() {
        LEAVING.store(true, Ordering::Release);
        read_what_comes();
        LEAVING.store(false, Ordering::Release);
    }

    fn read_what_comes() {
        let start = Instant::now();
        let until = start + SECOND;
        while owed() && Instant::now() < until {
            let Ok(mut held) = READER.try_lock() else {
                std::thread::sleep(Duration::from_millis(10));
                continue;
            };
            let Some(reader) = held.as_mut() else { return };
            let mut until = if reader.asked_again { until } else { until.min(reader.asked + ENDING) };
            if reader.ends == 0 && !reader.in_answer() {
                until = until.min(start.max(reader.last) + AFTER);
            }
            if Instant::now() >= until {
                return;
            }
            reader.limit = Some(until);
            let heard = reader.next(until);
            reader.limit = None;
            let end = heard == Heard::Gone || reader.done();
            if let Heard::Typed(e) = heard {
                lock(&LEFT).push(e);
            }
            if end {
                *held = None;
                OWED.store(false, Ordering::Release);
            }
        }
    }

    #[cfg(test)]
    static ONE_AT_A_TIME: Mutex<()> = Mutex::new(());

    /// Over a slow connection the answer comes when the keys are read already: nothing of it is typed, and the keys, a
    /// paste and the mouse around it all arrive.
    #[cfg(test)]
    #[test]
    fn a_late_answer_takes_no_key_no_paste_and_no_mouse_with_it() {
        use std::os::fd::AsRawFd;
        let _one = lock(&ONE_AT_A_TIME);
        let (mut terminal, nexo) = std::os::unix::net::UnixStream::pair().unwrap();
        *lock(&READER) = Some(Reader::on(nexo.as_raw_fd(), None));
        OWED.store(true, Ordering::Release);
        let sent = "a\x1b[200~1 y\x1b[201~\x1b[<0;3;4M\x1b[?1ub\x1b[?62;22cc";
        terminal.write_all(sent.as_bytes()).unwrap();
        let mut got = Vec::new();
        assert!(finish(&AtomicBool::new(false), |e| {
            got.push(e);
            true
        }));
        let key = |c: char| Event::Key(crossterm::event::KeyCode::Char(c).into());
        assert_eq!(got.len(), 4, "{got:?}");
        assert_eq!((&got[0], &got[1], &got[3]), (&key('a'), &Event::Paste("1 y".into()), &key('b')));
        assert!(matches!(&got[2], Event::Mouse(m) if (m.column, m.row) == (2, 3)), "{got:?}");
    }

    /// A terminal that answers the end mark first: its colour is an answer too, whole, cut anywhere or after a pause.
    #[cfg(test)]
    #[test]
    fn a_colour_that_comes_after_the_end_mark_is_never_typed() {
        use std::os::fd::AsRawFd;
        let _one = lock(&ONE_AT_A_TIME);
        let colour = "\x1b]11;rgb:1111/1111/1111\x07";
        for at in 0..colour.len() {
            let (mut terminal, nexo) = std::os::unix::net::UnixStream::pair().unwrap();
            let mut reader = Reader::on(nexo.as_raw_fd(), None);
            reader.colour = true;
            *lock(&READER) = Some(reader);
            OWED.store(true, Ordering::Release);
            terminal.write_all(format!("a\x1b[?62;22cb{}", &colour[..at]).as_bytes()).unwrap();
            let rest = format!("{}1", &colour[at..]);
            let late = std::thread::spawn(move || {
                std::thread::sleep(Duration::from_millis(80));
                terminal.write_all(rest.as_bytes()).unwrap();
                terminal
            });
            let mut got = Vec::new();
            assert!(finish(&AtomicBool::new(false), |e| {
                got.push(e);
                true
            }));
            assert_eq!(got, ['a', 'b'].map(|c| Event::Key(crossterm::event::KeyCode::Char(c).into())), "cut at {at}");
            late.join().unwrap();
        }
    }

    /// Only the colour is missing. An Esc is handed on once, as soon as the terminal has answered a new end mark; the
    /// first byte of a colour never is, however long the rest of it takes.
    #[cfg(test)]
    #[test]
    fn an_esc_does_not_wait_for_a_colour_that_never_comes() {
        use crossterm::event::KeyCode;
        use std::io::Read;
        use std::os::fd::AsRawFd;
        let _one = lock(&ONE_AT_A_TIME);
        for (rest, keys) in [("", &[KeyCode::Esc, KeyCode::Char('b')][..]), ("]11;rgb:1/1/1\x07", &[][..])] {
            let (mut terminal, nexo) = std::os::unix::net::UnixStream::pair().unwrap();
            terminal.set_read_timeout(Some(Duration::from_secs(2))).unwrap();
            let mut reader = Reader::on(nexo.as_raw_fd(), None);
            (reader.ends, reader.colour) = (0, true);
            let mut out = nexo.try_clone().unwrap();
            reader.ask_end = Some(Box::new(move || out.write_all(b"\x1b[c").unwrap()));
            *lock(&READER) = Some(reader);
            OWED.store(true, Ordering::Release);
            let start = Instant::now();
            terminal.write_all(b"\x1b").unwrap();
            let answers = std::thread::spawn(move || {
                let mut asked = [0; 3];
                terminal.read_exact(&mut asked).unwrap();
                assert_eq!(&asked, b"\x1b[c");
                std::thread::sleep(Duration::from_millis(80));
                terminal.write_all(format!("{rest}\x1b[?62;22cb").as_bytes()).unwrap();
                terminal
            });
            let mut got = Vec::new();
            // after `b` nobody listens; with the colour all has come, and `b` is left for crossterm
            finish(&AtomicBool::new(false), |e| {
                got.push(e);
                got.len() < 2
            });
            let terminal = answers.join().unwrap();
            assert_eq!(got, keys.iter().map(|k| Event::Key((*k).into())).collect::<Vec<_>>(), "{rest:?}");
            assert_eq!(owed(), rest.is_empty());
            assert!(start.elapsed() < Duration::from_secs(2), "{:?}", start.elapsed());
            drop(terminal);
            *lock(&READER) = None;
            OWED.store(false, Ordering::Release);
            lock(&LEFT).clear();
        }
    }

    /// Once the end mark has come nexo ends soon, though the thread of the keys reads; before that it waits.
    #[cfg(test)]
    #[test]
    fn the_end_waits_for_the_end_mark_and_hardly_for_a_colour_after_it() {
        use std::os::fd::AsRawFd;
        let _one = lock(&ONE_AT_A_TIME);
        for ends in [0, 1] {
            let (mut terminal, nexo) = std::os::unix::net::UnixStream::pair().unwrap();
            let mut reader = Reader::on(nexo.as_raw_fd(), None);
            (reader.ends, reader.colour) = (ends, true);
            *lock(&READER) = Some(reader);
            OWED.store(true, Ordering::Release);
            let keys = std::thread::spawn(|| finish(&AtomicBool::new(false), |_| true));
            let answers = std::thread::spawn(move || {
                std::thread::sleep(Duration::from_millis(400));
                if ends == 1 {
                    terminal.write_all(b"\x1b]11;rgb:1/1/1\x07\x1b[?62;22c").unwrap();
                }
                terminal
            });
            std::thread::sleep(Duration::from_millis(50));
            let start = Instant::now();
            settle();
            let took = start.elapsed();
            assert_eq!(owed(), ends == 0, "the answer was taken when it was to come");
            assert!(ends == 1 || took < Duration::from_millis(600), "{took:?}");
            let _terminal = answers.join().unwrap();
            // a thread that did not see the end of nexo ends here
            OWED.store(false, Ordering::Release);
            keys.join().unwrap();
            *lock(&READER) = None;
        }
    }

    /// Nothing answers: after `LATE` crossterm reads again, and what was half typed is handed on.
    #[cfg(test)]
    #[test]
    fn a_terminal_that_never_answers_is_not_read_here_for_ever() {
        use std::os::fd::AsRawFd;
        let _one = lock(&ONE_AT_A_TIME);
        let (mut terminal, nexo) = std::os::unix::net::UnixStream::pair().unwrap();
        let mut reader = Reader::on(nexo.as_raw_fd(), None);
        reader.asked -= LATE;
        *lock(&READER) = Some(reader);
        OWED.store(true, Ordering::Release);
        terminal.write_all(b"\x1b").unwrap();
        let mut got = Vec::new();
        assert!(finish(&AtomicBool::new(false), |e| {
            got.push(e);
            true
        }));
        assert_eq!(got, [Event::Key(crossterm::event::KeyCode::Esc.into())]);
        assert!(!owed());
    }

    /// The one who asked about trust is gone when these keys come: the interface gets all of them, in order.
    #[cfg(test)]
    #[test]
    fn keys_nobody_wants_any_more_wait_for_the_next_one() {
        use std::os::fd::AsRawFd;
        let _one = lock(&ONE_AT_A_TIME);
        let (mut terminal, nexo) = std::os::unix::net::UnixStream::pair().unwrap();
        *lock(&READER) = Some(Reader::on(nexo.as_raw_fd(), None));
        OWED.store(true, Ordering::Release);
        let go = AtomicBool::new(false);
        let key = |c: char| Event::Key(crossterm::event::KeyCode::Char(c).into());
        terminal.write_all(b"a").unwrap();
        assert!(!finish(&go, |_| false));
        terminal.write_all(b"b").unwrap();
        assert!(!finish(&go, |_| false), "the key that was left and the new one are both kept");
        terminal.write_all(b"c\x1b]11;rgb:00/2b/36\x07\x1b[?62cd").unwrap();
        let mut got = Vec::new();
        let kept = |e| {
            got.push(e);
            true
        };
        assert!(finish(&go, kept) && !owed());
        assert_eq!(got, ['a', 'b', 'c'].map(key), "and `d`, after the end, is for crossterm");
    }

    #[cfg(test)]
    #[test]
    fn only_a_terminal_that_answers_in_order_is_asked() {
        let asked = |vars: &[(&str, &str)]| {
            answers_in_order(|k| vars.iter().find(|(n, _)| *n == k).map_or(String::new(), |(_, v)| v.to_string()))
        };
        let tmux = ("TMUX", "/tmp/tmux-1/default,1,0");
        for vars in [
            &[("TERM", "xterm-256color")][..],
            &[("TERM", "tmux-256color"), tmux],
            &[("TERM", "screen-256color"), tmux],
            &[("TERM", "tmux-256color"), tmux, ("STY", "1.pts")],
            &[("TERM", "xterm-256color"), ("WSL_DISTRO_NAME", "u"), ("WT_SESSION", "g")],
        ] {
            assert!(asked(vars), "{vars:?}");
        }
        for vars in [
            &[][..],
            &[("TERM", "linux")],
            &[("TERM", "dumb")],
            &[("TERM", "xterm-256color"), ("STY", "1.pts")],
            &[("TERM", "screen.xterm-256color"), tmux, ("STY", "1.pts")],
            &[("TERM", "screen.xterm-256color")],
            &[("TERM", "xterm-256color"), ("WSL_DISTRO_NAME", "u")],
        ] {
            assert!(!asked(vars), "{vars:?}");
        }
    }
}
