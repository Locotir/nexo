use super::*;

const COLOUR: &str = "\x1b]11;rgb:0000/2b2b/3636\x07";
const END: &str = "\x1b[?62;22c";

fn key(code: KeyCode, modifiers: KeyModifiers) -> Heard {
    Heard::Typed(Event::Key(KeyEvent::new(code, modifiers)))
}

fn letter(c: char) -> Heard {
    key(KeyCode::Char(c), KeyModifiers::NONE)
}

/// What is heard in `bytes`, each of which comes just after the one before it.
fn heard(bytes: &str) -> Vec<Heard> {
    let mut r = Reader::on(-1, None);
    bytes.bytes().for_each(|b| r.take(b, true));
    assert!(r.got.is_empty(), "{bytes:?} leaves {:?}", r.got);
    r.ready.into()
}

#[test]
fn the_answers_are_taken_out_and_the_keys_around_them_stay_in_order() {
    let got = heard(&format!("a\r\x1b[?1u\x1b[A{COLOUR}\u{e9}b{END}"));
    let expected = [
        letter('a'),
        typed(KeyCode::Enter),
        Heard::Keyboard,
        typed(KeyCode::Up),
        Heard::Ground(Some((0, 0x2b, 0x36))),
        letter('\u{e9}'),
        letter('b'),
        Heard::End,
    ];
    assert_eq!(got, expected);
}

#[test]
fn keys_are_the_ones_crossterm_makes() {
    use KeyCode::*;
    let (none, shift, alt, ctrl) = (KeyModifiers::NONE, KeyModifiers::SHIFT, KeyModifiers::ALT, KeyModifiers::CONTROL);
    for (bytes, code, m) in [
        ("A", Char('A'), shift),
        ("\t", Tab, none),
        ("\x7f", Backspace, none),
        ("\x03", Char('c'), ctrl),
        ("\n", Char('j'), ctrl),
        ("\0", Char(' '), ctrl),
        ("\x1f", Char('7'), ctrl),
        ("\x1bb", Char('b'), alt),
        ("\x1bB", Char('B'), alt | shift),
        ("\x1b\x7f", Backspace, alt),
        ("\x1bOA", Up, none),
        ("\x1bOR", F(3), none),
        ("\x1b[1;5D", Left, ctrl),
        ("\x1b[1;2H", Home, shift),
        ("\x1b[Z", BackTab, shift),
        ("\x1b[3~", Delete, none),
        ("\x1b[5;3~", PageUp, alt),
        ("\x1b[15~", F(5), none),
        ("\x1b[24~", F(12), none),
    ] {
        assert_eq!(heard(bytes), [key(code, m)], "{bytes:?}");
    }
    assert_eq!(heard("\x1b[200~one\rtwo\x1b[201~"), [Heard::Typed(Event::Paste("one\rtwo".into()))]);
}

#[test]
fn the_mouse_and_the_focus_are_the_ones_crossterm_makes() {
    let none = KeyModifiers::NONE;
    for (bytes, kind, column, row, modifiers) in [
        ("\x1b[<0;10;12M", MouseEventKind::Down(MouseButton::Left), 9, 11, none),
        ("\x1b[<0;10;12m", MouseEventKind::Up(MouseButton::Left), 9, 11, none),
        ("\x1b[<34;1;300M", MouseEventKind::Drag(MouseButton::Right), 0, 299, none),
        ("\x1b[<35;10;12M", MouseEventKind::Moved, 9, 11, none),
        ("\x1b[<80;3;4M", MouseEventKind::ScrollUp, 2, 3, KeyModifiers::CONTROL),
        ("\x1b[97;3;4M", MouseEventKind::ScrollDown, 2, 3, none),
        ("\x1b[M #$", MouseEventKind::Down(MouseButton::Left), 2, 3, none),
    ] {
        let mouse = MouseEvent { kind, column, row, modifiers };
        assert_eq!(heard(bytes), [Heard::Typed(Event::Mouse(mouse))], "{bytes:?}");
    }
    assert_eq!(heard("\x1b[I\x1b[O"), [Heard::Typed(Event::FocusGained), Heard::Typed(Event::FocusLost)]);
    assert_eq!(heard("\x1b[[B"), [typed(KeyCode::F(2))]);
}

#[test]
fn what_was_read_is_handed_on_when_the_reading_stops() {
    let mut r = Reader::on(-1, None);
    "\x1b[200~half".bytes().for_each(|b| r.take(b, true));
    assert_eq!(r.give_up(), Some(Event::Paste("half".into())));
    r.take(b'a', true);
    assert_eq!(r.rest(), [Event::Key(KeyCode::Char('a').into())]);
}

#[test]
fn a_sequence_nexo_does_not_know_is_never_typed() {
    for bytes in ["\x1b[<35;10M", "\x1b[99;5u", "\x1b[?997;1n", "\x1b[<0;0;4M"] {
        assert_eq!(heard(bytes), [], "{bytes:?}");
    }
    let long = format!("\x1b]11;{}", "1".repeat(LONGEST + 1));
    assert_eq!(heard(&long), []);
    // one that was cut off takes nothing of the next with it
    assert_eq!(heard("\x1b[1;\x1b[A"), [typed(KeyCode::Up)]);
}

#[test]
fn a_key_that_looks_like_the_start_of_an_answer_is_a_key() {
    let alt_bracket = key(KeyCode::Char(']'), KeyModifiers::ALT);
    let ground = Heard::Ground(Some((0, 0x2b, 0x36)));
    assert_eq!(heard(&format!("\x1b]{COLOUR}{END}")), [alt_bracket.clone(), ground.clone(), Heard::End]);
    assert_eq!(heard("\x1b]1x"), [alt_bracket, letter('1'), letter('x')]);
    assert_eq!(heard(&format!("\x1b{COLOUR}")), [typed(KeyCode::Esc), ground]);
    // Esc, then a letter at a hand's pace: two keys, not Alt
    let mut r = Reader::on(-1, None);
    r.take(ESC, false);
    r.take(b'x', false);
    assert_eq!(r.ready, [typed(KeyCode::Esc), letter('x')]);
}

#[test]
fn an_answer_with_a_pause_after_its_first_byte_is_still_an_answer() {
    for answer in [COLOUR, END, "\x1b]11;rgb:00/2b/36\x1b\\"] {
        let mut r = Reader::on(-1, None);
        answer.bytes().for_each(|b| r.take(b, false));
        assert_eq!(r.ready.len(), 1, "{answer:?}: {:?}", r.ready);
        assert!(!matches!(r.ready[0], Heard::Typed(_)), "{answer:?}");
    }
}

#[test]
fn sixteen_and_eight_bits_a_channel_are_the_same_colour() {
    assert_eq!(colour("rgb:2727/2828/2222"), Some((0x27, 0x28, 0x22)));
    assert_eq!(colour("rgb:27/28/22"), Some((0x27, 0x28, 0x22)));
    assert_eq!(colour("rgba:2727/2828/2222/ffff"), Some((0x27, 0x28, 0x22)));
    assert_eq!(colour("rgb:f/f/0"), Some((255, 255, 0)));
    assert_eq!(colour("#fdf6e3"), Some((0xfd, 0xf6, 0xe3)));
    for bad in ["rgb:+1/00/00", "rgb:00/00", "?", "", "#ff"] {
        assert_eq!(colour(bad), None, "{bad:?}");
    }
}

/// A pipe in the place of the terminal.
struct Line([i32; 2]);

impl Line {
    fn new() -> Line {
        let mut fds = [0; 2];
        // SAFETY: a fresh pipe for the test
        assert_eq!(unsafe { libc::pipe(fds.as_mut_ptr()) }, 0);
        Line(fds)
    }

    fn put(&self, b: &[u8]) {
        // SAFETY: writes from a valid buffer
        assert_eq!(unsafe { libc::write(self.0[1], b.as_ptr().cast(), b.len()) }, b.len() as isize);
    }
}

impl Drop for Line {
    fn drop(&mut self) {
        // SAFETY: closes the test's own pipe
        self.0.iter().for_each(|fd| _ = unsafe { libc::close(*fd) });
    }
}

#[test]
fn keys_before_the_answer_are_handed_on_and_silence_ends_the_wait_in_time() {
    let line = Line::new();
    let mut r = Reader::on(line.0[0], None);
    // two keys then the answer: both keys go on, the answer ends the wait at once
    line.put(format!("ab{END}later").as_bytes());
    let t = Instant::now();
    let far = t + Duration::from_secs(5);
    assert_eq!([r.next(far), r.next(far), r.next(far)], [letter('a'), letter('b'), Heard::End]);
    assert!(t.elapsed() < Duration::from_millis(500), "{:?}", t.elapsed());
    // what follows the end was left for the next reader
    let mut rest = [0u8; 16];
    // SAFETY: reads into a valid buffer
    assert_eq!(unsafe { libc::read(line.0[0], rest.as_mut_ptr().cast(), rest.len()) }, 5);
    assert_eq!(&rest[..5], b"later");
    // a key, then silence: the key goes on and the wait ends at the bound, not later
    line.put(b"x");
    let t = Instant::now();
    let until = t + Duration::from_millis(80);
    assert_eq!([r.next(until), r.next(until)], [letter('x'), Heard::Quiet]);
    let waited = t.elapsed();
    assert!(waited >= Duration::from_millis(70) && waited < Duration::from_millis(1000), "{waited:?}");
}

#[test]
fn a_started_answer_is_waited_for_and_a_lone_esc_is_a_key_once_none_can_come() {
    let line = Line::new();
    let mut r = Reader::on(line.0[0], None);
    line.put(b"\x1b[?6");
    let t = Instant::now();
    assert_eq!(r.next(t), Heard::Quiet);
    assert!(t.elapsed() >= PAUSE - Duration::from_millis(20) && r.in_answer(), "{:?}", t.elapsed());
    line.put(b"2c\x1b");
    assert_eq!([r.next(t), r.next(t)], [Heard::End, Heard::Quiet]);
    assert_eq!(r.give_up().map(Heard::Typed), Some(typed(KeyCode::Esc)));
    assert!(!r.in_answer());
    line.put(b"\x1b]");
    assert_eq!(r.next(t), Heard::Quiet);
    assert_eq!(r.give_up().map(Heard::Typed), Some(key(KeyCode::Char(']'), KeyModifiers::ALT)));
    assert_eq!(r.give_up(), None);
}

/// A key that is held, or an answer that drips in, does not hold the start.
#[test]
fn the_reading_ends_at_its_limit_though_bytes_keep_coming() {
    let line = Line::new();
    line.put(&[b'a'; 4096]);
    let mut r = Reader::on(line.0[0], None);
    let t = Instant::now();
    r.limit = Some(t);
    assert_eq!(r.next(t + Duration::from_secs(5)), Heard::Quiet);
    // in the middle of an answer too, where a pause is waited for otherwise
    let line = Line::new();
    line.put(b"\x1b]1");
    let mut r = Reader::on(line.0[0], None);
    r.limit = Some(Instant::now() + Duration::from_millis(100));
    assert_eq!(r.next(t), Heard::Quiet);
    assert!(t.elapsed() < PAUSE, "{:?}", t.elapsed());
}
