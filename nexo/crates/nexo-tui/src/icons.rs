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

/// One shell word: its byte range in the command as written, its text with the quotes and escapes
/// taken away, and whether it may expand (`$`, a glob) into something else when the shell runs it.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Word {
    start: usize,
    end: usize,
    text: String,
    expands: bool,
}

/// The words of a command up to its first operator (`|`, `;`, `&`, `<`, `>`), read the way a POSIX
/// shell reads them (`nexo_core::shell::split_words` keeps no byte ranges): single quotes keep
/// everything, double quotes keep all but `\"`, `\\`, `\$` and `` \` ``, and a backslash outside them
/// keeps the next character (on Windows a backslash is the separator of paths and stays). `None`
/// when the reading is in doubt: a quote left open, a backslash at the end, a subshell or a command
/// substitution (`$(`, a backtick).
fn shell_words(cmd: &str, windows: bool) -> Option<Vec<Word>> {
    let mut words = Vec::new();
    let mut cur: Option<Word> = None;
    let mut quote: Option<char> = None;
    let mut chars = cmd.char_indices().peekable();
    while let Some((i, c)) = chars.next() {
        if quote.is_none() && (c.is_whitespace() || "|;&<>()".contains(c)) {
            if let Some(mut w) = cur.take() {
                w.end = i;
                words.push(w);
            }
            if c.is_whitespace() {
                continue;
            }
            if c == '(' || c == ')' {
                return None; // a subshell or a function: not a plain command
            }
            return Some(words);
        }
        let w = cur.get_or_insert_with(|| Word { start: i, end: i, text: String::new(), expands: false });
        match (quote, c) {
            (Some(q), c) if c == q => quote = None,
            (Some('\''), c) => w.text.push(c),
            (_, '`') => return None,
            (_, '$') => {
                if chars.peek().is_some_and(|&(_, n)| n == '(') {
                    return None;
                }
                w.expands = true;
                w.text.push('$');
            }
            (_, '\\') if !windows => match chars.peek().map(|&(_, n)| n) {
                None => return None,
                Some(n) if quote.is_none() || matches!(n, '"' | '\\' | '$' | '`') => {
                    w.text.push(n);
                    chars.next();
                }
                Some(_) => w.text.push('\\'),
            },
            (None, '"') => quote = Some('"'),
            (None, '\'') if !windows => quote = Some('\''),
            (None, '*' | '?' | '[' | '{' | '~') => {
                w.expands = true;
                w.text.push(c);
            }
            (_, c) => w.text.push(c),
        }
    }
    if quote.is_some() {
        return None;
    }
    if let Some(mut w) = cur.take() {
        w.end = cmd.len();
        words.push(w);
    }
    Some(words)
}

/// `NAME=value`, the value whatever it is once read (quoted, with spaces).
fn is_assignment(w: &Word, cmd: &str) -> bool {
    // the name is read as written: `"A"=1` is a command word to the shell, not an assignment
    let raw = &cmd[w.start..w.end];
    raw.split_once('=').is_some_and(|(k, _)| {
        !k.is_empty() && k.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_') && !k.as_bytes()[0].is_ascii_digit()
    })
}

/// The options a prefix command knows: those that take the next word as their value, and those
/// that stand alone. An option outside both is a doubt.
struct Prefix {
    takes: &'static [&'static str],
    alone: &'static [&'static str],
}

fn prefix(word: &str) -> Option<Prefix> {
    Some(match word {
        "sudo" => Prefix {
            takes: &[
                "-u",
                "-g",
                "-h",
                "-p",
                "-C",
                "-D",
                "-r",
                "-t",
                "-U",
                "-T",
                "--user",
                "--group",
                "--host",
                "--prompt",
                "--close-from",
                "--chdir",
                "--role",
                "--type",
                "--other-user",
                "--command-timeout",
            ],
            alone: &[
                "-A",
                "-b",
                "-E",
                "-H",
                "-i",
                "-k",
                "-n",
                "-P",
                "-S",
                "-s",
                "--askpass",
                "--background",
                "--preserve-env",
                "--set-home",
                "--login",
                "--reset-timestamp",
                "--non-interactive",
                "--preserve-groups",
                "--stdin",
                "--shell",
            ],
        },
        "env" => Prefix {
            takes: &["-u", "--unset", "-C", "--chdir"],
            alone: &["-i", "-", "--ignore-environment", "-0", "--null", "-v", "--debug"],
        },
        "nice" => Prefix { takes: &["-n", "--adjustment"], alone: &[] },
        "timeout" => Prefix {
            takes: &["-s", "--signal", "-k", "--kill-after"],
            alone: &["--preserve-status", "--foreground", "-v", "--verbose"],
        },
        _ => return None,
    })
}

/// `30`, `2.5`, `5s`, `10m`, `1h`, `1d`: a duration `timeout` reads.
fn is_duration(s: &str) -> bool {
    let n = s.strip_suffix(['s', 'm', 'h', 'd']).unwrap_or(s);
    !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit() || b == b'.') && n.bytes().any(|b| b.is_ascii_digit())
}

/// Whether `t` is an option of `name` that stands alone (its value glued to it counts as alone).
fn known_alone(name: &str, p: &Prefix, t: &str) -> bool {
    p.alone.contains(&t)
        || t.split_once('=').is_some_and(|(k, _)| k.starts_with("--") && (p.takes.contains(&k) || p.alone.contains(&k)))
        || (name == "nice" && t.len() > 1 && t[1..].bytes().all(|b| b.is_ascii_digit()))
        || (t.len() > 2 && !t.starts_with("--") && t.is_char_boundary(2) && p.takes.contains(&&t[..2]))
}

/// The first word that is the program itself, after `VAR=val`, `sudo`, `env`, `nice` and
/// `timeout` with their options in front of it: its byte range as written and its text once read
/// (`"python3"` is `python3`). `None` on any doubt, so the command is then shown as it is.
pub fn program_word(cmd: &str) -> Option<(usize, usize, String)> {
    program_word_on(cmd, cfg!(windows))
}

fn program_word_on(cmd: &str, windows: bool) -> Option<(usize, usize, String)> {
    let words = shell_words(cmd, windows)?;
    let mut i = 0;
    while i < words.len() {
        let w = &words[i];
        if is_assignment(w, cmd) {
            i += 1;
            continue;
        }
        if w.expands || w.text.is_empty() {
            return None;
        }
        let Some(p) = prefix(&w.text) else {
            return Some((w.start, w.end, w.text.clone()));
        };
        let name = w.text.as_str();
        i += 1;
        // the options of the prefix, and the value an option takes, up to `--`
        while let Some(o) = words.get(i) {
            let t = o.text.as_str();
            if t == "--" {
                i += 1;
                break;
            }
            if name == "env" && is_assignment(o, cmd) {
                i += 1;
                continue;
            }
            if !t.starts_with('-') || (t == "-" && name != "env") {
                break;
            }
            if p.takes.contains(&t) {
                i += 2;
            } else if known_alone(name, &p, t) {
                i += 1;
            } else {
                return None; // an option this reading does not know
            }
        }
        if name == "timeout" {
            if !words.get(i).is_some_and(|d| is_duration(&d.text)) {
                return None;
            }
            i += 1;
        }
    }
    None
}

/// A command with its program word replaced by the program's Nerd Font glyph: `Some((glyph, rest))`
/// when the program leads the command, `Some(("", command))` with the glyph in place of the program
/// when a prefix (`sudo`, `VAR=val`) comes first, and `None` when no known program is found.
pub fn nerd_command(cmd: &str) -> Option<(&'static str, String)> {
    let (s, e, word) = program_word(cmd)?;
    let prog = program_of(&word)?;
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
        program_word_on(cmd, false).map(|(s, e, _)| &cmd[s..e])
    }

    fn read(cmd: &str) -> Option<String> {
        program_word_on(cmd, false).map(|(_, _, w)| w)
    }

    #[test]
    fn quotes_escapes_and_prefix_options_are_read_as_the_shell_reads_them() {
        // review probes 41-44
        assert_eq!(word("A='a python3 b' git status"), Some("git"));
        assert_eq!(word("A=\"a python3 b\" B=1 git status"), Some("git"));
        assert_eq!(word("\"python3\" tool.py"), Some("\"python3\""));
        assert_eq!(read("\"python3\" tool.py").as_deref(), Some("python3"));
        assert_eq!(read("'python3' tool.py").as_deref(), Some("python3"));
        assert_eq!(read("py\\thon3 tool.py").as_deref(), Some("python3"));
        assert_eq!(word("sudo --user python3 git status"), Some("git"));
        assert_eq!(word("sudo -u python3 git status"), Some("git"));
        assert_eq!(word("sudo --user=bob -g wheel -- git status"), Some("git"));
        assert_eq!(word("sudo -ubob git status"), Some("git"));
        assert_eq!(word("timeout --signal KILL 5s docker ps"), Some("docker"));
        assert_eq!(word("timeout -s KILL -k 10 5s docker ps"), Some("docker"));
        assert_eq!(word("timeout --kill-after 3 --signal=TERM 1.5m docker ps"), Some("docker"));
        assert_eq!(word("nice -n 5 cargo build"), Some("cargo"));
        assert_eq!(word("nice --adjustment=5 cargo build"), Some("cargo"));
        assert_eq!(word("nice --adjustment 5 cargo build"), Some("cargo"));
        assert_eq!(word("env -i -u HOME A='x y' node x.js"), Some("node"));
        assert_eq!(word("python3 tool.py | head"), Some("python3"));
    }

    #[test]
    fn a_doubt_leaves_the_command_as_it_is() {
        for cmd in [
            "\"python3 tool.py",
            "A='open python3",
            "python3\\",
            "$(which python3) tool.py",
            "`which python3` tool.py",
            "A=$(echo a b) git status",
            "$PY tool.py",
            "py* tool.py",
            "sudo --mystery python3 tool.py",
            "timeout --signal KILL docker ps",
            "env -S 'python3 x' y",
            "(python3 tool.py)",
            "| python3",
        ] {
            assert_eq!(word(cmd), None, "{cmd}");
        }
        assert_eq!(nerd_command("A='a python3 b' true"), None);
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
