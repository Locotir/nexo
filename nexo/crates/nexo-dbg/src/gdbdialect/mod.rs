//! The gdb dialect: what a model types from habit (`x/20bx $rsp`, `printf "%d\n", n`, `set $v = ...`, a script with
//! `commands ... end`, `run args` last) and how it maps to the debugger's own commands. Only text work lives here;
//! the commands that act on a session are in `cmds/gdb.rs`.

mod plan;
mod printf;
#[cfg(test)]
mod tests;
mod xfmt;

pub use plan::*;
pub use printf::*;
pub use xfmt::*;

/// A gdb command name as the debugger's own name, or the name itself when it needs no change.
pub fn alias(name: &str) -> &str {
    match name {
        "backtrace" | "where" => "bt",
        "disassemble" | "disas" | "disass" | "disassem" => "dis",
        "tb" | "tbr" => "tbreak",
        "br" | "brea" | "bre" => "break",
        "si" | "stepi" => "step",
        "reverse-stepi" | "rsi" => "rstepi",
        "reverse-continue" | "rc" => "rcont",
        "ni" | "nexti" => "next",
        "fin" => "finish",
        "f" => "frame",
        "u" | "advance" => "until",
        "i" => "info",
        "d" => "delete",
        "inspect" => "print",
        "r" => "run",
        "q" => "quit",
        "k" => "kill",
        "disp" => "display",
        "l" => "list",
        "generate-core-file" => "gcore",
        other => other,
    }
}

/// The command word without a `/FMT` suffix (`x/20bx` is `x`), mapped through [`alias`].
pub fn base_name(first: &str) -> &str {
    alias(first.split('/').next().unwrap_or(first))
}

/// Settings that mean nothing to this debugger (no pager, no prompts): they are accepted and dropped.
pub fn is_noise_setting(words: &[String]) -> bool {
    matches!(
        words.get(1).map(String::as_str),
        Some(
            "pagination"
                | "confirm"
                | "width"
                | "height"
                | "debuginfod"
                | "print"
                | "p"
                | "style"
                | "logging"
                | "verbose"
                | "breakpoint"
                | "disassembly-flavor"
                | "startup-with-shell"
                | "listsize"
                | "step-mode"
                | "language"
                | "can-use-hw-watchpoints"
                | "unwindonsignal"
                | "max-value-size"
                | "backtrace"
                | "osabi"
                | "auto-load"
                | "history"
        )
    )
}

/// What a `set ...` is.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SetKind {
    /// A debugger setting that has no meaning here.
    Noise,
    /// `set $name = expr` for a name that is not a register: a convenience variable.
    Var,
    /// `set $reg = expr` or `set var $reg = expr`: writes a register.
    Register(String, String),
    /// `set args ...`.
    Args(Vec<String>),
    /// `set var x = ...`, `set {int}addr = ...`: changes the program.
    Memory,
    /// `set environment NAME=VALUE` (or `NAME VALUE`): part of how the program starts.
    Env(String, String),
    /// `set cwd DIR`: the folder the program starts in.
    Cwd(String),
    /// `set disable-randomization on|off`: whether the program starts with address randomisation off.
    Randomization { off: bool },
    /// `set follow-fork-mode parent|child`, `set detach-on-fork on|off`: the `follow` setting it stands for
    /// (`detach` for `detach-on-fork on`: `both` becomes `parent`, the rest stays).
    Follow(&'static str),
}

/// `NAME=VALUE` or `NAME VALUE` after `set environment`; a name alone is an empty value, as in gdb.
fn env_pair(rest: &[String]) -> Option<(String, String)> {
    let first = rest.first()?;
    if let Some((k, v)) = first.split_once('=') {
        let tail: Vec<&str> = rest[1..].iter().map(String::as_str).collect();
        let v = if tail.is_empty() { v.to_string() } else { format!("{v} {}", tail.join(" ")) };
        return (!k.is_empty()).then(|| (k.to_string(), v));
    }
    match rest.get(1).map(String::as_str) {
        Some("=") => Some((first.clone(), rest[2..].join(" "))),
        _ => Some((first.clone(), rest[1..].join(" "))),
    }
}

/// Classify the words of a `set` command; `is_reg` says whether a name is a register.
pub fn set_kind(words: &[String], is_reg: &dyn Fn(&str) -> bool) -> SetKind {
    if words.get(1).is_some_and(|w| w == "args") {
        return SetKind::Args(words[2..].to_vec());
    }
    match words.get(1).map(String::as_str) {
        Some("environment" | "env") => {
            if let Some((k, v)) = env_pair(&words[2..]) {
                return SetKind::Env(k, v);
            }
        }
        Some("cwd") if words.len() > 2 => return SetKind::Cwd(words[2..].join(" ")),
        Some("disable-randomization") => {
            let off = !matches!(words.get(2).map(String::as_str), Some("off" | "0" | "no" | "disable"));
            return SetKind::Randomization { off };
        }
        // gdb holds a forked child stopped with `detach-on-fork off`: here that child is a session of its own
        Some("follow-fork-mode") => match words.get(2).map(String::as_str) {
            Some("child") => return SetKind::Follow("child"),
            Some("parent") => return SetKind::Follow("parent"),
            _ => {}
        },
        Some("detach-on-fork") => {
            let off = matches!(words.get(2).map(String::as_str), Some("off" | "0" | "no"));
            // `on` is gdb's default: it undoes `off` and leaves `follow-fork-mode child` as it is
            return SetKind::Follow(if off { "both" } else { "detach" });
        }
        _ => {}
    }
    if is_noise_setting(words) {
        return SetKind::Noise;
    }
    let at = if words.get(1).is_some_and(|w| w == "var" || w == "variable") { 2 } else { 1 };
    let text = words[at.min(words.len())..].join(" ");
    let Some((lhs, rhs)) = split_assign(&text) else { return SetKind::Memory };
    let lhs = lhs.trim();
    match lhs.strip_prefix('$') {
        Some(n) if !n.is_empty() && n.chars().all(|c| c.is_alphanumeric() || c == '_') => {
            if is_reg(n) {
                SetKind::Register(n.to_string(), rhs.trim().to_string())
            } else {
                SetKind::Var
            }
        }
        _ => SetKind::Memory,
    }
}

/// `a = b` at the first `=` that is not part of `==`, `<=`, `>=`, `!=`.
fn split_assign(s: &str) -> Option<(&str, &str)> {
    let b = s.as_bytes();
    for (i, &c) in b.iter().enumerate() {
        if c == b'=' {
            let prev = if i > 0 { b[i - 1] } else { b' ' };
            let next = b.get(i + 1).copied().unwrap_or(b' ');
            if next != b'=' && !matches!(prev, b'=' | b'<' | b'>' | b'!') {
                return Some((&s[..i], &s[i + 1..]));
            }
            return None;
        }
    }
    None
}

/// The parts of a script: cut at `;` and at line ends outside quotes, trimmed, without empty parts and without `#`
/// comment lines. A double quote opens a span anywhere (left open it keeps the rest as one part). A single quote
/// opens one only at a word start (after whitespace, `=`, `(`, `,` or `[`, or at the start) and only when it closes,
/// so `';'` and `'a;b'` stay whole while the apostrophe of `it's` or an unclosed `'` is a plain character.
pub fn units(text: &str) -> Vec<String> {
    let chars: Vec<char> = text.chars().collect();
    let (mut out, mut cur) = (Vec::new(), String::new());
    let mut push = |cur: &mut String| {
        let t = cur.trim();
        if !t.is_empty() && !t.starts_with('#') {
            out.push(t.to_string());
        }
        cur.clear();
    };
    // the end of a span opened at `i` with `open`, backslash escapes skipped
    let close = |i: usize, open: char| -> Option<usize> {
        let mut j = i + 1;
        while j < chars.len() {
            match chars[j] {
                '\\' => j += 1,
                c if c == open => return Some(j),
                _ => {}
            }
            j += 1;
        }
        None
    };
    let mut i = 0;
    while i < chars.len() {
        let c = chars[i];
        match c {
            '"' | '\'' => {
                let word_start =
                    i == 0 || cur.is_empty() || matches!(chars[i - 1], c if c.is_whitespace() || "=(,[".contains(c));
                let end = if c == '"' || word_start { close(i, c) } else { None };
                match end {
                    Some(e) => {
                        cur.extend(&chars[i..=e]);
                        i = e;
                    }
                    None if c == '"' => {
                        cur.extend(&chars[i..]);
                        i = chars.len();
                    }
                    None => cur.push(c),
                }
            }
            '#' if cur.trim().is_empty() => {
                while i < chars.len() && chars[i] != '\n' {
                    i += 1;
                }
                continue;
            }
            ';' | '\n' => push(&mut cur),
            '\r' => {}
            _ => cur.push(c),
        }
        i += 1;
    }
    push(&mut cur);
    out
}

/// Cut at commas outside quotes and brackets: the arguments of a `printf`.
pub fn split_args(s: &str) -> Vec<String> {
    let (mut out, mut cur, mut depth, mut q) = (Vec::new(), String::new(), 0i32, false);
    let mut prev = ' ';
    for c in s.chars() {
        match c {
            '"' if prev != '\\' => {
                q = !q;
                cur.push(c);
            }
            '(' | '[' | '{' if !q => {
                depth += 1;
                cur.push(c);
            }
            ')' | ']' | '}' if !q => {
                depth -= 1;
                cur.push(c);
            }
            ',' if !q && depth <= 0 => out.push(std::mem::take(&mut cur).trim().to_string()),
            _ => cur.push(c),
        }
        prev = c;
    }
    out.push(cur.trim().to_string());
    out
}

/// `\n`, `\t`, `\\`, `\"`, `\xNN` and octal escapes of a gdb string.
pub fn unescape(s: &str) -> String {
    let mut out = String::new();
    let mut it = s.chars().peekable();
    while let Some(c) = it.next() {
        if c != '\\' {
            out.push(c);
            continue;
        }
        match it.next() {
            Some('n') => out.push('\n'),
            Some('t') => out.push('\t'),
            Some('r') => out.push('\r'),
            Some('a') => out.push('\x07'),
            Some('e') => out.push('\x1b'),
            Some('\\') => out.push('\\'),
            Some('"') => out.push('"'),
            Some('x') => {
                let mut n = 0u32;
                let mut k = 0;
                while k < 2 {
                    match it.peek().and_then(|c| c.to_digit(16)) {
                        Some(d) => {
                            n = n * 16 + d;
                            it.next();
                            k += 1;
                        }
                        None => break,
                    }
                }
                out.push(char::from_u32(n).unwrap_or('?'));
            }
            Some(d @ '0'..='7') => {
                let mut n = d.to_digit(8).unwrap_or(0);
                let mut k = 1;
                while k < 3 {
                    match it.peek().and_then(|c| c.to_digit(8)) {
                        Some(d) => {
                            n = n * 8 + d;
                            it.next();
                            k += 1;
                        }
                        None => break,
                    }
                }
                out.push(char::from_u32(n).unwrap_or('?'));
            }
            Some(other) => {
                out.push('\\');
                out.push(other);
            }
            None => out.push('\\'),
        }
    }
    out
}
