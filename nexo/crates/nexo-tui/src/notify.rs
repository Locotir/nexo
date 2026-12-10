//! Telling the person, outside the terminal, that nexo needs them: a desktop notification (`notify-send`, or the
//! terminal's own OSC 9 / 777 and the bell). The sender is a trait so tests never spawn a process.

use std::io::Write;

/// Something that can say a short text to the person.
pub trait Notifier: Send {
    fn send(&self, text: &str);
}

/// The real one: `notify-send` when it is on `PATH`; on a Mac with Terminal.app or VS Code, `osascript`; else the
/// bell and the OSC sequences of [`crate::terminal_io::notification`].
pub struct SystemNotifier;

impl Notifier for SystemNotifier {
    fn send(&self, text: &str) {
        let term_program = std::env::var("TERM_PROGRAM").ok();
        let mac = term_program
            .as_deref()
            .filter(|_| cfg!(target_os = "macos"))
            .and_then(|t| crate::terminal_io::notify_command(Some(t), text));
        let (program, args) = match mac {
            Some((p, a)) => {
                ring();
                (p.to_string(), a)
            }
            None if on_path("notify-send") => ("notify-send".to_string(), vec!["nexo".to_string(), text.to_string()]),
            None => {
                let term = std::env::var("TERM").ok();
                let kitty = std::env::var("KITTY_WINDOW_ID").ok();
                let wt = std::env::var("WT_SESSION").ok();
                let vte = std::env::var("VTE_VERSION").ok();
                let konsole = std::env::var("KONSOLE_VERSION").ok();
                let seq = crate::terminal_io::notification_for(
                    text,
                    term_program.as_deref(),
                    term.as_deref(),
                    kitty.as_deref(),
                    wt.as_deref(),
                    vte.as_deref(),
                    konsole.as_deref(),
                );
                let mut out = std::io::stdout();
                let _ = write!(out, "{seq}");
                let _ = out.flush();
                return;
            }
        };
        spawn(&program, &args);
    }
}

fn ring() {
    let mut out = std::io::stdout();
    let _ = write!(out, "\x07");
    let _ = out.flush();
}

/// Starts the program without waiting for it; a thread of its own reaps it, so no zombie is left behind.
fn spawn(program: &str, args: &[String]) {
    let child = std::process::Command::new(program)
        .args(args)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn();
    match child {
        Ok(mut c) => {
            std::thread::spawn(move || drop(c.wait()));
        }
        Err(e) => {
            tracing::warn!("notification through {program}: {e}");
            ring();
        }
    }
}

fn on_path(name: &str) -> bool {
    std::env::var_os("PATH").is_some_and(|p| {
        std::env::split_paths(&p).any(|d| {
            let f = d.join(name);
            f.is_file() && (cfg!(not(unix)) || is_exec(&f))
        })
    })
}

#[cfg(unix)]
fn is_exec(f: &std::path::Path) -> bool {
    use std::os::unix::fs::PermissionsExt;
    std::fs::metadata(f).is_ok_and(|m| m.permissions().mode() & 0o111 != 0)
}
#[cfg(not(unix))]
fn is_exec(_: &std::path::Path) -> bool {
    true
}

/// `45s`, `3m 12s`, `1h 05m`.
pub fn took(secs: u64) -> String {
    match secs {
        0..=59 => format!("{secs}s"),
        60..=3599 => format!("{}m {}s", secs / 60, secs % 60),
        _ => format!("{}h {:02}m", secs / 3600, secs % 3600 / 60),
    }
}

/// The length of an absence: `12m`, `1h 5m`.
pub fn away_for(secs: u64) -> String {
    match secs / 60 {
        m if m < 60 => format!("{m}m"),
        m => match m % 60 {
            0 => format!("{}h", m / 60),
            r => format!("{}h {r}m", m / 60),
        },
    }
}
