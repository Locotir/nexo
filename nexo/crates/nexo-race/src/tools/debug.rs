//! What a debugger call does to the program it drives.

use super::*;

/// What a debugger call does to the program it drives.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum DbgEffect {
    /// Shows the state the program is in now (registers, stack, memory, values): the answer is only true until the
    /// program moves.
    Look,
    /// Lets the program run on, changes it or ends the session: what earlier looks showed is out of date.
    Move,
    /// Neither: code, notes, names, help.
    Still,
}

pub(super) const DBG_LOOK: [&str; 23] = [
    "regs",
    "bt",
    "mem",
    "x",
    "print",
    "p",
    "args",
    "threads",
    "thread",
    "status",
    "info",
    "history",
    "out",
    "log",
    "maps",
    "modules",
    "find",
    "watches",
    "breaks",
    "catches",
    "stack",
    "list",
    "checkpoints",
];
/// Every debugger command (and gdb spelling) that runs the program, changes it or replaces the session's target.
/// A test in `nexo-dbg` (`commands.rs`) keeps this list equal to the commands it knows as moves.
pub(super) const DBG_MOVE: [&str; 39] = [
    "run",
    "r",
    "attach",
    "connect",
    "core",
    "cont",
    "c",
    "continue",
    "step",
    "s",
    "si",
    "stepi",
    "next",
    "n",
    "ni",
    "nexti",
    "finish",
    "fin",
    "until",
    "u",
    "advance",
    "kill",
    "k",
    "detach",
    "end",
    "setreg",
    "write",
    "stdin",
    "signal",
    "return",
    "jump",
    "restart",
    "rstepi",
    "rcont",
    "rsi",
    "rc",
    "reverse-stepi",
    "reverse-continue",
    "call",
];

/// The effect of one debugger command line (`-s id` first is skipped; `do "a; b"` is a move when any part is).
pub(super) fn dbg_line(line: &str) -> DbgEffect {
    let mut w = line.split_whitespace().peekable();
    while w.peek() == Some(&"-s") {
        w.next();
        w.next();
    }
    let first = w.next().unwrap_or("");
    if first == "do" {
        let rest = line.trim_start().strip_prefix("do").unwrap_or("").trim().trim_matches(['"', '\'']);
        let parts: Vec<DbgEffect> = rest.split(';').map(dbg_line).collect();
        return if parts.contains(&DbgEffect::Move) {
            DbgEffect::Move
        } else if parts.contains(&DbgEffect::Look) {
            DbgEffect::Look
        } else {
            DbgEffect::Still
        };
    }
    // `heap` and `heap leaks` list the blocks as they are now; `heap on` and `heap off` change what is watched
    let heap_list = first == "heap" && matches!(w.next(), None | Some("leaks"));
    if DBG_MOVE.contains(&first) || first == "stop" || first == "wait" {
        DbgEffect::Move
    } else if DBG_LOOK.contains(&first) || heap_list {
        DbgEffect::Look
    } else {
        DbgEffect::Still
    }
}

/// The session a call to a debugger tool names (its `session` argument, or `-s <id>` at the head of the command);
/// empty when it names none (the default session, which the curator cannot tell).
pub fn debug_session(args: Option<&Value>) -> String {
    let Some(o) = args.and_then(Value::as_object) else { return String::new() };
    if let Some(s) = o.get("session").and_then(Value::as_str).filter(|s| !s.is_empty()) {
        return s.to_string();
    }
    let mut w = o.get("command").and_then(Value::as_str).unwrap_or("").split_whitespace();
    match (w.next(), w.next()) {
        (Some("-s"), Some(id)) => id.to_string(),
        _ => String::new(),
    }
}

/// The effect of a call to a debugger tool (`debug` with a `command`); `None` for any other tool.
pub fn debug_effect(name: &str, args: Option<&Value>) -> Option<DbgEffect> {
    if !name_words(name).iter().any(|w| w == "debug" || w == "dbg") {
        return None;
    }
    let command = args.and_then(Value::as_object)?.get("command")?.as_str()?;
    Some(dbg_line(command))
}
