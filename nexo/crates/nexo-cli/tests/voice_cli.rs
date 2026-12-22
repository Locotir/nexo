//! Closing nexo while `/voice` records: the real binary on a terminal of its own, with a fake microphone.
#![cfg(target_os = "linux")]

use std::io::{Read, Write};
use std::os::fd::{FromRawFd, OwnedFd};
use std::path::Path;
use std::process::{Child, Command};
use std::time::{Duration, Instant};

const CONFIG: &str =
    "provider = \"mock\"\nmodel = \"mock\"\n[providers.mock]\nprotocol = \"mock\"\nmodels = [\"mock\"]\n\
     [ui]\nanimations = false\n[voice]\ncommand = \"echo words\"\n";

/// nexo under test: a failed check does not leave it running, with its recorder.
struct Running(Child);

impl Drop for Running {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

fn wait(what: &str, mut done: impl FnMut() -> bool) {
    let end = Instant::now() + Duration::from_secs(20);
    while !done() {
        assert!(Instant::now() < end, "never came: {what}");
        std::thread::sleep(Duration::from_millis(10));
    }
}

fn files(dir: &Path) -> usize {
    std::fs::read_dir(dir).unwrap().filter(|e| e.as_ref().unwrap().path().extension() == Some("wav".as_ref())).count()
}

/// Starts nexo, records with F5, ends it with `end`; how many recordings are left once the recorder is gone.
fn left_after(end: impl FnOnce(&mut std::fs::File, &Child)) -> usize {
    let d = tempfile::tempdir().unwrap();
    let (tools, kept) = (d.path().join("tools"), d.path().join("kept"));
    std::fs::create_dir(&tools).unwrap();
    std::fs::create_dir(&kept).unwrap();
    std::fs::write(d.path().join("config.toml"), CONFIG).unwrap();
    let (recorder, pid) = (tools.join("pw-record"), d.path().join("pid"));
    let body =
        format!("#!/bin/sh\necho $$ > '{}'\nwhile printf 0123456789abcdef; do sleep 0.02; done\n", pid.display());
    std::fs::write(&recorder, body).unwrap();
    std::fs::set_permissions(&recorder, std::os::unix::fs::PermissionsExt::from_mode(0o755)).unwrap();
    let (mut master, mut slave) = (0, 0);
    let size = libc::winsize { ws_row: 40, ws_col: 140, ws_xpixel: 0, ws_ypixel: 0 };
    // SAFETY: openpty fills two descriptors; the null name and termios pointers are allowed
    let opened = unsafe { libc::openpty(&mut master, &mut slave, std::ptr::null_mut(), std::ptr::null(), &size) };
    assert_eq!(opened, 0, "openpty: {}", std::io::Error::last_os_error());
    // SAFETY: both were just opened and belong to nothing else
    let (master, slave) = unsafe { (OwnedFd::from_raw_fd(master), OwnedFd::from_raw_fd(slave)) };
    // nexo must not hold the other end of its own terminal: it would never see it close
    // SAFETY: sets a flag on a descriptor this test owns
    unsafe { libc::fcntl(std::os::fd::AsRawFd::as_raw_fd(&master), libc::F_SETFD, libc::FD_CLOEXEC) };
    let child = Command::new(env!("CARGO_BIN_EXE_nexo"))
        .current_dir(d.path())
        .env_clear()
        .env("PATH", format!("{}:/usr/bin:/bin", tools.display()))
        .envs([("TERM", "xterm-256color"), ("LANG", "C.UTF-8"), ("NEXO_NO_UPDATE_CHECK", "1")])
        .env("HOME", d.path())
        .env("TMPDIR", &kept)
        .env("NEXO_CONFIG_DIR", d.path())
        .env("NEXO_DATA_DIR", d.path().join("data"))
        .env("NEXO_CACHE_DIR", d.path().join("cache"))
        .stdin(slave.try_clone().unwrap())
        .stdout(slave.try_clone().unwrap())
        .stderr(slave)
        .spawn()
        .expect("nexo runs");
    let mut child = Running(child);
    let mut keys = std::fs::File::from(master.try_clone().unwrap());
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let (mut tty, mut buf) = (std::fs::File::from(master), [0u8; 4096]);
        while let Ok(n @ 1..) = tty.read(&mut buf) {
            let _ = tx.send(buf[..n].to_vec());
        }
    });
    let mut seen = Vec::new();
    let mut shows = |what: &str| {
        wait(what, || {
            seen.extend(rx.try_iter().flatten());
            let text: String = nexo_tui::render::wrap::strip_escapes(&String::from_utf8_lossy(&seen)).into();
            text.split_whitespace().collect::<String>().contains(what)
        })
    };
    shows("nexo");
    // the terminal's own reading of keys starts a moment after the first frame
    std::thread::sleep(Duration::from_millis(500));
    keys.write_all(b"\x1b[15~").unwrap();
    // only the cells that change are written: the clock beside it may come apart from it
    shows("recording");
    assert_eq!(files(&kept), 1, "the recording is under way");
    end(&mut keys, &child.0);
    wait("the end of nexo", || child.0.try_wait().unwrap().is_some());
    let recorder: i32 = std::fs::read_to_string(pid).unwrap().trim().parse().unwrap();
    // SAFETY: signal 0 only asks whether the process exists
    wait("the end of the recorder", || unsafe { libc::kill(recorder, 0) } != 0);
    files(&kept)
}

fn signal(child: &Child, s: i32) {
    // SAFETY: a plain signal to a child that has not been waited for
    unsafe { libc::kill(child.id() as i32, s) };
}

#[test]
fn closing_nexo_lets_the_microphone_go_and_deletes_the_recording() {
    assert_eq!(left_after(|keys, _| keys.write_all(b"\x04").unwrap()), 0, "Ctrl+D");
    assert_eq!(left_after(|_, child| signal(child, libc::SIGTERM)), 0, "the terminal ends it");
    assert_eq!(left_after(|_, child| signal(child, libc::SIGHUP)), 0, "the terminal closes");
}

/// Nothing can delete the file then (the next `/voice` does, once it is an hour old), but the microphone is let go.
#[test]
fn a_killed_nexo_does_not_leave_the_microphone_open() {
    left_after(|_, child| signal(child, libc::SIGKILL));
}
