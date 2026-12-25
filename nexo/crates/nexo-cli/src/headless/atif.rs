//! `--trajectory PATH`: the run as an ATIF trajectory (Agent Trajectory Interchange Format, the JSON Harbor and
//! the Harness Leaderboard read). Step 1 is the request; each model reply is one agent step with its text,
//! reasoning, tool calls, the results of those calls and what the call cost. Atomic checkpoints leave a valid prefix if the
//! run is killed; a normal or interrupted exit writes the whole run.

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

use super::*;

/// The schema version written. Harbor accepts v1.0 to v1.8; 1.7 is the one the leaderboard documents.
pub(super) const SCHEMA_VERSION: &str = "ATIF-v1.7";
/// A tool result longer than this is cut; the step says how many bytes were left out.
pub(super) const RESULT_CAP: usize = 256 * 1024;

// The objects below mirror Harbor's models field for field (they forbid unknown keys), and an absent value is
// left out rather than written as null.

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Trajectory {
    pub schema_version: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session_id: Option<String>,
    pub agent: Agent,
    pub steps: Vec<Step>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub final_metrics: Option<FinalMetrics>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub extra: Option<Map<String, Value>>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Agent {
    pub name: String,
    pub version: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model_name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub extra: Option<Map<String, Value>>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Step {
    pub step_id: usize,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub timestamp: Option<String>,
    pub source: Source,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model_name: Option<String>,
    pub message: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reasoning_content: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tool_calls: Option<Vec<ToolCall>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub observation: Option<Observation>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub metrics: Option<Metrics>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub extra: Option<Map<String, Value>>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub(super) enum Source {
    System,
    User,
    Agent,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct ToolCall {
    pub tool_call_id: String,
    pub function_name: String,
    pub arguments: Map<String, Value>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Observation {
    pub results: Vec<ObservationResult>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct ObservationResult {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source_call_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub content: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub extra: Option<Map<String, Value>>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Metrics {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub prompt_tokens: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub completion_tokens: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cached_tokens: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cost_usd: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub extra: Option<Map<String, Value>>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct FinalMetrics {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub total_prompt_tokens: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub total_completion_tokens: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub total_cached_tokens: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub total_cost_usd: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub total_steps: Option<usize>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub extra: Option<Map<String, Value>>,
}

/// What the model calls since the last agent step spent, waiting for the step their reply opens.
#[derive(Debug, Clone, Copy, Default)]
struct Spent {
    usage: nexo_core::Usage,
    cost: f64,
    calls: u32,
}

impl Spent {
    fn is_empty(&self) -> bool {
        self.calls == 0
    }
}

/// How the run ended, as the last snapshot records it.
#[derive(Debug, Clone)]
struct End {
    code: i32,
    error: Option<String>,
}

/// Builds the trajectory from the agent events of a headless run and keeps the file up to date.
pub(super) struct AtifRecorder {
    path: PathBuf,
    session_id: String,
    model: String,
    steps: Vec<Step>,
    next_checkpoint: usize,
    /// A request of this run is under way: what came before (a resumed session's replay) is history.
    live: bool,
    /// The session's spend as the last `Usage` event gave it: those events carry the running total.
    last_cost: f64,
    pending: Spent,
    /// What each step's model calls spent, by step (empty for a step that is not the model's).
    spent: Vec<Spent>,
    end: Option<End>,
}

/// Now, as an RFC 3339 UTC time with milliseconds.
fn now() -> String {
    let t = time::OffsetDateTime::now_utc();
    let t = t.replace_nanosecond(t.millisecond() as u32 * 1_000_000).unwrap_or(t);
    t.format(&time::format_description::well_known::Rfc3339).unwrap_or_default()
}

fn obj(pairs: impl IntoIterator<Item = (&'static str, Value)>) -> Map<String, Value> {
    pairs.into_iter().map(|(k, v)| (k.to_string(), v)).collect()
}

/// A call's arguments as the JSON object ATIF wants: an object as it is, nothing as `{}`, anything else wrapped.
fn arguments(args: &Value) -> Map<String, Value> {
    match args {
        Value::Object(m) => m.clone(),
        Value::Null => Map::new(),
        other => obj([("input", other.clone())]),
    }
}

/// `text` cut to `cap` bytes on a character boundary, and how many bytes were left out.
fn capped(text: &str, cap: usize) -> (String, usize) {
    if text.len() <= cap {
        return (text.to_string(), 0);
    }
    let mut end = cap;
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    (text[..end].to_string(), text.len() - end)
}

/// The metrics of what was spent: prompt counts every input token, cached ones included. Reasoning tokens are
/// part of the completion; a vendor that reports them apart from the output gets them added to it.
fn metrics(s: &Spent) -> Metrics {
    let u = s.usage;
    let completion = if u.reasoning > u.output { u.output + u.reasoning } else { u.output };
    let mut extra = Map::new();
    if u.reasoning > 0 {
        extra.insert("reasoning_tokens".into(), u.reasoning.into());
    }
    if u.cache_write > 0 {
        extra.insert("cache_write_tokens".into(), u.cache_write.into());
    }
    if s.calls > 1 {
        extra.insert("model_calls".into(), s.calls.into());
    }
    Metrics {
        prompt_tokens: Some(u.total_input()),
        completion_tokens: Some(completion),
        cached_tokens: Some(u.cache_read),
        cost_usd: Some(s.cost),
        extra: (!extra.is_empty()).then_some(extra),
    }
}

/// The result of a call that never got one, for a run that ended with `code`. A limit stops the run before its calls
/// start; any other end (a second Ctrl+C, an error) can come while one runs.
fn no_result(end: &End) -> ObservationResult {
    let limit = match end.code {
        EXIT_MAX_TURNS => Some("turn"),
        EXIT_BUDGET => Some("spend"),
        _ => None,
    };
    let content = match (limit, &end.error) {
        (Some(limit), _) => format!("not run: the run stopped at the {limit} limit"),
        (None, _) if end.code == EXIT_INTERRUPTED => {
            "no result was saved: the run was interrupted; the call may have run".to_string()
        }
        (None, Some(e)) => format!("no result was saved: the run ended ({e}); the call may have run"),
        (None, None) => "no result was saved: the run ended; the call may have run".to_string(),
    };
    ObservationResult {
        source_call_id: None,
        content: Some(content),
        extra: limit.map(|_| obj([("not_run", true.into())])),
    }
}

impl AtifRecorder {
    pub(super) fn new(path: PathBuf) -> AtifRecorder {
        AtifRecorder {
            path,
            session_id: String::new(),
            model: String::new(),
            steps: Vec::new(),
            next_checkpoint: 1,
            live: false,
            last_cost: 0.0,
            pending: Spent::default(),
            spent: Vec::new(),
            end: None,
        }
    }

    /// The path `--trajectory` (or `NEXO_ATIF_PATH`) named, against the directory nexo was started in.
    pub(super) fn at(path: &Path) -> AtifRecorder {
        let path = if path.is_absolute() {
            path.to_path_buf()
        } else {
            std::env::current_dir().map(|d| d.join(path)).unwrap_or_else(|_| path.to_path_buf())
        };
        AtifRecorder::new(path)
    }

    fn push(&mut self, source: Source, message: String) -> &mut Step {
        self.steps.push(Step {
            step_id: self.steps.len() + 1,
            timestamp: Some(now()),
            source,
            model_name: None,
            message,
            reasoning_content: None,
            tool_calls: None,
            observation: None,
            metrics: None,
            extra: None,
        });
        self.spent.push(Spent::default());
        self.steps.last_mut().expect("just pushed")
    }

    /// Checkpoint every step at first, then after another quarter of the history. Rewriting the whole
    /// file on every turn would copy the earliest (possibly large) tool results hundreds of times.
    fn checkpoint(&mut self) {
        let n = self.steps.len();
        if n >= self.next_checkpoint {
            self.write();
            self.next_checkpoint = n + (n / 4).max(1);
        }
    }

    /// A message the run sends in the person's place (the request, a schema retry, a line of the input stream).
    pub(super) fn user(&mut self, text: &str) {
        self.push(Source::User, text.to_string());
        self.checkpoint();
    }

    pub(super) fn on_event(&mut self, ev: &AgentEvent) {
        match ev {
            AgentEvent::Ready { session_id, model, .. } => {
                self.session_id = session_id.clone();
                self.model = model.clone();
            }
            AgentEvent::SessionChanged { session_id, .. } => self.session_id = session_id.clone(),
            AgentEvent::ModelChanged { model, .. } => self.model.clone_from(model),
            AgentEvent::TurnStart { .. } => self.live = true,
            // a resumed session's replay sends the session's spend with nothing spent: the base the costs of this
            // run are counted from
            AgentEvent::Usage { turn, cost_usd, .. } if turn.is_empty() => self.last_cost = *cost_usd,
            AgentEvent::Usage { turn, cost_usd, .. } => {
                self.pending.usage += *turn;
                self.pending.cost += (cost_usd - self.last_cost).max(0.0);
                self.pending.calls += 1;
                self.last_cost = *cost_usd;
            }
            AgentEvent::AssistantDone { message } if self.live => self.assistant(message),
            AgentEvent::ToolDone { id, output, .. } if self.live => self.result(id, &output.content, output.is_error),
            AgentEvent::Compacted { before_tokens, after_tokens } if self.live => {
                let step = self.push(
                    Source::System,
                    format!("nexo compacted the context: {before_tokens} tokens before, {after_tokens} after"),
                );
                let cm = obj([
                    ("type", "compaction".into()),
                    ("before_tokens", (*before_tokens).into()),
                    ("after_tokens", (*after_tokens).into()),
                ]);
                step.extra = Some(obj([("context_management", Value::Object(cm))]));
                self.checkpoint();
            }
            _ => {}
        }
    }

    fn assistant(&mut self, message: &nexo_core::Message) {
        let spent = std::mem::take(&mut self.pending);
        let model = (!self.model.is_empty()).then(|| self.model.clone());
        let calls: Vec<ToolCall> = message
            .tool_calls()
            .map(|(id, name, args)| ToolCall {
                tool_call_id: id.to_string(),
                function_name: name.to_string(),
                arguments: arguments(args),
            })
            .collect();
        let reasoning = message.reasoning();
        let step = self.push(Source::Agent, message.text());
        step.model_name = model;
        step.reasoning_content = (!reasoning.trim().is_empty()).then_some(reasoning);
        step.tool_calls = (!calls.is_empty()).then_some(calls);
        if let Some(s) = self.spent.last_mut() {
            *s = spent;
        }
        self.checkpoint();
    }

    /// A tool's result goes in the step whose call it answers.
    fn result(&mut self, id: &str, content: &str, is_error: bool) {
        let Some(step) = self
            .steps
            .iter_mut()
            .rev()
            .find(|s| s.tool_calls.as_ref().is_some_and(|c| c.iter().any(|c| c.tool_call_id == id)))
        else {
            return;
        };
        let (content, cut) = capped(content, RESULT_CAP);
        let mut extra = Map::new();
        if is_error {
            extra.insert("is_error".into(), true.into());
        }
        if cut > 0 {
            extra.insert("truncated_bytes".into(), cut.into());
        }
        let results = &mut step.observation.get_or_insert_with(|| Observation { results: Vec::new() }).results;
        results.push(ObservationResult {
            source_call_id: Some(id.to_string()),
            content: Some(content),
            extra: (!extra.is_empty()).then_some(extra),
        });
    }

    /// Only the end of the whole run gets an exit code, not each request of a stream.
    pub(super) fn finish(&mut self, code: i32, error: Option<String>) {
        if self.steps.is_empty() {
            // Harbor requires at least one step. Do not invent a request or model output on a startup error.
            self.push(Source::System, "The run ended before the first request.".into());
        }
        self.end = Some(End { code, error });
        self.write();
    }

    /// The trajectory as it stands. Once the run has ended, every call left without a result gets one that says
    /// so (`no_result`). Spend that came after the last agent step (a call that answered nothing) is counted in that step.
    pub(super) fn snapshot(&self) -> Trajectory {
        let mut steps = self.steps.clone();
        let mut spent = self.spent.clone();
        let mut leftover = self.pending;
        if !leftover.is_empty() {
            if let Some(i) = steps.iter().rposition(|s| s.source == Source::Agent) {
                spent[i].usage += leftover.usage;
                spent[i].cost += leftover.cost;
                spent[i].calls += leftover.calls;
                leftover = Spent::default();
            }
        }
        for (step, s) in steps.iter_mut().zip(&spent) {
            if step.source == Source::Agent && !s.is_empty() {
                step.metrics = Some(metrics(s));
            }
        }
        if let Some(end) = &self.end {
            for step in steps.iter_mut() {
                let Some(calls) = &step.tool_calls else { continue };
                let results = &mut step.observation.get_or_insert_with(|| Observation { results: Vec::new() }).results;
                for c in calls {
                    if !results.iter().any(|r| r.source_call_id.as_deref() == Some(c.tool_call_id.as_str())) {
                        results.push(ObservationResult {
                            source_call_id: Some(c.tool_call_id.clone()),
                            ..no_result(end)
                        });
                    }
                }
            }
        }
        let measured: Vec<&Metrics> = steps.iter().filter_map(|s| s.metrics.as_ref()).collect();
        let sum = |f: fn(&Metrics) -> Option<u64>| measured.iter().filter_map(|m| f(m)).sum::<u64>();
        let reasoning: u64 = measured
            .iter()
            .filter_map(|m| m.extra.as_ref().and_then(|e| e.get("reasoning_tokens")).and_then(Value::as_u64))
            .sum();
        let mut extra = Map::new();
        if let Some(end) = &self.end {
            extra.insert("subtype".into(), end_words(end.code).0.into());
            extra.insert("stop_reason".into(), end_words(end.code).1.into());
            extra.insert("exit_code".into(), end.code.into());
            if let Some(e) = &end.error {
                extra.insert("error".into(), e.clone().into());
            }
        }
        if reasoning > 0 {
            extra.insert("total_reasoning_tokens".into(), reasoning.into());
        }
        let rest = metrics(&leftover);
        let final_metrics = FinalMetrics {
            total_prompt_tokens: Some(sum(|m| m.prompt_tokens) + rest.prompt_tokens.unwrap_or(0)),
            total_completion_tokens: Some(sum(|m| m.completion_tokens) + rest.completion_tokens.unwrap_or(0)),
            total_cached_tokens: Some(sum(|m| m.cached_tokens) + rest.cached_tokens.unwrap_or(0)),
            total_cost_usd: Some(measured.iter().filter_map(|m| m.cost_usd).sum::<f64>() + leftover.cost),
            total_steps: Some(steps.len()),
            extra: (!extra.is_empty()).then_some(extra),
        };
        Trajectory {
            schema_version: SCHEMA_VERSION.to_string(),
            session_id: (!self.session_id.is_empty()).then(|| self.session_id.clone()),
            agent: Agent {
                name: "nexo".to_string(),
                version: env!("CARGO_PKG_VERSION").to_string(),
                model_name: (!self.model.is_empty()).then(|| self.model.clone()),
                extra: Some(obj([("commit", env!("NEXO_COMMIT").into())])),
            },
            steps,
            final_metrics: Some(final_metrics),
            extra: None,
        }
    }

    /// Writes the snapshot whole: to a file beside the target, then renamed over it, so a reader never sees half.
    fn write(&self) {
        if let Err(e) = self.try_write() {
            eprintln!("nexo: --trajectory {}: {e}", self.path.display());
        }
    }

    fn try_write(&self) -> std::io::Result<()> {
        let dir = self.path.parent().filter(|d| !d.as_os_str().is_empty()).unwrap_or(Path::new("."));
        std::fs::create_dir_all(dir)?;
        let mut file = tempfile::NamedTempFile::new_in(dir)?;
        {
            let mut out = std::io::BufWriter::new(&mut file);
            serde_json::to_writer_pretty(&mut out, &self.snapshot()).map_err(std::io::Error::other)?;
            out.flush()?;
        }
        file.persist(&self.path)?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use nexo_core::{Message, Part, Role, ToolOutput, Usage};

    fn usage(input: u64, output: u64, cache_read: u64, reasoning: u64) -> Usage {
        Usage { input, output, cache_read, reasoning, ..Usage::default() }
    }

    fn spend(rec: &mut AtifRecorder, turn: Usage, running_cost: f64) {
        rec.on_event(&AgentEvent::Usage { turn, call: turn, session: turn, cost_usd: running_cost });
    }

    fn reply(rec: &mut AtifRecorder, text: &str, calls: &[(&str, &str)]) {
        let mut content = vec![Part::text(text)];
        for (id, name) in calls {
            content.push(Part::tool_call(*id, *name, serde_json::json!({"path": "hello.txt"})));
        }
        rec.on_event(&AgentEvent::AssistantDone { message: Message::new(Role::Assistant, content) });
    }

    fn done(rec: &mut AtifRecorder, id: &str, out: &str) {
        rec.on_event(&AgentEvent::ToolDone { id: id.into(), output: ToolOutput::ok(out), elapsed_ms: 1 });
    }

    /// A recorder that writes into a throwaway folder, with a resumed session's replay before the run.
    fn recorder(dir: &Path) -> AtifRecorder {
        let mut rec = AtifRecorder::new(dir.join("logs").join("trajectory.json"));
        rec.on_event(&AgentEvent::Ready {
            session_id: "s1".into(),
            provider: "p".into(),
            model: "m1".into(),
            cwd: dir.to_path_buf(),
            permission_mode: nexo_core::PermissionMode::Ask,
        });
        // the replay of a resumed session: its calls and its spend are history, not this run's
        rec.on_event(&AgentEvent::ToolDone { id: "old".into(), output: ToolOutput::ok("old"), elapsed_ms: 0 });
        spend(&mut rec, Usage::default(), 0.5);
        rec.user("create hello.txt containing ok");
        rec.on_event(&AgentEvent::TurnStart { turn: 1 });
        rec
    }

    fn read(dir: &Path) -> Trajectory {
        let body = std::fs::read_to_string(dir.join("logs").join("trajectory.json")).expect("the file is written");
        serde_json::from_str(&body).expect("the file is a trajectory with no unknown keys")
    }

    #[test]
    fn steps_count_from_one_and_each_call_s_result_is_in_the_step_that_made_it() {
        let dir = tempfile::tempdir().unwrap();
        let mut rec = recorder(dir.path());
        spend(&mut rec, usage(100, 20, 900, 5), 0.51);
        reply(&mut rec, "writing it", &[("c1", "write"), ("c2", "read")]);
        done(&mut rec, "c1", "wrote hello.txt");
        done(&mut rec, "c2", "ok");
        spend(&mut rec, usage(50, 10, 1000, 0), 0.535);
        reply(&mut rec, "done", &[]);
        rec.finish(0, None);
        let t = read(dir.path());
        assert_eq!(t.schema_version, SCHEMA_VERSION);
        assert_eq!(t.steps.iter().map(|s| s.step_id).collect::<Vec<_>>(), vec![1, 2, 3]);
        assert_eq!(t.steps[0].source, Source::User);
        let calls = t.steps[1].tool_calls.as_ref().unwrap();
        let results = &t.steps[1].observation.as_ref().unwrap().results;
        assert_eq!(calls.len(), 2);
        assert_eq!(calls[0].arguments["path"], "hello.txt");
        for c in calls {
            assert!(results.iter().any(|r| r.source_call_id.as_deref() == Some(c.tool_call_id.as_str())));
        }
        assert_eq!(results[0].content.as_deref(), Some("wrote hello.txt"));
        assert!(results.iter().all(|r| r.source_call_id.as_deref() != Some("old")), "a replayed result was recorded");
        assert!(t.steps[2].observation.is_none());
        let fm = t.final_metrics.unwrap();
        assert_eq!(fm.total_steps, Some(3));
        assert_eq!(fm.extra.unwrap()["subtype"], "success");
    }

    #[test]
    fn metrics_are_only_on_agent_steps_and_prompt_counts_the_cached_tokens() {
        let dir = tempfile::tempdir().unwrap();
        let mut rec = recorder(dir.path());
        spend(&mut rec, Usage { cache_write: 40, ..usage(100, 20, 900, 5) }, 0.51);
        reply(&mut rec, "hi", &[]);
        rec.on_event(&AgentEvent::Compacted { before_tokens: 9000, after_tokens: 1000 });
        rec.finish(0, None);
        let t = read(dir.path());
        for s in &t.steps {
            assert_eq!(s.metrics.is_some(), s.source == Source::Agent, "step {}", s.step_id);
            assert_eq!(s.model_name.is_some(), s.source == Source::Agent, "step {}", s.step_id);
        }
        let m = t.steps[1].metrics.as_ref().unwrap();
        assert_eq!(m.prompt_tokens, Some(1040));
        assert_eq!(m.cached_tokens, Some(900));
        assert!(m.prompt_tokens >= m.cached_tokens);
        assert_eq!(m.completion_tokens, Some(20));
        assert_eq!(m.extra.as_ref().unwrap()["reasoning_tokens"], 5);
        let compaction = &t.steps[2];
        assert_eq!(compaction.source, Source::System);
        assert_eq!(compaction.extra.as_ref().unwrap()["context_management"]["type"], "compaction");
    }

    #[test]
    fn each_step_costs_the_difference_of_the_running_totals_and_the_totals_add_them_up() {
        let dir = tempfile::tempdir().unwrap();
        let mut rec = recorder(dir.path());
        // the session had spent 0.5 before this run; Usage carries the running total
        spend(&mut rec, usage(10, 1, 0, 0), 0.6);
        reply(&mut rec, "a", &[("c1", "bash")]);
        done(&mut rec, "c1", "out");
        spend(&mut rec, usage(10, 1, 0, 0), 0.65);
        spend(&mut rec, usage(10, 1, 0, 0), 0.75);
        reply(&mut rec, "b", &[]);
        rec.finish(0, None);
        let t = read(dir.path());
        let cost = |i: usize| t.steps[i].metrics.as_ref().unwrap().cost_usd.unwrap();
        assert!((cost(1) - 0.1).abs() < 1e-9, "{}", cost(1));
        assert!((cost(2) - 0.15).abs() < 1e-9, "{}", cost(2));
        assert_eq!(t.steps[2].metrics.as_ref().unwrap().extra.as_ref().unwrap()["model_calls"], 2);
        let fm = t.final_metrics.unwrap();
        assert!((fm.total_cost_usd.unwrap() - 0.25).abs() < 1e-9);
        assert_eq!(fm.total_prompt_tokens, Some(30));
        assert_eq!(fm.total_completion_tokens, Some(3));
    }

    #[test]
    fn a_run_stopped_at_a_limit_or_interrupted_still_writes_a_result_for_every_call() {
        for (code, subtype, why) in [
            (EXIT_MAX_TURNS, "error_max_turns", "turn limit"),
            (EXIT_BUDGET, "error_max_budget", "spend limit"),
            (EXIT_INTERRUPTED, "interrupted", "interrupted"),
            (EXIT_FAILED, "error", "the run ended"),
        ] {
            let dir = tempfile::tempdir().unwrap();
            let mut rec = recorder(dir.path());
            spend(&mut rec, usage(10, 1, 0, 0), 0.6);
            reply(&mut rec, "", &[("c1", "write"), ("c2", "bash")]);
            done(&mut rec, "c1", "wrote");
            // written after the step, before the end: a killed run leaves a valid prefix
            assert_eq!(read(dir.path()).steps.len(), 2);
            rec.finish(code, None);
            let t = read(dir.path());
            let results = &t.steps[1].observation.as_ref().unwrap().results;
            assert_eq!(results.len(), 2);
            let left = results[1].content.as_deref().unwrap();
            assert!(left.contains(why), "{left}");
            // only a limit stops the run before the call: an interruption can come while it runs
            let limit = matches!(code, EXIT_MAX_TURNS | EXIT_BUDGET);
            assert_eq!(left.starts_with("not run: "), limit, "{left}");
            assert_eq!(left.contains("may have run"), !limit, "{left}");
            assert_eq!(results[1].extra.as_ref().is_some_and(|e| e.contains_key("not_run")), limit);
            let extra = t.final_metrics.unwrap().extra.unwrap();
            assert_eq!(extra["subtype"], subtype);
            assert_eq!(extra["exit_code"], code);
        }
    }

    #[test]
    fn a_long_result_is_cut_on_a_character_and_says_how_much_was_left_out() {
        let dir = tempfile::tempdir().unwrap();
        let mut rec = recorder(dir.path());
        reply(&mut rec, "", &[("c1", "read")]);
        let long = "é".repeat(RESULT_CAP);
        done(&mut rec, "c1", &long);
        rec.finish(0, None);
        let t = read(dir.path());
        let r = &t.steps[1].observation.as_ref().unwrap().results[0];
        let kept = r.content.as_deref().unwrap().len();
        assert!(kept <= RESULT_CAP);
        assert_eq!(r.extra.as_ref().unwrap()["truncated_bytes"], (long.len() - kept) as u64);
    }

    #[test]
    fn long_runs_checkpoint_less_often_but_finish_with_every_step() {
        let dir = tempfile::tempdir().unwrap();
        let mut rec = recorder(dir.path());
        let mut checkpoints = 0;
        for i in 1..=256 {
            let before = rec.next_checkpoint;
            if i == 128 {
                rec.on_event(&AgentEvent::ModelChanged { provider: "p".into(), model: "m2".into() });
            }
            reply(&mut rec, "answer", &[]);
            if before != rec.next_checkpoint {
                checkpoints += 1;
                let prefix = read(dir.path());
                assert_eq!(prefix.steps.len(), i + 1);
                assert!(prefix.final_metrics.unwrap().extra.is_none());
            }
        }
        assert!((8..32).contains(&checkpoints), "{checkpoints} checkpoints");
        rec.finish(0, None);
        let t = read(dir.path());
        assert_eq!(t.steps.len(), 257);
        assert_eq!(t.steps[127].model_name.as_deref(), Some("m1"));
        assert_eq!(t.steps[128].model_name.as_deref(), Some("m2"));
        assert_eq!(t.final_metrics.unwrap().extra.unwrap()["exit_code"], 0);
    }

    #[test]
    fn arguments_are_always_a_json_object() {
        assert!(arguments(&Value::Null).is_empty());
        assert_eq!(arguments(&serde_json::json!("x"))["input"], "x");
        assert_eq!(arguments(&serde_json::json!({"a": 1}))["a"], 1);
    }
}
