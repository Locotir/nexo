use super::node_report::parse_evidence_items;
#[test]
fn evidence_items_are_capped_and_cut() {
    let long = "x".repeat(400);
    let mut items = vec![json!({"kind": "bogus", "text": "dropped"}), json!({"kind": "test", "text": long, "exit": 0})];
    for _ in 0..10 {
        items.push(json!({"kind": "note", "text": "n"}));
    }
    let got = parse_evidence_items(&json!({"evidence_items": items}), "agent:r");
    assert_eq!(got.len(), 8);
    assert_eq!(got[0].text.chars().count(), 300);
    assert_eq!(got[0].exit, Some(0));
    assert!(parse_evidence_items(&json!({}), "a").is_empty());
}

use super::*;
use async_trait::async_trait;
use nexo_core::message::Message;
use nexo_core::projects::{KnowledgeStatus, NodeStatus, ProjectStore};
use nexo_core::stream::StreamEvent;
use nexo_core::tool::{Tool, ToolContext};
use serde_json::json;

#[tokio::test]
#[allow(clippy::await_holding_lock)]
async fn project_tools_and_node_report_completion_gate_work_end_to_end() {
    let _g = crate::DATA_DIR_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let d = tempfile::tempdir().unwrap();
    std::env::set_var("NEXO_DATA_DIR", d.path());
    let store = ProjectStore::open_default();
    store.create_project("nexo-race", "Nexo & RACE", "Build mission control").unwrap();
    let mounted: MountedProjects = Arc::new(Mutex::new(vec!["nexo-race".into()]));

    let board = ProjectBoardTool::new(mounted.clone());
    let ctx = ToolContext::new(d.path().to_path_buf());
    let out = board.run(json!({"action": "add_node", "title": "Implement completion gate"}), &ctx).await;
    assert!(!out.is_error, "{}", out.content);
    let list = board.run(json!({"action": "list"}), &ctx).await;
    assert!(list.content.contains("[n1] Implement completion gate"), "{}", list.content);

    // Bind a worker to n1 via SubAgent with a scripted client that first tries to end without
    // calling `node_report` (must be caught by the Completion Gate!), then calls `node_report`.
    use crate::client::{ModelClient, Target};
    use nexo_core::config::ProviderConfig;
    use nexo_core::provider::{EventStream, ModelRequest};
    use std::sync::atomic::{AtomicUsize, Ordering};

    struct GateClient {
        calls: AtomicUsize,
        seen_prompts: Mutex<Vec<Vec<Message>>>,
    }
    #[async_trait]
    impl ModelClient for GateClient {
        async fn stream(
            &self,
            _cfg: &ProviderConfig,
            req: &ModelRequest,
            _retries: u32,
        ) -> Result<EventStream, nexo_core::ProviderError> {
            self.seen_prompts.lock().unwrap().push(req.messages.clone());
            let n = self.calls.fetch_add(1, Ordering::SeqCst);
            let evs = if n == 0 {
                // Attempt to stop silently without calling `node_report`.
                vec![
                    StreamEvent::TextDelta("All done!".into()),
                    StreamEvent::Finish(nexo_core::stream::FinishReason::Stop),
                    StreamEvent::Done,
                ]
            } else if n == 1 {
                // Forced by Completion Gate: call `node_report` with a Rule proposal.
                let args = json!({
                    "status": "waiting",
                    "summary": "Gate verified and ready for owner sign-off.",
                    "evidence": "test-pass",
                    "waiting_ask": "Approve merging Mission Control?",
                    "knowledge_proposals": [{
                        "kind": "rule",
                        "title": "Always gate worker completion",
                        "body": "Node-bound workers must call node_report before exiting."
                    }]
                });
                vec![
                    StreamEvent::ToolCallStart { id: "c_rep".into(), name: "node_report".into() },
                    StreamEvent::ToolCallDelta { id: "c_rep".into(), partial_json: args.to_string() },
                    StreamEvent::ToolCallEnd { id: "c_rep".into(), name: "node_report".into(), args },
                    StreamEvent::Finish(nexo_core::stream::FinishReason::ToolUse),
                    StreamEvent::Done,
                ]
            } else {
                vec![
                    StreamEvent::TextDelta("Reported node n1.".into()),
                    StreamEvent::Finish(nexo_core::stream::FinishReason::Stop),
                    StreamEvent::Done,
                ]
            };
            Ok(Box::pin(futures::stream::iter(evs)))
        }
    }

    let client = Arc::new(GateClient { calls: AtomicUsize::new(0), seen_prompts: Mutex::new(Vec::new()) });
    let cfg = ProviderConfig::new("mock", "http://offline.invalid", None);
    let target = Target::new("mock", cfg, "m1");
    let host: crate::subagent::HostCell = Arc::new(std::sync::OnceLock::new());
    let sub = crate::subagent::SubAgent::new(client.clone(), target, &nexo_core::ToolSet::new(), Vec::new(), host)
        .with_mounted_projects(mounted);

    let res = sub.run(json!({"prompt": "Finish node n1", "node_id": "n1", "agent": "general"}), &ctx).await;
    assert!(!res.is_error, "worker failed: {}", res.content);
    assert_eq!(client.calls.load(Ordering::SeqCst), 3, "Completion Gate must reject silent stop and force node_report");

    let prompts = client.seen_prompts.lock().unwrap();
    assert!(
        prompts[0][0].text().contains("<project-node-context>"),
        "worker must receive surgical node context package"
    );
    assert!(
        prompts[1].last().unwrap().text().contains("[node completion gate]"),
        "second round must inject completion gate rejection"
    );

    let proj = store.load("nexo-race").unwrap();
    let node = proj.node("n1").unwrap();
    assert_eq!(node.status, NodeStatus::Waiting);
    assert_eq!(node.summary, "Gate verified and ready for owner sign-off.");
    assert_eq!(node.evidence.as_deref(), Some("test-pass"));
    assert_eq!(proj.knowledge.len(), 1);
    assert_eq!(proj.knowledge[0].status, KnowledgeStatus::Proposed);

    std::env::remove_var("NEXO_DATA_DIR");
}
