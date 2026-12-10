//! `debug`: run a program under the debugger, or attach to one, and drive it one call at a time. The
//! session (`nexo-dbg`) lives in a thread of this process between two calls and is shared with the
//! sub-agents of the run; it ends with the run.

use std::path::{Path, PathBuf};
use std::sync::OnceLock;

use async_trait::async_trait;
use nexo_core::tool::Check;
use nexo_core::{Compact, Tool, ToolContext, ToolKind, ToolOutput, ToolSpec};
use nexo_dbg::{DbgClass, Host};
use serde_json::{json, Value};

/// Seconds a `--wait` may ask for in one call: a longer wait is cut to this and the call says it is still running.
pub const MAX_WAIT_SECS: u64 = 60;

/// Where the debugger has a backend: the host the binary was built for (x86-64 Linux, Windows and macOS). The same
/// gate as `nexo dbg` and the `bin` answers' line that names a `debug` call, so the three never disagree.
pub const fn available() -> bool {
    nexo_dbg::runs_here()
}

/// The host a program runs on under this tool, from the target the binary was built for: `Linux x86-64`.
pub fn host() -> String {
    host_name(std::env::consts::OS, std::env::consts::ARCH)
}

fn host_name(os: &str, arch: &str) -> String {
    let os = match os {
        "linux" => "Linux",
        "windows" => "Windows",
        "macos" => "macOS",
        o => o,
    };
    let arch = match arch {
        "x86_64" => "x86-64",
        "aarch64" => "arm64",
        a => a,
    };
    format!("{os} {arch}")
}

/// Whether this host has no system call tracing: Windows, and macOS (its tracer, dtruss, needs root).
const NO_SYSCALLS: bool = cfg!(any(windows, target_os = "macos"));

/// The command list as this host has it: where there is no system call tracing those lines are not offered.
fn commands() -> String {
    COMMANDS.lines().filter(|l| !(NO_SYSCALLS && l.starts_with("strace "))).collect::<Vec<_>>().join("\n")
}

const COMMANDS: &str = "\
run [--main] [--env K=V] [--unset K] [--cwd DIR] [--aslr] [--argv0 NAME] [--break SPEC] [--repeat N --until crash|exit|output~TEXT [--wait SECS]] <path> [args] [< file|<<< text]  start under the debugger, stop at entry (or main); env, folder, ASLR (off by default) and argv[0] as given; input is sent, then closed; --repeat reruns from scratch (N most 1000) until a run crashes, exits non-zero, prints TEXT or hits a --break; that run stays live, earlier ones are tallied
a; b  several commands in one call (`run ./p <<< \"1 2\"; cont` runs to the crash)
attach <pid>  attach (asks)
break <addr|name|fn+off> [if expr] [after N] [log {expr}]  breakpoint; tbreak once; a name no loaded file has is pending until a library with it loads
breaks, delete <id>, enable|disable <id>
cont|step|next|finish|until <addr>  [--wait N]  resume; a stop shows where, why, changed regs, next instructions; finish gives the returned value
signal <SIG|N|0>  cont delivering it (0 drops the pending one); stops compact|full  one line per stop (display values as expr=value, a crash stays full), undisplay <n|all>
return [V], jump <file:line|addr|fn> [--force] [--stay], gcore [FILE]  pop the function with V; move the pc; ELF core of the live process (asks)
regs [name|xmm0 --as f64|f32|u32x4] [--all], setreg <reg> <v>, setreg xmm0 <lanes> [--as f32]  (asks)
call f(1, \"text\"), print f(x) + 1  run a function of the stopped program with these arguments and give its value; every register is put back after; a stop inside it says so, `kill call` ends it (asks)
rstepi [N], rcont  with `record` on: undo the last N instructions (memory and registers) or go back to a breakpoint or watched change; refuses across a system call or another thread (asks)
mem <addr> [len] [--as u32|char[16]|ptr|str|item[4]|a struct], x, print <expr> [--as T|raw|string|vector] (Rust/C++/Go strings, vectors, Option shown as values), ptype <type|var>, write <addr> <hex> (asks)
bt [N], frame [N], up [N], down [N] (regs, locals, args, print, mem, dis then read that frame), args, list [loc] [N], threads [--bt N], thread <id>, maps, modules, find <hex|text>, dis <addr> [N]
watch <addr|A..B> [len] [w|r|x] [hw|page|step] [if expr] [after N] [log [text]]  any length (debug registers, then guarded pages, then single steps; the answer says which and its cost); $old, $new, $at hold the change; a log watch writes a line per hit and does not stop
catch <signal>, catch throw|panic|abort, catch load|unload [NAME|off], stdin <text>, out, history
dump <A..B|A+LEN|fn> [path], dump module <name> [path]  memory to a file (a range raw at its address, a whole module rebuilt as ELF/PE); the answer names the `bin` call that reads it (asks)
strace [names|file|net|process|memory], strace show [filter], strace off; catch syscall <names|groups>|off  stop at a call
ltrace [names], ltrace show [names], ltrace off  library calls with typed args (printf/scanf `...` read off the format) and result, written at return; a library loaded later adds its import calls
hook <addr|name> [bt N] [stop] [set argN V] [ret V], hook show [name], hooks, hook del <id>|all  typed args (ints, floats, stack ones), result, counters; set/ret change the program
heap on|off|leaks, heap  malloc/free check: leaks, double or bad frees (where allocated, first freed); slows the program
cover [funcs], cover show [func], cover save <A>, cover diff <A> <B>|now, cover off  basic blocks passed in the program's own code
do \"c1; c2\"  several commands in one call
gdb words work: x/20bx a, p/x e, printf \"%d\\n\", e, set $v = e, display, info registers|breakpoints|frame|proc mappings, break *(f+0x10), `commands N ... end` (log, x, printf, continue at every hit, no round trip); a whole gdb script (newlines or `;`, `file p` or `run p args` last) is one call
name <addr> <name>, note [0xaddr] <text>  keep a finding for this binary; its next session starts with it (`saved:` line)
follow parent|child|both  which side of a fork is kept; a kept child is a session of its own (`-s <id>`), breakpoints copied
detach, kill, end, sessions, help";

/// The short text every request carries: the questions the tool answers (run on chosen input, stop, registers and
/// memory, traced calls, hooks, a running process), in the words a model asks them, and the `bin` tool beside it.
const COMPACT: &str = if NO_SYSCALLS {
    "Runs a program on input, stops it (`run ./p <<< \"in\"; cont`: a crash's file:line, cause, locals); reads or sets regs, memory; ltrace, hooks; attaches to a pid. gdb forms work. `bin` reads the file. `help`"
} else {
    "Runs a program on input, stops it (`run ./p <<< \"in\"; cont`: a crash's file:line, cause, locals); reads or sets regs, memory; ltrace, strace, hooks; attaches to a pid. gdb forms work. `bin` reads the file. `help`"
};

/// A debug session for the model. `steer_only` refuses everything that starts, attaches or writes.
pub struct Debug {
    dir: PathBuf,
    steer_only: bool,
}

impl Debug {
    pub fn new() -> Debug {
        Debug { dir: nexo_dbg::state_dir(), steer_only: false }
    }

    /// A tool for sub-agents that may only look at and steer sessions someone else started.
    pub fn steer_only() -> Debug {
        Debug { dir: nexo_dbg::state_dir(), steer_only: true }
    }

    /// Sessions kept under `dir` (tests).
    pub fn in_dir(dir: &Path) -> Debug {
        Debug { dir: dir.to_path_buf(), steer_only: false }
    }

    fn line(args: &Value) -> Result<&str, String> {
        args.get("command")
            .and_then(Value::as_str)
            .ok_or_else(|| "debug needs `command`; `help` lists the commands".into())
    }

    fn words(args: &Value) -> Result<Vec<String>, String> {
        let line = Debug::line(args)?;
        // one command with a comment line or a trailing newline is still one command
        let parts = nexo_dbg::script_units(line);
        let text = if let [one] = parts.as_slice() { one.as_str() } else { line };
        let mut w = nexo_dbg::split_words(text);
        // a wait past the cap is cut: the call must come back
        let mut i = 0;
        while i + 1 < w.len() {
            if w[i] == "--wait" {
                if let Ok(n) = w[i + 1].parse::<u64>() {
                    w[i + 1] = n.min(MAX_WAIT_SECS).to_string();
                }
            }
            i += 1;
        }
        Ok(w)
    }

    /// What a call may do, from every command in it: a script is as strong as its strongest command.
    fn class(args: &Value) -> DbgClass {
        let Ok(line) = Debug::line(args) else { return DbgClass::Other };
        let parts = nexo_dbg::script_units(line);
        match parts.as_slice() {
            [] => DbgClass::Control,
            [_] => Debug::words(args).map_or(DbgClass::Other, |w| nexo_dbg::dbg_class(&w)),
            _ => nexo_dbg::dbg_class(&["do".to_string(), parts.join("; ")]),
        }
    }
}

/// The first file a call's `dump`s write that a permission rule denies, said as the reason nothing ran. The rules
/// that cover `edit` see this call's `command` and not the files named inside it, so each one is asked here; the call
/// was already asked about as one that changes the program, so only a rule that denies the place stops it. A file
/// still relative is relative to the folder the session runs in.
fn denied_dump(files: &[String], ctx: &ToolContext) -> Option<String> {
    let check = ctx.check.as_ref()?;
    files.iter().find_map(|f| {
        let mut p = PathBuf::from(f);
        if p.is_relative() {
            p = std::env::current_dir().map_or(p.clone(), |d| d.join(&p));
        }
        let path = p.display().to_string();
        (check("edit", ToolKind::Write, &json!({ "path": path })) == Check::Deny)
            .then(|| format!("a permission rule denies writing {path}, so this call ran nothing"))
    })
}

/// A wait past the cap inside a script part is cut too: `cont --wait 9999` must come back.
fn cap_waits(part: &str) -> String {
    let (mut out, mut rest) = (String::new(), part);
    while let Some(i) = rest.find("--wait ") {
        let (head, tail) = rest.split_at(i + "--wait ".len());
        out.push_str(head);
        let digits: String = tail.chars().take_while(char::is_ascii_digit).collect();
        if digits.is_empty() {
            rest = tail;
            continue;
        }
        let n = digits.parse::<u64>().unwrap_or(u64::MAX);
        out.push_str(&n.min(MAX_WAIT_SECS).to_string());
        rest = &tail[digits.len()..];
    }
    out.push_str(rest);
    out
}

impl Default for Debug {
    fn default() -> Debug {
        Debug::new()
    }
}

/// One call at a time per process: two at once would race each other's stops.
fn gate() -> &'static tokio::sync::Mutex<()> {
    static G: OnceLock<tokio::sync::Mutex<()>> = OnceLock::new();
    G.get_or_init(|| tokio::sync::Mutex::new(()))
}

#[async_trait]
impl Tool for Debug {
    fn name(&self) -> &str {
        "debug"
    }

    fn spec(&self) -> ToolSpec {
        ToolSpec {
            name: "debug".into(),
            description: format!(
                "Debugger for programs you run ({}). One command per call; the session stays between calls.\n{}",
                host(),
                commands()
            ),
            parameters: json!({
                "type": "object",
                "properties": {
                    "command": {"type": "string", "description": "One command, e.g. `break main`."},
                    "session": {"type": "string", "description": "Session id when several are live."},
                    "lines": {"type": ["integer", "string"], "description": "Lines per answer (default 120; \"all\" for every row)."},
                    "from": {"type": "string", "description": "Continue a long answer from this row address."}
                },
                "required": ["command"]
            }),
        }
    }

    fn compact(&self) -> Option<Compact<'_>> {
        Some(Compact { description: COMPACT, params: &[] })
    }

    fn rare(&self) -> bool {
        true
    }

    /// Only `command` is offered in the short text; `session`, `lines` and `from` are still taken as arguments
    /// and as flags at the head of the command (`-s`, `--lines`, `--from`, listed by `help`).
    fn trim_compact(&self, spec: &mut ToolSpec) {
        if let Some(p) = spec.parameters.get_mut("properties").and_then(Value::as_object_mut) {
            p.retain(|k, _| k == "command");
        }
    }

    fn kind(&self) -> ToolKind {
        ToolKind::Exec
    }

    fn call_kind(&self, args: &Value) -> ToolKind {
        match Debug::class(args) {
            DbgClass::Control => ToolKind::Read,
            _ => ToolKind::Exec,
        }
    }

    fn summary(&self, args: &Value) -> String {
        match args.get("command").and_then(Value::as_str) {
            Some(c) => format!("debug: {c}"),
            None => "debug".into(),
        }
    }

    async fn run(&self, args: Value, ctx: &ToolContext) -> ToolOutput {
        let mut words = match Debug::words(&args) {
            Ok(w) => w,
            Err(e) => return ToolOutput::error(e),
        };
        // `a; b` (or one command per line) at the top is a script; `run ...; b` starts the session, then runs the
        // rest in it; a gdb script that ends with `run` is started first and then run in the session
        let units = nexo_dbg::script_units(Debug::line(&args).unwrap_or(""));
        // the debugger runs no shell: a shell word or operator is named before anything runs, so nothing half-runs
        let mut shell: Vec<String> = Vec::new();
        for item in units.iter().flat_map(|u| nexo_dbg::debug_shell_items(u)) {
            if !shell.contains(&item) {
                shell.push(item);
            }
        }
        if !shell.is_empty() {
            return ToolOutput::error(nexo_dbg::debug_fact(&shell, &ctx.cwd.display().to_string()));
        }
        // the file a `dump` writes is relative to the project, as in the shell, in a script too
        nexo_dbg::dumps_in(&mut words, &ctx.cwd);
        let parts: Vec<String> = units.iter().map(|p| nexo_dbg::dump_part_in(&cap_waits(p), &ctx.cwd)).collect();
        let single = parts.len() < 2 || words.first().is_some_and(|w| w == "do");
        let files = match single {
            true => nexo_dbg::dump_files(&words),
            false => parts.iter().flat_map(|p| nexo_dbg::dump_files(&nexo_dbg::split_words(p))).collect(),
        };
        if let Some(denied) = denied_dump(&files, ctx) {
            return ToolOutput::error(denied);
        }
        if single {
            return self.one(words, &args, ctx).await;
        }
        match nexo_dbg::gdb_plan(&parts) {
            Err(e) => return ToolOutput::error(e),
            Ok(Some(plan)) => return self.gdb_shape(plan, &args, ctx).await,
            Ok(None) => {}
        }
        let first = nexo_dbg::split_words(&parts[0]);
        if !matches!(first.first().map(String::as_str), Some("run" | "attach" | "core")) {
            return self.one(vec!["do".into(), parts.join("; ")], &args, ctx).await;
        }
        let started = self.one(first, &args, ctx).await;
        let id = started.content.split_whitespace().nth(1).map(str::to_string);
        let (true, Some(id)) = (!started.is_error, id) else { return started };
        let rest = self.one(vec!["-s".into(), id, "do".into(), parts[1..].join("; ")], &json!({}), ctx).await;
        let text = format!("{}\n{}", started.content, rest.content);
        if rest.is_error {
            ToolOutput::error(text)
        } else {
            ToolOutput::ok(text)
        }
    }
}

impl Debug {
    /// A gdb script that ends with `run`: the session is started (stopped at the entry), the commands before `run`
    /// are run in it, `cont` stands for `run`, then what followed it, and a closing `quit` ends the session.
    async fn gdb_shape(&self, plan: nexo_dbg::GdbPlan, args: &Value, ctx: &ToolContext) -> ToolOutput {
        let started = self.one(nexo_dbg::split_words(&plan.start), args, ctx).await;
        let id = started.content.split_whitespace().nth(1).map(str::to_string);
        let (true, Some(id)) = (!started.is_error, id) else { return started };
        let mut text = started.content;
        let mut failed = false;
        if plan.dropped > 0 {
            text.push_str(&format!("\nleft out {} gdb setting(s) that change nothing here", plan.dropped));
        }
        if !plan.rest.is_empty() {
            let rest =
                self.one(vec!["-s".into(), id.clone(), "do".into(), plan.rest.join("; ")], &json!({}), ctx).await;
            failed = rest.is_error;
            text = format!("{text}\n{}", rest.content);
        }
        if plan.end {
            let end = self.one(vec!["-s".into(), id, "end".into()], &json!({}), ctx).await;
            text = format!("{text}\n{}", end.content);
        }
        if failed {
            ToolOutput::error(text)
        } else {
            ToolOutput::ok(text)
        }
    }

    async fn one(&self, mut words: Vec<String>, args: &Value, ctx: &ToolContext) -> ToolOutput {
        if self.steer_only && nexo_dbg::dbg_class(&words) != DbgClass::Control {
            return ToolOutput::error(
                "this agent can only look at a session: use regs, bt, mem, print, threads, maps or history",
            );
        }
        // `run ./prog` and its `< file` are relative to the project, as in the shell
        if words.first().map(String::as_str) == Some("run") {
            // launch options come first; a relative `--cwd` is relative to the project too
            let mut at = 1;
            while let Some(flag) = words.get(at).map(String::as_str) {
                match flag {
                    "--main" | "--aslr" => at += 1,
                    "--env" | "--unset" | "--argv0" | "--repeat" | "--until" | "--wait" | "--break" => at += 2,
                    "--cwd" => {
                        if let Some(d) = words.get(at + 1).filter(|d| Path::new(d.as_str()).is_relative()).cloned() {
                            words[at + 1] = ctx.cwd.join(d).display().to_string();
                        }
                        at += 2;
                    }
                    _ => break,
                }
            }
            if let Some(p) = words.get(at).cloned() {
                if Path::new(&p).is_relative() && (p.contains('/') || ctx.cwd.join(&p).is_file()) {
                    words[at] = ctx.cwd.join(&p).display().to_string();
                }
            }
            if let Some(i) = words.iter().position(|w| w == "<") {
                if let Some(f) = words.get(i + 1).filter(|f| Path::new(f).is_relative()).cloned() {
                    words[i + 1] = ctx.cwd.join(f).display().to_string();
                }
            }
        }
        if let Some(s) = args.get("session").and_then(Value::as_str).filter(|s| !s.is_empty()) {
            words.splice(0..0, ["-s".to_string(), s.to_string()]);
        }
        let lines = match args.get("lines") {
            Some(Value::String(s)) if !s.is_empty() => Some(s.clone()),
            other => other.and_then(Value::as_u64).map(|n| n.to_string()),
        };
        if let Some(n) = lines {
            words.splice(0..0, ["--lines".to_string(), n]);
        }
        if let Some(f) = args.get("from").and_then(Value::as_str).filter(|s| !s.is_empty()) {
            words.splice(0..0, ["--from".to_string(), f.to_string()]);
        }
        let call = match nexo_dbg::parse(&words) {
            Ok(c) => c,
            Err(e) => return ToolOutput::error(format!("{e}; `help` lists the commands")),
        };
        let dir = self.dir.clone();
        let work = async {
            let _turn = gate().lock().await;
            let done =
                tokio::task::spawn_blocking(move || nexo_dbg::execute(&call, &dir, &Host::Thread, "debug")).await;
            match done {
                Ok(Ok(text)) => ToolOutput::ok(text),
                Ok(Err(e)) => ToolOutput::error(e.to_string()),
                Err(e) => ToolOutput::error(format!("the debugger stopped working: {e}")),
            }
        };
        tokio::select! {
            biased;
            _ = ctx.cancel.cancelled() => ToolOutput::error("debug: cancelled"),
            out = work => out,
        }
    }
}

#[cfg(all(test, target_os = "linux", target_arch = "x86_64"))]
mod tests;

#[cfg(test)]
mod host_tests;
