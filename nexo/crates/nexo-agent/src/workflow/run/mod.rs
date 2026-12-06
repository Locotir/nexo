//! The runner: phases in order, the steps of a phase together, every sub-agent started through the code the
//! `task` tool starts its own with ([`SubAgent::launch`]), within the ceilings of the workflow.

use std::collections::HashMap;
use std::time::{Duration, Instant};

use futures::stream::FuturesUnordered;
use futures::StreamExt;
use nexo_core::subs::{FlowRun, FlowState, StepState, SubMeter};
use nexo_core::tool::{ToolContext, ToolKind};
use serde_json::Value;

use super::file::{answer_key, expand, pieces, Piece, Step, Workflow, MAX_ITEMS};
use crate::subagent::{Ended, Launch, SubAgent, DEFAULT};

/// Seconds the sub-agents of a stopped run get to finish their cleanup.
mod report;
mod schedule;

pub use report::*;
use schedule::*;

const CLEANUP: Duration = Duration::from_secs(5);

/// The most often the tokens spent so far are sent while sub-agents work.
const TICK: Duration = Duration::from_secs(1);

/// Why a step the person stopped failed.
pub const STOPPED: &str = "stopped by the person";

/// Characters of one report, of a group of reports, and of an `{{item}}`, wherever they go: into the answer or
/// into a later prompt.
pub const REPORT_CAP: usize = 6000;
pub const GROUP_CAP: usize = 24000;
pub const ITEM_CAP: usize = 2000;

const LIST_LINE: &str = "End your report with one JSON array of strings, one string per item, and nothing after it.";

/// Why no new sub-agent started.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Stop {
    Agents(usize),
    Tokens(u64),
}

impl Stop {
    pub fn text(self) -> String {
        match self {
            Stop::Agents(n) => format!("max_agents ({n}) was reached"),
            Stop::Tokens(n) => format!("max_tokens ({n}) was reached"),
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub enum State {
    Ok,
    /// Some of its sub-agents ended without a report, or never started.
    Partial {
        missing: usize,
    },
    Failed(String),
    Skipped(String),
    NotRun(String),
}

impl State {
    /// Whether later steps may use its report.
    pub fn usable(&self) -> bool {
        matches!(self, State::Ok | State::Partial { .. })
    }
}

#[derive(Debug, Clone)]
pub struct StepOutcome {
    pub id: String,
    pub phase: usize,
    pub state: State,
    /// Sub-agents started for it.
    pub agents: usize,
    pub tokens: u64,
    pub secs: u64,
    /// Its reports: one as it is, or several each under a header.
    pub parts: Vec<Part>,
    /// The list it returned (`returns = "list"`), at most `MAX_ITEMS`.
    pub items: Vec<String>,
    /// Things worth a line in the result: items left out, an empty list.
    pub notes: Vec<String>,
}

/// One report of a step, with what is printed before it. The header and the count line are never cut; the text is.
#[derive(Debug, Clone)]
pub struct Part {
    /// `item 2: REAL 2 of 3`, on the first report of an item whose copies all gave one of the `answers`.
    pub count: Option<String>,
    /// `--- check #3 (item 1: a) (copy 3) ---`; empty for the one report of a plain step.
    pub head: String,
    pub text: String,
}

/// Characters one report gets when `parts` reports share the group cap.
pub fn share(parts: usize) -> usize {
    (GROUP_CAP / parts.max(1)).min(REPORT_CAP)
}

/// `text` as it is, or its first `max` characters and a line saying how many were cut.
pub fn cut(text: &str, max: usize) -> String {
    let n = text.chars().count();
    if n <= max {
        return text.to_string();
    }
    let head: String = text.chars().take(max).collect();
    if head.is_empty() {
        format!("[cut: {n} more characters]")
    } else {
        format!("{head}\n[cut: {} more characters]", n - max)
    }
}

impl StepOutcome {
    /// Whether it has anything to show as a report.
    pub fn has_report(&self) -> bool {
        self.parts.iter().any(|p| !p.text.is_empty() || !p.head.is_empty())
    }

    /// Its reports as one text, each report cut to `share` characters.
    pub fn report(&self, share: usize) -> String {
        let mut out = String::new();
        for p in &self.parts {
            if !out.is_empty() {
                out.push_str("\n\n");
            }
            if let Some(c) = &p.count {
                out.push_str(&format!("=> {c}\n"));
            }
            if !p.head.is_empty() {
                out.push_str(&p.head);
                out.push('\n');
            }
            out.push_str(&cut(&p.text, share));
        }
        out
    }

    /// What `{{steps.<id>.report}}` brings into a later prompt: the same cap as in the answer.
    pub fn text(&self) -> String {
        self.report(share(self.parts.len()))
    }
}

#[derive(Debug, Clone, Default)]
pub struct Outcome {
    pub steps: Vec<StepOutcome>,
    /// The ceiling that stopped new sub-agents.
    pub stop: Option<Stop>,
    /// The person interrupted the run.
    pub cancelled: bool,
    /// The person stopped the run (or one step of it) from the view: not the interrupt of the turn.
    pub stopped: bool,
    /// The run ended early for a reason other than a ceiling (a phase where every step failed).
    pub ended: Option<String>,
    pub agents: usize,
    pub tokens: u64,
    pub secs: u64,
}

/// One sub-agent to start.
struct Unit {
    /// Index of its step in the phase.
    step: usize,
    /// 1-based, within the step.
    number: usize,
    /// Which item and which copy it is for.
    item: Option<(usize, String)>,
    copy: Option<usize>,
    prompt: String,
    label: String,
}

/// How a unit ended.
struct Done {
    /// Whether a sub-agent started (a refused start has none).
    ran: bool,
    result: Result<String, String>,
    items: Vec<String>,
    tokens: u64,
    started: Option<Instant>,
    ended: Option<Instant>,
}

struct Live {
    /// A sub-agent that can change files: it runs on its own, as the `task` tool runs one.
    writer: bool,
    job: u32,
    meter: SubMeter,
    at: Instant,
}

struct Counters {
    started: usize,
    tokens: u64,
}

/// Runs `wf` with `args`. Nothing here starts unless the checks of the file passed.
pub async fn run(sub: &SubAgent, wf: &Workflow, args: &str, ctx: &ToolContext, flow: &FlowRun) -> Outcome {
    let t0 = Instant::now();
    let mut out = Outcome::default();
    let mut counters = Counters { started: 0, tokens: 0 };
    let mut halt: Option<String> = None;
    for (pi, phase) in wf.phases.iter().enumerate() {
        if let Some(why) = &halt {
            for s in &phase.steps {
                let o = unrun(s, pi, State::NotRun(why.clone()));
                tell(flow, &o);
                out.steps.push(o);
            }
            continue;
        }
        let by_id: HashMap<String, usize> = out.steps.iter().enumerate().map(|(i, s)| (s.id.clone(), i)).collect();
        // the units of the phase, and the steps that cannot run because what they need is missing
        let mut units: Vec<Unit> = Vec::new();
        let mut skipped: HashMap<usize, String> = HashMap::new();
        for (si, step) in phase.steps.iter().enumerate() {
            match plan_step(wf, step, si, args, &out.steps, &by_id) {
                Ok(mut u) => units.append(&mut u),
                Err(why) => {
                    skipped.insert(si, why);
                }
            }
        }
        let steps: Vec<&Step> = phase.steps.iter().collect();
        let (done, cancelled) = schedule(sub, wf, ctx, flow, pi, &units, &steps, &mut counters, &mut out.stop).await;
        for (si, step) in phase.steps.iter().enumerate() {
            let o = match skipped.get(&si) {
                Some(why) => unrun(step, pi, State::Skipped(why.clone())),
                None => step_outcome(step, pi, si, &units, &done, out.stop, flow),
            };
            tell(flow, &o);
            out.steps.push(o);
        }
        if cancelled {
            out.cancelled = true;
            halt = Some("the person interrupted the run".into());
            continue;
        }
        if flow.run_stopped() {
            out.stopped = true;
            halt = Some("the person stopped the run".into());
            continue;
        }
        if let Some(stop) = out.stop {
            halt = Some(stop.text());
            continue;
        }
        let this: Vec<&StepOutcome> = out.steps.iter().filter(|s| s.phase == pi).collect();
        if !this.iter().any(|s| s.state.usable()) {
            let why = format!("every step of phase \"{}\" failed", phase.title);
            out.ended = Some(why.clone());
            halt = Some(why);
        }
    }
    out.agents = counters.started;
    out.tokens = counters.tokens;
    out.secs = t0.elapsed().as_secs();
    flow.end(if out.cancelled || out.stopped {
        FlowState::Stopped
    } else if out.stop.is_some() || out.ended.is_some() || out.steps.iter().any(|s| s.state != State::Ok) {
        FlowState::Problems
    } else {
        FlowState::Ok
    });
    out
}

fn unrun(step: &Step, phase: usize, state: State) -> StepOutcome {
    StepOutcome {
        id: step.id.clone(),
        phase,
        state,
        agents: 0,
        tokens: 0,
        secs: 0,
        parts: Vec::new(),
        items: Vec::new(),
        notes: Vec::new(),
    }
}

#[cfg(test)]
mod tests;
