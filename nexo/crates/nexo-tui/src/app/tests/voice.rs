//! `/voice` with a fake microphone and a fake transcriber: no sound is recorded and no model is read.

use std::os::unix::fs::{MetadataExt, PermissionsExt};
use std::path::Path;

use nexo_core::config::VoiceConfig;

use super::*;
use crate::voice::{Setup, Stage};

/// The first recorder of each system's table.
const FIRST: &str = if cfg!(target_os = "macos") { "sox" } else { "pw-record" };
/// Sound until it is stopped.
const TALK: &str = "while printf 0123456789abcdef; do sleep 0.01; done";

fn tool(dir: &Path, name: &str, body: &str) {
    let f = dir.join(name);
    let pid = dir.join(format!("{name}.pid"));
    let text = format!("#!/bin/sh\nPATH=/usr/bin:/bin\necho $$ > '{}'\n{body}\n", pid.display());
    std::fs::write(&f, text).unwrap();
    std::fs::set_permissions(&f, std::fs::Permissions::from_mode(0o755)).unwrap();
}

/// An app whose microphone is `recorder` and whose transcriber is `writer`, both looked for in `dir` alone.
fn with(dir: &Path, recorder: &str, writer: &str) -> (App, mpsc::UnboundedReceiver<AgentCommand>) {
    tool(dir, FIRST, recorder);
    tool(dir, "whisper-cli", writer);
    std::fs::write(dir.join("model.bin"), "").unwrap();
    std::fs::create_dir(dir.join("kept")).unwrap();
    let (mut a, rx) = app();
    let model = Some(dir.join("model.bin").display().to_string());
    let mut setup = Setup::new(VoiceConfig { model, command: None });
    (setup.path, setup.dir) = (dir.into(), dir.join("kept"));
    a.voice_setup = setup;
    (a, rx)
}

/// Does the run loop's part until `done`.
fn until(a: &mut App, what: &str, done: impl Fn(&App) -> bool) {
    let end = Instant::now() + Duration::from_secs(20);
    while !done(a) {
        assert!(Instant::now() < end, "never came: {what}");
        if a.voice_heard() {
            if let Some(said) = a.voice.as_mut().and_then(|v| v.try_next()) {
                a.voice_said(said);
            }
        }
        std::thread::sleep(Duration::from_millis(2));
    }
}

fn stage(a: &App) -> Option<Stage> {
    a.voice.as_ref().map(|v| v.stage)
}

fn record(a: &mut App) {
    a.run_command(Command::Voice);
    until(a, "sound", |a| stage(a) == Some(Stage::Recording));
}

/// The Enter of a moment later: one that comes at once is the Enter of `/voice`, still held.
fn later_enter(a: &mut App) {
    a.fx.clock = Some(a.now() + Duration::from_secs(1));
    press(a, KeyCode::Enter);
}

fn recordings(dir: &Path) -> Vec<PathBuf> {
    std::fs::read_dir(dir.join("kept")).unwrap().map(|e| e.unwrap().path()).collect()
}

/// Waits until the program that left its pid in `name.pid` has gone.
fn gone(dir: &Path, name: &str) {
    let pid: i32 = std::fs::read_to_string(dir.join(format!("{name}.pid"))).unwrap().trim().parse().unwrap();
    let end = Instant::now() + Duration::from_secs(10);
    // SAFETY: signal 0 only asks whether the process exists
    while unsafe { libc::kill(pid, 0) } == 0 {
        assert!(Instant::now() < end, "{name} is still running");
        std::thread::sleep(Duration::from_millis(5));
    }
}

fn last_notice(a: &App) -> String {
    match a.blocks.last() {
        Some(Block::Notice { level: Level::Warn, text }) => text.clone(),
        _ => panic!("no warning"),
    }
}

fn sent(rx: &mut mpsc::UnboundedReceiver<AgentCommand>) -> bool {
    rx.try_recv().is_ok()
}

fn bar(a: &mut App, w: u16) -> String {
    screen(a, w, 20)
}

fn screen(a: &mut App, w: u16, h: u16) -> String {
    let mut t = ratatui::Terminal::new(ratatui::backend::TestBackend::new(w, h)).unwrap();
    crate::draw_frame(&mut t, a).unwrap();
    crate::ui::rows_of(t.backend().buffer()).join("\n")
}

#[test]
fn the_words_go_to_the_cursor_and_nothing_is_sent() {
    let d = tempfile::tempdir().unwrap();
    // the arguments and the recording as the transcriber finds them
    let writer =
        format!("echo \"$*\" > '{0}/args'\ncp \"$8\" '{0}/heard.wav'\necho; echo ' run the tests'", d.path().display());
    let (mut a, mut rx) = with(d.path(), TALK, &writer);
    a.input.set_text("first and then stop");
    for _ in 0.."and then stop".len() {
        press(&mut a, KeyCode::Left);
    }
    record(&mut a);
    let file = recordings(d.path()).pop().expect("a recording");
    assert_eq!(std::fs::metadata(&file).unwrap().mode() & 0o777, 0o600, "only the person reads it");
    a.run_command(Command::Voice);
    assert_eq!(stage(&a), Some(Stage::Writing));
    until(&mut a, "the text", |a| a.voice.is_none());
    assert_eq!(a.input.text(), "first run the tests and then stop");
    assert!(!sent(&mut rx), "the text is never sent by itself");
    assert_eq!(recordings(d.path()), [] as [PathBuf; 0], "the recording is deleted");
    gone(d.path(), FIRST);
    let args = std::fs::read_to_string(d.path().join("args")).unwrap();
    let model = d.path().join("model.bin");
    assert_eq!(args.trim(), format!("-m {} -l auto -nt -np -f {}", model.display(), file.display()));
    let wav = std::fs::read(d.path().join("heard.wav")).unwrap();
    assert_eq!((&wav[..4], &wav[44..52]), (&b"RIFF"[..], &b"01234567"[..]));
    assert_eq!(u32::from_le_bytes(wav[40..44].try_into().unwrap()) as usize, wav.len() - 44);
}

#[test]
fn enter_ends_the_recording_and_keeps_the_draft() {
    let d = tempfile::tempdir().unwrap();
    let (mut a, mut rx) = with(d.path(), TALK, "echo done");
    a.fx.clock = Some(Instant::now());
    press(&mut a, KeyCode::F(5));
    until(&mut a, "sound", |a| stage(a) == Some(Stage::Recording));
    press(&mut a, KeyCode::Enter);
    assert_eq!(stage(&a), Some(Stage::Recording), "the Enter of `/voice`, still held");
    a.input.set_text("well");
    later_enter(&mut a);
    assert_eq!((stage(&a), a.input.text().as_str()), (Some(Stage::Writing), "well"));
    until(&mut a, "the text", |a| a.voice.is_none());
    assert_eq!(a.input.text(), "well done");
    assert!(!sent(&mut rx));
}

#[test]
fn the_status_bar_says_what_it_does_at_any_width() {
    let d = tempfile::tempdir().unwrap();
    let (mut a, _rx) = with(d.path(), TALK, "exec sleep 30");
    a.session_title = "a long title that wants the whole bar for itself".into();
    // the stars of an empty session keep a beat of their own
    a.opts.home_stars = false;
    let t0 = Instant::now();
    a.fx.clock = Some(t0);
    record(&mut a);
    a.fx.clock = Some(t0 + Duration::from_secs(65));
    for w in [40, 60, 120] {
        let s = bar(&mut a, w);
        assert!(s.contains("recording 1:05"), "{w}: {s}");
    }
    assert!(bar(&mut a, 60).contains("Enter stop · Esc discard"));
    assert_eq!(a.load(), crate::frame::Load::Second, "its clock moves with nothing else on");
    a.dirty = false;
    a.tick_frame(false);
    assert!(a.dirty, "the second changed");
    a.run_command(Command::Voice);
    let s = bar(&mut a, 40);
    assert!(s.contains("transcribing 0:00") && !s.contains("recording"), "{s}");
}

#[test]
fn an_open_microphone_stays_in_sight_in_a_tiny_window_and_beside_a_dialog() {
    let d = tempfile::tempdir().unwrap();
    let (mut a, _rx) = with(d.path(), TALK, "exec sleep 30");
    a.opts.home_stars = false;
    a.opts.animations = false;
    let t0 = Instant::now();
    a.fx.clock = Some(t0);
    record(&mut a);
    a.fx.clock = Some(t0 + Duration::from_secs(65));
    for (w, h) in [(23, 6), (24, 5), (20, 5), (20, 1)] {
        let s = screen(&mut a, w, h);
        assert!(s.contains("recording 1:05"), "{w}x{h}: {s}");
    }
    a.run_command(Command::Context);
    assert!(a.modal.is_some());
    let s = screen(&mut a, 40, 7);
    assert!(s.contains("recording 1:05"), "{s}");
    a.modal = None;
    press(&mut a, KeyCode::Esc);
    gone(d.path(), FIRST);
}

#[test]
fn esc_throws_away_the_recording_and_the_transcription() {
    let d = tempfile::tempdir().unwrap();
    let (mut a, mut rx) = with(d.path(), TALK, "exec sleep 30");
    a.busy = true;
    a.input.set_text("draft");
    record(&mut a);
    press(&mut a, KeyCode::Esc);
    press(&mut a, KeyCode::Esc);
    assert!(a.voice.is_none());
    assert!(!sent(&mut rx), "the turn goes on");
    assert_eq!(a.input.text(), "draft");
    gone(d.path(), FIRST);
    assert!(!d.path().join("whisper-cli.pid").exists(), "nothing was transcribed");
    record(&mut a);
    a.run_command(Command::Voice);
    let end = Instant::now() + Duration::from_secs(10);
    while std::fs::read_to_string(d.path().join("whisper-cli.pid")).map_or(true, |p| p.is_empty()) {
        assert!(Instant::now() < end, "the transcriber never ran");
        std::thread::sleep(Duration::from_millis(5));
    }
    press(&mut a, KeyCode::Esc);
    gone(d.path(), "whisper-cli");
    assert_eq!(recordings(d.path()), [] as [PathBuf; 0]);
}

#[test]
fn the_changes_over_the_status_bar_end_the_recording_and_its_words_reach_the_draft() {
    let d = tempfile::tempdir().unwrap();
    let (mut a, _rx) = with(d.path(), TALK, "echo done");
    record(&mut a);
    a.open_diffview();
    assert_eq!(stage(&a), Some(Stage::Writing));
    gone(d.path(), FIRST);
    until(&mut a, "the text", |a| a.voice.is_none());
    assert_eq!(a.input.text(), "done");
}

#[test]
fn what_is_missing_is_said_in_one_message_before_the_microphone_opens() {
    let d = tempfile::tempdir().unwrap();
    let (mut a, _rx) = with(d.path(), TALK, "echo no");
    let ask = |a: &mut App| {
        a.run_command(Command::Voice);
        until(a, "a message", |a| a.voice.is_none());
        last_notice(a)
    };
    a.voice_setup.config.model = Some(d.path().join("other.bin").display().to_string());
    let said = ask(&mut a);
    assert!(said.starts_with("/voice needs its speech model") && said.contains("other.bin"), "{said}");
    a.voice_setup.config.model = None;
    let said = ask(&mut a);
    assert!(said.contains("ggml-small-q5_1.bin") && said.contains("[voice]") && said.contains("config.toml"), "{said}");
    std::fs::remove_file(d.path().join("whisper-cli")).unwrap();
    assert!(!d.path().join(format!("{FIRST}.pid")).exists(), "the microphone was not opened");
    std::fs::remove_file(d.path().join(FIRST)).unwrap();
    let said = ask(&mut a);
    assert!(said.contains("- whisper-cli: ") && said.contains("- a recorder: "), "{said}");
    assert_eq!(said.lines().count(), 4, "{said}");
}

#[test]
fn a_failing_recorder_gives_its_place_to_the_next_and_the_last_one_says_why() {
    let d = tempfile::tempdir().unwrap();
    let (mut a, _rx) = with(d.path(), "echo 'cannot connect' >&2; exit 1", "echo heard");
    a.run_command(Command::Voice);
    until(&mut a, "a message", |a| a.voice.is_none());
    let said = last_notice(&a);
    assert!(said.contains("could not record") && said.contains(&format!("{FIRST}: cannot connect")), "{said}");
    // one that hangs without a sound is left too
    tool(d.path(), FIRST, "exec sleep 30");
    tool(d.path(), "ffmpeg", TALK);
    a.voice_setup.open_wait = Duration::from_millis(300);
    record(&mut a);
    gone(d.path(), FIRST);
    a.run_command(Command::Voice);
    until(&mut a, "the text", |a| a.voice.is_none());
    assert_eq!(a.input.text(), "heard");
}

#[test]
fn a_failing_transcriber_no_words_and_silence_are_said_and_leave_nothing() {
    let d = tempfile::tempdir().unwrap();
    let (mut a, _rx) = with(d.path(), TALK, "echo 'error: bad model' >&2; echo usage >&2; exit 3");
    let take = |a: &mut App| {
        record(a);
        a.run_command(Command::Voice);
        until(a, "an end", |a| a.voice.is_none());
        assert_eq!(recordings(d.path()), [] as [PathBuf; 0]);
        assert!(a.input.is_empty());
    };
    take(&mut a);
    assert_eq!(last_notice(&a), "/voice: whisper-cli failed\nerror: bad model");
    tool(d.path(), "whisper-cli", "echo; echo ' [BLANK_AUDIO]'");
    take(&mut a);
    assert!(a.status.as_ref().is_some_and(|(s, _)| s.contains("understood no words")), "{:?}", a.status);
    // a muted microphone: whisper would invent words
    tool(d.path(), "whisper-cli", "echo Thank you.");
    tool(d.path(), FIRST, "while head -c 640 /dev/zero; do sleep 0.01; done");
    take(&mut a);
    assert!(last_notice(&a).contains("heard only silence"));
}

#[test]
fn a_command_of_ones_own_and_the_limit_of_a_recording() {
    let d = tempfile::tempdir().unwrap();
    let (mut a, _rx) = with(d.path(), TALK, "echo wrong");
    a.voice_setup.config.command = Some("test -s \"$NEXO_VOICE_FILE\" && echo mine".into());
    a.voice_setup.longest = Duration::from_millis(5);
    record(&mut a);
    until(&mut a, "the text", |a| a.voice.is_none());
    assert_eq!(a.input.text(), "mine", "it ended by itself");
}

#[test]
fn the_words_wait_while_a_window_is_over_the_draft() {
    let d = tempfile::tempdir().unwrap();
    let (mut a, _rx) = with(d.path(), TALK, "echo words");
    a.input.set_text("some");
    record(&mut a);
    a.run_command(Command::Voice);
    a.palette_key();
    let end = Instant::now() + Duration::from_secs(1);
    while Instant::now() < end {
        assert!(!a.voice_heard());
        std::thread::sleep(Duration::from_millis(50));
    }
    a.palette_key();
    until(&mut a, "the text", |a| a.voice.is_none());
    assert_eq!(a.input.text(), "some words");
}
