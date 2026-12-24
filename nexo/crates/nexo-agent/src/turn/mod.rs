//! The loop: commands in, events out; per request, model calls and tool
//! runs until the model answers without calling a tool.

use std::collections::{HashMap, HashSet, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::{Arc, OnceLock, Weak};
use std::time::{Duration, Instant, SystemTime};

use futures::StreamExt;
use nexo_core::agent::{
    AddedKind, AddedPart, AgentCommand, AgentEnds, AgentEvent, Attachment, EventTx, GoalLog, GoalProgress, GoalState,
    GoalStop, Level, LoopPhase, TurnEnd, GOAL_BRIEF_HEAD, GOAL_CONTINUE_MARK, GOAL_SET_MARK, GOAL_STOPS,
    SUPERVISOR_RESUME_MARK,
};
use nexo_core::config::{Config, OnLimit, ProviderConfig};
use nexo_core::error::{ErrorKind, ProviderError};
use nexo_core::fast::{self, Twin};
use nexo_core::jobs::Jobs;
use nexo_core::leak;
use nexo_core::mail::Mail;
use nexo_core::mailbox::Mailbox;
use nexo_core::message::{ImageSource, Message, Part, Role};
use nexo_core::permission::{PermissionDecision, PermissionGate, PermissionMode, PermissionRequest};
use nexo_core::pricing::Pricing;
use nexo_core::problem::{Problem, ProblemCtx};
use nexo_core::provider::{Effort, ModelRequest, ReasoningConfig};
use nexo_core::stream::{Collector, FinishReason, StreamEvent, Usage};
use nexo_core::tool::{Tool, ToolContext, ToolDisplay, ToolKind, ToolOutput, ToolProgress, ToolSet};
use nexo_providers::{catalogue, hints};
use serde_json::Value;
use tokio::sync::Mutex;
use tokio::task::JoinHandle;
use tokio_util::sync::CancellationToken;

use crate::audit::{Audit, RequestRecord, ToolRecord, Why};
use crate::budget;
use crate::checkpoint;
use crate::client::{ModelClient, Target};
use crate::compact::{self, Summariser};
use crate::config_edit;
use crate::context::{self, ContextPolicy, View};
use crate::gate::ChannelGate;
use crate::limits::{self, Limits};
use crate::permission::{self, Decision, Policy};
use crate::prompt;
use crate::reader;
use crate::reads::{attached_header, headed_file, included_header, Reads};
use crate::session::{Session, UsageKind, UsageMeta};
use crate::setup;
use crate::AgentSetup;

pub(crate) mod approval;
mod background;
mod cache_ttl;
mod chrome;
mod commands;
mod compaction;
mod connect;
#[cfg(test)]
mod context_record_tests;
mod dispatch;
mod flow;
mod goal;
mod guards;
mod hook_calls;
mod host;
mod lesson;
mod lifecycle;
mod monitor;
mod named;
mod notices;
mod orient;
mod prefix;
mod project_sync;
mod queue;
mod room;
mod round;
mod runtime;
mod saved_state;
mod scheduled;
mod services;
#[cfg(feature = "test-knobs")]
pub use scheduled::set_test_min_interval;
mod settings;
mod shutdown;
mod start;
mod window_fit;
// what a sub-agent's loop shares with the main turn's to build its view
pub(crate) use start::{fixed_tokens, learn_ratio, reasoning_of, view_window};
pub(crate) use window_fit::{count as window_fit_count, learn_counts, reasoning_overheads};
// and the rule for which calls of one round may overlap
pub(crate) use tools::is_pure_check;
mod control_tool;
mod script_nudge;
mod state;
mod stop;
mod time_report;
mod todo_note;
mod tools;
mod ultracode;
mod verify;
mod work;

use hook_calls::*;
use notices::*;
use state::*;

use self::approval::*;
use self::background::*;
use self::commands::*;
use self::compaction::*;
use self::goal::*;
use self::guards::*;
use self::host::*;
use self::lesson::*;
use self::round::*;
use self::runtime::Runtime;
use self::settings::*;
use self::start::*;
use self::tools::*;

/// Lines a `read` without `limit` returns (as the read tool does).
const READ_LIMIT: u64 = 2000;
/// Bytes of a file attached with `@` that are sent whole.
const ATTACHMENT_BYTES: usize = 200_000;
/// Characters of a `!` command's output kept.
const SHELL_CHARS: usize = 30_000;
const SUMMARY_TOKENS: u32 = 4_096;
/// The `compact` policy compacts only when the part it would replace holds, besides an earlier
/// summary, at least this fraction (1/n) of its threshold.
const COMPACT_MARGIN: u64 = 10;
/// Goal continuation display window, renewed with observable progress (`NEXO_GOAL_ROUNDS`; 0 disables).
const GOAL_ROUNDS: u32 = 5;
/// What the agent submits by itself to keep working towards the goal.
pub(crate) const GOAL_CONTINUE: &str = GOAL_CONTINUE_MARK;

/// A Stop hook may ask the agent to go on this many times in a row; then the request ends anyway.
const STOP_HOOK_CAP: u32 = 3;

/// Runs the session: `runtime` builds what the loop holds, then each event source has its handler, `dispatch`
/// for a command and `lifecycle` for the rest, until `Shutdown` or the end of the command channel; `shutdown`
/// closes the session.
pub async fn run(ends: AgentEnds, setup: AgentSetup) -> anyhow::Result<()> {
    let AgentEnds { mut commands, events } = ends;
    let mut rt = Runtime::build(events, setup).await?;
    let mut loop_tick = tokio::time::interval(Duration::from_secs(1));
    let mut prefer_loop = false;
    let mut watch = work::Watch::default();
    loop {
        tokio::select! {
            cmd = commands.recv() => {
                let Some(cmd) = cmd else { break };
                if dispatch_command(&mut rt, cmd).await { break; }
            }
            Some(r) = rt.control_rx.recv() => control_tool::handle(&mut rt, r).await,
            Some(r) = rt.resume_rx.recv() => lifecycle::on_resume(&mut rt, r).await,
            change = rt.sub_changes.recv(), if rt.subs_open => lifecycle::on_sub_change(&mut rt, change),
            line = rt.monitor_lines.recv(), if rt.monitor_lines_open => monitor::line(&mut rt, line),
            change = rt.job_changes.recv() => lifecycle::on_job_change(&mut rt, change).await,
            res = lifecycle::turn_ended(&mut rt.turn), if rt.turn.is_some() => lifecycle::on_turn_end(&mut rt, res).await,
            outcome = scheduled::wait_hook(&mut rt.loops), if scheduled::pending(&rt.loops) => scheduled::hook_done(&mut rt, outcome).await,
            _ = loop_tick.tick() => {
                work::tick(&mut rt, &mut watch).await;
                services::look(&mut rt).await;
                if drain_commands(&mut rt, &mut commands).await { break; }
                wake_goal(&mut rt).await;
                if automatic_tick(&mut rt, &mut commands, &mut prefer_loop).await { break; }
            },
        }
    }
    shutdown::close(rt).await;
    Ok(())
}

// Alternate only after a class actually starts work. Both ticks still run for
// maintenance and a queued human command is drained between admission attempts.
async fn automatic_tick(rt: &mut Runtime, commands: &mut nexo_core::agent::CommandRx, prefer_loop: &mut bool) -> bool {
    if *prefer_loop {
        let preparing = scheduled::preparing(&rt.loops);
        let busy = rt.turn.is_some();
        scheduled::tick(rt).await;
        if (!preparing && scheduled::preparing(&rt.loops)) || (!busy && rt.turn.is_some()) {
            *prefer_loop = false;
        }
        if drain_commands(rt, commands).await {
            return true;
        }
        let busy = rt.turn.is_some();
        monitor::tick(rt).await;
        if !busy && rt.turn.is_some() {
            *prefer_loop = true;
        }
    } else {
        let busy = rt.turn.is_some();
        monitor::tick(rt).await;
        if !busy && rt.turn.is_some() {
            *prefer_loop = true;
        }
        if drain_commands(rt, commands).await {
            return true;
        }
        let preparing = scheduled::preparing(&rt.loops);
        let busy = rt.turn.is_some();
        scheduled::tick(rt).await;
        if (!preparing && scheduled::preparing(&rt.loops)) || (!busy && rt.turn.is_some()) {
            *prefer_loop = false;
        }
    }
    false
}

async fn dispatch_command(rt: &mut Runtime, cmd: AgentCommand) -> bool {
    if matches!(&cmd, AgentCommand::Interrupt | AgentCommand::InterruptRun | AgentCommand::StopBy(_)) {
        scheduled::abandon(rt);
    }
    dispatch::on_command(rt, cmd).await.is_break()
}

// The Empty observation is the admission boundary for the following tick only.
// A send concurrent with or after it may run after the admitted work. Continuous
// command traffic may postpone admission indefinitely. Disconnection ends the loop.
async fn drain_commands(rt: &mut Runtime, commands: &mut nexo_core::agent::CommandRx) -> bool {
    use tokio::sync::mpsc::error::TryRecvError;
    loop {
        match commands.try_recv() {
            Ok(cmd) => {
                if dispatch_command(rt, cmd).await {
                    return true;
                }
            }
            Err(TryRecvError::Empty) => return false,
            Err(TryRecvError::Disconnected) => return true,
        }
    }
}

#[cfg(test)]
mod admission_tests {
    use super::*;

    #[tokio::test]
    async fn queued_cancel_is_dispatched_before_scheduled_tick() {
        let d = tempfile::tempdir().unwrap();
        let mut rt = monitor::tests::runtime(d.path()).await;
        scheduled::command(&mut rt, "60s do work", true);
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
        tx.send(AgentCommand::Loop { input: "cancel 1".into() }).unwrap();
        assert!(!drain_commands(&mut rt, &mut rx).await);
        scheduled::tick(&mut rt).await;
        assert!(!scheduled::preparing(&rt.loops));
        assert!(rt.turn.is_none());
    }

    #[tokio::test]
    async fn cancel_during_preparation_is_seen_before_next_tick() {
        let d = tempfile::tempdir().unwrap();
        let mut rt = monitor::tests::runtime(d.path()).await;
        scheduled::command(&mut rt, "60s do work", true);
        scheduled::tick(&mut rt).await;
        assert!(scheduled::preparing(&rt.loops));
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
        tx.send(AgentCommand::Loop { input: "cancel 1".into() }).unwrap();
        assert!(!drain_commands(&mut rt, &mut rx).await);
        scheduled::tick(&mut rt).await;
        assert!(!scheduled::preparing(&rt.loops));
        assert!(rt.turn.is_none());
    }

    #[tokio::test]
    async fn disconnected_channel_prevents_admission() {
        let d = tempfile::tempdir().unwrap();
        let mut rt = monitor::tests::runtime(d.path()).await;
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
        drop(tx);
        assert!(drain_commands(&mut rt, &mut rx).await);
    }
}
