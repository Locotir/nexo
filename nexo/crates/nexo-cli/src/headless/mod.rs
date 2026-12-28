//! `nexo -p`: one request, or a stream of them, without the interface. The contract for scripts
//! and CI (output formats, input stream, limits, schema, exit codes) is in docs/HEADLESS.md.

use std::collections::VecDeque;
use std::io::{IsTerminal, Read, Write};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use clap::{Args, ValueEnum};
use nexo_core::agent::{channels, AgentCommand, AgentEvent, Level, TurnEnd};
use nexo_core::config::OnLimit;
use serde_json::{json, Value};

use crate::setup::{self, Picked};

mod atif;
mod input;
mod output;
mod reduce;

pub use input::*;
pub use output::*;
use reduce::*;

/// The run failed or the model hit an error.
pub const EXIT_FAILED: i32 = 1;
/// The command line is wrong (clap uses the same code).
pub const EXIT_USAGE: i32 = 2;
/// The final answer did not validate against `--json-schema`, even after one retry.
pub const EXIT_SCHEMA: i32 = 3;
/// `--max-turns` (or `agent.max_turns`) was reached.
pub const EXIT_MAX_TURNS: i32 = 4;
/// A tool call was refused by the permission policy and nobody could be asked.
pub const EXIT_DENIED: i32 = 5;
/// `--max-budget-usd` (or `agent.max_cost` / `agent.max_cost_day`) was reached.
pub const EXIT_BUDGET: i32 = 6;
/// Interrupted (Ctrl-C).
pub const EXIT_INTERRUPTED: i32 = 130;

#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
pub enum OutputFormat {
    /// The reply as plain text (default).
    Text,
    /// One JSON object at the end.
    Json,
    /// One JSON event per line as it happens, ending with the result object.
    StreamJson,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
pub enum InputFormat {
    /// The prompt (and plain stdin, added to it).
    Text,
    /// User messages as JSON lines on stdin.
    StreamJson,
}

/// The flags that only mean something with `--print`.
#[derive(Args, Debug, Default)]
pub struct Flags {
    /// With --print: text | json | stream-json (see https://github.com/Locotir/nexo/blob/main/nexo/docs/HEADLESS.md).
    #[arg(long, value_enum, value_name = "FORMAT", conflicts_with = "json")]
    pub output_format: Option<OutputFormat>,
    /// With --print: text | stream-json (user messages as JSON lines on stdin).
    #[arg(long, value_enum, value_name = "FORMAT")]
    pub input_format: Option<InputFormat>,
    /// With --print: stop after N tool rounds and exit 4.
    #[arg(long, value_name = "N")]
    pub max_turns: Option<u32>,
    /// With --print: stop once session spend reaches USD and exit 6.
    #[arg(long, value_name = "USD")]
    pub max_budget_usd: Option<f64>,
    /// With --print: skip hooks, MCP servers, local instructions, and auto-attached files for reproducible CI runs.
    #[arg(long)]
    pub bare: bool,
    /// With --print: only these tools, comma separated (`read,grep,bash(git *)`; a rule with a pattern also allows it).
    #[arg(long, alias = "allowedTools", value_delimiter = ',', value_name = "TOOLS")]
    pub allowed_tools: Vec<String>,
    /// With --print: never these tools, comma separated (`bash`, or a deny rule such as `bash(rm *)`).
    #[arg(long, alias = "disallowedTools", value_delimiter = ',', value_name = "TOOLS")]
    pub disallowed_tools: Vec<String>,
    /// With --print: text added to the end of the system prompt.
    #[arg(long, value_name = "TEXT")]
    pub append_system_prompt: Option<String>,
    /// One more folder the tools may read and write (repeatable).
    #[arg(long, value_name = "PATH")]
    pub add_dir: Vec<PathBuf>,
    /// With --print: the final answer must validate against this JSON Schema (a file, or inline JSON); exit 3 if it does not.
    #[arg(long, value_name = "FILE|JSON")]
    pub json_schema: Option<String>,
    /// With --print: reasoning effort for this run (off, minimal, low, medium, high, xhigh, max, or a token budget); over the configuration.
    #[arg(long, value_name = "LEVEL", value_parser = effort_arg)]
    pub effort: Option<String>,
    /// With --print: read the request from this file (`-p -` reads it from stdin).
    #[arg(long, value_name = "FILE")]
    pub prompt_file: Option<PathBuf>,
    /// Attach an image to the first request; repeat for more (`nexo -i shot.png "why is this red?"`).
    #[arg(short = 'i', long, value_name = "FILE")]
    pub image: Vec<PathBuf>,
    /// With --print: write the run as an ATIF trajectory (JSON) to this file, kept up to date as the run goes.
    #[arg(long, value_name = "PATH")]
    pub trajectory: Option<PathBuf>,
}

impl Flags {
    pub(crate) fn trajectory_path(&self) -> Option<PathBuf> {
        self.trajectory
            .clone()
            .or_else(|| std::env::var_os("NEXO_ATIF_PATH").filter(|p| !p.is_empty()).map(PathBuf::from))
    }

    /// Whether any flag was given (they are refused without --print).
    pub fn any(&self) -> bool {
        self.output_format.is_some()
            || self.input_format.is_some()
            || self.max_turns.is_some()
            || self.max_budget_usd.is_some()
            || self.bare
            || !self.allowed_tools.is_empty()
            || !self.disallowed_tools.is_empty()
            || self.append_system_prompt.is_some()
            || self.json_schema.is_some()
            || self.effort.is_some()
            || self.prompt_file.is_some()
            || self.trajectory.is_some()
    }
}

/// `--effort`: a level name or a token budget; whether the model takes it is checked where the request is built.
fn effort_arg(s: &str) -> Result<String, String> {
    let e = s.trim().to_ascii_lowercase();
    if (nexo_core::Effort::parse(&e).is_some() || matches!(e.as_str(), "off" | "on" | "none" | "default" | "ultra"))
        || e.parse::<u32>().is_ok_and(|n| n > 0)
    {
        Ok(e)
    } else {
        Err("use a model effort from /effort, default, or a token budget".into())
    }
}

/// The request text: `-p -` leaves it to stdin, `--prompt-file` adds a file's text before whatever `-p` said.
fn request_text(prompt: String, file: Option<&Path>) -> Result<String, String> {
    let prompt = if prompt.trim() == "-" { String::new() } else { prompt };
    let Some(f) = file else { return Ok(prompt) };
    let text = std::fs::read_to_string(f).map_err(|e| format!("--prompt-file {}: {e}", f.display()))?;
    Ok(match (text.trim().is_empty(), prompt.trim().is_empty()) {
        (_, true) => text,
        (true, false) => prompt,
        (false, false) => format!("{}\n\n{}", text.trim_end(), prompt.trim_end()),
    })
}

/// What the run sends in the person's place when the answer did not fit `--json-schema`. It says who writes it:
/// taken as the person's words, a model apologises or explains before the value, and the value is all that counts.
fn schema_retry(errors: &str) -> String {
    format!(
        "Automatic check by nexo, not a message from the person: your answer did not validate against the schema: \
         {errors}. Reply again with only the corrected JSON value."
    )
}

/// The request is over (the agent went idle, or a stop ended the wait for background jobs): works out its code and
/// result, prints what the format asks, and keeps the result as the last one. True when the run must stop now (it
/// was interrupted); false when it goes on, with the retry the schema check queued or the next request.
fn end_request(
    run: &mut Run,
    schema: Option<&Value>,
    attempt: &mut u8,
    inbox: &mut VecDeque<String>,
    exit: &mut i32,
    last: &mut Option<Value>,
    more: bool,
) -> bool {
    let fmt = run.fmt;
    run.waiting = false;
    let mut code = run.r.code();
    // the jobs are killed only when the run ends here; with another request coming they keep running
    run.keeps_jobs = more && code != EXIT_INTERRUPTED;
    let text = run.r.text.clone();
    let mut structured = None;
    let mut problem = run.r.error.clone();
    if code == EXIT_DENIED {
        // the refusal names the tool and what would allow it; a fixed text would hide both
        problem = run.r.denied.clone().filter(|d| !d.is_empty());
    }
    // a turn that ended on its own with no answer (the model only reasoned) gets the retry of one that does not fit
    let unanswered = code == EXIT_FAILED && run.r.end.is_none();
    if let Some(s) = schema.filter(|_| code == 0 || unanswered) {
        let checked = crate::schema::extract(&text).and_then(|v| {
            let errs = crate::schema::validate(s, &v);
            if errs.is_empty() {
                Ok(v)
            } else {
                Err(errs.join("; "))
            }
        });
        match checked {
            Ok(v) => structured = Some(v),
            Err(e) if *attempt == 0 => {
                // one more try, in the same session, told what was wrong
                *attempt = 1;
                inbox.push_back(schema_retry(&e));
                return false;
            }
            Err(e) => {
                code = EXIT_SCHEMA;
                problem = Some(format!("the answer does not match the schema: {e}"));
            }
        }
    }
    if late_exit(code) != code {
        code = late_exit(code);
        problem = Some(LATE_WHY.to_string());
    }
    if *exit == 0 {
        *exit = code;
        run.why = problem.clone();
    }
    if fmt == Fmt::Text {
        match (&structured, code) {
            (Some(v), _) => run.stream_line(v),
            (None, EXIT_SCHEMA | EXIT_MAX_TURNS | EXIT_DENIED | EXIT_BUDGET) => {
                let why = match code {
                    EXIT_SCHEMA => problem.clone().unwrap_or_default(),
                    EXIT_MAX_TURNS => "stopped at the turn limit".to_string(),
                    EXIT_BUDGET => problem.clone().unwrap_or_else(|| "stopped at the spend limit".to_string()),
                    _ => problem.clone().unwrap_or_else(|| {
                        "a tool call was refused: nobody can be asked in a non-interactive run".to_string()
                    }),
                };
                eprintln!("nexo: {why}");
            }
            _ => {}
        }
        // the jobs this end kills, named: the shutdown that follows kills them
        if let Some(k) = run.killed_line() {
            eprintln!("nexo: {k}");
        }
    }
    let result = run.result(code, &text, structured, problem);
    run.last_kept = run.keeps_jobs;
    if fmt == Fmt::StreamJson {
        run.stream_line(&result);
    }
    *last = Some(result);
    *attempt = 0;
    code == EXIT_INTERRUPTED
}

/// The result a script still gets when a second request to stop ends the run at once. `open`: a request was running,
/// and this is its result; otherwise the last one speaks, which stream JSON has printed already.
fn last_words(run: &mut Run, last: Option<Value>, open: bool) -> Option<Value> {
    // the jobs are not waited for here, so the result does not call them killed
    run.keeps_jobs = true;
    match (run.fmt, last.filter(|_| !open)) {
        (Fmt::Json, Some(mut v)) => {
            run.settle(&mut v, EXIT_INTERRUPTED);
            Some(v)
        }
        (Fmt::Json | Fmt::StreamJson, None) => Some(run.result(EXIT_INTERRUPTED, &run.r.text, None, None)),
        _ => None,
    }
}

/// Leaves at once. The result is written on a thread, so a reader that takes nothing cannot hold the exit.
fn leave_now(run: &mut Run, last: Option<Value>, open: bool) -> ! {
    if let Some(a) = run.atif.as_mut() {
        a.finish(EXIT_INTERRUPTED, None);
    }
    if let Some(v) = last_words(run, last, open) {
        let (tx, rx) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let _ = write_output(format_args!("{v}\n"));
            let _ = tx.send(());
        });
        let _ = rx.recv_timeout(Duration::from_secs(1));
    }
    nexo_agent::audit::close_all();
    std::process::exit(EXIT_INTERRUPTED)
}

/// Tools the agent registers after the setup's tool set is built, so `--allowed-tools` and `--disallowed-tools`
/// can name them although the set they are matched against does not hold them yet.
const LATE_TOOLS: &[&str] =
    &["task", "workflow", "shared_memory_read", "shared_memory_write", "exit_plan", "goal_brief", "ultracode_execute"];

/// The warning for entries of a tool flag that name no tool, so a typo or another program's tool name does not
/// silently empty the tool set (an allow list) or change nothing (a deny list).
fn unmatched_tools(flag: &str, entries: &[String], names: &[String]) -> Option<String> {
    let known = |e: &str| names.iter().any(|n| n.to_lowercase() == e) || LATE_TOOLS.contains(&e);
    let missing: Vec<String> = entries.iter().filter(|e| !known(e.as_str())).map(|e| format!("'{e}'")).collect();
    if missing.is_empty() {
        return None;
    }
    let mut all: Vec<&str> = names.iter().map(String::as_str).chain(LATE_TOOLS.iter().copied()).collect();
    all.sort_unstable();
    all.dedup();
    Some(format!("nexo: {flag}: no tool matches {} (tools: {})", missing.join(", "), all.join(", ")))
}

/// Applies `--bare`: disables local instructions, hooks, MCP servers, and auto-file discovery for
/// deterministic headless CI runs.
fn apply_bare(config: &mut nexo_core::Config) {
    config.agent.hermetic = true;
    config.agent.check_at_start = false;
    config.agent.attach_budget = 0;
    config.agent.attach_named_files = false;
    config.hooks.clear();
    config.mcp.clear();
}

/// Failures after argument parsing but before the agent loop also replace a previous run's file.
pub(crate) fn startup_trajectory(path: &Path, code: i32, message: &str) {
    atif::AtifRecorder::at(path).finish(code, Some(message.to_string()));
}

#[allow(clippy::too_many_arguments)]
pub async fn run(
    mut config: nexo_core::Config,
    cwd: PathBuf,
    picked: Picked,
    resume: Option<String>,
    prompt: String,
    legacy_json: bool,
    flags: Flags,
) -> anyhow::Result<i32> {
    let trajectory = flags.trajectory_path();
    let fmt = format_asked(&flags, legacy_json);
    let usage = |msg: &str| {
        if matches!(fmt, Fmt::Json | Fmt::StreamJson) {
            let result = Run::new(fmt, Vec::new(), false, None).result(EXIT_USAGE, "", None, Some(msg.into()));
            if let Err(e) = write_output(format_args!("{result}\n")) {
                return Ok(output_exit(&e));
            }
        }
        eprintln!("nexo: {msg}");
        if let Some(path) = &trajectory {
            startup_trajectory(path, EXIT_USAGE, msg);
        }
        Ok(EXIT_USAGE)
    };
    let prompt = match request_text(prompt, flags.prompt_file.as_deref()) {
        Ok(p) => p,
        Err(e) => return usage(&e),
    };
    if let Some(e) = &flags.effort {
        // A pinned request is not a saved default. Check it on the actual (possibly resumed) target.
        config.agent.requested_effort = Some(e.clone());
    }
    let stream_in = flags.input_format == Some(InputFormat::StreamJson);
    let schema = match flags.json_schema.as_deref().map(crate::schema::load).transpose() {
        Ok(s) => s,
        Err(e) => return usage(&e),
    };
    if stream_in && schema.is_some() {
        return usage("--json-schema cannot be used with --input-format stream-json");
    }
    let mut first_images: Vec<nexo_core::agent::Attachment> = match images(&cwd, &flags.image) {
        Ok(v) => v.into_iter().map(|path| nexo_core::agent::Attachment { path }).collect(),
        Err(e) => return usage(&e),
    };
    // plain stdin is part of the request
    let mut inbox: VecDeque<String> = VecDeque::new();
    let mut late_stdin: Option<Late> = None;
    if !stream_in {
        // a caller that left stdin open must not stall a run that already has its prompt
        let wait = (!prompt.trim().is_empty()).then(|| Duration::from_secs(3));
        let (piped, late) = read_stdin(wait);
        late_stdin = late;
        let text = match (prompt.trim().is_empty(), piped.trim().is_empty()) {
            (_, true) => prompt,
            (true, false) => piped,
            (false, false) => format!("{}\n\n{}", prompt.trim_end(), piped.trim_end()),
        };
        if text.trim().is_empty() {
            return usage("nothing to do: give a prompt with -p or pipe one in");
        }
        inbox.push_back(text);
    } else if !prompt.trim().is_empty() {
        inbox.push_back(prompt);
    }

    // the limits and rules of this run, over the configuration
    if let Some(n) = flags.max_turns {
        if n == 0 {
            return usage("--max-turns must be at least 1");
        }
        config.agent.max_turns = n;
        // at the limit the run stops (exit 4); it does not ask the model to go on
        config.agent.on_limit = OnLimit::Ask;
    }
    if let Err(message) = apply_budget(&mut config, &picked, &flags, resume.as_deref()) {
        return usage(&message);
    }
    if flags.bare {
        apply_bare(&mut config);
    }
    let mut extra = config.agent.system_prompt_extra.take().unwrap_or_default();
    let mut add = |text: &str| {
        if !extra.trim().is_empty() {
            extra.push_str("\n\n");
        }
        extra.push_str(text.trim());
    };
    if let Some(t) = &flags.append_system_prompt {
        add(t);
    }
    let roots = match add_dirs(&mut config, &cwd, &flags.add_dir) {
        Ok(r) => r,
        Err(m) => return usage(&m),
    };
    config.enforce_managed();
    if !roots.is_empty() {
        add(&format!("You may also read and write in these folders: {}.", roots.join(", ")));
    }
    if !extra.trim().is_empty() {
        config.agent.system_prompt_extra = Some(extra);
    }
    let mut keep: Option<Vec<String>> = None;
    for a in &flags.allowed_tools {
        let a = a.trim();
        if a.is_empty() {
            continue;
        }
        if a.contains('(') {
            config.permissions.allow.push(a.to_string());
        }
        let name = a.split('(').next().unwrap_or(a).trim().to_lowercase();
        keep.get_or_insert_with(Vec::new).push(name);
    }
    let mut drop_tools = Vec::new();
    for d in &flags.disallowed_tools {
        let d = d.trim();
        if d.contains('(') {
            config.permissions.deny.push(d.to_string());
        } else if !d.is_empty() {
            drop_tools.push(d.to_lowercase());
        }
    }

    // what a script or another program runs is not one of the person's conversations
    nexo_agent::session::mark_headless();
    nexo_agent::session::sweep_orphans_in_background();
    let (mut handle, ends) = channels();
    let gate: std::sync::Arc<dyn nexo_core::PermissionGate> = std::sync::Arc::new(setup::HeadlessGate);
    let mut agent_setup = setup::agent_setup(&config, &cwd, &picked, resume, Some(gate), None).await?;
    let names: Vec<String> = agent_setup.tools.names().map(String::from).collect();
    agent_setup.tools.restrict(keep.clone(), drop_tools.clone());
    // a warning, not an error: a script that already passes a name this build lacks keeps running
    let allowed = keep.clone().unwrap_or_default();
    for w in [
        unmatched_tools("--allowed-tools", &allowed, &names),
        unmatched_tools("--disallowed-tools", &drop_tools, &names),
    ]
    .into_iter()
    .flatten()
    {
        eprintln!("{w}");
    }
    let tools: Vec<String> = agent_setup.tools.names().map(String::from).collect();
    // stdin that started after the wait: if it came while the run was set up it joins the request, else it is watched
    if let Some(late) = late_stdin.take() {
        match late.catch_up() {
            Ok(more) if !more.trim().is_empty() => {
                if let Some(first) = inbox.front_mut() {
                    *first = format!("{}\n\n{}", first.trim_end(), more.trim_end());
                    eprintln!("nexo: the input on stdin came before the request went out; it was added to the prompt");
                }
            }
            Ok(_) => {}
            Err(late) => late.watch(),
        }
    }
    let agent = tokio::spawn(nexo_agent::run(ends, agent_setup));

    let reach = config.providers.get(&picked.provider).map(|p| unreachable_note(&picked.provider, &p.base_url));
    let mut run = Run::new(fmt, tools, nexo_agent::context::from_config(&config.context).recall(), reach);
    run.quiet_text = schema.is_some();
    run.atif = trajectory.map(|p| atif::AtifRecorder::at(&p));
    let mut stdin_rx = stream_in.then(stdin_lines);
    let mut busy = false;
    let mut sent_any = true;
    let mut attempt = 0u8;
    let mut exit = 0;
    let mut last: Option<Value> = None;
    let mut interrupts = 0;
    let mut agent_gone = false;
    // the open request only waits for jobs an earlier request left running: no message of the script asked for it
    let mut job_wait = false;
    // One wait for the whole run: a request that lands while the loop handles an event is kept for the next poll, and the
    // teardown below listens on the same one. A fresh wait each time would hear only what comes after it exists, and
    // the handlers outlive it, so a `kill` in between would do nothing at all.
    let mut stop = Box::pin(nexo_core::signals::stop());
    'main: loop {
        if run.output_error.is_some() {
            if busy {
                let _ = handle.commands.send(AgentCommand::StopBy(nexo_core::agent::Stopper::CtrlC));
            }
            break;
        }
        if !busy {
            if let Some(mut msg) = inbox.pop_front() {
                if attempt == 0 {
                    if let Some(s) = &schema {
                        msg = format!(
                            "{msg}\n\nReply with only a JSON value that validates against this JSON Schema, with no other text and no code fence:\n{s}"
                        );
                    }
                }
                run.r = Req::default();
                if let Some(a) = run.atif.as_mut() {
                    a.user(&msg);
                }
                // the jobs of an earlier request are named by this one's waiting line and, if it ends the run, killed
                run.keeps_jobs = false;
                job_wait = false;
                sent_any = handle
                    .commands
                    .send(AgentCommand::Submit { text: msg, attachments: std::mem::take(&mut first_images) })
                    .is_ok();
                busy = true;
            } else if stdin_rx.is_none() {
                // the input ended, but a job an earlier request waited for still runs: the reply to its end is a result
                if !run.wait_for_carried() {
                    break;
                }
                busy = true;
                job_wait = true;
            }
        }
        tokio::select! {
            biased;
            _ = &mut stop => {
                stop = Box::pin(nexo_core::signals::stop());
                interrupts += 1;
                if interrupts > 1 {
                    leave_now(&mut run, last.take(), busy);
                }
                if run.waiting && !run.turn_open {
                    // idle, waiting only for background jobs: nothing is running that a stop could cancel, so the
                    // first signal ends the request here, and the shutdown below kills the jobs
                    run.r.end.get_or_insert(TurnEnd::Interrupted);
                    end_request(&mut run, schema.as_ref(), &mut attempt, &mut inbox, &mut exit, &mut last, false);
                    exit = EXIT_INTERRUPTED;
                    break 'main;
                }
                if busy {
                    let _ = handle.commands.send(AgentCommand::StopBy(nexo_core::agent::Stopper::CtrlC));
                } else {
                    exit = EXIT_INTERRUPTED;
                    break 'main;
                }
            }
            ev = handle.events.recv() => {
                let Some(ev) = ev else { agent_gone = true; break 'main };
                if let Some(a) = run.atif.as_mut() {
                    a.on_event(&ev);
                }
                if !busy && run.has_carried() && matches!(ev, AgentEvent::Preparing { .. }) {
                    // a job an earlier request left running ended while no request is open: its turn is a request
                    run.r = Req::default();
                    busy = true;
                    job_wait = true;
                }
                if !run.on_event(&ev) {
                    continue;
                }
                if matches!(ev, AgentEvent::Shutdown) {
                    agent_gone = true;
                    break 'main;
                }
                if !busy {
                    continue;
                }
                busy = false;
                if std::mem::take(&mut job_wait) && matches!(ev, AgentEvent::Jobs { .. }) {
                    // the carried jobs ended with no turn to follow them: there is no answer to give
                    continue;
                }
                // jobs an earlier request left running keep the run going (it waits for them once the input ends),
                // so this end does not kill them and its result does not name them as killed
                let more = stdin_rx.is_some() || !inbox.is_empty() || run.has_carried();
                if end_request(&mut run, schema.as_ref(), &mut attempt, &mut inbox, &mut exit, &mut last, more) {
                    break 'main;
                }
            }
            msg = async { stdin_rx.as_mut().expect("guarded").recv().await }, if (!busy || (run.waiting && !run.turn_open)) && stdin_rx.is_some() => {
                match msg {
                    // the input ended while the request waits for jobs: it goes on waiting, and its end names them
                    None => stdin_rx = None,
                    Some(Ok(l)) if l.trim().is_empty() => {}
                    Some(l) => match l.as_deref().map_err(String::clone).and_then(user_text) {
                        Ok(Some(t)) => {
                            if busy {
                                // idle and waiting for jobs, and the next message is here: the request ends now
                                // (its result goes out, the jobs keep running) and the message runs at once; no
                                // later request waits for those jobs
                                busy = false;
                                run.carry_running();
                                if end_request(&mut run, schema.as_ref(), &mut attempt, &mut inbox, &mut exit, &mut last, true) {
                                    break 'main;
                                }
                            }
                            inbox.push_back(t);
                        }
                        Ok(None) => {}
                        Err(e) => {
                            eprintln!("nexo: stdin: {e}{}", l.map(|l| format!(": {l}")).unwrap_or_default());
                            if busy {
                                // an answer that only waited for jobs goes out before the run ends
                                end_request(&mut run, schema.as_ref(), &mut attempt, &mut inbox, &mut exit, &mut last, false);
                            }
                            // the code of the run is the first one that is not 0
                            if exit == 0 {
                                exit = EXIT_USAGE;
                                run.why = Some(format!("stdin: {e}"));
                            }
                            break 'main;
                        }
                    },
                }
            }
        }
    }
    // the shutdown that follows kills what still runs, whatever the last request said
    run.keeps_jobs = false;
    // the last result was built when more input could still come, so it said nothing of the jobs: it does now. Stream
    // JSON printed that line already, so its stderr carries the word.
    if run.last_kept {
        if let Some(v) = last.as_mut() {
            run.name_killed(v);
        }
        if matches!(fmt, Fmt::Text | Fmt::StreamJson) {
            if let Some(k) = run.killed_line() {
                eprintln!("nexo: {k}");
            }
        }
    }
    let _ = handle.commands.send(AgentCommand::Shutdown);
    // the agent can stop before any turn (a session that cannot be resumed): that is a failure
    // the wait ends as soon as the agent stops; a slow machine still gets to let its session lock go
    let stopped = tokio::select! {
        r = tokio::time::timeout(Duration::from_secs(10), agent) => Some(r),
        _ = &mut stop => None,
    };
    let Some(stopped) = stopped else {
        // another request to stop while the agent winds down: the same as the second Ctrl+C, no more waiting
        leave_now(&mut run, last.take(), false);
    };
    if let Some(error) = &run.output_error {
        let code = output_exit(error);
        if let Some(a) = run.atif.as_mut() {
            a.finish(code, Some(error.to_string()));
        }
        return Ok(code);
    }
    let failed = match stopped {
        Ok(Ok(Err(e))) => Some(format!("{e:#}")),
        Ok(Err(e)) => Some(format!("the agent stopped: {e}")),
        _ if !sent_any => Some("the agent stopped before the request".to_string()),
        _ if agent_gone && last.is_none() => Some("the agent stopped before it answered".to_string()),
        _ => None,
    };
    let code = if failed.is_some() { EXIT_FAILED } else { late_exit(exit) };
    if failed.is_none() && code != exit {
        run.why = Some(LATE_WHY.to_string());
    }
    // the one object of `json` speaks for the run, whose code can be another than the one of its last request
    if fmt == Fmt::Json && failed.is_none() {
        let v = last.get_or_insert_with(|| run.result(code, "", None, run.why.clone()));
        run.settle(v, code);
    }
    // The trajectory covers the whole run, including input streams with more than one request.
    if let Some(a) = run.atif.as_mut() {
        let said = last.as_ref().and_then(|v| v.get("error")).and_then(Value::as_str).map(String::from);
        a.finish(code, failed.clone().or(said));
    }
    if let Some(e) = failed {
        match fmt {
            Fmt::Legacy => {
                run.stream_line(&json!({"event": "error", "message": e}));
            }
            Fmt::Json | Fmt::StreamJson => {
                run.stream_line(&run.result(EXIT_FAILED, "", None, Some(e.clone())));
            }
            Fmt::Text => {}
        }
        eprintln!("nexo: {e}");
    } else {
        match (fmt, last) {
            (Fmt::Json, Some(v)) => {
                run.stream_line(&v);
            }
            (Fmt::StreamJson, None) => {
                run.stream_line(&run.result(code, "", None, run.why.clone()));
            }
            _ => {}
        }
    }
    Ok(run.output_error.as_ref().map_or(code, output_exit))
}

fn apply_budget(
    config: &mut nexo_core::Config,
    picked: &Picked,
    flags: &Flags,
    resume: Option<&str>,
) -> Result<(), String> {
    if let Some(usd) = flags.max_budget_usd {
        if !usd.is_finite() || usd <= 0.0 {
            return Err("--max-budget-usd must be a positive number".into());
        }
        let saved = resume
            .filter(|_| !picked.named)
            .and_then(|id| nexo_agent::session::saved_model(&nexo_agent::session::dir(), id));
        let (provider, model) = saved
            .as_ref()
            .and_then(|(provider, model)| {
                let cfg = config.providers.get(provider)?;
                Some((provider, nexo_core::fast::option_base(cfg, model).unwrap_or(model)))
            })
            .filter(|(p, m)| nexo_agent::setup::offered(config, p, m))
            .unwrap_or((&picked.provider, &picked.model));
        if let Some(cfg) = config.providers.get(provider) {
            let model = nexo_core::fast::option_base(cfg, model).unwrap_or(model);
            let vendor = nexo_providers::modellist::Snapshot::load();
            if cfg.billing() == nexo_core::config::Billing::Api
                && nexo_agent::limits::resolve(provider, cfg, model, Some(vendor.models(provider, cfg)))
                    .pricing
                    .is_none()
            {
                return Err(format!("--max-budget-usd cannot count {provider}/{model} without a price. Set [providers.{provider}.pricing.\"{model}\"] in config.toml"));
            }
        }
        // Only tighten an existing/managed limit; never raise a stricter cap.
        config.agent.max_cost = Some(match config.agent.max_cost {
            Some(existing) if existing.is_finite() && existing > 0.0 => existing.min(usd),
            _ => usd,
        });
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    #[test]
    fn budget_requires_price() {
        let mut cfg = nexo_core::Config::default();
        let picked = super::Picked { provider: "custom".into(), model: "unknown".into(), named: true };
        let flags = super::Flags { max_budget_usd: Some(1.0), ..Default::default() };
        cfg.providers.entry(picked.provider.clone()).or_default().base_url = "https://example.invalid".into();
        assert!(super::apply_budget(&mut cfg, &picked, &flags, None).unwrap_err().contains("providers.custom.pricing"));
        cfg.providers.get_mut("custom").unwrap().pricing.insert("unknown".into(), Default::default());
        super::apply_budget(&mut cfg, &picked, &flags, None).unwrap();
        cfg.providers.get_mut("custom").unwrap().pricing.clear();
        for billing in
            [nexo_core::config::Billing::Local, nexo_core::config::Billing::Plan, nexo_core::config::Billing::Tokens]
        {
            cfg.providers.get_mut("custom").unwrap().billing = Some(billing);
            super::apply_budget(&mut cfg, &picked, &flags, None).unwrap();
        }
    }

    #[test]
    fn a_second_request_to_stop_leaves_the_result_of_what_was_open() {
        use super::*;
        let run = |fmt| {
            let mut r = Run::new(fmt, vec![], false, None);
            r.r.text = "half an ans".into();
            r
        };
        let done = || Some(json!({"type": "result", "subtype": "success", "exit_code": 0, "result": "first"}));
        for fmt in [Fmt::Json, Fmt::StreamJson] {
            let v = last_words(&mut run(fmt), done(), true).expect("the open request has a result");
            assert_eq!((&v["exit_code"], &v["result"]), (&json!(130), &json!("half an ans")), "{v}");
        }
        // nothing is open: `json` prints its one object, stream JSON has printed the last one already
        let v = last_words(&mut run(Fmt::Json), done(), false).unwrap();
        assert_eq!(
            (&v["exit_code"], &v["subtype"], &v["result"]),
            (&json!(130), &json!("interrupted"), &json!("first"))
        );
        assert!(last_words(&mut run(Fmt::StreamJson), done(), false).is_none());
        assert!(last_words(&mut run(Fmt::Text), done(), true).is_none());
    }

    #[test]
    fn the_schema_retry_says_it_is_not_the_person_and_asks_for_the_value_alone() {
        let t = super::schema_retry("/name: missing");
        assert!(t.starts_with("Automatic check by nexo, not a message from the person:"), "{t}");
        assert!(t.contains("/name: missing") && t.ends_with("Reply again with only the corrected JSON value."), "{t}");
        assert!(!t.contains('\n'), "{t}");
    }

    #[test]
    fn a_tool_flag_entry_is_unmatched_unless_it_names_a_tool_of_the_set_or_a_late_one() {
        let names = vec!["bash".to_string(), "read".to_string()];
        let w = super::unmatched_tools("--allowed-tools", &["shell".to_string()], &names).unwrap();
        assert!(w.contains("no tool matches 'shell'") && w.contains("bash, exit_plan, goal_brief, read"), "{w}");
        assert!(super::unmatched_tools("--allowed-tools", &["bash".into(), "task".into()], &names).is_none());
    }

    #[test]
    fn effort_takes_a_level_or_a_budget_and_refuses_anything_else() {
        assert_eq!(super::effort_arg(" High ").unwrap(), "high");
        assert_eq!(super::effort_arg("4000").unwrap(), "4000");
        assert!(super::effort_arg("0").is_err() && super::effort_arg("loud").is_err());
    }

    #[test]
    fn the_request_comes_from_a_file_and_dash_leaves_it_to_stdin() {
        let dir = std::env::temp_dir().join(format!("nexo-pf-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let f = dir.join("task.md");
        std::fs::write(&f, "do the task\n").unwrap();
        assert_eq!(super::request_text("-".into(), None).unwrap(), "");
        assert_eq!(super::request_text("-".into(), Some(&f)).unwrap(), "do the task\n");
        assert_eq!(super::request_text("and this".into(), Some(&f)).unwrap(), "do the task\n\nand this");
        assert!(super::request_text(String::new(), Some(&dir.join("none"))).unwrap_err().contains("--prompt-file"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn bare_mode_strips_hooks_mcp_and_local_discovery_and_flags_any_detects_new_flags() {
        let mut cfg = nexo_core::Config::default();
        cfg.mcp.insert("srv".into(), nexo_core::config::McpServerConfig { command: "x".into(), ..Default::default() });
        cfg.hooks.push(nexo_core::config::HookConfig {
            event: "pre_tool".into(),
            matcher: None,
            command: "true".into(),
            timeout: Some(5),
            source: String::new(),
        });
        super::apply_bare(&mut cfg);
        assert!(cfg.agent.hermetic);
        assert!(!cfg.agent.check_at_start);
        assert_eq!(cfg.agent.attach_budget, 0);
        assert!(!cfg.agent.attach_named_files);
        assert!(cfg.hooks.is_empty());
        assert!(cfg.mcp.is_empty());

        let f_budget = super::Flags { max_budget_usd: Some(1.5), ..Default::default() };
        assert!(f_budget.any());
        let f_bare = super::Flags { bare: true, ..Default::default() };
        assert!(f_bare.any());
    }
}
