//! nexo asks the terminal for its background once, at the start: the real binary on a terminal played by the test, which
//! answers whole, in pieces, late or never while a person types.
#![cfg(target_os = "linux")]

use std::io::{Read, Write};
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
use std::os::unix::process::CommandExt;
use std::process::{Child, Command};
use std::sync::mpsc::Receiver;
use std::time::{Duration, Instant};

const KEYBOARD: &str = "\x1b[?u\x1b[c";
const QUESTION: &str = "\x1b]11;?\x07\x1b[c";
/// What a terminal answers to `CSI c`.
const END: &str = "\x1b[?62;22c";
const COLOUR: &str = "\x1b]11;rgb:0000/2b2b/3636\x07";
const INLINE: (&str, &str) = ("NEXO_INLINE", "1");
/// The inline mode asks where the cursor is.
const WHERE: &str = "\x1b[6n";
const BLUE: Option<(u8, u8, u8)> = Some((0x00, 0x2b, 0x36));

struct Screen {
    child: Child,
    keys: std::fs::File,
    rx: Receiver<Vec<u8>>,
    seen: String,
    started: Instant,
    /// The side the shell would read once nexo has ended.
    shell: std::fs::File,
    home: tempfile::TempDir,
}

impl Drop for Screen {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

/// What the person sent in the one session below `folder`, in order, without the time nexo puts before it.
fn requests(folder: &std::path::Path) -> Vec<String> {
    let files = std::fs::read_dir(folder).into_iter().flatten().flatten().map(|f| f.path());
    let session =
        files.filter(|p| p.extension().is_some_and(|e| e == "jsonl")).find_map(|p| std::fs::read_to_string(p).ok());
    let lines = session.unwrap_or_default();
    let texts = lines.lines().filter_map(|l| {
        let entry: serde_json::Value = serde_json::from_str(l).ok()?;
        let message = entry.get("message").filter(|m| m["role"] == "user")?;
        message["content"][0]["text"].as_str().map(str::to_string)
    });
    texts.map(|t| t.rsplit_once("[the person's message]\n").map_or(t.clone(), |(_, sent)| sent.to_string())).collect()
}

impl Screen {
    fn start(vars: &[(&str, &str)], args: &[&str]) -> Screen {
        Screen::start_in("", vars, args)
    }

    /// In the folder `project`, which has something to trust when it is not the home folder.
    fn start_in(project: &str, vars: &[(&str, &str)], args: &[&str]) -> Screen {
        let home = tempfile::tempdir().unwrap();
        let folder = home.path().join(project);
        if !project.is_empty() {
            std::fs::create_dir_all(folder.join(".nexo/commands")).unwrap();
            std::fs::write(folder.join(".nexo/commands/check.md"), "check it").unwrap();
        }
        let script = home.path().join("script.json");
        let config =
            "provider = \"mock\"\nmodel = \"mock\"\n[providers.mock]\nprotocol = \"mock\"\nmodels = [\"mock\"]\n\
                      [permissions]\nmode = \"ask\"\n[ui]\nanimations = false\n";
        // with a request on the command line the model asks for a command at once
        let extra = format!("[providers.mock.extra]\nscript = \"{}\"\n", script.display());
        let config =
            if args.iter().all(|a| a.starts_with('-')) { config.to_string() } else { format!("{config}{extra}") };
        std::fs::write(home.path().join("config.toml"), config).unwrap();
        let ask =
            r#"[[{"tool": {"id": "t1", "name": "bash", "args": {"command": "touch allowed"}}}], [{"text": "ok"}]]"#;
        std::fs::write(&script, ask).unwrap();
        let (mut master, mut slave) = (0, 0);
        let size = libc::winsize { ws_row: 40, ws_col: 120, ws_xpixel: 0, ws_ypixel: 0 };
        // SAFETY: openpty fills two descriptors; the null name and termios pointers are allowed
        let opened = unsafe { libc::openpty(&mut master, &mut slave, std::ptr::null_mut(), std::ptr::null(), &size) };
        assert_eq!(opened, 0, "openpty: {}", std::io::Error::last_os_error());
        // SAFETY: both were just opened and belong to nothing else
        let (master, slave) = unsafe { (OwnedFd::from_raw_fd(master), OwnedFd::from_raw_fd(slave)) };
        let shell = std::fs::File::from(slave.try_clone().unwrap());
        let started = Instant::now();
        let mut nexo = Command::new(env!("CARGO_BIN_EXE_nexo"));
        if vars.contains(&INLINE) || args.contains(&"--inline") {
            // away from the terminal of the tests, whose size it would read
            // SAFETY: runs in the forked child and only calls `setsid`, which is async-signal-safe
            unsafe { nexo.pre_exec(|| if libc::setsid() < 0 { Err(std::io::Error::last_os_error()) } else { Ok(()) }) };
        }
        let child = nexo
            .args(args)
            .current_dir(&folder)
            .env_clear()
            .envs([("PATH", "/usr/bin:/bin"), ("TERM", "xterm-256color"), ("COLORTERM", "truecolor")])
            .envs([("LANG", "C.UTF-8"), ("NEXO_NO_UPDATE_CHECK", "1")])
            .env("HOME", home.path())
            .env("NEXO_CONFIG_DIR", home.path())
            .env("NEXO_DATA_DIR", home.path().join("data"))
            .env("NEXO_CACHE_DIR", home.path().join("cache"))
            .envs(vars.iter().copied())
            .stdin(slave.try_clone().unwrap())
            .stdout(slave.try_clone().unwrap())
            .stderr(slave)
            .spawn()
            .expect("nexo runs");
        let keys = std::fs::File::from(master.try_clone().unwrap());
        let (tx, rx) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let (mut tty, mut buf) = (std::fs::File::from(master), [0u8; 4096]);
            while let Ok(n @ 1..) = tty.read(&mut buf) {
                let _ = tx.send(buf[..n].to_vec());
            }
        });
        Screen { child, keys, rx, seen: String::new(), started, shell, home }
    }

    /// A terminal that has answered the first question and was asked the second one.
    fn asked() -> Screen {
        let mut s = Screen::start(&[], &[]);
        s.until("the first question", |s| s.contains(KEYBOARD));
        s.send(END);
        s.until("the question about the background", |s| s.contains(QUESTION));
        s
    }

    /// As [`Screen::asked`], in a folder that nexo asks about: `answer` comes, and the question is on screen.
    fn asks_for_trust(answer: &str) -> Screen {
        let mut s = Screen::start_in("work", &[], &[]);
        s.until("the first question", |s| s.contains(KEYBOARD));
        s.send(END);
        s.until("the question about the background", |s| s.contains(QUESTION));
        s.send(answer);
        s.shows("Yes,trustthisfolder");
        s
    }

    fn trusted(&self) -> bool {
        self.home.path().join("trusted-projects").exists()
    }

    /// The question about trust is still there, and a person answers it.
    fn trusts(&mut self) {
        assert!(!self.trusted(), "it was answered already");
        self.types(&["y"]);
        let file = self.home.path().join("trusted-projects");
        self.until("the folder is trusted", |_| file.exists());
    }

    fn send(&mut self, bytes: &str) {
        self.keys.write_all(bytes.as_bytes()).unwrap();
    }

    /// Keys at a hand's pace: a burst of them is taken for a paste.
    fn types(&mut self, keys: &[&str]) {
        for k in keys {
            self.send(k);
            std::thread::sleep(Duration::from_millis(25));
        }
    }

    fn drain_frames(&mut self) {
        for piece in self.rx.try_iter() {
            self.seen.push_str(&String::from_utf8_lossy(&piece));
        }
    }

    /// Reads until what nexo wrote passes `done`.
    fn until(&mut self, what: &str, done: impl Fn(&str) -> bool) {
        let end = Instant::now() + Duration::from_secs(30);
        loop {
            self.drain_frames();
            if done(&self.seen) {
                return;
            }
            assert!(Instant::now() < end, "never came: {what}\n{}", self.words());
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    /// The inline mode asks for the place of the cursor at the start and at each new size, and ends without that answer.
    /// More than once: whoever reads first has it.
    fn keeps_the_place_of_the_cursor(&mut self) {
        self.until("the place of the cursor", |s| s.contains(WHERE));
        self.send("\x1b[24;1R");
        self.until("the first frame", |s| s.contains("nexo"));
        for n in 1..=6 {
            let size = libc::winsize { ws_row: 40, ws_col: 120 - n, ws_xpixel: 0, ws_ypixel: 0 };
            // SAFETY: sets the size of the terminal this test owns
            assert_eq!(unsafe { libc::ioctl(self.keys.as_raw_fd(), libc::TIOCSWINSZ, &size) }, 0);
            self.send("a");
            self.until("the place of the cursor again", |s| s.matches(WHERE).count() > usize::from(n));
            self.send("\x1b[24;1R");
        }
        self.draft_is("aaaaaa");
    }

    fn words(&self) -> String {
        squeezed(&self.seen)
    }

    fn shows(&mut self, what: &str) {
        self.until(what, |s| squeezed(s).contains(what));
    }

    /// The last request is `text`, as the session keeps it. The reply that repeats it is no proof: a frame drawn between
    /// two of its words parts them on the screen.
    fn has_sent(&mut self, text: &str) {
        let sessions = self.home.path().join("data/sessions");
        self.until(&format!("the request {text:?}"), |_| requests(&sessions).last().is_some_and(|r| r == text));
    }

    // A redraw can split the word. Wait for its last letter against the reverse-video cursor,
    // then let a burst finish: even a paste still taking keys is drawn as it comes.
    fn enter_after(&mut self, key: &str, end: &str) {
        self.drain_frames();
        let start = self.seen.len();
        self.send(key);
        self.until("the end of the draft", |s| s[start..].contains(end));
        std::thread::sleep(Duration::from_millis(400));
        self.send("\r");
    }

    /// Sends what is typed after `typed` with Enter: nothing was lost or added.
    fn draft_is(&mut self, typed: &str) {
        self.until("the first frame", |s| s.contains("nexo"));
        self.enter_after("z", "z\x1b[7m ");
        self.has_sent(&format!("{typed}z"));
    }

    /// Opens a panel: it is painted as on `ground`, and with no colour of its own when that is not known.
    fn panel_is_on(&mut self, ground: Option<(u8, u8, u8)>) {
        self.until("the first frame", |s| s.contains("nexo"));
        self.types(&["/", "h", "e", "l"]);
        self.enter_after("p", "/help");
        self.shows("searchpastrequests");
        let olive = "48;2;43;44;38";
        assert!(!self.seen.contains(olive), "a drawn colour that is not the terminal's");
        // written `#RRGGBB`, or `Reset`
        let fill = nexo_tui::theme::Theme::nexo_on(ground, false).modal_bg.to_string();
        match u32::from_str_radix(fill.trim_start_matches('#'), 16) {
            Ok(n) => {
                let fill = format!("48;2;{};{};{}", n >> 16, n >> 8 & 0xff, n & 0xff);
                self.until(&fill, |s| s.contains(&fill));
            }
            Err(_) => assert!(ground.is_none(), "{ground:?} gives {fill}"),
        }
        self.no_answer_was_typed();
    }

    fn no_answer_was_typed(&self) {
        let words = self.words();
        for piece in ["rgb:", "11;", "2b2b", "3636", "62;22c"] {
            assert!(!words.contains(piece), "{piece} was typed: {words}");
        }
    }

    /// Ends nexo: what it left unread, which the shell would get.
    fn left_for_the_shell(&mut self) -> String {
        self.left_after(|| {})
    }

    /// As [`Screen::left_for_the_shell`], read only once `more` has come.
    fn left_after(&mut self, more: impl FnOnce()) -> String {
        self.send("\x04");
        let end = Instant::now() + Duration::from_secs(30);
        while self.child.try_wait().unwrap().is_none() {
            assert!(Instant::now() < end, "nexo did not end");
            std::thread::sleep(Duration::from_millis(5));
        }
        let fd = self.shell.as_raw_fd();
        // SAFETY: a zeroed termios filled by tcgetattr; all calls act on a descriptor this test owns
        unsafe {
            let mut t: libc::termios = std::mem::zeroed();
            assert_eq!(libc::tcgetattr(fd, &mut t), 0);
            libc::cfmakeraw(&mut t);
            assert_eq!(libc::tcsetattr(fd, libc::TCSANOW, &t), 0);
            libc::fcntl(fd, libc::F_SETFL, libc::O_NONBLOCK);
        }
        more();
        let mut buf = [0u8; 4096];
        let n = self.shell.read(&mut buf).unwrap_or(0);
        String::from_utf8_lossy(&buf[..n]).into_owned()
    }
}

fn squeezed(s: &str) -> String {
    nexo_tui::render::wrap::strip_escapes(s).split_whitespace().collect()
}

#[test]
fn panels_take_the_background_the_terminal_says_and_it_is_asked_once() {
    for (rgb, answer) in [
        ((0, 0, 0), "\x1b]11;rgb:0000/0000/0000\x07"),
        ((0x00, 0x2b, 0x36), "\x1b]11;rgb:00/2b/36\x1b\\"),
        ((255, 255, 255), "\x1b]11;rgb:ffff/ffff/ffff\x07"),
    ] {
        let mut s = Screen::asked();
        assert!(!s.seen.contains("nexo"), "nothing is drawn before the answer");
        s.send(&format!("{answer}{END}"));
        s.panel_is_on(Some(rgb));
        s.types(&["\x1b[O", "\x1b[I"]);
        std::thread::sleep(Duration::from_millis(300));
        s.until("anything", |_| true);
        assert_eq!(s.seen.matches("\x1b]11;?").count(), 1, "not again when the window has the focus back");
    }
}

#[test]
fn an_answer_cut_at_any_byte_is_whole_again_and_types_nothing() {
    let answer = format!("{COLOUR}{END}");
    for at in 1..answer.len() {
        let mut s = Screen::asked();
        s.send(&answer[..at]);
        std::thread::sleep(Duration::from_millis(120));
        s.send(&answer[at..]);
        s.panel_is_on(BLUE);
    }
}

#[test]
fn an_answer_cut_by_a_long_pause_types_nothing_either() {
    let answer = format!("{COLOUR}{END}");
    // after Esc, after `ESC ]`, in the colour, before the end and in it
    for at in [1, 2, 12, COLOUR.len(), COLOUR.len() + 1, COLOUR.len() + 4] {
        let mut s = Screen::asked();
        s.send(&answer[..at]);
        std::thread::sleep(Duration::from_millis(1600));
        s.send(&answer[at..]);
        // whole before the wait was over, it is used
        s.panel_is_on(if at >= COLOUR.len() { BLUE } else { None });
        // Ctrl+D ends nexo only with the panel closed
        s.types(&["\x1b"]);
        std::thread::sleep(Duration::from_millis(300));
        assert_eq!(s.left_for_the_shell(), "");
    }
}

#[test]
fn a_late_answer_is_taken_out_and_the_keys_around_it_stay() {
    let mut s = Screen::asked();
    s.until("the first frame", |s| s.contains("nexo"));
    s.types(&["a", "b"]);
    s.send(COLOUR);
    s.types(&["c"]);
    s.send(END);
    s.types(&["d"]);
    s.draft_is("abcd");
    s.no_answer_was_typed();
    assert!(!s.seen.contains("48;2;43;44;38"));
}

/// Over a connection of 300 ms the start does not wait for the answer: it is taken out when it comes.
#[test]
fn an_answer_over_a_slow_connection_types_nothing_and_takes_no_key_with_it() {
    for at in [0, 1, 2, 5] {
        let mut s = Screen::start(&[], &[]);
        s.until("the first question", |s| s.contains(KEYBOARD));
        s.until("the first frame", |s| s.contains("nexo"));
        s.types(&["a", "\x1b[200~b c\x1b[201~"]);
        s.send(&END[..at]);
        std::thread::sleep(Duration::from_millis(120));
        s.send(&END[at..]);
        s.types(&["d"]);
        s.draft_is("ab cd");
        s.no_answer_was_typed();
        assert!(!s.seen.contains("]11;?"), "cut at {at}: too slow to be asked for its background");
    }
}

#[test]
fn an_answer_on_its_way_when_nexo_ends_does_not_reach_the_shell() {
    let mut s = Screen::asked();
    s.until("the first frame", |s| s.contains("nexo"));
    let mut keys = s.keys.try_clone().unwrap();
    let late = std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(500));
        keys.write_all(format!("{COLOUR}{END}").as_bytes()).unwrap();
    });
    // a nexo that ends before the answer would leave it to the shell
    let left = s.left_after(|| {
        late.join().unwrap();
        std::thread::sleep(Duration::from_millis(50));
    });
    assert_eq!(left, "");
}

#[test]
fn a_silent_terminal_is_asked_one_thing_and_starts_soon() {
    let mut s = Screen::start(&[], &[]);
    s.until("the first question", |s| s.contains(KEYBOARD));
    let asked = Instant::now();
    s.until("the first frame", |s| s.contains("nexo"));
    assert!(asked.elapsed() < Duration::from_secs(3), "{:?}, {:?} in all", asked.elapsed(), s.started.elapsed());
    s.panel_is_on(None);
    assert!(!s.seen.contains("]11;?"), "no answer to the first question, so no second one");
}

#[test]
fn a_terminal_that_answers_only_the_end_has_no_invented_fill() {
    let mut s = Screen::asked();
    s.send(END);
    s.panel_is_on(None);
}

#[test]
fn what_is_typed_before_the_answer_is_in_the_draft_in_order() {
    let mut s = Screen::asked();
    // letters, an arrow, a paste with a line end, and a letter after them
    s.types(&["a", "b", "\x1b[D", "\u{e9}", "\x1b[200~x y\x1b[201~", "\x1b[C", "c"]);
    s.send(&format!("{COLOUR}{END}"));
    s.draft_is("a\u{e9}x ybc");
    // and Enter sends, though the letters before it came while nobody read them
    let mut s = Screen::asked();
    s.types(&["o", "n", "e", "\r", "t", "w", "o"]);
    s.send(&format!("{COLOUR}{END}"));
    s.has_sent("one");
    s.draft_is("two");
}

#[test]
fn keys_between_two_answers_are_keys() {
    let mut s = Screen::start(&[], &[]);
    s.until("the first question", |s| s.contains(KEYBOARD));
    s.send(&format!("q{END}w"));
    s.until("the question about the background", |s| s.contains(QUESTION));
    s.send(&format!("e{COLOUR}r{END}t"));
    s.draft_is("qwert");
    s.no_answer_was_typed();
}

#[test]
fn tmux_is_asked_and_screen_which_answers_out_of_order_is_not() {
    let mut s = Screen::start(&[("TERM", "tmux-256color"), ("TMUX", "/tmp/tmux-1/default,1,0")], &[]);
    s.until("the first question", |s| s.contains(KEYBOARD));
    s.send("\x1b[?1;2;4c");
    s.until("the question about the background", |s| s.contains(QUESTION));
    s.send(&format!("{COLOUR}\x1b[?1;2;4c"));
    s.panel_is_on(BLUE);
    let mut s = Screen::start(&[("TERM", "screen.xterm-256color"), ("STY", "1.pts-1.host")], &[]);
    s.until("the first question", |s| s.contains(KEYBOARD));
    s.send("\x1b[?1;2c");
    s.panel_is_on(None);
    assert!(!s.seen.contains("]11;?"));
}

#[test]
fn inline_with_no_colour_the_place_of_the_cursor_is_not_taken_for_a_key() {
    let mut s = Screen::start(&[INLINE], &[]);
    s.until("the first question", |s| s.contains(KEYBOARD));
    s.send(END);
    s.until("the question about the background", |s| s.contains(QUESTION));
    s.send(END);
    s.keeps_the_place_of_the_cursor();
}

/// The question about trust comes first, on a screen of its own: its reader still waits for the colour.
#[test]
fn inline_after_the_trust_question_the_place_of_the_cursor_is_not_taken_for_a_key() {
    let mut s = Screen::start_in("work", &[], &["--inline"]);
    s.until("the first question", |s| s.contains(KEYBOARD));
    s.send(END);
    s.until("the question about the background", |s| s.contains(QUESTION));
    s.send(END);
    s.shows("Yes,trustthisfolder");
    std::thread::sleep(Duration::from_millis(600));
    s.trusts();
    s.keeps_the_place_of_the_cursor();
}

#[test]
fn the_first_key_after_the_trust_question_is_not_lost() {
    let mut s = Screen::asks_for_trust(&format!("{COLOUR}{END}"));
    std::thread::sleep(Duration::from_millis(600));
    s.trusts();
    s.until("the interface", |s| s.matches("\x1b[?1049h").count() == 2);
    s.draft_is("");
}

#[test]
fn a_sigterm_while_the_terminal_is_asked_gives_it_back() {
    for project in ["", "work"] {
        let mut s = Screen::start_in(project, &[], &[]);
        s.until("the first question", |s| s.contains(KEYBOARD));
        // SAFETY: a signal to the child this test started
        assert_eq!(unsafe { libc::kill(s.child.id() as libc::pid_t, libc::SIGTERM) }, 0);
        let end = Instant::now() + Duration::from_secs(30);
        while s.child.try_wait().unwrap().is_none() {
            assert!(Instant::now() < end, "nexo did not end");
            std::thread::sleep(Duration::from_millis(5));
        }
        // SAFETY: a zeroed termios filled by tcgetattr on a descriptor this test owns
        let mode = unsafe {
            let mut t: libc::termios = std::mem::zeroed();
            assert_eq!(libc::tcgetattr(s.shell.as_raw_fd(), &mut t), 0);
            t.c_lflag
        };
        assert_eq!(mode & (libc::ICANON | libc::ECHO), libc::ICANON | libc::ECHO, "{project:?}: still in raw mode");
    }
}

/// `1` is a yes, and a colour has many. It comes after the end mark, long after the question was drawn.
#[test]
fn an_answer_in_the_other_order_never_trusts_a_folder() {
    for at in [0, 1, 2, 3, 5, 16] {
        let mut s = Screen::asks_for_trust(END);
        std::thread::sleep(Duration::from_millis(700));
        s.send(&COLOUR[..at]);
        std::thread::sleep(Duration::from_millis(1200));
        s.send(&COLOUR[at..]);
        std::thread::sleep(Duration::from_millis(1100));
        s.no_answer_was_typed();
        s.trusts();
    }
}

/// Typed during the question of the terminal it waits for the draft; after it, before the question about the folder can
/// be read, it answers nothing.
#[test]
fn what_is_typed_early_never_trusts_a_folder() {
    let mut s = Screen::start_in("work", &[], &[]);
    s.until("the first question", |s| s.contains(KEYBOARD));
    s.send(&format!("y{END}"));
    s.until("the question about the background", |s| s.contains(QUESTION));
    // right after the answers, in the same moment
    s.send(&format!("1{COLOUR}{END}y\r"));
    s.shows("Yes,trustthisfolder");
    std::thread::sleep(Duration::from_millis(1100));
    s.trusts();
}

#[test]
fn a_terminal_that_never_stops_sending_does_not_hold_the_start() {
    // keys, then a paste whose end does not come: what is not whole waits for its rest
    for begin in ["", "\x1b[200~"] {
        let mut s = Screen::start(&[], &[]);
        s.until("the first question", |s| s.contains(KEYBOARD));
        s.send(begin);
        let (asked, mut keys) = (Instant::now(), s.keys.try_clone().unwrap());
        let drip = std::thread::spawn(move || {
            while asked.elapsed() < Duration::from_secs(6) {
                let _ = keys.write_all(b"a");
                std::thread::sleep(Duration::from_millis(5));
            }
        });
        s.until("the first frame", |s| s.contains("nexo"));
        let took = asked.elapsed();
        drip.join().unwrap();
        assert!(took < Duration::from_secs(4), "{begin:?}: {took:?}");
    }
}

/// The digits and the `a` of an answer are the keys that allow.
#[test]
fn an_answer_never_answers_a_permission_card() {
    let answer = format!("{COLOUR}{END}");
    for at in [0, 1, 2, 5, 16] {
        let mut s = Screen::start(&[], &["make a file"]);
        s.until("the first question", |s| s.contains(KEYBOARD));
        s.send(END);
        s.until("the question about the background", |s| s.contains(QUESTION));
        s.send(&answer[..at]);
        s.shows("[y]allow");
        // longer than a card that has just opened refuses keys
        std::thread::sleep(Duration::from_millis(700));
        s.send(&answer[at..]);
        std::thread::sleep(Duration::from_millis(500));
        assert!(!s.home.path().join("allowed").exists(), "cut at {at}: the card was answered");
        s.no_answer_was_typed();
        // it was open all the time: now a person allows it
        s.types(&["y"]);
        let file = s.home.path().join("allowed");
        s.until("the command", |_| file.exists());
    }
}
