//! A call whose view failed says so on its usage line, and only that one (0 $, no network).

use super::start::view_now;
use super::*;
use crate::context::Plain;
use nexo_core::agent::channels;
use nexo_core::config::{Config, ProviderConfig};
use nexo_core::error::{ErrorKind, ProviderError};
use nexo_core::message::Message;
use nexo_core::provider::{EventStream, ModelRequest};

/// A model nothing is asked of.
struct Idle;

#[async_trait::async_trait]
impl ModelClient for Idle {
    async fn stream(&self, _: &ProviderConfig, _: &ModelRequest, _: u32) -> Result<EventStream, ProviderError> {
        Err(ProviderError::new(ErrorKind::Other, "not called"))
    }
}

struct SummaryReply;

#[async_trait::async_trait]
impl ModelClient for SummaryReply {
    async fn stream(&self, _: &ProviderConfig, _: &ModelRequest, _: u32) -> Result<EventStream, ProviderError> {
        use nexo_core::stream::{FinishReason, StreamEvent};
        Ok(Box::pin(futures::stream::iter(vec![
            StreamEvent::TextDelta("summary".into()),
            StreamEvent::Usage(Usage { input: 17, output: 3, ..Default::default() }),
            StreamEvent::Finish(FinishReason::Stop),
            StreamEvent::Done,
        ])))
    }
}

/// A policy whose view always fails.
struct Failing;

#[async_trait::async_trait]
impl ContextPolicy for Failing {
    fn name(&self) -> &str {
        "failing"
    }
    async fn view(&mut self, _system_tokens: u64, _history: &[Message]) -> anyhow::Result<View> {
        anyhow::bail!("no view today")
    }
    fn reset(&mut self) {}
}

fn usage_lines(path: &Path) -> Vec<String> {
    std::fs::read_to_string(path)
        .unwrap()
        .lines()
        .filter(|l| l.starts_with(r#"{"type":"usage""#))
        .map(String::from)
        .collect()
}

#[tokio::test]
#[allow(clippy::await_holding_lock)]
async fn a_failed_view_marks_the_usage_line_of_that_call_only() {
    let _g = crate::DATA_DIR_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let d = tempfile::tempdir().unwrap();
    std::env::set_var("NEXO_DATA_DIR", d.path());
    std::env::set_var("NEXO_MACHINE_MAP", "0");
    let mut config = Config::default();
    let mut p = ProviderConfig::new("mock", "http://mock", None);
    p.models = vec!["m1".into()];
    config.providers.insert("mock".into(), p);
    config.context.policy = "plain".into();
    config.agent.attach_budget = 0;
    config.agent.check_at_start = false;
    let cwd = d.path().join("work");
    std::fs::create_dir_all(&cwd).unwrap();
    let (_handle, ends) = channels();
    let setup = crate::AgentSetup {
        config,
        cwd,
        provider: "mock".into(),
        model: "m1".into(),
        tools: ToolSet::new(),
        client: Arc::new(Idle),
        resume: None,
        gate: None,
        mail: None,
        mcp: None,
        model_pinned: false,
    };
    let rt = Runtime::build(ends.events, setup).await.unwrap();
    let mut st = rt.state.lock().await;
    let call = Usage { input: 10, output: 1, ..Default::default() };
    st.policy = Box::new(Failing);
    view_now(&mut st, 0).await;
    host::add_usage(&mut st, &rt.events, "m1", call, call, UsageKind::Main);
    st.policy = Box::new(Plain::default());
    view_now(&mut st, 0).await;
    host::add_usage(&mut st, &rt.events, "m1", call, call, UsageKind::Main);
    let lines = usage_lines(st.session.path());
    assert_eq!(lines.len(), 2, "{lines:?}");
    assert!(lines[0].contains(r#""fallback":true"#), "{}", lines[0]);
    assert!(!lines[1].contains("fallback"), "{}", lines[1]);
    // the policy that ran is on the record too, once
    let text = std::fs::read_to_string(st.session.path()).unwrap();
    assert_eq!(text.matches(r#"{"type":"context""#).count(), 1);
    std::env::remove_var("NEXO_DATA_DIR");
}

pub(super) async fn runtime_in(d: &Path) -> Runtime {
    runtime_with(d, None).await
}

async fn runtime_with(d: &Path, gate: Option<Arc<dyn PermissionGate>>) -> Runtime {
    std::env::set_var("NEXO_DATA_DIR", d);
    std::env::set_var("NEXO_MACHINE_MAP", "0");
    let mut config = Config::default();
    let mut p = ProviderConfig::new("mock", "http://mock", None);
    p.models = vec!["m1".into()];
    config.providers.insert("mock".into(), p);
    config.context.policy = "plain".into();
    config.agent.attach_budget = 0;
    config.agent.check_at_start = false;
    let cwd = d.join("work");
    std::fs::create_dir_all(&cwd).unwrap();
    let (_handle, ends) = channels();
    let setup = crate::AgentSetup {
        config,
        cwd,
        provider: "mock".into(),
        model: "m1".into(),
        tools: ToolSet::new(),
        client: Arc::new(Idle),
        resume: None,
        gate,
        mail: None,
        mcp: None,
        model_pinned: false,
    };
    Runtime::build(ends.events, setup).await.unwrap()
}

#[tokio::test]
#[allow(clippy::await_holding_lock)]
async fn compact_persistence_failure_keeps_original_image_tail_and_positions() {
    let _g = crate::DATA_DIR_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let d = tempfile::tempdir().unwrap();
    let rt = runtime_in(d.path()).await;
    let (mut handle, ends) = channels();
    let mut st = rt.state.lock().await;
    st.client = Arc::new(SummaryReply);
    st.events = ends.events;
    let tail = Message::new(
        Role::User,
        vec![
            Part::text("current"),
            Part::Image {
                source: nexo_core::message::ImageSource::Url { url: "https://example.invalid/tail.png".into() },
            },
        ],
    );
    let history = vec![Message::user("earlier task"), Message::assistant("earlier work"), tail];
    for m in &history {
        st.session.append(m).unwrap();
    }
    st.history.replace(history.clone());
    st.checkpoints.push((2, PathBuf::from("test"), None));
    st.turn_start = 2;
    st.person_at = 2;
    let path = st.session.path().to_path_buf();
    let tmp = path.with_extension(format!("jsonl.{}.tmp", std::process::id()));
    std::fs::create_dir(&tmp).unwrap();
    assert!(!super::compaction::compact_locked(&mut st, 2, &CancellationToken::new()).await);
    assert_eq!(st.history.to_vec(), history);
    assert_eq!(st.session.messages(), history);
    assert_eq!(crate::session::Session::open_path(&path).unwrap().messages(), history);
    assert_eq!(st.checkpoints[0].0, 2);
    assert_eq!((st.turn_start, st.person_at), (2, 2));
    assert_eq!(st.session.usage().input, 17);
    let mut events = Vec::new();
    while let Ok(event) = handle.events.try_recv() {
        events.push(event);
    }
    assert!(!events.iter().any(|e| matches!(e, AgentEvent::Compacted { .. })));
    assert!(events.iter().any(|e| matches!(e, AgentEvent::Notice { level: Level::Error, .. })));
    std::fs::remove_dir(tmp).unwrap();
    assert!(super::compaction::compact_locked(&mut st, 2, &CancellationToken::new()).await);
    assert_eq!(st.history.to_vec(), st.session.messages());
    assert!(st.history.to_vec().last().unwrap().content.ends_with(&history.last().unwrap().content));
    assert_eq!(crate::session::Session::open_path(&path).unwrap().messages(), st.history.to_vec());
    std::env::remove_var("NEXO_DATA_DIR");
}

#[tokio::test]
#[allow(clippy::await_holding_lock)]
async fn compact_reopen_failure_keeps_committed_history_and_recovers_saving() {
    let _g = crate::DATA_DIR_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let d = tempfile::tempdir().unwrap();
    let rt = runtime_in(d.path()).await;
    let (mut handle, ends) = channels();
    let mut st = rt.state.lock().await;
    st.client = Arc::new(SummaryReply);
    st.events = ends.events;
    let tail = Message::new(
        Role::User,
        vec![Part::Image {
            source: nexo_core::message::ImageSource::Url { url: "https://example.invalid/tail.png".into() },
        }],
    );
    let history = vec![Message::user("earlier task"), Message::assistant("earlier work"), tail.clone()];
    for m in &history {
        st.session.append(m).unwrap();
    }
    st.history.replace(history);
    crate::session::FAIL_REOPEN.with(|f| f.set(true));
    let done = super::compaction::compact_locked(&mut st, 2, &CancellationToken::new()).await;
    crate::session::FAIL_REOPEN.with(|f| f.set(false));
    assert!(done, "rename committed despite failed reopen");
    assert_eq!(st.history.to_vec(), st.session.messages());
    assert!(st.history.to_vec().last().unwrap().content.ends_with(&tail.content));
    assert_eq!(crate::session::Session::open_path(st.session.path()).unwrap().messages(), st.history.to_vec());
    let mut events = Vec::new();
    while let Ok(event) = handle.events.try_recv() {
        events.push(event);
    }
    assert!(events.iter().any(|e| matches!(e, AgentEvent::Compacted { .. })));
    assert!(events.iter().any(|e| matches!(e, AgentEvent::Notice { level: Level::Error, .. })));
    st.session.append(&Message::assistant("after")).unwrap();
    assert!(!st.session.is_lost());
    std::env::remove_var("NEXO_DATA_DIR");
}

#[tokio::test]
#[allow(clippy::await_holding_lock)]
async fn a_request_the_curator_fitted_under_plain_says_so_with_what_it_held() {
    let _g = crate::DATA_DIR_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let d = tempfile::tempdir().unwrap();
    let rt = runtime_in(d.path()).await;
    let mut st = rt.state.lock().await;
    st.limits.context_window = Some(8000);
    st.system = "You are a test.".into();
    st.policy = Box::new(Plain::default());
    let big = "0123456789abcdef0123456789abcdef0123456\n".repeat(1600);
    assert_eq!(big.chars().count(), 64_000);
    st.history.replace(vec![
        Message::user("look at the file big.rs"),
        Message::new(
            Role::Assistant,
            vec![Part::text("reading it"), Part::tool_call("c1", "read", serde_json::json!({"path": "big.rs"}))],
        ),
        Message::tool_results(vec![Part::tool_result("c1", big.clone(), false)]),
        Message::assistant("read it"),
        Message::user("now say hi"),
    ]);
    let call = Usage { input: 10, output: 1, ..Default::default() };
    let view = view_now(&mut st, 0).await;
    let (_, _, model) = st.target.get();
    let mut req = ModelRequest::new(model, st.system.clone(), view.messages);
    req.max_tokens = reply_tokens(&st);
    super::window_fit::fit(&mut st, &mut req, None, 0).await.unwrap();
    // the curator cut the request: the result does not go whole, and the request takes under the window
    let sent = serde_json::to_string(&req.messages).unwrap();
    assert!(!sent.contains(&big), "the 64 000-char result went whole");
    let tokens = nexo_core::message::estimate_tokens(&req.messages);
    assert!(tokens < 8000, "{tokens} tokens");
    host::add_usage(&mut st, &rt.events, "m1", call, call, UsageKind::Main);
    // a history that fits goes as it is and says nothing
    st.history.replace(vec![Message::user("hi")]);
    let view = view_now(&mut st, 0).await;
    let (_, _, model) = st.target.get();
    let mut req = ModelRequest::new(model, st.system.clone(), view.messages);
    req.max_tokens = reply_tokens(&st);
    super::window_fit::fit(&mut st, &mut req, None, 0).await.unwrap();
    host::add_usage(&mut st, &rt.events, "m1", call, call, UsageKind::Main);
    let lines = usage_lines(st.session.path());
    assert_eq!(lines.len(), 2, "{lines:?}");
    let first: serde_json::Value = serde_json::from_str(&lines[0]).unwrap();
    assert_eq!(first["fitted"], true, "{}", lines[0]);
    assert!(first["held"].as_u64().unwrap() > 10_000, "{}", lines[0]);
    let second: serde_json::Value = serde_json::from_str(&lines[1]).unwrap();
    assert!(second.get("fitted").is_none(), "{}", lines[1]);
    assert_eq!(second["held"], 0, "{}", lines[1]);
    std::env::remove_var("NEXO_DATA_DIR");
}

#[tokio::test]
#[allow(clippy::await_holding_lock)]
async fn prepared_map_reflects_the_fitted_request() {
    let _g = crate::DATA_DIR_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let d = tempfile::tempdir().unwrap();
    let rt = runtime_in(d.path()).await;
    let (mut handle, ends) = channels();
    let big = "0123456789abcdef".repeat(4000);
    {
        let mut st = rt.state.lock().await;
        st.events = ends.events;
        st.limits.context_window = Some(8000);
        st.system = "test".into();
        st.history.replace(vec![
            Message::user("read"),
            Message::new(Role::Assistant, vec![Part::tool_call("c1", "read", serde_json::json!({}))]),
            Message::tool_results(vec![Part::tool_result("c1", big.clone(), false)]),
            Message::assistant("done"),
            Message::user("hello"),
        ]);
    }
    let (req, _, _, _) = super::start::prepare(&rt.state, &CancellationToken::new(), false).await.unwrap();
    assert!(!serde_json::to_string(&req.messages).unwrap().contains(&big));
    let mut last = None;
    while let Ok(event) = handle.events.try_recv() {
        if let AgentEvent::ContextMap { calls, .. } = event {
            last = Some(calls);
        }
    }
    let calls = last.expect("prepared request emitted a map");
    assert_ne!(calls.iter().find(|(id, _)| id == "c1").unwrap().1, nexo_core::CallMark::Sent);
    assert_ne!(calls.iter().find(|(id, _)| id == "c1").unwrap().1, nexo_core::CallMark::Cached);
    std::env::remove_var("NEXO_DATA_DIR");
}

/// Return a known inventory so the real prepare path, not just its goal helper, is exercised.
struct GoalInventory(Option<context::Memory>);

#[async_trait::async_trait]
impl ContextPolicy for GoalInventory {
    fn name(&self) -> &str {
        "goal-inventory"
    }
    async fn view(&mut self, _: u64, history: &[Message]) -> anyhow::Result<View> {
        Ok(View {
            messages: history.to_vec(),
            tokens: nexo_core::message::estimate_tokens(history),
            note: None,
            memory: self.0.clone(),
            trailing_ephemeral: 0,
        })
    }
    fn reset(&mut self) {}
}

#[tokio::test]
#[allow(clippy::await_holding_lock)]
async fn prepare_checks_goal_inventory_before_extracting_memory() {
    use nexo_core::{CuratedItem, CuratedKind, CuratedState};
    let _g = crate::DATA_DIR_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let d = tempfile::tempdir().unwrap();
    let rt = runtime_in(d.path()).await;
    let (mut handle, ends) = channels();
    rt.state.lock().await.events = ends.events;
    let item = CuratedItem { kind: CuratedKind::Goal, label: "goal".into(), tokens: 1, state: CuratedState::In };
    // Either kind of inventory must survive; empty or absent inventory still permits deduplication.
    for (curated, relation_quotes, has_memory, preserve) in [
        (vec![], Some(1), true, true),
        (vec![item], None, true, true),
        (vec![], Some(0), true, false),
        (vec![], None, false, false),
    ] {
        let original = Message::user("[goal set] hello");
        {
            let mut st = rt.state.lock().await;
            st.system = "test".into();
            st.goal = Some("hello".into());
            st.history.replace(vec![original.clone()]);
            st.policy = Box::new(GoalInventory(has_memory.then(|| context::Memory {
                zones: vec![],
                cells: vec![],
                curated: curated.clone(),
                relation_quotes,
                meter: None,
            })));
        }
        let (req, _, _, _) = super::start::prepare(&rt.state, &CancellationToken::new(), false).await.unwrap();
        // Request-only goal notes may follow this part, but must not replace its carrier.
        assert_eq!(req.messages[0].content[0] == original.content[0], preserve);
        let mut inventory = None;
        while let Ok(event) = handle.events.try_recv() {
            if let AgentEvent::Curated { items, relation_quotes, .. } = event {
                inventory = Some((items, relation_quotes));
            }
        }
        let expected = if preserve { (curated, relation_quotes) } else { (vec![], None) };
        assert_eq!(inventory.expect("prepare announces final inventory"), expected);
    }
    std::env::remove_var("NEXO_DATA_DIR");
}

/// Drive the last guard directly, after policy selection, so neither a helpful fallback nor a mock
/// provider can mask what the actual outbound request contains.
#[tokio::test]
#[allow(clippy::await_holding_lock)]
async fn paging_respects_a_refused_request_and_bound_thinking() {
    let _g = crate::DATA_DIR_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let d = tempfile::tempdir().unwrap();
    let rt = runtime_in(d.path()).await;
    let mut st = rt.state.lock().await;
    st.policy = Box::new(context::BuiltIn::lenient(""));
    st.limits.context_window = Some(32_000);
    // The full request fits the model window but the provider already refused a smaller one.
    st.refused = Some(800);
    let model = "claude-opus-5-5";
    let mut cfg = ProviderConfig::new("anthropic", "http://mock", None);
    st.target.set("mock", cfg.clone(), model);
    let call = |id: &str, path: &str| Part::tool_call(id, "read", serde_json::json!({"path":path}));
    let thinking = Part::Reasoning {
        text: "checking".into(),
        signature: Some("signed".into()),
        encrypted: None,
        model: Some(model.into()),
    };
    let history = vec![
        Message::user("check"),
        Message::new(Role::Assistant, vec![call("old", &"x".repeat(4000))]),
        Message::tool_results(vec![Part::tool_result("old", "done", false)]),
        Message::new(Role::Assistant, vec![thinking, call("a", "one"), call("b", "two")]),
        Message::tool_results(vec![Part::tool_result("a", "first", false), Part::tool_result("b", "second", false)]),
        Message::user("queued instruction"),
    ];
    st.history.replace(history.clone());
    st.person_turn_version = Some(st.history.version());
    let mut req = ModelRequest::new(model, "system", history.clone());
    assert!(window_fit::fit(&mut st, &mut req, None, 0).await.unwrap());
    assert_eq!(req.messages, [&history[..1], &history[3..]].concat());
    assert!(st.est_sent <= refused_cap(800));
    assert_eq!(st.page_rounds, Some(2));
    let body = nexo_providers::anthropic::Anthropic::body(&cfg, &req);
    assert_eq!(body["thinking"]["block_binding"]["prefix_mismatch_behavior"], "drop_block");
    assert_eq!(body["messages"][1]["content"][0]["signature"], "signed");
    assert_eq!(body["messages"][2]["content"][2]["text"], "queued instruction");

    // Without mismatch handling, leave the refusal in force rather than replaying a bound signature.
    cfg.extra.insert("block_binding".into(), toml::Value::Boolean(false));
    for (protocol, model) in [("anthropic", model), ("copilot", model), ("anthropic", "claude-fable-5-2")] {
        cfg.protocol = protocol.into();
        st.target.set("mock", cfg.clone(), model);
        let mut req = ModelRequest::new(model, "system", history.clone());
        window_fit::fit(&mut st, &mut req, None, 0).await.unwrap();
        assert!(known_too_long(&st));
        assert_eq!(req.messages, history);
    }
    std::env::remove_var("NEXO_DATA_DIR");
}

#[tokio::test]
#[allow(clippy::await_holding_lock)]
async fn window_guard_preserves_the_whole_turn_or_refuses_the_cut() {
    let _g = crate::DATA_DIR_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let d = tempfile::tempdir().unwrap();
    let rt = runtime_in(d.path()).await;
    let mut st = rt.state.lock().await;
    st.policy = Box::new(context::BuiltIn::lenient(""));
    st.limits.context_window = Some(1000);
    st.system.clear();
    let ask = Message::user("keep my original request");
    let queued = Message::user("also check the second case");
    let job = Message::user("[background jobs ended] 7");
    let old = Message::assistant("x".repeat(8000));
    st.history.replace(vec![Message::user("earlier"), old.clone(), ask.clone(), queued.clone(), job.clone()]);
    st.turn_start = 2;
    st.person_turn_version = Some(st.history.version());
    let request = |mut messages: Vec<Message>| {
        attach_hidden(&mut messages, "only on this request".into());
        let mut req = ModelRequest::new("m1", "", messages);
        req.max_tokens = 256;
        req
    };
    let note = Some("only on this request");
    // The curated prefix no longer has the same length as the history prefix.
    let mut req = request(vec![old.clone(), ask.clone(), queued.clone(), job.clone()]);
    super::window_fit::fit(&mut st, &mut req, note, 0).await.unwrap();
    // The fit view runs the turn's own engine: it keeps the old reply but cut short with a notice, and the person's
    // whole turn after it, as written. It must also hold the window.
    let sent = &req.messages;
    assert_eq!(sent[sent.len() - 3..], request(vec![ask.clone(), queued.clone(), job.clone()]).messages[..]);
    let kept = sent[..sent.len() - 3].iter().map(|m| format!("{m:?}")).collect::<String>();
    assert!(kept.contains("[curator] characters") && !kept.contains(&"x".repeat(8000)), "the old reply is cut short");
    assert!(nexo_core::message::estimate_tokens(sent) < 1000, "the view holds the 1000-token window");
    // An unrecognisable first or queued request must not be dropped in favour of the exact job note.
    for tail in [vec![queued.clone(), job.clone()], vec![ask.clone(), job.clone()]] {
        let mut req = request([vec![old.clone()], tail].concat());
        // the fit view is built from the history, so it either refuses or sends the person's whole turn as written
        let whole = request(vec![ask.clone(), queued.clone(), job.clone()]).messages;
        let r = super::window_fit::fit(&mut st, &mut req, note, 0).await;
        assert!(
            r.is_err() || req.messages[req.messages.len() - 3..] == whole[..],
            "the turn was cut: {:?}",
            req.messages.len()
        );
    }
    // A supervisor resume can itself be the first user-role message of a turn.
    st.history.replace(vec![ask, old, Message::user(SUPERVISOR_RESUME_MARK), queued.clone()]);
    st.person_turn_version = None;
    let mut req = request(st.history.to_vec());
    let whole = request(vec![Message::user(SUPERVISOR_RESUME_MARK), queued.clone()]).messages;
    let r = super::window_fit::fit(&mut st, &mut req, note, 0).await;
    assert!(r.is_err() || req.messages[req.messages.len() - 2..] == whole[..], "the turn was cut");
    std::env::remove_var("NEXO_DATA_DIR");
}

#[tokio::test]
#[allow(clippy::await_holding_lock)]
async fn window_guard_omitted_read_can_be_read_again_at_a_smaller_range() {
    let _g = crate::DATA_DIR_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let d = tempfile::tempdir().unwrap();
    let rt = runtime_in(d.path()).await;
    let mut st = rt.state.lock().await;
    st.policy = Box::new(context::BuiltIn::lenient(""));
    st.limits.context_window = Some(1000);
    st.system.clear();
    let body = "one long line\n".repeat(1000);
    let path = d.path().join("a.txt");
    std::fs::write(&path, &body).unwrap();
    assert!(st.reads.after_read(&path, "a.txt", None, 1000, "c1", usize::MAX).is_none());
    st.history.replace(vec![
        Message::user("read a.txt"),
        Message::new(Role::Assistant, vec![Part::tool_call("c1", "read", serde_json::json!({"path":"a.txt"}))]),
        Message::tool_results(vec![Part::tool_result("c1", body.clone(), false)]),
    ]);
    let mut req = ModelRequest::new("m1", "", st.history.to_vec());
    req.max_tokens = 256;
    super::window_fit::fit(&mut st, &mut req, None, 0).await.unwrap();
    assert_ne!(req.messages.last(), st.history.last(), "the guard actually omitted the read");
    assert!(st.reads.after_read(&path, "a.txt", Some(99), 1, "c2", usize::MAX).is_none(), "line 99 was not sent");
    std::env::remove_var("NEXO_DATA_DIR");
}

#[tokio::test]
#[allow(clippy::await_holding_lock)]
async fn admission_image_recovery_preserves_text_and_fails_closed_after_repair_or_history_change() {
    let _g = crate::DATA_DIR_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let d = tempfile::tempdir().unwrap();
    let rt = runtime_in(d.path()).await;
    let mut st = rt.state.lock().await;
    st.policy = Box::new(context::BuiltIn::lenient(""));
    st.limits.context_window = Some(1000);
    st.system.clear();
    let ask = Message::user("identical human words");
    let old = Message::new(
        Role::User,
        vec![
            Part::text("historical instruction: preserve these exact words"),
            Part::Image {
                source: nexo_core::message::ImageSource::Url { url: "https://example.invalid/old.png".into() },
            },
        ],
    );
    let historical_text = Message::new(
        Role::User,
        vec![
            Part::text("historical instruction: preserve these exact words"),
            Part::text("[Historical image content omitted to fit the context window.]"),
        ],
    );
    st.history.replace(vec![ask.clone(), old.clone(), ask.clone()]);
    st.turn_start = 2;
    st.person_turn_version = Some(st.history.version());
    // Simulate all prior transforms including a misleading duplicate in the prefix and
    // an altered current request. The fresh render must take history[2], not that duplicate.
    let merged = Message::user(format!("{} transformed current tail", "x".repeat(8000)));
    let request = || {
        let mut req = ModelRequest::new("m1", "", vec![merged.clone()]);
        req.max_tokens = 256;
        req
    };
    let mut req = request();
    super::window_fit::fit(&mut st, &mut req, Some("request-only note"), 0).await.unwrap();
    let mut expected = vec![ask.clone(), historical_text.clone(), ask.clone()];
    attach_hidden(&mut expected, "request-only note".into());
    assert_eq!(req.messages, expected);
    assert_eq!(st.history[2], ask, "outgoing recovery never mutates the transcript");

    st.person_turn_version = None;
    assert!(super::window_fit::fit(&mut st, &mut request(), None, 0).await.is_err());
    st.person_turn_version = Some(st.history.version());
    st.history.replace(vec![old.clone(), ask.clone()]); // stale history version: rewind/rewrite
    assert!(super::window_fit::fit(&mut st, &mut request(), None, 0).await.is_err());
    st.turn_start = 1;
    st.person_turn_version = Some(st.history.version());
    let mut req = request();
    super::window_fit::fit(&mut st, &mut req, None, 0).await.unwrap();
    assert_eq!(req.messages, vec![historical_text, ask.clone()], "fresh history frontier works after rewind");

    st.history.push(Message::user("queued ask must not be omitted"));
    let mut queued_req = request();
    super::window_fit::fit(&mut st, &mut queued_req, None, 0).await.unwrap();
    assert_eq!(queued_req.messages.last(), st.history.last(), "queued text is preserved, not classified or dropped");
    st.history.replace(vec![
        old,
        Message::new(Role::Assistant, vec![Part::tool_call("c", "read", serde_json::json!({}))]),
        ask,
    ]);
    st.turn_start = 2;
    st.person_turn_version = Some(st.history.version());
    assert!(
        super::window_fit::fit(&mut st, &mut request(), None, 0).await.is_err(),
        "repair inserts a result: boundary invalidated, do not cut"
    );
    // An image-only historical message keeps its position with a clear omission marker.
    st.history.replace(vec![
        Message::new(
            Role::User,
            vec![Part::Image {
                source: nexo_core::message::ImageSource::Url { url: "https://example.invalid/only.png".into() },
            }],
        ),
        Message::user("current request"),
    ]);
    st.turn_start = 1;
    st.person_turn_version = Some(st.history.version());
    let mut req = ModelRequest::new("m1", "", st.history.to_vec());
    req.max_tokens = 256;
    let original = st.history.to_vec();
    super::window_fit::fit(&mut st, &mut req, None, 0).await.unwrap();
    assert_eq!(
        req.messages,
        vec![Message::user("[Historical image content omitted to fit the context window.]"), original[1].clone(),]
    );
    assert_eq!(st.history.to_vec(), original);
    std::env::remove_var("NEXO_DATA_DIR");
}

#[tokio::test]
#[allow(clippy::await_holding_lock)]
async fn admission_image_only_history_preserves_roles_and_tool_structure() {
    let _g = crate::DATA_DIR_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let d = tempfile::tempdir().unwrap();
    let rt = runtime_in(d.path()).await;
    let mut st = rt.state.lock().await;
    st.policy = Box::new(context::BuiltIn::lenient(""));
    st.limits.context_window = Some(1000);
    st.system.clear();
    let image =
        Part::Image { source: nexo_core::message::ImageSource::Url { url: "https://example.invalid/only.png".into() } };
    let marker = Part::text("[Historical image content omitted to fit the context window.]");
    for role in [Role::User, Role::Assistant] {
        let original = vec![
            Message::user("Keep this instruction verbatim."),
            Message::new(role, vec![image.clone(), image.clone()]),
            Message::new(
                Role::Assistant,
                vec![Part::tool_call("image-call", "read", serde_json::json!({"path":"shot.png"}))],
            ),
            Message::tool_results(vec![Part::ToolResult {
                call_id: "image-call".into(),
                name: Some("read".into()),
                content: vec![
                    Part::text("before"),
                    image.clone(),
                    Part::text("between"),
                    image.clone(),
                    Part::text("after"),
                ],
                is_error: true,
            }]),
            Message::user("current request"),
        ];
        st.history.replace(original.clone());
        st.turn_start = 4;
        st.person_turn_version = Some(st.history.version());
        let mut req = ModelRequest::new("m1", "", original.clone());
        req.max_tokens = 256;
        super::window_fit::fit(&mut st, &mut req, Some("request-only note"), 0).await.unwrap();
        let mut expected = original.clone();
        expected[1].content = vec![marker.clone()].into();
        let Part::ToolResult { content, .. } = &mut expected[3].content[0] else { unreachable!() };
        *content =
            vec![Part::text("before"), marker.clone(), Part::text("between"), marker.clone(), Part::text("after")];
        attach_hidden(&mut expected, "request-only note".into());
        assert_eq!(req.messages, expected, "{role:?}: only image bodies may change");
        assert!(req.messages.iter().all(|m| !m.content.is_empty()));
        assert!(nexo_core::message::is_well_formed(&req.messages));
        assert_eq!(st.history.to_vec(), original, "raw image payloads remain persisted");
    }
    std::env::remove_var("NEXO_DATA_DIR");
}

#[tokio::test]
#[allow(clippy::await_holding_lock)]
async fn admission_image_recovery_counts_all_opaque_bytes_and_preserves_mixed_continuations() {
    let _g = crate::DATA_DIR_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let d = tempfile::tempdir().unwrap();
    let rt = runtime_in(d.path()).await;
    let mut st = rt.state.lock().await;
    st.policy = Box::new(context::BuiltIn::lenient(""));
    st.limits.context_window = Some(2000);
    st.system.clear();
    st.tok_ratio = Some(0.01); // a learned prose ratio has no part in what a request is admitted by
    for large in [false, true] {
        for kind in ["signed", "encrypted", "redacted", "nested"] {
            let payload = if large { "\"\\\n🦀".repeat(1000) } else { "small".into() };
            let opaque = match kind {
                "signed" | "nested" => Part::Reasoning {
                    text: "think".into(),
                    signature: Some(payload),
                    encrypted: None,
                    model: Some("m1".into()),
                },
                "encrypted" => Part::Reasoning {
                    text: "think".into(),
                    signature: None,
                    encrypted: Some(payload),
                    model: Some("m1".into()),
                },
                _ => Part::RedactedReasoning { data: payload, model: Some("m1".into()) },
            };
            let mut old = Message::user("Never delete files.");
            old.content.extend((0..6).map(|_| Part::Image {
                source: nexo_core::message::ImageSource::Url { url: "https://example.invalid/old.png".into() },
            }));
            let mut history = vec![old];
            if kind == "nested" {
                history
                    .push(Message::new(Role::Assistant, vec![Part::tool_call("prior", "read", serde_json::json!({}))]));
                history.push(Message::tool_results(vec![Part::ToolResult {
                    call_id: "prior".into(),
                    name: Some("read".into()),
                    content: vec![Part::text("keep this result"), opaque],
                    is_error: false,
                }]));
            } else {
                history.push(Message::new(Role::Assistant, vec![opaque, Part::text("prior answer")]));
            }
            st.turn_start = history.len();
            history.extend([
                Message::user("current human instruction"),
                Message::new(
                    Role::Assistant,
                    vec![Part::tool_call("c", "read", serde_json::json!({"path":"policy.txt"}))],
                ),
                Message::new(
                    Role::User,
                    vec![
                        Part::tool_result("c", "entire result", false),
                        Part::text("internal instruction: summarize now"),
                    ],
                ),
                Message::user("queued human request must survive as well"),
            ]);
            st.history.replace(history.clone());
            st.person_turn_version = Some(st.history.version());
            // Simulate an oversized policy render; recovery must use source provenance.
            let mut req = ModelRequest::new("m2", "", vec![Message::user("x".repeat(1_000_000))]);
            req.max_tokens = 256;
            let result = super::window_fit::fit(&mut st, &mut req, None, 0).await;
            if large {
                assert!(result.is_err(), "{kind}: escaped/multibyte opaque payload must not be discounted");
            } else {
                result.unwrap();
                history[0].content.retain(|p| !matches!(p, Part::Image { .. }));
                history[0].content.push(Part::text("[Historical image content omitted to fit the context window.]"));
                assert_eq!(req.messages, history, "{kind}: all non-image parts and full turn retained");
                assert!(nexo_core::message::is_well_formed(&req.messages));
                assert!(st.sent.upper + 256 <= 2000, "the request admitted is the one measured: {:?}", st.sent);
            }
            assert_eq!(st.history[0].content.len(), 7, "raw images remain persisted");
        }
    }
    std::env::remove_var("NEXO_DATA_DIR");
}

#[tokio::test]
#[allow(clippy::await_holding_lock)]
async fn admission_images_are_not_discounted_by_low_text_ratio() {
    let _g = crate::DATA_DIR_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let d = tempfile::tempdir().unwrap();
    let rt = runtime_in(d.path()).await;
    let mut st = rt.state.lock().await;
    st.policy = Box::new(context::BuiltIn::lenient(""));
    st.limits.context_window = Some(2000);
    st.limits.max_output = None;
    st.system.clear();
    st.tok_ratio = Some(0.01);
    let image = Part::Image {
        source: nexo_core::message::ImageSource::Url { url: "https://example.invalid/image.png".into() },
    };
    for nested in [false, true] {
        let part = if nested {
            Part::ToolResult {
                call_id: "c".into(),
                name: Some("read".into()),
                content: vec![image.clone()],
                is_error: false,
            }
        } else {
            image.clone()
        };
        let message = Message::new(Role::User, vec![part.clone(), part]);
        let mut req = ModelRequest::new("model", "", vec![message.clone()]);
        req.max_tokens = 256;
        assert!(!super::window_fit::side_fits(&st, &mut req), "nested={nested}");
        st.history.replace(vec![message]);
        st.turn_start = 0;
        assert!(super::window_fit::fit(&mut st, &mut req, None, 0).await.is_err(), "nested={nested}");
    }
    // Text-only requests retain the learned ratio.
    let mut req = ModelRequest::new("model", "", vec![Message::user("x".repeat(8000))]);
    req.max_tokens = 256;
    assert!(super::window_fit::side_fits(&st, &mut req));
    std::env::remove_var("NEXO_DATA_DIR");
}

#[tokio::test]
#[allow(clippy::await_holding_lock)]
async fn admission_recovered_current_images_keep_their_reserve() {
    let _g = crate::DATA_DIR_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let d = tempfile::tempdir().unwrap();
    let rt = runtime_in(d.path()).await;
    let mut st = rt.state.lock().await;
    st.policy = Box::new(context::BuiltIn::lenient(""));
    st.limits.context_window = Some(2000);
    st.limits.max_output = None;
    st.system.clear();
    st.tok_ratio = Some(0.01);
    let image = Part::Image {
        source: nexo_core::message::ImageSource::Url { url: "https://example.invalid/image.png".into() },
    };
    let history = vec![
        Message::new(Role::User, vec![Part::text("old"), image.clone()]),
        Message::new(Role::Assistant, vec![Part::text("old answer")]),
        Message::new(Role::User, vec![Part::text("current"), image.clone(), image]),
    ];
    assert!(nexo_core::message::is_well_formed(&history));
    st.history.replace(history.clone());
    st.turn_start = 2;
    st.person_turn_version = Some(st.history.version());
    let mut req = ModelRequest::new("model", "", vec![Message::user("x".repeat(1_000_000))]);
    req.max_tokens = 256;
    assert!(super::window_fit::fit(&mut st, &mut req, None, 0).await.is_err());
    assert_eq!(
        req.messages[0].content,
        vec![Part::text("old"), Part::text("[Historical image content omitted to fit the context window.]")],
        "only historical images are removed"
    );
    assert_eq!(req.messages[2], history[2], "current images must survive recovery");
    assert!(nexo_core::message::is_well_formed(&req.messages));
    assert_eq!(st.history.to_vec(), history, "recovery must not modify stored history");
    std::env::remove_var("NEXO_DATA_DIR");
}

#[tokio::test]
#[allow(clippy::await_holding_lock)]
async fn admission_nested_historical_images_are_replaced_in_place() {
    let _g = crate::DATA_DIR_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let d = tempfile::tempdir().unwrap();
    let rt = runtime_in(d.path()).await;
    let mut st = rt.state.lock().await;
    st.policy = Box::new(context::BuiltIn::lenient(""));
    st.limits.context_window = Some(1000);
    st.system.clear();
    let image =
        Part::Image { source: nexo_core::message::ImageSource::Url { url: "https://example.invalid/old.png".into() } };
    let marker = Part::text("[Historical image content omitted to fit the context window.]");
    let nested = |content| Part::ToolResult {
        call_id: "inner".into(),
        name: Some("nested-read".into()),
        is_error: true,
        content,
    };
    let outer = |content| Part::ToolResult { call_id: "c".into(), name: Some("read".into()), is_error: false, content };
    let history = vec![
        Message::user("read"),
        Message::new(Role::Assistant, vec![Part::tool_call("c", "read", serde_json::json!({"path":"old"}))]),
        Message::tool_results(vec![outer(vec![
            Part::text("outer before"),
            image.clone(),
            nested(vec![
                Part::text("inner before"),
                image.clone(),
                image.clone(),
                Part::text("inner after"),
                image.clone(),
            ]),
            image.clone(),
            Part::text("outer after"),
        ])]),
        Message::user("current request"),
    ];
    assert!(nexo_core::message::is_well_formed(&history));
    st.history.replace(history.clone());
    st.turn_start = 3;
    st.person_turn_version = Some(st.history.version());
    let mut req = ModelRequest::new("m1", "", history.clone());
    req.max_tokens = 256;
    super::window_fit::fit(&mut st, &mut req, None, 0).await.unwrap();
    let mut expected = history.clone();
    expected[2] = Message::tool_results(vec![outer(vec![
        Part::text("outer before"),
        marker.clone(),
        nested(vec![Part::text("inner before"), marker.clone(), Part::text("inner after"), marker.clone()]),
        marker,
        Part::text("outer after"),
    ])]);
    assert_eq!(req.messages, expected, "only historical image runs are replaced, at each nesting level");
    assert!(nexo_core::message::is_well_formed(&req.messages));
    assert_eq!(st.history.to_vec(), history, "the raw transcript remains intact");
    std::env::remove_var("NEXO_DATA_DIR");
}

#[tokio::test]
#[allow(clippy::await_holding_lock)]
async fn admission_nested_images_in_paired_result_keep_their_reserve() {
    let _g = crate::DATA_DIR_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let d = tempfile::tempdir().unwrap();
    let rt = runtime_in(d.path()).await;
    let mut st = rt.state.lock().await;
    st.policy = Box::new(context::BuiltIn::lenient(""));
    st.limits.context_window = Some(2000);
    st.limits.max_output = None;
    st.system.clear();
    st.tok_ratio = Some(0.01);
    let image = Part::Image {
        source: nexo_core::message::ImageSource::Url { url: "https://example.invalid/image.png".into() },
    };
    let history = vec![
        Message::user("read"),
        Message::new(Role::Assistant, vec![Part::tool_call("c", "read", serde_json::json!({}))]),
        Message::tool_results(vec![Part::ToolResult {
            call_id: "c".into(),
            name: Some("read".into()),
            is_error: false,
            content: vec![
                Part::text("mixed"),
                Part::ToolResult {
                    call_id: "inner".into(),
                    name: Some("read".into()),
                    is_error: false,
                    content: vec![Part::text("nested"), image.clone(), image],
                },
            ],
        }]),
    ];
    assert!(nexo_core::message::is_well_formed(&history));
    st.history.replace(history.clone());
    st.turn_start = 0;
    st.person_turn_version = Some(st.history.version());
    let mut req = ModelRequest::new("model", "", history.clone());
    req.max_tokens = 256;
    assert!(!super::window_fit::side_fits(&st, &mut req));
    assert!(super::window_fit::fit(&mut st, &mut req, None, 0).await.is_err());
    assert_eq!(req.messages, history);
    assert_eq!(st.history.to_vec(), history);
    std::env::remove_var("NEXO_DATA_DIR");
}

#[tokio::test]
#[allow(clippy::await_holding_lock)]
async fn side_admission_respects_model_limit_and_discards_stale_ceiling() {
    let _g = crate::DATA_DIR_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let d = tempfile::tempdir().unwrap();
    let rt = runtime_in(d.path()).await;
    let mut st = rt.state.lock().await;
    let mut req = ModelRequest::new("model", "", vec![Message::user("hello")]);
    req.max_tokens = 200;
    st.limits.max_output = Some(100);
    for window in [Some(10_000), None] {
        st.limits.context_window = window;
        req.output_ceiling = Some(1);
        assert!(!super::window_fit::side_fits(&st, &mut req));
        assert_eq!(req.output_ceiling, Some(100));
        st.limits.max_output = Some(300);
        assert!(super::window_fit::side_fits(&st, &mut req));
        assert_eq!(req.output_ceiling, Some(300));
        st.limits.max_output = Some(100);
    }
    st.limits.context_window = None;
    st.limits.max_output = None;
    req.output_ceiling = Some(1);
    assert!(super::window_fit::side_fits(&st, &mut req));
    assert_eq!(req.output_ceiling, None);
    std::env::remove_var("NEXO_DATA_DIR");
}

/// Optional calls use the configured protocol and request model (not the active
/// target model), and low learned prose ratios cannot discount retained reserves.
#[tokio::test]
#[allow(clippy::await_holding_lock)]
async fn admission_opaque_side_fits_exception_boundaries() {
    let _g = crate::DATA_DIR_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let d = tempfile::tempdir().unwrap();
    let rt = runtime_in(d.path()).await;
    let mut st = rt.state.lock().await;
    st.limits.context_window = Some(2000);
    st.limits.max_output = Some(512);
    st.tok_ratio = Some(0.01);
    for protocol in ["anthropic", "openai-responses", "openai"] {
        let (name, mut provider, _) = st.target.get();
        provider.protocol = protocol.into();
        st.target.set(name, provider, "active-model-not-request-model");
        for kind in ["foreign", "foreign-redacted", "own", "legacy", "nested-foreign", "mixed"] {
            for large in [false, true] {
                // large is over the window even at four characters a token, the rate Anthropic's own thinking counts at
                let payload = "opaque_".repeat(if large { 2_000 } else { 1 });
                let foreign = Part::Reasoning {
                    text: "foreign text".into(),
                    signature: Some(payload.clone()),
                    encrypted: None,
                    model: Some("foreign-model".into()),
                };
                let own = Part::Reasoning {
                    text: "own text".into(),
                    signature: Some(payload.clone()),
                    encrypted: None,
                    model: (kind != "legacy").then(|| "request-model".into()),
                };
                let parts = match kind {
                    "foreign" => vec![foreign],
                    "foreign-redacted" => {
                        vec![Part::RedactedReasoning { data: payload, model: Some("foreign-model".into()) }]
                    }
                    "nested-foreign" => vec![Part::ToolResult {
                        call_id: "nested".into(),
                        name: Some("read".into()),
                        content: vec![foreign],
                        is_error: false,
                    }],
                    "mixed" => vec![foreign, own],
                    _ => vec![own],
                };
                let mut req = ModelRequest::new("request-model", "", vec![Message::new(Role::Assistant, parts)]);
                req.max_tokens = 256;
                let before = req.messages.clone();
                // admitted by what the body carries: what the adapter leaves out (thinking of another model, a
                // signature its protocol has no field for) takes nothing
                let (_, provider, _) = st.target.get();
                let carried =
                    nexo_providers::compiled::compile(&provider, &req).body.to_string().contains("opaque_opaque_");
                if protocol == "anthropic" && kind.starts_with("foreign") {
                    assert!(!carried, "{kind}: Anthropic is never sent another model's thinking");
                }
                let expected = !large || !carried;
                assert_eq!(super::window_fit::side_fits(&st, &mut req), expected, "{protocol}/{kind}/{large}");
                assert_eq!(req.messages, before, "admission must not mutate optional messages");
                assert_eq!(req.max_tokens, 256);
                if expected {
                    assert_eq!(req.output_ceiling, Some(512));
                } else {
                    assert_eq!(req.output_ceiling, Some(0));
                }
            }
        }
    }
    std::env::remove_var("NEXO_DATA_DIR");
}

#[tokio::test]
#[allow(clippy::await_holding_lock)]
async fn admission_image_recovery_trims_only_current_results() {
    let _g = crate::DATA_DIR_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let d = tempfile::tempdir().unwrap();
    let rt = runtime_in(d.path()).await;
    let mut st = rt.state.lock().await;
    st.policy = Box::new(context::BuiltIn::lenient(""));
    st.limits.context_window = Some(1500);
    st.system.clear();
    let mut old = Message::user("Never delete files.");
    old.content.push(Part::Image {
        source: nexo_core::message::ImageSource::Url { url: "https://example.invalid/old.png".into() },
    });
    let original = vec![
        old,
        Message::new(Role::Assistant, vec![Part::tool_call("prior", "read", serde_json::json!({}))]),
        Message::tool_results(vec![Part::tool_result("prior", "historical output must survive".repeat(12), false)]),
        Message::user("Read current data; keep instructions."),
        Message::new(Role::Assistant, vec![Part::tool_call("current", "read", serde_json::json!({"path":"data"}))]),
        Message::new(
            Role::User,
            vec![
                Part::tool_result("current", "x".repeat(20_000), true),
                Part::text("Internal instruction must survive."),
            ],
        ),
        Message::user("Queued instruction must survive."),
    ];
    st.history.replace(original.clone());
    st.turn_start = 3;
    st.person_turn_version = Some(st.history.version());
    let mut req = ModelRequest::new("m1", "", original.clone());
    req.max_tokens = 256;
    super::window_fit::fit(&mut st, &mut req, Some("request note"), 0).await.unwrap();
    let mut expected = original.clone();
    expected[0].content.pop();
    expected[0].content.push(Part::text("[Historical image content omitted to fit the context window.]"));
    let Part::ToolResult { content, .. } = &mut expected[5].content[0] else { unreachable!() };
    *content =
        vec![Part::text("[curator] Tool output omitted to fit the context window. Request a smaller range if needed.")];
    attach_hidden(&mut expected, "request note".into());
    assert_eq!(req.messages, expected);
    assert_eq!(st.history.to_vec(), original);
    assert!(nexo_core::message::is_well_formed(&req.messages));
    std::env::remove_var("NEXO_DATA_DIR");
}

#[tokio::test]
#[allow(clippy::await_holding_lock)]
async fn admission_current_foreign_signature_is_not_transmitted() {
    let _g = crate::DATA_DIR_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let d = tempfile::tempdir().unwrap();
    let rt = runtime_in(d.path()).await;
    let mut st = rt.state.lock().await;
    st.policy = Box::new(context::BuiltIn::lenient(""));
    st.limits.context_window = Some(2000);
    st.system.clear();
    for protocol in ["anthropic", "openai-responses", "openai"] {
        let (name, mut provider, _) = st.target.get();
        provider.protocol = protocol.into();
        st.target.set(name, provider, "m1");
        for foreign in [true, false] {
            let original = vec![
                Message::user("Preserve instructions."),
                Message::new(
                    Role::Assistant,
                    vec![
                        Part::Reasoning {
                            text: "thinking".into(),
                            signature: Some("s".repeat(40_000)),
                            encrypted: None,
                            model: Some(if foreign { "other" } else { "m1" }.into()),
                        },
                        Part::tool_call("c", "read", serde_json::json!({})),
                    ],
                ),
                Message::tool_results(vec![Part::tool_result("c", "short result", false)]),
            ];
            st.history.replace(original.clone());
            st.turn_start = 0;
            st.person_turn_version = Some(st.history.version());
            let mut req = ModelRequest::new("m1", "", original.clone());
            req.max_tokens = 256;
            let (_, provider, _) = st.target.get();
            let carried =
                nexo_providers::compiled::compile(&provider, &req).body.to_string().contains(&"s".repeat(1_000));
            if protocol == "anthropic" {
                assert_eq!(carried, !foreign, "Anthropic is sent its own signature, never another model's");
            }
            let allowed = !carried;
            assert_eq!(
                super::window_fit::fit(&mut st, &mut req, None, 0).await.is_ok(),
                allowed,
                "{protocol}/{foreign}"
            );
            assert_eq!(super::window_fit::side_fits(&st, &mut req), allowed, "side {protocol}/{foreign}");
            assert_eq!(req.messages, original);
            assert_eq!(st.history.to_vec(), original);
        }
    }
    std::env::remove_var("NEXO_DATA_DIR");
}

#[tokio::test]
#[allow(clippy::await_holding_lock)]
async fn admission_mixed_tool_result_trims_only_text_and_fails_if_opaque_still_overflows() {
    let _g = crate::DATA_DIR_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let d = tempfile::tempdir().unwrap();
    let rt = runtime_in(d.path()).await;
    let mut st = rt.state.lock().await;
    st.policy = Box::new(context::BuiltIn::lenient(""));
    st.limits.context_window = Some(4000);
    st.system.clear();
    for large in [false, true] {
        let image = Part::Image {
            source: nexo_core::message::ImageSource::Url { url: "https://example.invalid/current.png".into() },
        };
        let opaque = Part::RedactedReasoning {
            data: if large {
                (0..1500).map(|i| format!("{:x}", i * 2_654_435_761u64)).collect()
            } else {
                "small".into()
            },
            model: Some("m1".into()),
        };
        let original = vec![
            Message::user("inspect"),
            Message::new(Role::Assistant, vec![Part::tool_call("c", "read", serde_json::json!({}))]),
            Message::tool_results(vec![Part::ToolResult {
                call_id: "c".into(),
                name: Some("read".into()),
                content: vec![Part::text("a".repeat(12000)), image.clone(), Part::text("tail"), opaque.clone()],
                is_error: true,
            }]),
        ];
        st.history.replace(original.clone());
        st.turn_start = 0;
        st.person_turn_version = Some(st.history.version());
        let mut req = ModelRequest::new("m1", "", original.clone());
        req.max_tokens = 256;
        let result = super::window_fit::fit(&mut st, &mut req, None, 0).await;
        assert_eq!(result.is_err(), large, "{result:?}");
        if large {
            assert!(result.unwrap_err().to_string().contains("request over the window"));
        }
        let mut expected = original.clone();
        let Part::ToolResult { content, .. } = &mut expected[2].content[0] else { unreachable!() };
        *content = vec![
            Part::text("[curator] Tool output omitted to fit the context window. Request a smaller range if needed."),
            image,
            opaque,
        ];
        assert_eq!(req.messages, expected);
        assert_eq!(st.history.to_vec(), original);
    }
    std::env::remove_var("NEXO_DATA_DIR");
}

#[tokio::test]
#[allow(clippy::await_holding_lock)]
async fn admission_multiple_mixed_results_incrementally_fit_same_message() {
    let _g = crate::DATA_DIR_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let d = tempfile::tempdir().unwrap();
    let rt = runtime_in(d.path()).await;
    let mut st = rt.state.lock().await;
    st.policy = Box::new(context::BuiltIn::lenient(""));
    st.limits.context_window = Some(7000);
    st.system.clear();
    let (name, mut provider, _) = st.target.get();
    provider.protocol = "openai".into();
    st.target.set(name, provider, "m1");
    let image = Part::Image {
        source: nexo_core::message::ImageSource::Url { url: "https://example.invalid/current.png".into() },
    };
    let opaque = Part::RedactedReasoning { data: "opaque".into(), model: Some("m1".into()) };
    let original = vec![
        Message::user("inspect"),
        Message::new(
            Role::Assistant,
            (0..3).map(|i| Part::tool_call(format!("c{i}"), "read", serde_json::json!({}))).collect(),
        ),
        Message::tool_results(vec![
            Part::ToolResult {
                call_id: "c0".into(),
                name: Some("read".into()),
                content: vec![image.clone(), Part::text("a".repeat(12000)), opaque.clone(), Part::text("tail")],
                is_error: false,
            },
            Part::ToolResult {
                call_id: "c1".into(),
                name: Some("read".into()),
                content: vec![opaque.clone(), Part::text("b".repeat(10000)), image.clone(), Part::text("tail")],
                is_error: true,
            },
            Part::tool_result("c2", "c".repeat(3000), false),
        ]),
    ];
    st.history.replace(original.clone());
    st.turn_start = 0;
    st.person_turn_version = Some(st.history.version());
    let mut req = ModelRequest::new("m1", "", original.clone());
    req.max_tokens = 256;
    super::window_fit::fit(&mut st, &mut req, None, 0).await.unwrap();
    let marker =
        Part::text("[curator] Tool output omitted to fit the context window. Request a smaller range if needed.");
    let mut expected = original.clone();
    let Part::ToolResult { content, .. } = &mut expected[2].content[0] else { unreachable!() };
    *content = vec![image.clone(), marker.clone(), opaque.clone()];
    let Part::ToolResult { content, .. } = &mut expected[2].content[1] else { unreachable!() };
    *content = vec![opaque.clone(), marker, image];
    assert_eq!(req.messages, expected);
    assert_eq!(st.history.to_vec(), original);
    assert_eq!(st.est_sent, nexo_core::message::estimate_tokens(&expected));
    assert!(st.sent.upper + u64::from(req.max_tokens) <= 7000, "{:?}", st.sent);
    assert_eq!(req.max_tokens, 256);
    assert!(nexo_core::message::is_well_formed(&req.messages));
    std::env::remove_var("NEXO_DATA_DIR");
}

#[tokio::test]
#[allow(clippy::await_holding_lock)]
async fn compact_recovery_survives_interruption_and_late_old_writer() {
    let _g = crate::DATA_DIR_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let d = tempfile::tempdir().unwrap();
    let rt = runtime_in(d.path()).await;
    let mut st = rt.state.lock().await;
    st.client = Arc::new(SummaryClient);
    st.policy = Box::new(crate::context::BuiltIn::new("").unwrap());
    let old = vec![
        Message::user("Never delete the logs."),
        Message::assistant("Understood."),
        Message::user("Continue work."),
        Message::assistant("Ok."),
    ];
    for m in &old {
        st.session.append(m).unwrap();
    }
    st.history.replace(old.clone());
    st.policy.view(0, &old).await.unwrap();
    let old_snapshot = st.policy.save().unwrap()();
    let path = st.session.path().to_path_buf();
    assert!(compact_locked(&mut st, 2, &CancellationToken::new()).await);
    let replacement = Session::open_path(&path).unwrap().messages().to_vec();
    // Simulate a delayed background save and a restart immediately after the session rename.
    crate::context::saved::write(&path, Box::new(move || old_snapshot)).unwrap();
    st.history.replace(replacement.clone());
    st.policy = Box::new(crate::context::BuiltIn::new("").unwrap());
    super::saved_state::load(&mut st);
    let view = st.policy.view(0, &replacement).await.unwrap();
    assert!(view.messages.iter().any(|m| m.text().contains("Never delete the logs.")));
    std::env::remove_var("NEXO_DATA_DIR");
}

#[tokio::test]
#[allow(clippy::await_holding_lock)]
async fn compact_snapshot_write_failure_does_not_replace_session() {
    let _g = crate::DATA_DIR_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let old =
        vec![Message::user("Never delete the logs."), Message::assistant("Understood."), Message::user("Continue.")];
    // A first, identical compaction in a scratch session reveals the recovery slot's name, which depends
    // only on the history (the same summary gives the same one).
    let slot_suffix = {
        let d = tempfile::tempdir().unwrap();
        let rt = runtime_in(d.path()).await;
        let mut st = rt.state.lock().await;
        st.client = Arc::new(SummaryClient);
        st.policy = Box::new(crate::context::BuiltIn::new("").unwrap());
        for m in &old {
            st.session.append(m).unwrap();
        }
        st.history.replace(old.clone());
        st.policy.view(0, &old).await.unwrap();
        let path = st.session.path().to_path_buf();
        assert!(compact_locked(&mut st, 2, &CancellationToken::new()).await);
        let prefix = format!("{}.curator.compact.", path.file_name().unwrap().to_str().unwrap());
        let slot = std::fs::read_dir(path.parent().unwrap())
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
            .find(|n| n.starts_with(&prefix) && !n.ends_with(".tmp"))
            .expect("the compaction left no recovery slot");
        slot[path.file_name().unwrap().to_str().unwrap().len() - "jsonl".len()..].to_string()
    };
    let d = tempfile::tempdir().unwrap();
    let rt = runtime_in(d.path()).await;
    let mut st = rt.state.lock().await;
    st.client = Arc::new(SummaryClient);
    st.policy = Box::new(crate::context::BuiltIn::new("").unwrap());
    for m in &old {
        st.session.append(m).unwrap();
    }
    st.history.replace(old.clone());
    st.policy.view(0, &old).await.unwrap();
    let path = st.session.path().to_path_buf();
    // A non-empty directory in the recovery slot's place makes committing it fail on every platform
    // (renaming a directory that holds open files is refused on Windows, so the parent is left alone).
    let slot = path.with_extension(&slot_suffix);
    std::fs::create_dir(&slot).unwrap();
    std::fs::write(slot.join("occupied"), b"x").unwrap();
    assert!(!compact_locked(&mut st, 2, &CancellationToken::new()).await);
    assert_eq!(st.history.to_vec(), old);
    assert_eq!(st.session.messages(), old);
    std::fs::remove_dir_all(&slot).unwrap();
    assert_eq!(Session::open_path(&path).unwrap().messages(), old);
    std::env::remove_var("NEXO_DATA_DIR");
}

struct SummaryClient;

#[async_trait::async_trait]
impl ModelClient for SummaryClient {
    async fn stream(&self, _: &ProviderConfig, _: &ModelRequest, _: u32) -> Result<EventStream, ProviderError> {
        Ok(Box::pin(futures::stream::iter(vec![StreamEvent::TextDelta("summary".into())])))
    }
}

#[tokio::test]
#[allow(clippy::await_holding_lock)]
async fn compact_rewrite_io_failure_keeps_history_and_indices() {
    let _g = crate::DATA_DIR_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let d = tempfile::tempdir().unwrap();
    let rt = runtime_in(d.path()).await;
    let mut st = rt.state.lock().await;
    st.client = Arc::new(SummaryClient);
    let history = vec![Message::user("task"), Message::assistant("work"), Message::user("next")];
    for message in &history {
        st.session.append(message).unwrap();
    }
    st.history.replace(history.clone());
    st.checkpoints.push((2, PathBuf::from("test"), None));
    st.turn_start = 2;
    st.person_at = 2;
    let path = st.session.path().to_path_buf();
    let tmp = path.with_extension(format!("jsonl.{}.tmp", std::process::id()));
    std::fs::create_dir(&tmp).unwrap();
    assert!(!compact_locked(&mut st, 2, &CancellationToken::new()).await);
    assert_eq!(st.history.to_vec(), history);
    assert_eq!(st.session.messages(), history);
    assert_eq!(st.checkpoints[0].0, 2);
    assert_eq!((st.turn_start, st.person_at), (2, 2));
    assert_eq!(Session::open_path(&path).unwrap().messages(), history);
    std::fs::remove_dir(tmp).unwrap();
    std::env::remove_var("NEXO_DATA_DIR");
}

#[tokio::test]
#[allow(clippy::await_holding_lock)]
async fn compact_reopen_failure_keeps_replaced_file_and_memory_aligned() {
    let _g = crate::DATA_DIR_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let d = tempfile::tempdir().unwrap();
    let rt = runtime_in(d.path()).await;
    let mut st = rt.state.lock().await;
    let (mut handle, ends) = channels();
    st.events = ends.events;
    st.client = Arc::new(SummaryClient);
    let history = vec![Message::user("task"), Message::assistant("work"), Message::user("next")];
    for message in &history {
        st.session.append(message).unwrap();
    }
    st.session.hold_output("held-call", &nexo_core::tool::ToolOutput::ok("held output"));
    st.history.replace(history.clone());
    st.turn_start = 2;
    st.person_at = 2;
    let path = st.session.path().to_path_buf();
    crate::session::FAIL_REOPEN.with(|f| f.set(true));
    let result = compact_locked(&mut st, 2, &CancellationToken::new()).await;
    crate::session::FAIL_REOPEN.with(|f| f.set(false));
    assert!(result);
    assert_ne!(st.history.to_vec(), history);
    assert_eq!(st.session.messages(), st.history.to_vec());
    assert_eq!(Session::open_path(&path).unwrap().messages(), st.history.to_vec());
    assert_eq!((st.turn_start, st.person_at), (0, 0));
    assert!(std::iter::from_fn(|| handle.events.try_recv().ok()).any(|e| matches!(e, AgentEvent::Compacted { .. })));

    // Losing our lock after the rename must not make our own replacement look like another writer's.
    std::fs::remove_file(path.with_extension("jsonl.lock")).unwrap();
    let next = Message::tool_results(vec![Part::tool_result("held-call", "held output", false)]);
    st.session.append(&next).unwrap();
    assert!(!st.session.is_lost());
    let text = std::fs::read_to_string(&path).unwrap();
    assert_eq!(text.matches(r#"{"type":"tool_output""#).count(), 1, "{text}");
    assert_eq!(Session::open_path(&path).unwrap().messages().last(), Some(&next));
    std::env::remove_var("NEXO_DATA_DIR");
}

#[tokio::test]
#[allow(clippy::await_holding_lock)]
async fn rewind_reopen_failure_keeps_history_aligned_and_recovers_after_lock_loss() {
    let _g = crate::DATA_DIR_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let d = tempfile::tempdir().unwrap();
    let rt = runtime_in(d.path()).await;
    let (mut handle, ends) = channels();
    let history = vec![Message::user("task"), Message::assistant("work"), Message::user("next")];
    let path = {
        let mut st = rt.state.lock().await;
        st.events = ends.events;
        for message in &history {
            st.session.append(message).unwrap();
        }
        st.history.replace(history.clone());
        st.turn_start = 2;
        st.person_at = 2;
        st.session.path().to_path_buf()
    };
    crate::session::FAIL_REOPEN.with(|f| f.set(true));
    super::commands::rewind(&rt.state, 2).await;
    crate::session::FAIL_REOPEN.with(|f| f.set(false));
    let mut st = rt.state.lock().await;
    assert_eq!(st.history.to_vec(), history[..2]);
    assert_eq!(st.session.messages(), &history[..2]);
    assert_eq!(Session::open_path(&path).unwrap().messages(), &history[..2]);
    assert_eq!((st.turn_start, st.person_at), (0, 0));
    let events: Vec<_> = std::iter::from_fn(|| handle.events.try_recv().ok()).collect();
    assert!(events.iter().any(|e| matches!(e, AgentEvent::Notice { level: Level::Warn, text, .. } if text.contains("rewound") && text.contains("reopen"))));
    assert!(!events
        .iter()
        .any(|e| matches!(e, AgentEvent::Notice { level: Level::Error, text, .. } if text.contains("cannot rewind"))));
    assert!(events.iter().any(|e| matches!(e, AgentEvent::HistoryCleared)));

    std::fs::remove_file(path.with_extension("jsonl.lock")).unwrap();
    let next = Message::user("after rewind");
    st.session.append(&next).unwrap();
    assert!(!st.session.is_lost());
    let mut expected = history[..2].to_vec();
    expected.push(next);
    assert_eq!(Session::open_path(&path).unwrap().messages(), expected);
    std::env::remove_var("NEXO_DATA_DIR");
}

/// The curator's own view is measured in its estimate; admission counts images and opaque reasoning stricter, so a
/// view can pass the window by a little. With images in the history the request is not refused then: the fitting
/// curator cuts it again under the window (the view that went over is the request as built here).
#[tokio::test]
#[allow(clippy::await_holding_lock)]
async fn a_curator_view_that_passes_the_window_by_a_little_is_cut_again_not_refused() {
    let _g = crate::DATA_DIR_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let d = tempfile::tempdir().unwrap();
    let rt = runtime_in(d.path()).await;
    let mut st = rt.state.lock().await;
    st.policy = Box::new(context::BuiltIn::lenient(""));
    assert!(st.policy.fits_window());
    st.limits.context_window = Some(8000);
    st.limits.max_output = None;
    st.system = "You are a test.".into();
    let image =
        Part::Image { source: nexo_core::message::ImageSource::Url { url: "https://example.invalid/shot.png".into() } };
    let big = "fn main() { println!(\"line\"); }\n".repeat(1200);
    st.history.replace(vec![
        Message::new(Role::User, vec![Part::text("look at this screenshot"), image]),
        Message::assistant("I see a login form."),
        Message::user("read big.rs"),
        Message::new(
            Role::Assistant,
            vec![Part::text("reading it"), Part::tool_call("c1", "read", serde_json::json!({"path": "big.rs"}))],
        ),
        Message::tool_results(vec![Part::tool_result("c1", big.clone(), false)]),
        Message::assistant("read it"),
        Message::user("now say hi"),
    ]);
    st.turn_start = 6;
    let (_, _, model) = st.target.get();
    let mut req = ModelRequest::new(model, st.system.clone(), st.history.to_vec());
    req.max_tokens = 256;
    super::window_fit::fit(&mut st, &mut req, None, 0).await.expect("cut again, not refused");
    let sent = serde_json::to_string(&req.messages).unwrap();
    assert!(!sent.contains(&big), "the 38 000-char result went whole");
    assert!(sent.contains("now say hi"), "the person's newest words go as written");
    assert!(st.est_sent < 8000, "{} estimated tokens", st.est_sent);
    std::env::remove_var("NEXO_DATA_DIR");
}

/// Offline diagnostic; takes a scratch copy, never the live session directory.
#[tokio::test]
#[ignore]
#[allow(clippy::await_holding_lock)]
async fn copied_session_admission_diagnostic() {
    let _g = crate::DATA_DIR_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let path = std::env::var("NEXO_REPRO_SESSION").expect("scratch session path");
    assert!(!path.contains("/.nexo/"));
    let lines: Vec<serde_json::Value> =
        std::fs::read_to_string(path).unwrap().lines().map(|l| serde_json::from_str(l).unwrap()).collect();
    let messages: Vec<Message> = lines
        .iter()
        .filter(|v| v["type"] == "message")
        .map(|v| serde_json::from_value(v["message"].clone()).unwrap())
        .collect();
    let d = tempfile::tempdir().unwrap();
    let rt = runtime_in(d.path()).await;
    let mut st = rt.state.lock().await;
    let mut cfg = ProviderConfig::new("openai-responses", "http://offline.invalid", None);
    cfg.models = vec!["gpt-6.2-astra".into()];
    st.target = Target::new("codex", cfg.clone(), "gpt-6.2-astra");
    st.limits.context_window = Some(272_000);
    st.history.replace(messages.clone());
    st.policy = Box::new(context::BuiltIn::lenient("relations=1"));
    st.system = "s".repeat(4_799 * 4);
    st.tools = nexo_tools::builtin();
    let view = start::view_now(&mut st, 0).await;
    println!("RAW messages={} latest_person={:?} estimate={} CURATOR messages={} latest_person={:?} estimate={} view_tokens={}", messages.len(), nexo_core::message::latest_person(&messages), nexo_core::message::estimate_tokens(&messages), view.messages.len(), nexo_core::message::latest_person(&view.messages), nexo_core::message::estimate_tokens(&view.messages), view.tokens);
    let mut req = ModelRequest::new("gpt-6.2-astra", st.system.clone(), view.messages);
    req.tools = st.tools.specs();
    req.max_tokens = 256;
    let old_opaque: u64 = req
        .messages
        .iter()
        .flat_map(|m| &m.content)
        .filter(|p| {
            matches!(p, Part::Reasoning { .. } | Part::RedactedReasoning { .. }) && !p.is_foreign_reasoning(&req.model)
        })
        .map(|p| serde_json::to_vec(p).unwrap().len() as u64)
        .sum();
    println!(
        "OLD_ALGORITHM conversation={} opaque_reserve={} total_with_reported_fixed_and_reply={}",
        nexo_core::message::estimate_tokens(&req.messages) + old_opaque,
        old_opaque,
        nexo_core::message::estimate_tokens(&req.messages) + old_opaque + 4_799 + 13_908 + 256
    );
    let body = nexo_providers::openai_responses::OpenAiResponses::body(&cfg, &req);
    println!(
        "WIRE bytes={} input_bytes={} reasoning_items={}",
        serde_json::to_vec(&body).unwrap().len(),
        serde_json::to_vec(&body["input"]).unwrap().len(),
        body["input"].as_array().unwrap().iter().filter(|p| p["type"] == "reasoning").count()
    );
    for (i, m) in req.messages.iter().enumerate() {
        let parts: Vec<_> = m
            .content
            .iter()
            .map(|p| {
                let v = serde_json::to_value(p).unwrap();
                (v["type"].as_str().unwrap().to_string(), serde_json::to_vec(p).unwrap().len())
            })
            .collect();
        println!(
            "MESSAGE {} {:?} generic={} opaque={} parts={:?}",
            i + 1,
            m.role,
            nexo_core::message::message_tokens(m),
            nexo_core::message::reasoning_tokens(m),
            parts
        );
    }
    let result = super::window_fit::fit(&mut st, &mut req, None, 0).await;
    println!(
        "FIT result={result:?} est_sent={} system={} tools={} conversation={} reply={}",
        st.est_sent,
        req.system.len() / 4,
        serde_json::to_vec(&req.tools).unwrap().len() / 4,
        st.est_sent.saturating_sub(start::fixed_tokens(&req.system, &req.tools)),
        req.max_tokens
    );
    std::env::remove_var("NEXO_DATA_DIR");
}

#[tokio::test]
async fn curator_preserves_person_frontier_after_results_for_admission_and_wire() {
    let opaque = Part::Reasoning {
        text: "summary".into(),
        signature: None,
        encrypted: Some("E".repeat(300_000)),
        model: Some("m".into()),
    };
    let history = vec![
        Message::user("Inspect the report."),
        Message::new(Role::Assistant, vec![opaque, Part::tool_call("c", "read", serde_json::json!({}))]),
        Message::tool_results(vec![Part::tool_result("c", "report", false)]),
        Message::user("Continue with the report."),
    ];
    let mut curator = context::BuiltIn::lenient("relations=1");
    let view = curator.view(0, &history).await.unwrap();
    assert_eq!(nexo_core::message::latest_person(&view.messages), Some(view.messages.len() - 1));
    let req = ModelRequest::new("m", "", view.messages);
    let cfg = ProviderConfig::new("openai-responses", "http://offline.invalid", None);
    let body = nexo_providers::openai_responses::OpenAiResponses::body(&cfg, &req);
    assert!(!serde_json::to_string(&body).unwrap().contains("encrypted_content"));
    assert!(nexo_core::message::estimate_tokens(&req.messages) < 1000);
}

#[tokio::test]
#[allow(clippy::await_holding_lock)]
async fn admission_curated_turn_does_not_inflate_opaque_by_ratio_or_restore_huge_raw_history() {
    let _g = crate::DATA_DIR_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let d = tempfile::tempdir().unwrap();
    let rt = runtime_in(d.path()).await;
    let mut st = rt.state.lock().await;
    let (name, mut provider, _) = st.target.get();
    provider.protocol = "openai-responses".into();
    st.target.set(name, provider, "m1");
    st.policy = Box::new(context::BuiltIn::lenient(""));
    st.limits.context_window = Some(20_000);
    st.system.clear();
    // High prose ratio must not also multiply the 1-byte/token opaque reasoning reserve above 1:1.
    st.tok_ratio = Some(1.9);

    // old replies as dense as code or logs: no tokenizer counts them for less than their length says
    let filler: String = (0..1_500u64).map(|k| format!("{:08x}", k.wrapping_mul(2_654_435_761))).collect();
    // Case 1: text-only history with an oversized anchor + RACE-curated current turn (birth-squeezed
    // result + evidence tail + 8k encrypted reasoning). Drops the anchor prefix via curated_turn_boundary.
    let anchor_text: String = (0..6_000).map(|i| format!("anchor {i} ")).collect();
    let big_anchor = Message::user(anchor_text.clone());
    let mut history = vec![big_anchor.clone()];
    for i in 0..8 {
        history.push(Message::assistant(format!("historical reply {i}: {filler}")));
        history.push(Message::user(format!("historical follow-up {i}")));
    }
    st.turn_start = history.len();
    let ask = Message::user("finish the deploy");
    let encrypted = Part::Reasoning {
        text: String::new(),
        signature: None,
        encrypted: Some("E".repeat(8_000)),
        model: Some("m1".into()),
    };
    let call = Message::new(
        Role::Assistant,
        vec![encrypted, Part::tool_call("c1", "bash", serde_json::json!({"command": "ls"}))],
    );
    let raw_result = Message::tool_results(vec![Part::tool_result("c1", "raw stdout\n".repeat(400), false)]);
    history.extend([ask.clone(), call.clone(), raw_result]);
    st.history.replace(history);
    st.person_turn_version = Some(st.history.version());

    let curated_result = Message::new(
        Role::User,
        vec![
            Part::tool_result("c1", "[curator] squeezed stdout", false),
            Part::text("Context from earlier in this session:\n- prior note"),
        ],
    );
    let mut req = ModelRequest::new("m1", "", vec![big_anchor, ask.clone(), call.clone(), curated_result]);
    req.max_tokens = 256;

    super::window_fit::fit(&mut st, &mut req, None, 0)
        .await
        .expect("curated turn must fit by dropping the oversized anchor prefix");
    // The fit view runs the turn's own engine: the oversized anchor and the old replies come cut short with a
    // notice (never whole), and the current turn is last, as it was.
    let n = req.messages.len();
    assert_eq!(req.messages[n - 3], ask, "the current turn is intact: {:?}", req.messages.len());
    assert_eq!(req.messages[n - 2], call);
    let sent = serde_json::to_string(&req.messages).unwrap();
    assert!(!sent.contains(&anchor_text), "oversized anchor must not go whole");
    assert!(!sent.contains(&filler), "raw history must not be restored");
    assert!(nexo_core::message::estimate_tokens(&req.messages) < 20_000, "the view holds the window");
    assert!(nexo_core::message::is_well_formed(&req.messages));

    // Case 2: huge raw history WITH an evicted historical screenshot, plus an image-free curated view
    // whose current-turn tool_result overflows the window. Must NOT restore raw history and must fit
    // by trimming ONLY the current-turn tool_result text while preserving the curated prefix.
    let small_anchor = Message::user("keep project anchor");
    let old_img =
        Part::Image { source: nexo_core::message::ImageSource::Url { url: "https://example.invalid/old.png".into() } };
    let mut hist2 = vec![small_anchor.clone(), Message::new(Role::User, vec![Part::text("old shot"), old_img])];
    for i in 0..8 {
        hist2.push(Message::assistant(format!("historical reply {i}: {filler}")));
        hist2.push(Message::user(format!("historical follow-up {i}")));
    }
    st.turn_start = hist2.len();
    let huge_cur_result = Message::tool_results(vec![Part::tool_result(
        "c1",
        (0..2400).map(|i| format!("deploy log line #{i:04}: unique payload\n")).collect::<String>(),
        false,
    )]);
    hist2.extend([ask.clone(), call.clone(), huge_cur_result.clone()]);
    st.history.replace(hist2);
    st.person_turn_version = Some(st.history.version());
    st.fit_view = None;

    let mut req2 = ModelRequest::new("m1", "", vec![small_anchor.clone(), ask.clone(), call.clone(), huge_cur_result]);
    req2.max_tokens = 256;
    super::window_fit::fit(&mut st, &mut req2, None, 0)
        .await
        .expect("image-free curated view must trim oversized current-turn result rather than restoring raw history");
    // the fit view runs the turn's own engine: old replies come cut short, never whole, and the turn is last
    let n2 = req2.messages.len();
    assert_eq!(req2.messages[0], small_anchor, "the first message stays intact");
    assert_eq!(req2.messages[n2 - 3], ask);
    let sent2 = serde_json::to_string(&req2.messages).unwrap();
    assert!(!sent2.contains("old.png"), "evicted historical image must not return");
    assert!(!sent2.contains(&filler), "raw history must not be restored whole");
    // the turn's own engine shortens the oversized result itself, with its notice, instead of the guard's omission text
    assert!(sent2.contains("[curator] characters"), "current-turn result should be trimmed");
    assert!(!sent2.contains("deploy log line #1100"), "the middle of the result is left out");
    assert!(nexo_core::message::is_well_formed(&req2.messages));
    std::env::remove_var("NEXO_DATA_DIR");
}

#[tokio::test]
#[allow(clippy::await_holding_lock)]
async fn anthropic_historical_signed_thinking_evicted_before_window_fit() {
    let _g = crate::DATA_DIR_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let d = tempfile::tempdir().unwrap();
    let rt = runtime_in(d.path()).await;
    let mut st = rt.state.lock().await;
    let (name, mut provider, _) = st.target.get();
    provider.protocol = "anthropic".into();
    st.target.set(name, provider, "claude-opus-5-5");
    st.limits.context_window = Some(120_000);
    st.limits.max_output = Some(16_000);
    st.system = "You are a helpful coding assistant.".into();
    // Low learned prose ratio must not inflate RACE's ceiling above the window when opaque
    // Anthropic thinking blocks are present.
    st.tok_ratio = Some(0.75);

    let anchor = Message::user("session anchor");
    let old_img =
        Part::Image { source: nexo_core::message::ImageSource::Url { url: "https://example.invalid/shot.png".into() } };
    let mut history = vec![anchor.clone(), Message::new(Role::User, vec![Part::text("early shot"), old_img])];
    // 14 historical Claude Opus 5.5 turns each carrying ~88 KB of signed thinking: ~22k tokens each at the four
    // characters a token Anthropic's own thinking counts at, ~308k in all against a 120k window.
    for i in 0..14 {
        history.push(Message::new(
            Role::Assistant,
            vec![
                Part::Reasoning {
                    text: format!("thought {i}: {}", "t".repeat(40_000)),
                    signature: Some("S".repeat(48_000)),
                    encrypted: None,
                    model: Some("claude-opus-5-5".into()),
                },
                Part::text(format!("historical opus answer {i}")),
            ],
        ));
        history.push(Message::user(format!("historical prompt {i}")));
    }
    // 4 recent turns from another model (foreign reasoning omitted by Anthropic serializer).
    for i in 0..4 {
        history.push(Message::new(
            Role::Assistant,
            vec![
                Part::Reasoning {
                    text: String::new(),
                    signature: Some("rs_id".into()),
                    encrypted: Some("E".repeat(12_000)),
                    model: Some("gpt-6.2-sol".into()),
                },
                Part::text(format!("recent foreign answer {i}")),
            ],
        ));
        history.push(Message::user(format!("recent prompt {i}")));
    }
    history.push(Message::assistant("latest assistant reply"));
    st.turn_start = history.len();
    let final_ask = Message::user("design the new multi-agent coordinator");
    history.push(final_ask.clone());
    st.history.replace(history);
    st.person_turn_version = Some(st.history.version());

    // 1. Default RACE policy accounts for historical Anthropic signed thinking and fits on the first pass.
    st.policy = Box::new(context::BuiltIn::lenient(""));
    let view = start::view_now(&mut st, 0).await;
    assert!(view.tokens < 120_000, "RACE view must account for historical signed thinking: {}", view.tokens);
    let mut req = ModelRequest::new("claude-opus-5-5", st.system.clone(), view.messages);
    req.max_tokens = 16_000;
    super::window_fit::fit(&mut st, &mut req, None, 0)
        .await
        .expect("RACE view with historical Anthropic thinking must fit cleanly");
    assert!(req.messages.contains(&final_ask), "latest human ask must stay intact");
    assert!(nexo_core::message::is_well_formed(&req.messages));
    let sent = serde_json::to_string(&req.messages).unwrap();
    assert!(!sent.contains("shot.png"), "evicted historical image must stay out");

    // 2. Plain policy fallback through window_fit::curator_view also converges via overhead-aware
    // legacy engine + proportional cap shrinking instead of collapsing to cur.window(1).
    st.policy = Box::new(context::Plain::default());
    st.fit_view = None;
    let mut plain_req = ModelRequest::new("claude-opus-5-5", st.system.clone(), st.history.to_vec());
    plain_req.max_tokens = 16_000;
    super::window_fit::fit(&mut st, &mut plain_req, None, 0)
        .await
        .expect("plain fallback through curator_view must fit historical Anthropic thinking");
    assert!(plain_req.messages.contains(&final_ask));
    assert!(nexo_core::message::is_well_formed(&plain_req.messages));
    std::env::remove_var("NEXO_DATA_DIR");
}

#[tokio::test]
#[allow(clippy::await_holding_lock)]
async fn history_repair_is_persisted_and_does_not_repeat_on_resume() {
    let _g = crate::DATA_DIR_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let d = tempfile::tempdir().unwrap();
    let rt = runtime_in(d.path()).await;
    let mut st = rt.state.lock().await;
    let orphan = Message::tool_results(vec![Part::tool_result("synthetic-orphan", "kept result", false)]);
    st.session.append(&orphan).unwrap();
    st.history.push(orphan);
    commands::close_open_calls(&mut st);
    assert!(nexo_core::message::is_well_formed(&st.history.to_vec()));
    let path = st.session.path().to_path_buf();
    let back = crate::session::Session::open_path(&path).unwrap();
    let (messages, fixes) = nexo_core::message::well_formed(back.messages().to_vec());
    assert!(fixes.is_empty());
    assert!(messages.iter().any(|m| m.text().contains("kept result")));
    commands::close_open_calls(&mut st);
    assert_eq!(crate::session::Session::open_path(&path).unwrap().messages(), messages);
}

#[tokio::test]
#[allow(clippy::await_holding_lock)]
async fn paged_image_turn_after_jobs_notice_keeps_curated_request() {
    struct Paged(Vec<Message>);
    #[async_trait::async_trait]
    impl ContextPolicy for Paged {
        fn name(&self) -> &str {
            "paged"
        }
        fn fits_window(&self) -> bool {
            true
        }
        fn reset(&mut self) {}
        async fn view(&mut self, _: u64, _: &[Message]) -> anyhow::Result<View> {
            Ok(View {
                messages: self.0.clone(),
                tokens: nexo_core::message::estimate_tokens(&self.0),
                note: None,
                memory: None,
                trailing_ephemeral: 0,
            })
        }
    }
    let _g = crate::DATA_DIR_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let d = tempfile::tempdir().unwrap();
    let rt = runtime_in(d.path()).await;
    let mut st = rt.state.lock().await;
    st.system.clear();
    st.limits.context_window = Some(8_000);
    let ask = Message::user("Inspect the images and continue.");
    let mut history = vec![ask.clone()];
    for i in 0..40 {
        history.push(Message::assistant(format!("old reply {i}: {}", "x".repeat(8_000))));
        history.push(Message::user(format!("follow-up {i}")));
    }
    let call = Message::new(Role::Assistant, vec![Part::tool_call("picture", "read", serde_json::json!({}))]);
    let result = Message::tool_results(vec![Part::ToolResult {
        call_id: "picture".into(),
        name: Some("read".into()),
        is_error: false,
        content: vec![
            Part::text("PNG screenshot"),
            Part::Image {
                source: nexo_core::message::ImageSource::Url { url: "https://example.invalid/current.png".into() },
            },
        ],
    }]);
    let jobs = Message::user("[background jobs ended] synthetic job finished");
    history.extend([call.clone(), result.clone(), jobs.clone()]);
    st.history.replace(history.clone());
    st.turn_start = 0;
    st.person_turn_version = Some(st.history.version());
    let curated = vec![ask, call, result.clone(), jobs];
    st.policy = Box::new(Paged(curated.clone()));
    let view = start::view_now(&mut st, 0).await;
    assert_eq!(view.messages, curated, "paging text must not trigger raw-history fallback");
    assert!(!st.view_failed);
    let mut req = ModelRequest::new("m1", "", view.messages);
    req.max_tokens = 256;
    super::window_fit::fit(&mut st, &mut req, None, 0).await.unwrap();
    assert_eq!(req.messages, curated);
    assert!(st.est_sent + u64::from(req.max_tokens) <= 8_000);
    // Missing current media still fails closed.
    let mut missing = curated.clone();
    missing.remove(2);
    st.policy = Box::new(Paged(missing));
    assert_eq!(start::view_now(&mut st, 0).await.messages, history);
    assert!(st.view_failed);
    std::env::remove_var("NEXO_DATA_DIR");
}

#[tokio::test]
#[allow(clippy::await_holding_lock)]
async fn an_answered_image_result_masked_later_in_the_same_turn_keeps_the_curated_view() {
    struct Paged(Vec<Message>);
    #[async_trait::async_trait]
    impl ContextPolicy for Paged {
        fn name(&self) -> &str {
            "paged"
        }
        fn fits_window(&self) -> bool {
            true
        }
        fn reset(&mut self) {}
        async fn view(&mut self, _: u64, _: &[Message]) -> anyhow::Result<View> {
            Ok(View {
                messages: self.0.clone(),
                tokens: nexo_core::message::estimate_tokens(&self.0),
                note: None,
                memory: None,
                trailing_ephemeral: 0,
            })
        }
    }
    let _g = crate::DATA_DIR_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let d = tempfile::tempdir().unwrap();
    let rt = runtime_in(d.path()).await;
    let mut st = rt.state.lock().await;
    st.system.clear();
    let read = |id: &str, url: &str| {
        Message::tool_results(vec![Part::ToolResult {
            call_id: id.into(),
            name: Some("read".into()),
            is_error: false,
            content: vec![Part::text("PNG screenshot"), Part::Image { source: ImageSource::Url { url: url.into() } }],
        }])
    };
    let call = |id: &str| Message::new(Role::Assistant, vec![Part::tool_call(id, "read", serde_json::json!({}))]);
    let ask = Message::user("Look at the screenshot and fix the layout.");
    // round 1 reads an image; the model answers it and goes on in later rounds of the same turn
    let first = read("shot", "https://example.invalid/shot.png");
    let answer = Message::new(
        Role::Assistant,
        vec![Part::text("The header overlaps the menu."), Part::tool_call("edit", "edit", serde_json::json!({}))],
    );
    let edited = Message::tool_results(vec![Part::tool_result("edit", "edited", false)]);
    let history = vec![ask.clone(), call("shot"), first, answer.clone(), edited.clone()];
    st.history.replace(history.clone());
    st.turn_start = 0;
    st.person_turn_version = Some(st.history.version());
    // the context policy pages the answered image result behind a recall pointer
    let stub = Message::tool_results(vec![Part::tool_result(
        "shot",
        "[curator] m00003 (read shot.png, ~1600t, older tool output; recall m00003)",
        false,
    )]);
    let curated = vec![ask.clone(), call("shot"), stub.clone(), answer.clone(), edited.clone()];
    st.policy = Box::new(Paged(curated.clone()));
    let view = start::view_now(&mut st, 0).await;
    assert!(!st.view_failed, "an answered, paged image result is not a dropped image");
    assert_eq!(view.messages, curated, "the curated view is sent, not the raw history");
    // an image result the model has not answered yet must still be there
    let mut unanswered = history.clone();
    unanswered.extend([call("next"), read("next", "https://example.invalid/next.png")]);
    st.history.replace(unanswered.clone());
    st.person_turn_version = Some(st.history.version());
    let mut paged = curated.clone();
    paged.extend([call("next"), Message::tool_results(vec![Part::tool_result("next", "[curator] paged", false)])]);
    st.policy = Box::new(Paged(paged));
    assert_eq!(start::view_now(&mut st, 0).await.messages, unanswered);
    assert!(st.view_failed, "an unanswered image result that is missing falls back");
    // so must the person's own image of this turn, answered or not
    let with_picture = Message::new(
        Role::User,
        vec![
            Part::text("this one"),
            Part::Image { source: ImageSource::Url { url: "https://example.invalid/p.png".into() } },
        ],
    );
    let mut person = vec![with_picture];
    person.extend(history[1..].iter().cloned());
    st.history.replace(person.clone());
    st.person_turn_version = Some(st.history.version());
    let mut without = curated.clone();
    without[0] = Message::user("this one");
    st.policy = Box::new(Paged(without));
    assert_eq!(start::view_now(&mut st, 0).await.messages, person);
    assert!(st.view_failed, "a missing image of the person falls back");
    std::env::remove_var("NEXO_DATA_DIR");
}

/// A long history, an old image, and a current turn whose image result the model has not answered yet.
fn long_history_with_unanswered_image() -> Vec<Message> {
    let mut history = vec![Message::new(
        Role::User,
        vec![
            Part::text("old request"),
            Part::Image { source: ImageSource::Url { url: "https://example.invalid/old.png".into() } },
        ],
    )];
    for i in 0..60 {
        history.push(Message::assistant(format!("old reply {i}: {}", "x".repeat(4_000))));
        history.push(Message::new(
            Role::User,
            vec![
                Part::text(format!("follow-up {i}")),
                Part::Image { source: ImageSource::Url { url: format!("https://example.invalid/{i}.png") } },
            ],
        ));
    }
    history.push(Message::user("Look at the screenshot and fix the layout."));
    history.push(Message::new(Role::Assistant, vec![Part::tool_call("shot", "read", serde_json::json!({}))]));
    history.push(Message::tool_results(vec![Part::ToolResult {
        call_id: "shot".into(),
        name: Some("read".into()),
        is_error: false,
        content: vec![
            Part::text("PNG screenshot"),
            Part::Image { source: ImageSource::Url { url: "https://example.invalid/shot.png".into() } },
        ],
    }]));
    history
}

/// What a request built from `view_now` and fitted to the window holds, with the window it was fitted to.
async fn fitted_request_after_fallback(st: &mut State, window: u64, person: bool) -> anyhow::Result<ModelRequest> {
    st.system.clear();
    st.limits.context_window = Some(window as u32);
    let history = long_history_with_unanswered_image();
    st.turn_start = history.len() - 3;
    st.history.replace(history);
    st.person_turn_version = person.then(|| st.history.version());
    let view = start::view_now(st, 0).await;
    assert!(st.view_failed, "the policy's view was not usable");
    let mut req = ModelRequest::new("m1", "", view.messages);
    req.max_tokens = 256;
    super::window_fit::fit(st, &mut req, None, 0).await?;
    Ok(req)
}

#[tokio::test]
#[allow(clippy::await_holding_lock)]
async fn a_view_that_dropped_an_unanswered_image_still_sends_a_request_inside_the_window() {
    struct DropsImage;
    #[async_trait::async_trait]
    impl ContextPolicy for DropsImage {
        fn name(&self) -> &str {
            "drops"
        }
        fn fits_window(&self) -> bool {
            true
        }
        fn reset(&mut self) {}
        async fn view(&mut self, _: u64, history: &[Message]) -> anyhow::Result<View> {
            let mut messages = history[history.len() - 3..].to_vec();
            messages[2] = Message::tool_results(vec![Part::tool_result("shot", "[curator] paged", false)]);
            Ok(View {
                tokens: nexo_core::message::estimate_tokens(&messages),
                messages,
                note: None,
                memory: None,
                trailing_ephemeral: 0,
            })
        }
    }
    let _g = crate::DATA_DIR_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let d = tempfile::tempdir().unwrap();
    let rt = runtime_in(d.path()).await;
    let mut st = rt.state.lock().await;
    st.policy = Box::new(DropsImage);
    let req = fitted_request_after_fallback(&mut st, 8_000, false).await.expect("the request is fitted, not refused");
    assert!(st.est_sent + u64::from(req.max_tokens) <= 8_000, "est {} tokens", st.est_sent);
    let last = req.messages.last().unwrap();
    assert!(last.content.iter().any(|p| matches!(p, Part::ToolResult { call_id, .. } if call_id == "shot")));
    assert!(nexo_core::message::is_well_formed(&req.messages));
    std::env::remove_var("NEXO_DATA_DIR");
}

#[tokio::test]
#[allow(clippy::await_holding_lock)]
async fn a_failed_view_still_sends_a_request_inside_the_window() {
    let _g = crate::DATA_DIR_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let d = tempfile::tempdir().unwrap();
    let rt = runtime_in(d.path()).await;
    let mut st = rt.state.lock().await;
    st.policy = Box::new(Failing);
    let req = fitted_request_after_fallback(&mut st, 8_000, false).await.expect("the request is fitted, not refused");
    assert!(st.est_sent + u64::from(req.max_tokens) <= 8_000, "est {} tokens", st.est_sent);
    assert!(req.messages.len() < 60, "newest turns only, got {}", req.messages.len());
    assert!(nexo_core::message::is_well_formed(&req.messages));
    std::env::remove_var("NEXO_DATA_DIR");
}

#[tokio::test]
#[allow(clippy::await_holding_lock)]
async fn a_failed_view_in_a_long_unattended_run_still_sends_a_request_inside_the_window() {
    let _g = crate::DATA_DIR_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let d = tempfile::tempdir().unwrap();
    let rt = runtime_in(d.path()).await;
    let mut st = rt.state.lock().await;
    st.system.clear();
    st.limits.context_window = Some(8_000);
    st.policy = Box::new(Failing);
    // the person's last words are far back; since then the model has worked alone, reading screenshots
    let mut history = vec![Message::user("keep the tests green")];
    for i in 0..60 {
        let id = format!("c{i}");
        history.push(Message::new(Role::Assistant, vec![Part::tool_call(&id, "read", serde_json::json!({}))]));
        history.push(Message::tool_results(vec![Part::ToolResult {
            call_id: id,
            name: Some("read".into()),
            is_error: false,
            content: vec![
                Part::text("x".repeat(3_000)),
                Part::Image { source: ImageSource::Url { url: format!("https://example.invalid/{i}.png") } },
            ],
        }]));
    }
    history.push(Message::user("[background jobs ended] a job finished"));
    st.turn_start = history.len() - 1;
    st.history.replace(history);
    st.person_turn_version = None;
    let view = start::view_now(&mut st, 0).await;
    assert!(st.view_failed);
    let mut req = ModelRequest::new("m1", "", view.messages);
    req.max_tokens = 256;
    super::window_fit::fit(&mut st, &mut req, None, 0).await.expect("the request is fitted, not refused");
    assert!(st.est_sent + u64::from(req.max_tokens) <= 8_000, "est {} tokens", st.est_sent);
    assert!(nexo_core::message::is_well_formed(&req.messages));
    assert_eq!(req.messages.last().unwrap().text(), "[background jobs ended] a job finished");
    std::env::remove_var("NEXO_DATA_DIR");
}

#[tokio::test]
#[allow(clippy::await_holding_lock)]
async fn a_failed_view_with_a_picture_in_the_request_still_fits_the_window() {
    let _g = crate::DATA_DIR_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let d = tempfile::tempdir().unwrap();
    let rt = runtime_in(d.path()).await;
    let mut st = rt.state.lock().await;
    st.system.clear();
    st.limits.context_window = Some(8_000);
    st.policy = Box::new(Failing);
    let mut history = long_history_with_unanswered_image();
    // the person's request carries a picture and the model has since worked through many rounds
    let at = history.len() - 3;
    history[at] = Message::new(
        Role::User,
        vec![
            Part::text("Look at this screenshot and fix the layout."),
            Part::Image { source: ImageSource::Url { url: "https://example.invalid/mine.png".into() } },
        ],
    );
    for i in 0..30 {
        let id = format!("w{i}");
        history.push(Message::new(Role::Assistant, vec![Part::tool_call(&id, "read", serde_json::json!({}))]));
        history.push(Message::tool_results(vec![Part::ToolResult {
            call_id: id,
            name: Some("read".into()),
            is_error: false,
            content: vec![Part::text("y".repeat(2_000))],
        }]));
    }
    st.turn_start = at;
    st.history.replace(history);
    st.person_turn_version = Some(st.history.version());
    let view = start::view_now(&mut st, 0).await;
    assert!(st.view_failed);
    let mut req = ModelRequest::new("m1", "", view.messages);
    req.max_tokens = 256;
    super::window_fit::fit(&mut st, &mut req, None, 0).await.expect("the request is fitted, not refused");
    assert!(st.est_sent + u64::from(req.max_tokens) <= 8_000, "est {} tokens", st.est_sent);
    assert!(nexo_core::message::is_well_formed(&req.messages));
    std::env::remove_var("NEXO_DATA_DIR");
}

#[tokio::test]
#[allow(clippy::await_holding_lock)]
async fn admission_removes_old_images_in_curated_view_without_restoring_raw_opaque_history() {
    let _g = crate::DATA_DIR_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let d = tempfile::tempdir().unwrap();
    let rt = runtime_in(d.path()).await;
    let mut st = rt.state.lock().await;
    st.system.clear();
    st.limits.context_window = Some(4_000);
    let image =
        Part::Image { source: nexo_core::message::ImageSource::Url { url: "https://example.invalid/old.png".into() } };
    let old =
        Message::new(Role::User, vec![Part::text("keep historical instruction"), image.clone(), image.clone(), image]);
    let ask = Message::user("Continue with the current request.");
    let opaque = Message::new(
        Role::Assistant,
        vec![Part::Reasoning {
            text: "historical thinking".repeat(8_000),
            signature: Some("S".repeat(80_000)),
            encrypted: None,
            model: None,
        }],
    );
    st.history.replace(vec![old.clone(), opaque, ask.clone()]);
    st.turn_start = 2;
    st.person_turn_version = Some(st.history.version());
    let original = st.history.to_vec();
    let mut req = ModelRequest::new("m1", "", vec![old, ask.clone()]);
    req.max_tokens = 256;
    super::window_fit::fit(&mut st, &mut req, None, 0).await.unwrap();
    assert_eq!(req.messages.len(), 2, "raw history must never replace the smaller curated view");
    assert_eq!(req.messages[1], ask);
    assert_eq!(
        req.messages[0].content,
        vec![
            Part::text("keep historical instruction"),
            Part::text("[Historical image content omitted to fit the context window.]"),
        ]
    );
    assert!(st.est_sent + u64::from(req.max_tokens) <= 4_000);
    assert_eq!(st.history.to_vec(), original);
    std::env::remove_var("NEXO_DATA_DIR");
}

#[tokio::test]
#[allow(clippy::await_holding_lock)]
async fn image_recovery_cannot_resurrect_more_text_than_the_selected_view() {
    let _g = crate::DATA_DIR_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let d = tempfile::tempdir().unwrap();
    let rt = runtime_in(d.path()).await;
    let mut st = rt.state.lock().await;
    st.system.clear();
    st.limits.context_window = Some(32_000);
    st.limits.max_output = Some(5_000);
    st.tok_ratio = Some(1.0);
    let image = Part::Image { source: ImageSource::Url { url: "https://example.invalid/shot.png".into() } };
    let mut content = vec![Part::text("old request")];
    content.extend(std::iter::repeat_n(image, 19));
    let old = Message::new(Role::User, content);
    // dense as code or logs: more than the request's 19 pictures however it is counted
    let omitted = Message::assistant(
        (0..15_000u64).map(|k| format!("{:08x}", k.wrapping_mul(2_654_435_761))).collect::<String>(),
    );
    let ask = Message::user("current task");
    st.history.replace(vec![old.clone(), omitted.clone(), ask.clone()]);
    st.turn_start = 2;
    st.person_turn_version = Some(st.history.version());
    let mut req = ModelRequest::new("m1", "", vec![old, ask]);
    req.max_tokens = 5_000;
    super::window_fit::fit(&mut st, &mut req, None, 0).await.unwrap();
    assert!(!req.messages.contains(&omitted), "image recovery must not undo the policy's text selection");
    assert_eq!(st.history[1], omitted, "raw history is untouched");
    std::env::remove_var("NEXO_DATA_DIR");
}

#[tokio::test]
#[allow(clippy::await_holding_lock)]
async fn automatic_goal_board_keeps_offered_tools_and_task_schema_byte_identical() {
    let _g = crate::DATA_DIR_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let d = tempfile::tempdir().unwrap();
    let rt = runtime_in(d.path()).await;
    let mut st = rt.state.lock().await;
    // Register the real project tools and a `task`-shaped tool wired to `st.mounted_mirror`.
    let mirror = st.mounted_mirror.clone();
    st.tools.add(Arc::new(crate::project_tool::ProjectBoardTool::new(mirror.clone())));
    st.tools.add(Arc::new(crate::project_tool::ProjectKnowledgeTool::new(mirror.clone())));
    struct FakeTask(crate::project_tool::MountedProjects);
    #[async_trait::async_trait]
    impl nexo_core::Tool for FakeTask {
        fn name(&self) -> &str {
            "task"
        }
        fn spec(&self) -> nexo_core::provider::ToolSpec {
            let mut props = serde_json::json!({"prompt": {"type": "string"}});
            if !self.0.lock().unwrap_or_else(|e| e.into_inner()).is_empty() {
                props["project"] = serde_json::json!({"type": "string"});
                props["node_id"] = serde_json::json!({"type": "string"});
            }
            nexo_core::provider::ToolSpec {
                name: "task".into(),
                description: "worker".into(),
                parameters: serde_json::json!({"type": "object", "properties": props}),
            }
        }
        fn kind(&self) -> nexo_core::ToolKind {
            nexo_core::ToolKind::Read
        }
        fn summary(&self, _: &serde_json::Value) -> String {
            "task".into()
        }
        async fn run(&self, _: serde_json::Value, _: &nexo_core::ToolContext) -> nexo_core::ToolOutput {
            nexo_core::ToolOutput::ok("ok")
        }
    }
    st.tools.add(Arc::new(FakeTask(mirror)));
    let before = serde_json::to_string(&start::offered(&st)).unwrap();
    assert!(!before.contains("project_board") && !before.contains("project_knowledge"));
    // Simulate automatic goal-board mounting (`project_sync.rs`): mounted_projects and mounted_mirror
    // hold the automatic slug, and the session carries an automatic project_goal binding.
    st.mounted_projects.push("work".into());
    *st.mounted_mirror.lock().unwrap_or_else(|e| e.into_inner()) = vec!["work".into()];
    let sid = st.session.id().to_string();
    st.session
        .record_project_goal(crate::project_sync::Binding {
            session: sid,
            started_ms: 1,
            goal: "finish work".into(),
            project: "work".into(),
            node: "goal-1".into(),
            automatic: true,
        })
        .unwrap();
    let during_auto = start::offered(&st);
    assert_eq!(
        serde_json::to_string(&during_auto).unwrap(),
        before,
        "automatic goal board must not mutate offered tools or task schema mid-session"
    );
    assert!(!during_auto.iter().any(|t| matches!(t.name.as_str(), "project_board" | "project_knowledge")));
    let task_auto = during_auto.iter().find(|t| t.name == "task").expect("task tool offered");
    let props_auto = task_auto.parameters.get("properties").and_then(serde_json::Value::as_object).unwrap();
    assert!(!props_auto.contains_key("project") && !props_auto.contains_key("node_id"));
    // Mounting an explicit detached project still exposes project tools and task bindings.
    st.mounted_projects.push("explicit-proj".into());
    *st.mounted_mirror.lock().unwrap_or_else(|e| e.into_inner()) = st.mounted_projects.clone();
    let with_explicit = start::offered(&st);
    assert!(with_explicit.iter().any(|t| t.name == "project_board"));
    assert!(with_explicit.iter().any(|t| t.name == "project_knowledge"));
    let task_exp = with_explicit.iter().find(|t| t.name == "task").expect("task tool offered");
    let props_exp = task_exp.parameters.get("properties").and_then(serde_json::Value::as_object).unwrap();
    assert!(props_exp.contains_key("project") && props_exp.contains_key("node_id"));
    std::env::remove_var("NEXO_DATA_DIR");
}

/// A gate that refuses everything, as a headless run's does.
struct Refuse;

#[async_trait::async_trait]
impl PermissionGate for Refuse {
    async fn ask(&self, _: PermissionRequest) -> PermissionDecision {
        PermissionDecision::Deny { reason: None }
    }
}

#[tokio::test]
#[allow(clippy::await_holding_lock)]
async fn only_a_headless_run_is_told_nobody_can_answer() {
    let _g = crate::DATA_DIR_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let d = tempfile::tempdir().unwrap();
    let interactive = runtime_in(d.path()).await;
    let (system, again) = {
        let st = interactive.state.lock().await;
        (st.system.clone(), full_system(&st))
    };
    assert!(!system.contains(crate::ask::HEADLESS_DIRECTIVE), "{system}");
    assert!(!system.contains("Nobody can answer"), "{system}");
    assert_eq!(system, again);
    let headless = runtime_with(d.path(), Some(Arc::new(Refuse))).await;
    let st = headless.state.lock().await;
    assert_eq!(st.system.matches(crate::ask::HEADLESS_DIRECTIVE).count(), 1, "{}", st.system);
    // the same text every round: the cached prefix holds
    assert_eq!(st.system, full_system(&st));
    std::env::remove_var("NEXO_DATA_DIR");
}

/// A model that is only asked for counts: it answers each with the next of `answers`, then with no count.
struct Counter {
    answers: std::sync::Mutex<VecDeque<Result<Option<u64>, ProviderError>>>,
    asked: std::sync::atomic::AtomicUsize,
}

impl Counter {
    fn new(answers: Vec<Result<Option<u64>, ProviderError>>) -> Arc<Counter> {
        Arc::new(Counter { answers: std::sync::Mutex::new(answers.into()), asked: Default::default() })
    }

    fn asked(&self) -> usize {
        self.asked.load(std::sync::atomic::Ordering::SeqCst)
    }
}

#[async_trait::async_trait]
impl ModelClient for Counter {
    async fn stream(&self, _: &ProviderConfig, _: &ModelRequest, _: u32) -> Result<EventStream, ProviderError> {
        Err(ProviderError::new(ErrorKind::Other, "not called"))
    }

    async fn count_input(&self, _: &ProviderConfig, _: &ModelRequest) -> Result<Option<u64>, ProviderError> {
        self.asked.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        self.answers.lock().unwrap().pop_front().unwrap_or(Ok(None))
    }
}

/// A rolling view cannot page past an instruction carried beside a result. The reply can
/// still use the remaining room, even when it is a few tokens short of the preferred reserve.
#[tokio::test]
#[allow(clippy::await_holding_lock)]
async fn reply_reserve_does_not_veto_a_measured_request() {
    let _g = crate::DATA_DIR_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let d = tempfile::tempdir().unwrap();
    let rt = runtime_in(d.path()).await;
    let mut st = rt.state.lock().await;
    let cfg = ProviderConfig::new("openai-responses", "http://mock", None);
    st.target.set("mock", cfg.clone(), "m1");
    st.system = " a".repeat(7754);
    st.limits.max_output = Some(8192);
    st.policy = Box::new(context::BuiltIn::lenient(""));
    let mut history = vec![Message::user("read these files")];
    for i in 0..10 {
        let id = format!("c{i}");
        let path = " x".repeat(match i {
            0 => 1,
            4 => 21_670,
            9 => 19_763,
            _ => 19_970,
        });
        let call = Part::tool_call(&id, "read", serde_json::json!({"path":path}));
        history.push(Message::new(Role::Assistant, vec![call]));
        let mut result = Message::tool_results(vec![Part::tool_result(&id, "ok", false)]);
        if i == 1 {
            result.content.push(Part::text("queued instruction"));
        }
        history.push(result);
    }
    st.history.replace(history.clone());
    st.person_turn_version = Some(st.history.version());
    st.page_rounds = Some(2);
    let mut original = ModelRequest::new("m1", &st.system, history.clone());
    original.tools.push(nexo_core::provider::ToolSpec {
        name: "read".into(),
        description: " t".repeat(8719),
        parameters: serde_json::json!({"type":"object"}),
    });
    let n = window_fit::count(&st.meters, &cfg, &original);
    assert!(!n.exact && n.counted == 0);
    let used = n.upper as u32;
    assert_eq!(used, 267_808);
    for room in [4192, 4250, 4249, limits::REPLY_FLOOR] {
        let window = used + room;
        st.limits.context_window = Some(window);
        let mut req = original.clone();
        let result = window_fit::fit(&mut st, &mut req, None, 0).await;
        assert_eq!(&*st.history, history.as_slice());
        assert!(!result.unwrap());
        assert!(req.messages == original.messages);
        assert_eq!(req.tools, original.tools);
        assert_eq!(req.system, original.system);
        assert_eq!(req.max_tokens, room);
        assert_eq!(req.output_ceiling, Some(room));
        assert_eq!(window_fit::count(&st.meters, &cfg, &req).upper + u64::from(req.max_tokens), u64::from(window));
    }
    // Just one pair can be paged: the next carries an instruction. Count the omission
    // note too, then try the exact minimum and one token less on that last legal view.
    let mut paged = original.clone();
    paged.messages.drain(1..3);
    paged
        .system
        .push_str("\n\n[curator] Earlier completed tool rounds of this turn omitted to fit the context window.");
    let least = window_fit::count(&st.meters, &cfg, &paged).upper as u32 + limits::REPLY_FLOOR;
    st.limits.context_window = Some(least);
    let mut req = original.clone();
    assert!(window_fit::fit(&mut st, &mut req, None, 0).await.unwrap());
    assert_eq!(req.max_tokens, limits::REPLY_FLOOR);
    assert!(req.messages == paged.messages);
    assert_eq!(req.tools, original.tools);
    st.limits.context_window = Some(least - 1);
    let err = window_fit::fit(&mut st, &mut original, None, 0).await.unwrap_err();
    assert!(err.to_string().contains("request over the window"));
    assert_eq!(&*st.history, history.as_slice());
    std::env::remove_var("NEXO_DATA_DIR");
}

#[test]
fn a_budget_cut_bounds_the_actual_claude_body() {
    let cfg = ProviderConfig::default();
    let mut req = ModelRequest::new("claude-opus-5-5", "", vec![]);
    req.max_tokens = 4192;
    req.output_ceiling = Some(4192);
    let mut before = req.clone();
    before.max_tokens = 1024;
    assert_eq!(nexo_providers::anthropic::Anthropic::body(&cfg, &before)["max_tokens"], 4096);
    round::apply_budget_cap(&mut req, 1024);
    assert_eq!(nexo_providers::anthropic::Anthropic::body(&cfg, &req)["max_tokens"], 1024);
}

#[tokio::test]
#[allow(clippy::await_holding_lock)]
async fn count_when_only_the_minimum_reply_might_fit_and_keep_the_prepared_window() {
    let _g = crate::DATA_DIR_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let d = tempfile::tempdir().unwrap();
    let rt = runtime_in(d.path()).await;
    let mut st = rt.state.lock().await;
    let client = Counter::new(vec![]);
    let (mut req, _) = in_doubt(&mut st, client.clone());
    req.messages = vec![Message::user("the quick brown fox jumps over the lazy dog. ".repeat(8000))];
    req.max_tokens = 4096;
    let (_, cfg, _) = st.target.get();
    let n = window_fit::count(&st.meters, &cfg, &req);
    let window = n.best as u32 + limits::REPLY_FLOOR;
    assert!(window / 64 > limits::REPLY_FLOOR && n.upper > u64::from(window));
    st.limits.context_window = Some(window);
    client.answers.lock().unwrap().push_back(Ok(Some(n.best)));
    assert!(!window_fit::fit(&mut st, &mut req, None, 0).await.unwrap());
    assert_eq!(client.asked(), 1);
    st.limits.context_window = Some(1);
    window_fit::cap_reply(&st, &cfg, Some(window), &mut req, n.best).unwrap();
    assert_eq!(req.max_tokens, limits::REPLY_FLOOR);

    // Both estimates now admit a short reply but not the preferred reserve. No extra round trip.
    req.messages.push(Message::user("one more thing"));
    req.max_tokens = 4096;
    req.output_ceiling = None;
    let n = window_fit::count(&st.meters, &cfg, &req);
    let window = n.upper as u32 + limits::REPLY_FLOOR;
    assert!(!n.exact && n.best + u64::from(window / 64) > u64::from(window));
    st.limits.context_window = Some(window);
    assert!(!window_fit::fit(&mut st, &mut req, None, 0).await.unwrap());
    assert_eq!(client.asked(), 1);
    assert_eq!(req.max_tokens, limits::REPLY_FLOOR);
    std::env::remove_var("NEXO_DATA_DIR");
}

/// A session whose one request is in doubt at the window's edge: its upper count is over the window with the
/// reply's room, its likeliest is under. Returns the request and its count before any provider counted it.
fn in_doubt(st: &mut State, client: Arc<Counter>) -> (ModelRequest, crate::meter::Count) {
    st.client = client;
    st.system = "You are a test.".into();
    st.policy = Box::new(Plain::default());
    let messages = vec![Message::user("the quick brown fox jumps over the lazy dog. ".repeat(400))];
    st.history.replace(messages.clone());
    let (_, provider, model) = st.target.get();
    let mut req = ModelRequest::new(model, st.system.clone(), messages);
    req.max_tokens = limits::REPLY_FLOOR;
    let n = window_fit::count(&st.meters, &provider, &req);
    assert!(n.best + 500 < n.upper && !n.exact, "{n:?}");
    st.limits.context_window = Some(((n.best + n.upper) / 2) as u32 + limits::REPLY_FLOOR);
    (req, n)
}

#[tokio::test]
#[allow(clippy::await_holding_lock)]
async fn a_request_in_doubt_at_the_windows_edge_is_counted_by_the_provider_and_sent_whole() {
    let _g = crate::DATA_DIR_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let d = tempfile::tempdir().unwrap();
    let rt = runtime_in(d.path()).await;
    let mut st = rt.state.lock().await;
    let client = Counter::new(vec![]);
    let (mut req, n) = in_doubt(&mut st, client.clone());
    client.answers.lock().unwrap().push_back(Ok(Some(n.best)));
    let whole = req.messages.clone();
    assert!(!window_fit::fit(&mut st, &mut req, None, 0).await.unwrap(), "the request was cut");
    assert_eq!(req.messages, whole);
    assert_eq!(client.asked(), 1);
    assert!(st.sent.exact && st.sent.upper == n.best, "{:?}", st.sent);
    let (_, provider, model) = st.target.get();
    assert_eq!(st.meters.with(&provider, &model, |m| m.count_endpoint), Some(true));
    // the count is the meter's now: the same request is not asked about again
    assert!(!window_fit::fit(&mut st, &mut req, None, 0).await.unwrap());
    assert_eq!(client.asked(), 1);
}

#[tokio::test]
#[allow(clippy::await_holding_lock)]
async fn an_endpoint_that_refuses_to_count_is_asked_once_and_a_failure_says_nothing() {
    let _g = crate::DATA_DIR_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let d = tempfile::tempdir().unwrap();
    let rt = runtime_in(d.path()).await;
    let mut st = rt.state.lock().await;
    let client = Counter::new(vec![
        Err(ProviderError::from_http(503, "busy")),
        Err(ProviderError::from_http(404, "no such route")),
    ]);
    let (req, _) = in_doubt(&mut st, client.clone());
    let (_, provider, model) = st.target.get();
    let endpoint = |st: &State| st.meters.with(&provider, &model, |m| m.count_endpoint);
    // with no count the upper one stands: the request is cut or refused, never sent whole
    let mut first = req.clone();
    assert!(window_fit::fit(&mut st, &mut first, None, 0).await.unwrap_or(true));
    assert_eq!((client.asked(), endpoint(&st)), (1, None), "a busy endpoint is asked again");
    let mut second = req.clone();
    assert!(window_fit::fit(&mut st, &mut second, None, 0).await.unwrap_or(true));
    assert_eq!((client.asked(), endpoint(&st)), (2, Some(false)));
    let mut third = req.clone();
    assert!(window_fit::fit(&mut st, &mut third, None, 0).await.unwrap_or(true));
    assert_eq!(client.asked(), 2, "an endpoint that does not count is not asked again");
}

/// The curator that fits requests to the window holds a history of its own: it goes with the session it was made for.
#[tokio::test]
#[allow(clippy::await_holding_lock)]
async fn another_session_drops_the_curator_that_fits_requests() {
    let _g = crate::DATA_DIR_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let d = tempfile::tempdir().unwrap();
    let rt = runtime_in(d.path()).await;
    {
        let mut st = rt.state.lock().await;
        st.fit_view = Some(context::BuiltIn::lenient(""));
        let other = Session::create(&st.cwd, "mock", "m1").unwrap();
        commands::install_session(&mut st, other);
        assert!(st.fit_view.is_none());
        st.fit_view = Some(context::BuiltIn::lenient(""));
    }
    commands::clear(&rt.state).await;
    assert!(rt.state.lock().await.fit_view.is_none());
}
