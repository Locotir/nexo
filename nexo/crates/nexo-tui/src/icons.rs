//! `[ui] icons`: which glyphs a folded tool card leads with, and the program a shell command runs.
//! `auto` resolves once: plain ASCII where the locale is not UTF-8 or on the legacy Windows console,
//! Unicode symbols elsewhere. Nerd Font glyphs are drawn only when the person asks for them.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};

use nexo_core::config::IconMode;

static SET: OnceLock<IconMode> = OnceLock::new();

/// Records the configured mode; call it before the interface draws (later calls are ignored).
pub fn set(mode: IconMode) {
    let _ = SET.set(mode);
}

/// `auto` made concrete: `ascii` says whether the terminal wants plain ASCII.
pub fn resolve_from(mode: IconMode, ascii: bool) -> IconMode {
    match mode {
        IconMode::Auto if ascii => IconMode::Ascii,
        IconMode::Auto => IconMode::Unicode,
        m => m,
    }
}

/// The resolved mode of this process, read once.
pub fn mode() -> IconMode {
    static ON: OnceLock<IconMode> = OnceLock::new();
    *ON.get_or_init(|| resolve_from(SET.get().copied().unwrap_or_default(), crate::ascii::wanted()))
}

/// A program a shell command may run, with its Nerd Font glyph (one cell, private use area).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Program {
    pub name: &'static str,
    pub nerd: &'static str,
}

pub const PROGRAMS: &[Program] = &[
    Program { name: "python", nerd: "\u{e73c}" },
    Program { name: "node", nerd: "\u{e718}" },
    Program { name: "cargo", nerd: "\u{e7a8}" },
    Program { name: "git", nerd: "\u{e702}" },
    Program { name: "npm", nerd: "\u{e71e}" },
    Program { name: "docker", nerd: "\u{f308}" },
];

/// The program a bare file name stands for: `python3.13` and `py` are python.
fn by_name(file: &str) -> Option<&'static Program> {
    let file = file.strip_suffix(".exe").unwrap_or(file);
    let python = file == "py"
        || file == "python"
        || file.strip_prefix("python").is_some_and(|v| {
            !v.is_empty() && v.split('.').all(|p| !p.is_empty() && p.bytes().all(|b| b.is_ascii_digit()))
        });
    if python {
        return PROGRAMS.first();
    }
    PROGRAMS.iter().find(|p| p.name == file)
}

fn file_name(p: &Path) -> Option<&str> {
    p.file_name().and_then(|f| f.to_str())
}

/// The word found on `PATH` (or as written, when it has a slash), followed through one symlink.
fn resolve_path(word: &str, path_var: &str) -> Option<PathBuf> {
    let found = if word.contains('/') || word.contains('\\') {
        Some(PathBuf::from(word))
    } else {
        std::env::split_paths(path_var).map(|d| d.join(word)).find(|p| p.is_file())
    }?;
    match std::fs::read_link(&found) {
        Ok(t) if t.is_absolute() => Some(t),
        Ok(t) => Some(found.parent().map_or(t.clone(), |d| d.join(t))),
        Err(_) => Some(found),
    }
}

/// The program a command word runs: by its name, else by where it really points (no process is started).
pub fn program_of(word: &str) -> Option<&'static Program> {
    if word.is_empty() {
        return None;
    }
    if let Some(p) = file_name(Path::new(word)).and_then(by_name) {
        return Some(p);
    }
    static CACHE: OnceLock<Mutex<HashMap<String, Option<&'static Program>>>> = OnceLock::new();
    let cache = CACHE.get_or_init(Default::default);
    if let Some(hit) = cache.lock().ok().and_then(|c| c.get(word).copied()) {
        return hit;
    }
    let path_var = std::env::var("PATH").unwrap_or_default();
    let got = resolve_path(word, &path_var).as_deref().and_then(file_name).and_then(by_name);
    if let Ok(mut c) = cache.lock() {
        c.insert(word.to_string(), got);
    }
    got
}

/// The byte range of the first word that is the program itself, after `VAR=val`, `sudo`, `env`,
/// `nice [-n N]` and `timeout [opts] N` in front of it.
pub fn program_word(cmd: &str) -> Option<(usize, usize)> {
    let mut words = Vec::new();
    let mut start = None;
    for (i, c) in cmd.char_indices() {
        match (c.is_whitespace(), start) {
            (true, Some(s)) => {
                words.push((s, i));
                start = None;
            }
            (false, None) => start = Some(i),
            _ => {}
        }
    }
    if let Some(s) = start {
        words.push((s, cmd.len()));
    }
    let w = |i: usize| &cmd[words[i].0..words[i].1];
    let assign = |s: &str| {
        s.split_once('=').is_some_and(|(k, _)| {
            !k.is_empty() && k.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_') && !k.as_bytes()[0].is_ascii_digit()
        })
    };
    let mut i = 0;
    while i < words.len() {
        let word = w(i);
        if assign(word) {
            i += 1;
            continue;
        }
        let takes: &[&str] = match word {
            "sudo" => &["-u", "-g", "-h", "-p", "-C", "-D", "-r", "-t", "-U"],
            "env" => &["-u", "-C", "-S"],
            "nice" => &["-n"],
            "timeout" => &["-s", "-k"],
            _ => return Some(words[i]),
        };
        i += 1;
        // the options of the prefix, and the value an option takes
        while i < words.len() && (w(i).starts_with('-') || (word == "env" && assign(w(i)))) {
            i += if takes.contains(&w(i)) { 2 } else { 1 };
        }
        if word == "timeout" && i < words.len() {
            i += 1; // the duration
        }
    }
    None
}

/// A command with its program word replaced by the program's Nerd Font glyph: `(glyph, rest)`
/// when the program leads the command, else `None` with `inline` holding the command rewritten in place.
pub fn nerd_command(cmd: &str) -> Option<(&'static str, String)> {
    let (s, e) = program_word(cmd)?;
    let prog = program_of(&cmd[s..e])?;
    let before = cmd[..s].trim_end();
    let after = cmd[e..].trim_start();
    Some(if before.is_empty() {
        (prog.nerd, after.to_string())
    } else {
        ("", format!("{before} {}{}{after}", prog.nerd, if after.is_empty() { "" } else { " " }))
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use unicode_width::UnicodeWidthStr;

    fn word(cmd: &str) -> Option<&str> {
        program_word(cmd).map(|(s, e)| &cmd[s..e])
    }

    #[test]
    fn the_program_is_found_behind_its_prefixes() {
        assert_eq!(word("python3 tool.py"), Some("python3"));
        assert_eq!(word("sudo python3 tool.py"), Some("python3"));
        assert_eq!(word("sudo -u bob git pull"), Some("git"));
        assert_eq!(word("env -i A=1 node x.js"), Some("node"));
        assert_eq!(word("nice -n 19 cargo build"), Some("cargo"));
        assert_eq!(word("sudo nice -n 19 cargo build"), Some("cargo"));
        assert_eq!(word("timeout 30 npm test"), Some("npm"));
        assert_eq!(word("timeout -s KILL 5m docker ps"), Some("docker"));
        assert_eq!(word("RUST_LOG=debug FOO=x cargo run"), Some("cargo"));
        assert_eq!(word(""), None);
        assert_eq!(word("   "), None);
        assert_eq!(word("sudo"), None);
    }

    #[test]
    fn python_goes_by_any_of_its_names() {
        for name in ["python", "python3", "python3.13", "py", "/usr/bin/python3.12", "python.exe"] {
            assert_eq!(program_of(name).map(|p| p.name), Some("python"), "{name}");
        }
        for name in ["pythonista", "python3.", "pyx", "cargo-nextest-unknown-zz", ""] {
            assert_ne!(program_of(name).map(|p| p.name), Some("python"), "{name}");
        }
        assert_eq!(program_of("definitely-not-a-binary-q9"), None);
    }

    #[test]
    fn a_symlink_is_followed_once() {
        let dir = tempfile::tempdir().unwrap();
        let target = dir.path().join("python3.13");
        std::fs::write(&target, "").unwrap();
        #[cfg(unix)]
        {
            let link = dir.path().join("pyrun");
            std::os::unix::fs::symlink(&target, &link).unwrap();
            let got = resolve_path("pyrun", &dir.path().display().to_string());
            assert_eq!(got.as_deref().and_then(file_name), Some("python3.13"));
        }
    }

    #[test]
    fn nerd_mode_trades_the_program_for_its_glyph() {
        assert_eq!(nerd_command("python3 tool.py"), Some(("\u{e73c}", "tool.py".to_string())));
        let (lead, rest) = nerd_command("sudo nice -n 19 cargo build").unwrap();
        assert_eq!(lead, "");
        assert_eq!(rest, "sudo nice -n 19 \u{e7a8} build");
        assert_eq!(nerd_command("definitely-not-a-binary-q9 x"), None);
        assert_eq!(nerd_command(""), None);
    }

    #[test]
    fn every_program_glyph_is_one_cell() {
        for p in PROGRAMS {
            assert_eq!(p.nerd.width(), 1, "{}", p.name);
            assert_eq!(p.nerd.chars().count(), 1, "{}", p.name);
        }
    }

    #[test]
    fn auto_is_ascii_without_a_utf8_locale() {
        let ascii = crate::ascii::wanted_from("", "xterm-256color", "C", false);
        assert_eq!(resolve_from(IconMode::Auto, ascii), IconMode::Ascii);
        let utf = crate::ascii::wanted_from("", "xterm-256color", "es_ES.UTF-8", false);
        assert_eq!(resolve_from(IconMode::Auto, utf), IconMode::Unicode);
        assert_eq!(resolve_from(IconMode::Auto, crate::ascii::wanted_from("", "", "", true)), IconMode::Ascii);
        assert_eq!(resolve_from(IconMode::Nerd, true), IconMode::Nerd);
    }
}
