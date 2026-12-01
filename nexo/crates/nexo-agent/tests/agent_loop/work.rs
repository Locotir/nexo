use super::*;
use nexo_agent::work_tool::WorkTool;
use nexo_core::projects::{work, NodeStatus, ProjectStore};

fn work_tools() -> ToolSet {
    let mounted = Arc::new(Mutex::new(Vec::new()));
    let mode: nexo_agent::work_tool::ModeFn = Arc::new(|| PermissionMode::Auto);
    tools().with(Arc::new(WorkTool::new(mounted, None, mode)))
}

fn plan_call() -> Vec<StreamEvent> {
    call(
        "p1",
        "work",
        json!({"action":"propose","objective":"agent loop work","nodes":[
            {"id":"a","title":"first step","spec":"do the first thing"},
            {"id":"b","title":"second step","spec":"do the second thing","depends_on":["a"]}]}),
    )
}

fn slug_in(client: &Scripted) -> String {
    let reqs = client.requests();
    let last = reqs.last().unwrap().messages.last().unwrap();
    let Part::ToolResult { content, .. } = &last.content[0] else { panic!("no tool result") };
    let t = nexo_core::message::result_text(content);
    t.split('`').nth(1).unwrap_or_else(|| panic!("no slug in {t}")).to_string()
}

#[tokio::test]
async fn propose_launch_report_verify_close() {
    let d = test_tmpdir().unwrap();
    let client = Scripted::new(vec![Reply::Events(plan_call()), Reply::Events(text("planned"))]);
    let mut r = start_with(client.clone(), config(PermissionMode::Auto), None, d.path(), work_tools()).await;
    r.next().await;
    r.send(AgentCommand::Submit { text: "plan it".into(), attachments: vec![] });
    assert_eq!(end_of(&r.turn().await), TurnEnd::Done);
    let slug = slug_in(&client);
    let store = ProjectStore::open_default();
    // a worker takes node a, reports, and the coordinator verifies it
    let lease = work::claim(&store, &slug, "a", "worker-1").unwrap();
    assert!(work::claim(&store, &slug, "b", "worker-2").is_err(), "b waits for a");
    let rep =
        nexo_core::projects::NodeReport { status: NodeStatus::Done, summary: "did a".into(), ..Default::default() };
    let n = work::settle(&store, &slug, "a", &lease.token, &rep, vec![]).unwrap();
    assert_eq!(n.status, NodeStatus::Review);
    client.push(vec![
        Reply::Events(call("v1", "work", json!({"action":"verify","project":slug,"node_id":"a","ok":true,"evidence":{"kind":"test","text":"passes"}}))),
        Reply::Events(text("verified")),
    ]);
    r.send(AgentCommand::Submit { text: "verify a".into(), attachments: vec![] });
    assert_eq!(end_of(&r.turn().await), TurnEnd::Done);
    assert_eq!(store.load(&slug).unwrap().node("a").unwrap().status, NodeStatus::Done);
    work::skip(&store, &slug, "b", "not needed").unwrap();
    client.push(vec![
        Reply::Events(call("c1", "work", json!({"action":"close","project":slug,"summary":"all done"}))),
        Reply::Events(text("closed")),
    ]);
    r.send(AgentCommand::Submit { text: "close".into(), attachments: vec![] });
    assert_eq!(end_of(&r.turn().await), TurnEnd::Done);
    let w = store.load(&slug).unwrap().work.unwrap();
    assert_eq!(w.state, nexo_core::projects::WorkState::Done);
    r.stop().await;
}

#[tokio::test]
async fn an_unfinished_run_is_offered_again_after_a_restart() {
    let d = test_tmpdir().unwrap();
    let client = Scripted::new(vec![Reply::Events(plan_call()), Reply::Events(text("planned"))]);
    let mut r = start_with(client.clone(), config(PermissionMode::Auto), None, d.path(), work_tools()).await;
    let AgentEvent::Ready { session_id: id, .. } = r.next().await else { panic!("no Ready") };
    r.send(AgentCommand::Submit { text: "plan it".into(), attachments: vec![] });
    assert_eq!(end_of(&r.turn().await), TurnEnd::Done);
    let slug = slug_in(&client);
    r.stop().await;
    let mut r = start_with(Scripted::new(vec![]), config(PermissionMode::Auto), Some(id), d.path(), work_tools()).await;
    let found = tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            if let AgentEvent::WorkResumable { slug: s, total, .. } = r.next().await {
                break (s, total);
            }
        }
    })
    .await
    .expect("WorkResumable within 10 s");
    assert_eq!(found, (slug, 2));
    r.stop().await;
}
