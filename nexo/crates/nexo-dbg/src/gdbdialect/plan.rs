//! gdb habits with no twin here, and the plan of a gdb-style command line or script.

use super::*;

/// gdb commands this debugger has no twin for, with what to type instead.
pub fn hint(cmd: &str) -> Option<&'static str> {
    Some(match cmd {
        "rwatch" | "awatch" => "`watch <addr|A..B> [len] r|w|x` stops on a read, a write or a fetch (`if`, `after` and `log` as on `break`)",
        "handle" => "`catch add <SIG>` or `catch del <SIG>` choose the signals that stop the program; `signal <SIG|0>` continues delivering one (0 drops the pending one)",
        "source" => "scripts go in the call itself, one command per line, or `a; b; c`",
        "shell" | "!" => "the debug tool does not run shell commands: use the shell tool",
        "target" | "tui" | "layout" | "focus" | "refresh" | "winheight" => {
            "this debugger has no screen modes or targets: `run`, `attach <pid>` and `connect` start or join a program"
        }
        "file" | "exec-file" | "symbol-file" | "directory" | "cd" | "pwd" | "tty" => {
            "the program is chosen by `run <path> [args]`"
        }
        "start" | "starti" => "`run --main <path> [args]` starts and stops at main",
        "reverse-step" | "reverse-next" | "reverse-nexti" | "reverse-finish" | "rs" | "rn" | "rni" => {
            "this debugger looks back with `back N`, `back --reg R`, `back --mem A`; it does not undo (`record` starts the record); `rstepi N` and `rcont` undo instructions; to go back for real, `checkpoint` forks the program here and `restart N` returns to it"
        }
        "valgrind" | "memcheck" | "leak-check" => {
            "`heap on`, then `cont`: a free of a bad pointer stops the program, and `heap leaks` lists the blocks never freed"
        }
        "quit" => "`end` as its own call closes the session",
        "kill" => "`kill` ends the program, `end` closes the session",
        "define" | "document" | "python" | "py" | "guile" => {
            "no scripting language here: put the commands in the call, `a; b; c`"
        }
        _ => return None,
    })
}

/// What gdb's `thread apply all bt` becomes here.
pub const THREAD_APPLY: &str = "`threads --bt N` lists every thread with its name, state, system call and its own backtrace of at most N frames (gdb's `thread apply all bt`); `thread <tid>` then `bt` reads one";

/// What stands for gdb's `run` once the session is started: run on, and wait for a whole run.
pub const RUN_CONT: &str = "cont --wait 30";

/// One part of a gdb script that starts the program: how to start it and what to run before and after.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Plan {
    /// The `run` command that starts the session (stops at the entry point).
    pub start: String,
    /// The commands to run after the start, in the order gdb would have run them, with `cont` where `run` was.
    pub rest: Vec<String>,
    /// Settings left out because this debugger has no use for them.
    pub dropped: usize,
    /// The script ended with `quit`: the session is closed after it.
    pub end: bool,
}

/// A script with `run` after other commands is gdb's shape: breakpoints and `commands` first, `run` last. The
/// program is started (stopped at its entry), the first part runs, then `cont` stands for `run`. `None` when the
/// script is already in the debugger's own shape (`run` first, or no `run` at all). `Err` when `run` comes after other
/// commands and no program is named.
pub fn plan(parts: &[String], is_reg: &dyn Fn(&str) -> bool) -> Result<Option<Plan>, String> {
    let word = |p: &str| p.split_whitespace().next().unwrap_or("").to_string();
    let Some(at) = parts.iter().position(|p| matches!(word(p).as_str(), "run" | "r" | "start")) else {
        return Ok(None);
    };
    let (mut exe, mut args): (Option<String>, Vec<String>) = (None, Vec::new());
    let (mut rest, mut dropped, mut end) = (Vec::new(), 0usize, false);
    let mut flags: Vec<String> = Vec::new();
    let sink = |p: &str, exe: &mut Option<String>, args: &mut Vec<String>, flags: &mut Vec<String>| -> bool {
        let w = crate::split_words(p);
        match w.first().map(String::as_str) {
            Some("unset") if w.len() == 3 && matches!(w[1].as_str(), "environment" | "env") => {
                flags.extend(["--unset".to_string(), w[2].clone()]);
                true
            }
            Some("file" | "exec-file") if w.len() == 2 => {
                *exe = Some(w[1].clone());
                true
            }
            Some("set") => match set_kind(&w, is_reg) {
                SetKind::Args(a) => {
                    *args = a;
                    true
                }
                SetKind::Env(k, v) => {
                    flags.extend(["--env".to_string(), format!("{k}={v}")]);
                    true
                }
                SetKind::Cwd(d) => {
                    flags.extend(["--cwd".to_string(), d]);
                    true
                }
                SetKind::Randomization { off } => {
                    flags.retain(|f| f != "--aslr");
                    if !off {
                        flags.push("--aslr".to_string());
                    }
                    true
                }
                SetKind::Noise => true,
                _ => false,
            },
            _ => false,
        }
    };
    for p in &parts[..at] {
        let w = crate::split_words(p);
        let noise = w.first().is_some_and(|f| f == "set") && is_noise_setting(&w);
        if sink(p, &mut exe, &mut args, &mut flags) {
            dropped += usize::from(noise);
        } else {
            rest.push(p.clone());
        }
    }
    if at == 0 {
        return Ok(None);
    }
    let run = crate::split_words(&parts[at]);
    let to_main = run[0] == "start";
    let mut run_args: Vec<String> = run[1..].to_vec();
    // the debugger's own launch options may follow `run`: they join the ones the script set
    while let Some(f) = run_args.first().cloned() {
        let take = match f.as_str() {
            "--main" | "--aslr" => 1,
            "--env" | "--unset" | "--cwd" | "--argv0" if run_args.len() > 1 => 2,
            _ => break,
        };
        flags.extend(run_args.drain(..take));
    }
    let own_flag = flags.iter().any(|f| f == "--main");
    flags.retain(|f| f != "--main");
    let exe = match exe {
        Some(e) => e,
        // without `file`, the program is the first word of `run` (the debugger's own shape)
        None if run_args.first().is_some_and(|w| !w.starts_with('-')) => run_args.remove(0),
        None => {
            return Err(
                "the script starts the program with `run` but names no program: put `file <path>` before it (or write `run <path> args` first)"
                    .into(),
            )
        }
    };
    if run_args.is_empty() {
        run_args = args;
    }
    let quote =
        |w: &str| if w.contains(char::is_whitespace) || w.is_empty() { format!("\"{w}\"") } else { w.to_string() };
    let tail: Vec<String> = run_args.iter().map(|w| quote(w)).collect();
    let mut lead = String::new();
    if to_main || own_flag {
        lead.push_str(" --main");
    }
    for f in &flags {
        lead.push(' ');
        lead.push_str(&quote(f));
    }
    let start = format!(
        "run{lead} {}{}",
        quote(&exe),
        if tail.is_empty() { String::new() } else { format!(" {}", tail.join(" ")) }
    );
    if !(to_main || own_flag) {
        rest.push(RUN_CONT.to_string());
    }
    for p in &parts[at + 1..] {
        let w = crate::split_words(p);
        if w.first().is_some_and(|f| f == "set") && is_noise_setting(&w) {
            dropped += 1;
        } else if matches!(word(p).as_str(), "quit" | "q") {
            end = true;
        } else {
            rest.push(p.clone());
        }
    }
    Ok(Some(Plan { start, rest, dropped, end }))
}
