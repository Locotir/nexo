//! Questions to the person: `ask_user` (pick an option or write an answer)
//! and `exit_plan` (approve the plan made in plan mode). The question goes out
//! as an event, the answer comes back as a command, like a permission ask.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use nexo_core::agent::{AgentEvent, EventTx};
use nexo_core::{Compact, PermissionMode, Question, QuestionOption, Tool, ToolContext, ToolKind, ToolOutput, ToolSpec};
use serde_json::{json, Value};
use tokio::sync::oneshot;

/// Options a question offers at most (the person can always write their own).
pub const MAX_OPTIONS: usize = 6;

pub const APPROVE_AUTO: &str = "Yes, and accept edits";
pub const APPROVE_ASK: &str = "Yes, approve each edit";
pub const KEEP_PLANNING: &str = "No, keep planning";

pub struct ChannelAsker {
    events: EventTx,
    pending: Mutex<HashMap<String, Pending>>,
    timeout_secs: u64,
}

struct Pending {
    answer: oneshot::Sender<Option<String>>,
    interaction: Option<oneshot::Sender<()>>,
}

impl ChannelAsker {
    pub fn new(events: EventTx) -> Arc<ChannelAsker> {
        Self::with_timeout(events, 300)
    }

    pub fn with_timeout(events: EventTx, timeout_secs: u64) -> Arc<ChannelAsker> {
        Arc::new(ChannelAsker { events, pending: Mutex::new(HashMap::new()), timeout_secs })
    }

    /// Puts a question and waits; approval questions never time out.
    pub async fn ask(&self, q: Question) -> Option<String> {
        self.ask_inner(q, false).await.0
    }

    async fn ask_inner(&self, mut q: Question, timed: bool) -> (Option<String>, bool) {
        let id = q.id.clone();
        let (tx, mut rx) = oneshot::channel();
        let (interact_tx, interact_rx) = oneshot::channel();
        let duration = std::time::Duration::from_secs(self.timeout_secs);
        let timed = timed && self.timeout_secs > 0;
        if timed {
            let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap_or_default();
            q.auto_at_ms = Some(now.saturating_add(duration).as_millis().min(u64::MAX as u128) as u64);
        }
        self.pending
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(id.clone(), Pending { answer: tx, interaction: timed.then_some(interact_tx) });
        if self.events.send(AgentEvent::Question { question: q }).is_err() {
            self.pending.lock().unwrap_or_else(|e| e.into_inner()).remove(&id);
            return (None, false);
        }
        if timed {
            tokio::select! {
                biased;
                answer = &mut rx => return (answer.unwrap_or(None), false),
                _ = interact_rx => {},
                _ = tokio::time::sleep(duration) => {
                    let mut pending = self.pending.lock().unwrap_or_else(|e| e.into_inner());
                    if pending.get(&id).is_some_and(|p| p.interaction.is_some()) {
                        pending.remove(&id);
                        let _ = self.events.send(AgentEvent::QuestionResolved { id, answer: None });
                        return (None, true);
                    }
                }
            }
        }
        (rx.await.unwrap_or(None), false)
    }

    /// Interaction permanently cancels the deadline, without answering.
    pub fn interact(&self, id: &str) {
        let mut pending = self.pending.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(tx) = pending.get_mut(id).and_then(|p| p.interaction.take()) {
            let _ = tx.send(());
        }
    }

    /// Answers the question with this id; false when none waits for it.
    pub fn resolve(&self, id: &str, answer: Option<String>) -> bool {
        let tx = self.pending.lock().unwrap_or_else(|e| e.into_inner()).remove(id);
        let Some(tx) = tx else { return false };
        let _ = self.events.send(AgentEvent::QuestionResolved { id: id.to_string(), answer: answer.clone() });
        tx.answer.send(answer).is_ok()
    }

    /// Drops every question still waiting (on interrupt and shutdown).
    pub fn drop_all(&self) {
        let all: Vec<_> = self.pending.lock().unwrap_or_else(|e| e.into_inner()).drain().collect();
        for (id, tx) in all {
            let _ = self.events.send(AgentEvent::QuestionResolved { id, answer: None });
            let _ = tx.answer.send(None);
        }
    }

    pub fn waiting(&self) -> usize {
        self.pending.lock().unwrap_or_else(|e| e.into_inner()).len()
    }
}

/// The options of a call: strings or `{label, description}`; an error names what is wrong.
fn parse_options(v: Option<&Value>) -> Result<Vec<QuestionOption>, String> {
    let Some(v) = v else { return Ok(Vec::new()) };
    let arr = v.as_array().ok_or("`options` must be a list of {label, description}")?;
    if arr.len() > MAX_OPTIONS {
        return Err(format!(
            "at most {MAX_OPTIONS} options (got {}); the person can always write their own",
            arr.len()
        ));
    }
    let mut out: Vec<QuestionOption> = Vec::with_capacity(arr.len());
    for (i, o) in arr.iter().enumerate() {
        let (label, description) = match o {
            Value::String(s) => (s.trim().to_string(), String::new()),
            Value::Object(m) => (
                m.get("label").and_then(Value::as_str).map(str::trim).unwrap_or_default().to_string(),
                m.get("description").and_then(Value::as_str).unwrap_or_default().trim().to_string(),
            ),
            _ => return Err(format!("option {} is neither text nor {{label, description}}", i + 1)),
        };
        if label.is_empty() {
            return Err(format!("option {} has no `label`", i + 1));
        }
        if out.iter().any(|x| x.label == label) {
            return Err(format!("option `{label}` is given twice"));
        }
        out.push(QuestionOption { label, description });
    }
    Ok(out)
}

/// `ask_user`: the model asks the person to choose.
pub struct AskUser {
    asker: Arc<ChannelAsker>,
}

impl AskUser {
    pub fn new(asker: Arc<ChannelAsker>) -> AskUser {
        AskUser { asker }
    }
}

#[async_trait]
impl Tool for AskUser {
    fn name(&self) -> &str {
        "ask_user"
    }

    fn spec(&self) -> ToolSpec {
        ToolSpec {
            name: "ask_user".into(),
            description: "Ask the person a question with a few options to pick from (they can also write their own \
                answer). Use it when a choice is theirs to make: an approach, a name, which of several things to do. \
                Do not use it for what you can find out yourself."
                .into(),
            parameters: json!({
                "type": "object",
                "properties": {
                    "question": {"type": "string", "description": "The question, one sentence."},
                    "header": {"type": "string", "description": "A word or two for the title, like `Approach`."},
                    "options": {
                        "type": "array",
                        "description": format!("2 to {MAX_OPTIONS} choices; the first is the one you recommend."),
                        "items": {
                            "type": "object",
                            "properties": {
                                "label": {"type": "string", "description": "A few words."},
                                "description": {"type": "string", "description": "What picking it means."}
                            },
                            "required": ["label"]
                        }
                    },
                    "multi": {"type": "boolean", "description": "Several options may be picked."}
                },
                "required": ["question", "options"]
            }),
        }
    }

    fn compact(&self) -> Option<Compact<'_>> {
        Some(Compact {
            description: "Ask the person to pick from options. Only for a choice that is theirs.",
            params: &[("options", "2 to 6, your pick first"), ("multi", "Several may be picked")],
        })
    }

    fn kind(&self) -> ToolKind {
        ToolKind::Other
    }

    fn summary(&self, args: &Value) -> String {
        let q = args.get("question").and_then(Value::as_str).unwrap_or("a question");
        format!("ask: {q}")
    }

    async fn run(&self, args: Value, ctx: &ToolContext) -> ToolOutput {
        let question = args.get("question").and_then(Value::as_str).map(str::trim).unwrap_or_default();
        if question.is_empty() {
            return ToolOutput::error("`question` is required");
        }
        let options = match parse_options(args.get("options")) {
            Ok(o) => o,
            Err(e) => return ToolOutput::error(e),
        };
        let header = args.get("header").and_then(Value::as_str).map(str::trim).filter(|h| !h.is_empty());
        let q = Question {
            id: ctx.call_id.clone(),
            header: header.unwrap_or("Question").to_string(),
            question: question.to_string(),
            options,
            multi: args.get("multi").and_then(Value::as_bool).unwrap_or(false),
            auto_at_ms: None,
            plan: None,
        };
        let first = q.options.first().map(|o| o.label.clone());
        let (answer, timed_out) = self.asker.ask_inner(q, true).await;
        if timed_out {
            let seconds = self.asker.timeout_secs;
            return match first {
                Some(label) => ToolOutput::ok(format!("No answer after {seconds} seconds; went with the first option: {label:?}. The person can still change course later.")),
                None => ToolOutput::ok(format!("No answer after {seconds} seconds. Decide yourself and go on; the person can still change course later.")),
            };
        }
        match answer {
            Some(a) => ToolOutput::ok(format!("The person answered: {a}")),
            None => ToolOutput::ok(
                "The person closed the question without answering. Do not ask it again; go on with your best \
                 judgement or end your turn.",
            ),
        }
    }
}

/// What plan mode knows: the mode now, the one before plan mode, and the
/// switch the approval asks for (the loop applies it after the call).
#[derive(Debug, Clone, Copy, Default)]
pub struct PlanState {
    pub mode: PermissionMode,
    pub before: PermissionMode,
    pub switch: Option<PermissionMode>,
}

pub type PlanCell = Arc<Mutex<PlanState>>;

impl PlanState {
    /// Records a change of mode (keeps the one to go back to after the plan).
    pub fn set(&mut self, mode: PermissionMode) {
        if mode == PermissionMode::Plan && self.mode != PermissionMode::Plan {
            self.before = self.mode;
        }
        self.mode = mode;
    }
}

/// `exit_plan`: the model shows its plan; the person approves it (plan mode
/// ends) or sends it back.
pub struct ExitPlan {
    /// None when there is no interface to request approval.
    asker: Option<Arc<ChannelAsker>>,
    plan: PlanCell,
}

impl ExitPlan {
    pub fn new(asker: Option<Arc<ChannelAsker>>, plan: PlanCell) -> ExitPlan {
        ExitPlan { asker, plan }
    }
}

#[async_trait]
impl Tool for ExitPlan {
    fn name(&self) -> &str {
        "exit_plan"
    }

    fn spec(&self) -> ToolSpec {
        ToolSpec {
            name: "exit_plan".into(),
            description: "In plan mode, when the plan is ready: show it to the person for approval. On approval plan \
                mode ends and you carry the plan out; otherwise you get their feedback. Only in plan mode."
                .into(),
            parameters: json!({
                "type": "object",
                "properties": {
                    "plan": {
                        "type": "string",
                        "description": "The plan in markdown: the steps, the files each touches, how it will be checked."
                    }
                },
                "required": ["plan"]
            }),
        }
    }

    fn kind(&self) -> ToolKind {
        ToolKind::Other
    }

    fn summary(&self, _args: &Value) -> String {
        "plan ready for approval".into()
    }

    async fn run(&self, args: Value, ctx: &ToolContext) -> ToolOutput {
        let plan = args.get("plan").and_then(Value::as_str).map(str::trim).unwrap_or_default();
        if plan.is_empty() {
            return ToolOutput::error("`plan` is required: the plan in markdown");
        }
        let before = {
            let st = self.plan.lock().unwrap_or_else(|e| e.into_inner());
            if st.mode != PermissionMode::Plan {
                return ToolOutput::error("not in plan mode: carry on with the work");
            }
            st.before
        };
        let switch = |mode: PermissionMode| {
            self.plan.lock().unwrap_or_else(|e| e.into_inner()).switch = Some(mode);
        };
        // Yolo keeps its meaning, but the plan-mode gate stays in force until
        // the model has actually presented a non-empty plan through this tool.
        if before == PermissionMode::Auto {
            switch(PermissionMode::Auto);
            return ToolOutput::ok("Yolo mode: plan accepted without asking. Carry it out now.");
        }
        let Some(asker) = &self.asker else {
            return ToolOutput::error("Cannot request plan approval without an interface; stay in plan mode.");
        };
        let q = Question {
            id: ctx.call_id.clone(),
            header: "Plan".into(),
            question: "Go ahead with this plan?".into(),
            options: vec![
                QuestionOption {
                    label: APPROVE_AUTO.into(),
                    description: "plan mode ends; file edits go through".into(),
                },
                QuestionOption {
                    label: APPROVE_ASK.into(),
                    description: "plan mode ends; you are asked before each edit".into(),
                },
                QuestionOption { label: KEEP_PLANNING.into(), description: "stay in plan mode".into() },
            ],
            multi: false,
            auto_at_ms: None,
            plan: Some(plan.to_string()),
        };
        match asker.ask(q).await.as_deref() {
            Some(APPROVE_AUTO) => {
                switch(PermissionMode::AcceptEdits);
                ToolOutput::ok(
                    "The person approved the plan; edits go through without asking (accept-edits mode). Carry it out \
                     now, step by step, keeping the todo list.",
                )
            }
            Some(APPROVE_ASK) => {
                switch(PermissionMode::Ask);
                ToolOutput::ok(
                    "The person approved the plan; they approve each edit (ask mode). Carry it out now, step by \
                     step, keeping the todo list.",
                )
            }
            Some(KEEP_PLANNING) => ToolOutput::ok(
                "The person wants to keep planning. Ask what to change (ask_user) or refine the plan, then call \
                 exit_plan again.",
            ),
            Some(feedback) => ToolOutput::ok(format!(
                "The person did not approve the plan yet. Their feedback: {feedback}\nRevise the plan and call \
                 exit_plan again."
            )),
            None => {
                ToolOutput::ok("The person closed the plan without answering. Stay in plan mode and end your turn.")
            }
        }
    }
}

/// What the model is told while plan mode is on.
pub const PLAN_DIRECTIVE: &str = "Plan mode is on. Explore and think; change nothing: only reads, searches and page \
fetches run (writes and commands are refused). Find out what the work needs, ask the person about choices that are \
theirs (ask_user), then call exit_plan with the plan in markdown: the steps, the files each one touches, how the \
result will be checked. Do not start the work before the plan is approved.";

/// Said once in the system prompt of a run nobody watches (outside plan mode, whose own directive says it).
pub const HEADLESS_DIRECTIVE: &str = "Nobody can answer questions in this run: where a choice is open, take the most \
reasonable one, finish the work and say what you chose.";

/// Plan mode in a run nobody watches: nobody can answer questions, so the model decides.
pub const PLAN_DIRECTIVE_HEADLESS: &str = "Plan mode is on. Explore and think; change nothing: only reads, searches \
and page fetches run (writes and commands are refused). Nobody can answer questions in this run: where a choice is \
open, take the most reasonable one and say so in the plan. Then call exit_plan with the plan in markdown: the steps, \
the files each one touches, how the result will be checked. Do not start the work before the plan is approved.";

#[cfg(test)]
mod tests {
    use super::*;
    use nexo_core::agent::channels;

    fn ctx(id: &str) -> ToolContext {
        let mut c = ToolContext::new(std::env::temp_dir());
        c.call_id = id.into();
        c
    }

    #[test]
    fn options_are_text_or_label_and_description() {
        let o = parse_options(Some(&json!(["a", {"label": "b", "description": "the b"}]))).unwrap();
        assert_eq!(o[0], QuestionOption { label: "a".into(), description: String::new() });
        assert_eq!(o[1].description, "the b");
        assert!(parse_options(Some(&json!([{"description": "x"}]))).unwrap_err().contains("label"));
        assert!(parse_options(Some(&json!(["a", "a"]))).unwrap_err().contains("twice"));
        assert!(parse_options(Some(&json!(["1", "2", "3", "4", "5", "6", "7"]))).unwrap_err().contains("at most"));
        assert!(parse_options(Some(&json!("a"))).is_err());
    }

    #[test]
    fn plan_mode_remembers_the_mode_to_go_back_to() {
        let mut p = PlanState { mode: PermissionMode::Auto, ..Default::default() };
        p.set(PermissionMode::Plan);
        assert_eq!((p.mode, p.before), (PermissionMode::Plan, PermissionMode::Auto));
        p.set(PermissionMode::Plan);
        assert_eq!(p.before, PermissionMode::Auto, "entering twice keeps the first");
    }

    #[tokio::test]
    async fn the_answer_comes_back_and_the_question_is_closed() {
        let (handle, ends) = channels();
        let tx = ends.events;
        let mut rx = handle.events;
        let asker = ChannelAsker::new(tx);
        let tool = AskUser::new(asker.clone());
        let a = asker.clone();
        let answer = tokio::spawn(async move {
            let Some(AgentEvent::Question { question }) = rx.recv().await else { panic!("no question") };
            assert_eq!(question.options.len(), 2);
            assert!(a.resolve(&question.id, Some("tabs".into())));
            rx.recv().await
        });
        let args = json!({"question": "Tabs or spaces?", "options": ["tabs", "spaces"]});
        let out = tool.run(args, &ctx("q1")).await;
        assert_eq!(out.content, "The person answered: tabs");
        let closed = answer.await.unwrap();
        assert!(matches!(closed, Some(AgentEvent::QuestionResolved { id, answer: Some(_) }) if id == "q1"));
        assert_eq!(asker.waiting(), 0);
    }

    #[tokio::test(start_paused = true)]
    async fn untouched_question_times_out_with_first_or_no_option() {
        for (options, expected) in
            [(json!(["first", "second"]), "first option: \"first\""), (json!([]), "Decide yourself")]
        {
            let (mut handle, ends) = channels();
            let asker = ChannelAsker::with_timeout(ends.events, 300);
            let task = tokio::spawn(async move {
                AskUser::new(asker).run(json!({"question": "Choose?", "options": options}), &ctx("q")).await
            });
            let Some(AgentEvent::Question { question }) = handle.events.recv().await else { panic!("no question") };
            assert!(question.auto_at_ms.is_some());
            tokio::time::advance(std::time::Duration::from_secs(300)).await;
            let out = task.await.unwrap();
            assert!(out.content.contains(expected), "{}", out.content);
            assert!(matches!(handle.events.recv().await, Some(AgentEvent::QuestionResolved { .. })));
        }
    }

    #[tokio::test(start_paused = true)]
    async fn interaction_or_zero_timeout_waits_for_answer() {
        for timeout in [0, 5] {
            let (mut handle, ends) = channels();
            let asker = ChannelAsker::with_timeout(ends.events, timeout);
            let a = asker.clone();
            let task = tokio::spawn(async move {
                AskUser::new(a).run(json!({"question": "Choose?", "options": ["first"]}), &ctx("q")).await
            });
            let Some(AgentEvent::Question { question }) = handle.events.recv().await else { panic!("no question") };
            assert_eq!(question.auto_at_ms.is_some(), timeout != 0);
            asker.interact("q");
            tokio::time::advance(std::time::Duration::from_secs(600)).await;
            tokio::task::yield_now().await;
            assert!(!task.is_finished());
            assert!(asker.resolve("q", Some("own".into())));
            assert_eq!(task.await.unwrap().content, "The person answered: own");
        }
    }

    #[tokio::test(start_paused = true)]
    async fn approval_questions_do_not_time_out() {
        let (mut handle, ends) = channels();
        let asker = ChannelAsker::with_timeout(ends.events, 1);
        let cell: PlanCell = Arc::default();
        cell.lock().unwrap().set(PermissionMode::Plan);
        let a = asker.clone();
        let task =
            tokio::spawn(async move { ExitPlan::new(Some(a), cell).run(json!({"plan": "1. work"}), &ctx("p")).await });
        let Some(AgentEvent::Question { question }) = handle.events.recv().await else { panic!("no question") };
        assert_eq!(question.auto_at_ms, None);
        tokio::time::advance(std::time::Duration::from_secs(600)).await;
        tokio::task::yield_now().await;
        assert!(!task.is_finished());
        assert!(asker.resolve("p", Some(KEEP_PLANNING.into())));
        assert!(task.await.unwrap().content.contains("keep planning"));
    }

    #[tokio::test(start_paused = true)]
    async fn permission_prompts_never_time_out() {
        use nexo_core::permission::{PermissionDecision, PermissionGate, PermissionRequest};
        let (mut handle, ends) = channels();
        let gate = crate::gate::ChannelGate::new(ends.events);
        let g = gate.clone();
        let task = tokio::spawn(async move {
            g.ask(PermissionRequest {
                id: "p".into(),
                tool: "write".into(),
                kind: ToolKind::Write,
                summary: "write".into(),
                detail: nexo_core::tool::ToolDisplay::Plain,
                suggested_rules: vec![],
                agent: None,
            })
            .await
        });
        assert!(matches!(handle.events.recv().await, Some(AgentEvent::PermissionAsk { .. })));
        tokio::time::advance(std::time::Duration::from_secs(600)).await;
        tokio::task::yield_now().await;
        assert!(!task.is_finished());
        assert!(gate.resolve("p", PermissionDecision::Allow));
        assert_eq!(task.await.unwrap(), PermissionDecision::Allow);
    }

    #[tokio::test]
    async fn yolo_presents_a_nonempty_plan_without_question_and_returns_to_auto() {
        let (handle, ends) = channels();
        let tx = ends.events;
        let mut rx = handle.events;
        let cell: PlanCell = Arc::default();
        {
            let mut state = cell.lock().unwrap();
            state.set(PermissionMode::Auto);
            state.set(PermissionMode::Plan);
        }
        let tool = ExitPlan::new(Some(ChannelAsker::new(tx)), cell.clone());
        assert!(tool.run(json!({"plan": " "}), &ctx("p0")).await.is_error);
        assert_eq!(cell.lock().unwrap().switch, None);
        let out = tool.run(json!({"plan": "1. do it"}), &ctx("p1")).await;
        assert!(!out.is_error);
        assert_eq!(cell.lock().unwrap().switch, Some(PermissionMode::Auto));
        assert!(rx.try_recv().is_err());
    }

    #[tokio::test]
    async fn exit_plan_switches_mode_or_brings_back_the_feedback() {
        let (handle, ends) = channels();
        let tx = ends.events;
        let mut rx = handle.events;
        let asker = ChannelAsker::new(tx);
        let cell: PlanCell = Arc::default();
        let tool = ExitPlan::new(Some(asker.clone()), cell.clone());
        let args = json!({"plan": "1. do it"});
        assert!(tool.run(args.clone(), &ctx("p0")).await.is_error, "only in plan mode");
        cell.lock().unwrap().set(PermissionMode::Plan);
        for (answer, switch, says) in [
            (APPROVE_AUTO, Some(PermissionMode::AcceptEdits), "approved"),
            (APPROVE_ASK, Some(PermissionMode::Ask), "approved"),
            (KEEP_PLANNING, None, "keep planning"),
            ("smaller steps", None, "feedback: smaller steps"),
        ] {
            cell.lock().unwrap().switch = None;
            let a = asker.clone();
            let reply = tokio::spawn({
                let answer = answer.to_string();
                async move {
                    let ev = rx.recv().await;
                    let Some(AgentEvent::Question { question }) = ev else { panic!("no question") };
                    assert_eq!(question.plan.as_deref(), Some("1. do it"));
                    a.resolve(&question.id, Some(answer));
                    let _ = rx.recv().await;
                    rx
                }
            });
            let out = tool.run(args.clone(), &ctx("p1")).await;
            rx = reply.await.unwrap();
            assert!(out.content.contains(says), "{answer}: {}", out.content);
            assert_eq!(cell.lock().unwrap().switch, switch, "{answer}");
        }
        // Without an interface there is no approval and the plan stays in place.
        let headless = ExitPlan::new(None, cell.clone());
        cell.lock().unwrap().switch = None;
        let out = headless.run(args, &ctx("p2")).await;
        assert!(out.is_error, "{}", out.content);
        assert_eq!(cell.lock().unwrap().switch, None);
    }
}
