//! A sub-agent's lane: its own messages written beside the session that started it, the conversation that sent
//! it readable as it stood then and no further, and the lane read by the agent that started it, by name.

use super::*;
use std::sync::Mutex;

use nexo_core::config::ContextConfig;
use nexo_core::provider::EventStream;

use crate::session::lane::{self, LaneEnd, LaneHead};

/// A host with a session to lie beside (none: saved nowhere) and a conversation.
struct SessionHost {
    session: Option<PathBuf>,
    history: Mutex<Vec<Message>>,
    recall: bool,
}

impl SessionHost {
    fn new(session: Option<PathBuf>) -> Arc<SessionHost> {
        Self::offered(session, true)
    }

    /// `recall`: whether the agent it stands for is offered `recall`.
    fn offered(session: Option<PathBuf>, recall: bool) -> Arc<SessionHost> {
        let history = vec![Message::user("Fix the parser in src/parse.rs."), Message::assistant("A sub-agent looks.")];
        Arc::new(SessionHost { session, history: Mutex::new(history), recall })
    }
}

#[async_trait]
impl Host for SessionHost {
    async fn permit(
        &self,
        _: &str,
        _: &str,
        _: &dyn Tool,
        _: &Value,
        _: &CancellationToken,
        _: Option<crate::hooks::Decision>,
    ) -> Result<Why, (String, Why)> {
        Ok(Why::RULE)
    }
    async fn spent(&self, _: &str, _: Usage, _: Option<Pricing>, _: bool) -> f64 {
        0.0
    }
    async fn origin(&self) -> Option<Origin> {
        let session = self.session.clone().map(|p| ("s1".to_string(), p));
        Some(Origin { session, history: Arc::new(self.history.lock().unwrap().clone()), recall: self.recall })
    }
}

/// Asks for each name of `recalls` in turn, then says `done`; a lead (it is offered `task`) first starts a worker,
/// which asks for the names of `worker`. The conversation of `grows` gets a message once the first request is in.
#[derive(Default)]
struct Script {
    recalls: Vec<&'static str>,
    worker: Vec<&'static str>,
    grows: Option<Arc<SessionHost>>,
    seen: Mutex<Vec<ModelRequest>>,
    /// The requests so far of the lead, and of the sub-agent that is none.
    asked: Mutex<[usize; 2]>,
}

impl Script {
    /// The requests so far.
    fn seen(&self) -> Vec<ModelRequest> {
        self.seen.lock().unwrap().clone()
    }
}

#[async_trait]
impl ModelClient for Script {
    async fn stream(&self, _: &ProviderConfig, req: &ModelRequest, _: u32) -> Result<EventStream, ProviderError> {
        let lead = req.tools.iter().any(|t| t.name == "task");
        let n = {
            let mut asked = self.asked.lock().unwrap();
            asked[usize::from(!lead)] += 1;
            asked[usize::from(!lead)] - 1
        };
        {
            let mut seen = self.seen.lock().unwrap();
            if let (true, Some(h)) = (seen.is_empty(), &self.grows) {
                h.history.lock().unwrap().push(Message::user("said after the sub-agent started"));
            }
            seen.push(req.clone());
        }
        let call = |name: &str, args: Value| {
            vec![
                StreamEvent::ToolCallStart { id: "c".into(), name: name.into() },
                StreamEvent::ToolCallEnd { id: "c".into(), name: name.into(), args },
                StreamEvent::Finish(FinishReason::ToolUse),
                StreamEvent::Done,
            ]
        };
        let names = if lead || self.worker.is_empty() { &self.recalls } else { &self.worker };
        let events = match (lead, n) {
            (true, 0) => call("task", json!({"prompt": "Look at the lexer.", "agent": "explore"})),
            (true, n) if n <= names.len() => call("recall", json!({ "message": names[n - 1] })),
            (false, n) if n < names.len() => call("recall", json!({ "message": names[n] })),
            _ => {
                vec![StreamEvent::TextDelta("done".into()), StreamEvent::Finish(FinishReason::Stop), StreamEvent::Done]
            }
        };
        Ok(Box::pin(futures::stream::iter(events)))
    }
}

/// The output a message carries (the curator may put a note of its own after it in what it sends).
fn output(m: &Message) -> Option<String> {
    match m.content.first() {
        Some(Part::ToolResult { content, .. }) => Some(nexo_core::message::result_text(content)),
        _ => None,
    }
}

/// What the call of each request was answered with, as the request after it carries it.
fn answers(seen: &[ModelRequest]) -> Vec<String> {
    seen.iter().skip(1).filter_map(|r| r.messages.last().and_then(output)).collect()
}

async fn run(client: Arc<Script>, host: Option<Arc<SessionHost>>, policy: &str, args: Value) -> ToolOutput {
    let cfg = ProviderConfig { default_model: Some("m".into()), ..Default::default() };
    let sub = SubAgent::new(client, Target::new("p", cfg, "m"), &ToolSet::new(), Vec::new(), Default::default())
        .with_context(ContextConfig { policy: policy.into(), ..Default::default() });
    if let Some(h) = host {
        sub.host.set(h).ok().unwrap();
    }
    let dir = tempfile::tempdir().unwrap();
    sub.run(args, &ToolContext::new(dir.path().into())).await
}

const TASK: &str = "Find where parse_header is called.";

fn explore() -> Value {
    json!({ "prompt": TASK, "agent": "explore" })
}

#[tokio::test]
async fn a_sub_agent_keeps_a_lane_and_reads_the_conversation_that_sent_it_only_as_it_stood() {
    let d = tempfile::tempdir().unwrap();
    let session = d.path().join("s1.jsonl");
    // another sub-agent of the session, at work beside it
    let head = LaneHead {
        id: String::new(),
        parent: "s1".into(),
        parent_path: session.clone(),
        seq_ceiling: 2,
        by: None,
        run: "c0#1".into(),
        profile: "general".into(),
        provider: String::new(),
        model: String::new(),
        spawned: String::new(),
    };
    lane::Lane::start(&session, head).unwrap().record(&[Message::user("the sibling's own words")]);

    let host = SessionHost::new(Some(session.clone()));
    let client = Arc::new(Script {
        recalls: vec!["p:m00001", "p:m00003", "a1:m00001", "m00001"],
        grows: Some(host.clone()),
        ..Default::default()
    });
    let out = run(client.clone(), Some(host), "curator", explore()).await;
    assert!(!out.is_error, "{out:?}");
    let seen = client.seen();
    assert_eq!(seen.len(), 5);
    assert!(seen[0].tools.iter().any(|t| t.name == "recall"));
    let first = seen[0].messages[0].text();
    assert!(first.contains(TASK) && first.contains("`recall p:m00002` is its last message"), "{first}");

    let got = answers(&seen);
    assert_eq!(got[0], "p:m00001, as it was:\nFix the parser in src/parse.rs.");
    // said in the conversation after it started: no name reaches it
    assert!(
        got[1].starts_with("there is no message p:m00003 for you") && got[1].ends_with("up to p:m00002"),
        "{}",
        got[1]
    );
    // the lane of the other sub-agent is not its to read
    assert!(got[2].contains("lane a1 is not one you started") && !got[2].contains("sibling"), "{}", got[2]);
    // its own messages keep their plain names
    assert!(got[3].starts_with("m00001, as it was:") && got[3].contains(TASK), "{}", got[3]);

    // the agent that started it is told the lane by name, and nothing of what is in it
    assert!(out.content.ends_with("[lane a2: 10 messages kept, recall a2:m00001 to a2:m00010]"), "{}", out.content);
    let kept = lane::read(&session, "a2").unwrap();
    let head = kept.head.unwrap();
    assert_eq!((head.parent.as_str(), head.seq_ceiling, head.by, head.profile.as_str()), ("s1", 2, None, "explore"));
    assert_eq!((head.provider.as_str(), head.model.as_str()), ("p", "m"));
    assert_eq!(kept.closed, Some(LaneEnd::Ok));
    // every message it added, in order, and the reply it ended with
    assert_eq!(kept.messages.len(), 10);
    assert_eq!(kept.messages[0].text(), first);
    for (k, name) in client.recalls.iter().enumerate() {
        let call = Part::tool_call("c", "recall", json!({ "message": name }));
        assert_eq!(kept.messages[1 + 2 * k], Message::new(Role::Assistant, vec![call]));
        assert_eq!(output(&kept.messages[2 + 2 * k]).as_deref(), Some(got[k].as_str()));
    }
    assert_eq!(kept.messages[9], Message::assistant("done"));
    // and reads it, when it asks, by the names the note gave
    let ask = |name: &str| crate::recall::answer_lane(&session, None, &json!({ "message": name }), None);
    assert_eq!(
        ask("a2:m00003").content,
        format!("a2:m00003 (the output of recall, call_id=c), as it was:\n{}", got[0])
    );
    assert!(ask("a2:m00002").content.ends_with("(its output is a2:m00003: recall that for what it printed)"));
    assert_eq!(ask("a2:m00010").content, "a2:m00010, as it was:\ndone");
    assert!(ask("a2:m00011").is_error);
}

#[tokio::test]
async fn a_sub_agent_with_no_session_to_lie_beside_writes_nothing_and_runs_the_same() {
    // no agent above it at all
    let bare = Arc::new(Script { recalls: vec!["p:m00001", "m00001"], ..Default::default() });
    let out = run(bare.clone(), None, "curator", explore()).await;
    assert!(!out.is_error && !out.content.contains("[lane"), "{out:?}");
    let seen = bare.seen();
    assert!(!seen[0].messages[0].text().contains("recall p:"), "{:?}", seen[0].messages[0]);
    let got = answers(&seen);
    assert!(got[0].contains("you were not given the conversation that sent you"), "{}", got[0]);
    assert!(got[1].starts_with("m00001, as it was:"), "{}", got[1]);

    // a session saved nowhere: the conversation is read, no lane is kept
    let nowhere = Arc::new(Script { recalls: vec!["p:m00002"], ..Default::default() });
    let out = run(nowhere.clone(), Some(SessionHost::new(None)), "curator", explore()).await;
    assert!(!out.is_error && !out.content.contains("[lane"), "{out:?}");
    assert_eq!(answers(&nowhere.seen())[0], "p:m00002, as it was:\nA sub-agent looks.");

    // a lane that cannot be made (a file stands where its folder would) is no reason to fail the run
    let d = tempfile::tempdir().unwrap();
    let session = d.path().join("s1.jsonl");
    std::fs::write(lane::dir_of(&session), "in the way").unwrap();
    let blocked = Arc::new(Script::default());
    let out = run(blocked, Some(SessionHost::new(Some(session.clone()))), "curator", explore()).await;
    assert!(!out.is_error && out.content.starts_with("done") && !out.content.contains("[lane"), "{out:?}");
    assert_eq!(std::fs::read_to_string(lane::dir_of(&session)).unwrap(), "in the way");
}

#[tokio::test]
async fn a_clean_start_and_a_policy_without_recall_keep_the_lane_and_read_no_conversation() {
    let d = tempfile::tempdir().unwrap();
    let session = d.path().join("s1.jsonl");
    // a clean start was asked for no conversation: it gets none to recall either
    let clean = Arc::new(Script { recalls: vec!["p:m00001"], ..Default::default() });
    let args = json!({ "prompt": TASK, "agent": "explore", "start_clean": true });
    let out = run(clean.clone(), Some(SessionHost::new(Some(session.clone()))), "curator", args).await;
    assert!(out.content.ends_with("[lane a1: 4 messages kept, recall a1:m00001 to a1:m00004]"), "{}", out.content);
    let seen = clean.seen();
    assert!(!seen[0].messages[0].text().contains("recall p:"), "{:?}", seen[0].messages[0]);
    assert!(answers(&seen)[0].contains("you were not given the conversation that sent you"));
    assert_eq!(lane::read(&session, "a1").unwrap().head.unwrap().seq_ceiling, 2);

    // `plain` offers no `recall`: the first message and the report are what they were, and the lane is kept
    let plain = Arc::new(Script::default());
    let host = SessionHost::offered(Some(session.clone()), false);
    let out = run(plain.clone(), Some(host), "plain", explore()).await;
    assert_eq!(out.content, "done");
    let seen = plain.seen();
    assert!(seen[0].tools.iter().all(|t| t.name != "recall"));
    assert_eq!(seen[0].messages[0].text(), TASK);
    let kept = lane::read(&session, "a2").unwrap();
    assert_eq!((kept.messages.len(), kept.closed), (2, Some(LaneEnd::Ok)));
}

#[tokio::test]
async fn a_run_started_in_the_background_is_named_with_its_lane_at_once() {
    let d = tempfile::tempdir().unwrap();
    let session = d.path().join("s1.jsonl");
    let args = json!({ "prompt": TASK, "agent": "explore", "background": true });
    let host = SessionHost::new(Some(session.clone()));
    let out = run(Arc::new(Script::default()), Some(host), "curator", args).await;
    let named = " Its lane is a1: recall a1:m00001 onward for what it has written so far.";
    assert!(!out.is_error && out.content.ends_with(named), "{out:?}");
    // the run goes on by itself, and its lane says when it has ended
    let ended = async {
        while !lane::read(&session, "a1").is_ok_and(|l| l.closed == Some(LaneEnd::Ok)) {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    };
    tokio::time::timeout(Duration::from_secs(30), ended).await.expect("the run ends");
    assert_eq!(lane::read(&session, "a1").unwrap().messages.len(), 2);
}

#[tokio::test]
async fn a_failed_run_closes_its_lane_as_an_error_and_names_it_with_the_failure() {
    struct Broken;
    #[async_trait]
    impl ModelClient for Broken {
        async fn stream(&self, _: &ProviderConfig, _: &ModelRequest, _: u32) -> Result<EventStream, ProviderError> {
            Err(ProviderError::new(ErrorKind::Other, "no such model"))
        }
    }
    let d = tempfile::tempdir().unwrap();
    let session = d.path().join("s1.jsonl");
    let cfg = ProviderConfig { default_model: Some("m".into()), ..Default::default() };
    let sub =
        SubAgent::new(Arc::new(Broken), Target::new("p", cfg, "m"), &ToolSet::new(), Vec::new(), Default::default());
    sub.host.set(SessionHost::new(Some(session.clone()))).ok().unwrap();
    let out = sub.run(explore(), &ToolContext::new(d.path().into())).await;
    assert!(out.is_error && out.content.ends_with("[lane a1: 1 message kept, recall a1:m00001]"), "{out:?}");
    let kept = lane::read(&session, "a1").unwrap();
    assert_eq!((kept.messages.len(), kept.closed), (1, Some(LaneEnd::Error)));
}

#[tokio::test]
async fn a_lead_reads_the_lane_of_the_worker_it_started_and_the_worker_reads_no_lane() {
    let d = tempfile::tempdir().unwrap();
    let session = d.path().join("s1.jsonl");
    let client = Arc::new(Script { recalls: vec!["a2:m00001"], worker: vec!["a1:m00001"], ..Default::default() });
    let args = json!({ "prompt": "Split the work.", "agent": "lead" });
    let out = run(client.clone(), Some(SessionHost::new(Some(session.clone()))), "curator", args).await;
    assert!(!out.is_error, "{out:?}");
    let (lead, worker) = (lane::read(&session, "a1").unwrap(), lane::read(&session, "a2").unwrap());
    assert_eq!(lead.head.unwrap().by, None);
    assert_eq!(worker.head.unwrap().by.as_deref(), Some("a1"), "the worker's lane names the lead's");
    // the worker asked for the lead's lane and was refused; its report told the lead its own lane, which the lead read
    let refused = output(&worker.messages[2]).unwrap();
    assert!(refused.contains("lane a1 is not one you started"), "{refused}");
    let lead_text: Vec<String> = lead.messages.iter().map(crate::recall::message_text).collect();
    assert!(lead_text[2].contains("[lane a2: 4 messages kept, recall a2:m00001 to a2:m00004]"), "{}", lead_text[2]);
    assert!(lead_text[4].contains("a2:m00001, as it was:\nLook at the lexer."), "{}", lead_text[4]);
}
