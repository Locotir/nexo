use super::*;
use std::sync::Mutex;

fn mode(m: PermissionMode) -> ModeFn {
    Arc::new(move || m)
}

fn tool(m: PermissionMode) -> (WorkTool, tempfile::TempDir) {
    let d = tempfile::tempdir().unwrap();
    let store = ProjectStore::open(d.path().join("projects"));
    let mounted: MountedProjects = Arc::new(Mutex::new(Vec::new()));
    (WorkTool::with_store(mounted, None, mode(m), store), d)
}

fn plan() -> Value {
    json!({"action":"propose","objective":"post script","nodes":[
        {"id":"n1","title":"research","spec":"find the API","check":"test -f notes.md"},
        {"id":"n2","title":"script","spec":"write it","depends_on":["n1"]}]})
}

#[test]
fn schema_is_small() {
    let (t, _d) = tool(PermissionMode::Ask);
    let n = serde_json::to_string(&t.spec().parameters).unwrap().len();
    assert!(n < 3500, "work schema is {n} bytes");
    let acts = t.spec().parameters["properties"]["action"]["enum"].as_array().unwrap().len();
    assert_eq!(acts, 7);
}

#[test]
fn prompt_lists_constraints() {
    assert!(prompt(&[]).ends_with("none."));
    assert!(prompt(&["no posting".into()]).contains("- no posting"));
}

#[tokio::test]
async fn read_only_refuses_all_but_status() {
    let (t, d) = tool(PermissionMode::ReadOnly);
    let ctx = ToolContext::new(d.path().to_path_buf());
    let out = t.run(plan(), &ctx).await;
    assert!(out.is_error && out.content.contains("read-only"), "{}", out.content);
    assert!(out.content.contains("research"), "plan is drawn as text");
    let out = t.run(json!({"action":"close","summary":"x"}), &ctx).await;
    assert!(out.is_error && out.content.contains("read-only"));
    let out = t.run(json!({"action":"status"}), &ctx).await;
    assert!(!out.content.contains("read-only"));
}

#[tokio::test]
async fn unknown_action_and_missing_args_are_errors() {
    let (t, d) = tool(PermissionMode::Auto);
    let ctx = ToolContext::new(d.path().to_path_buf());
    assert!(t.run(json!({"action":"zap"}), &ctx).await.is_error);
    assert!(t.run(json!({"action":"propose"}), &ctx).await.is_error);
    assert!(t.run(json!({"action":"propose","objective":"x"}), &ctx).await.is_error);
    assert!(t.run(json!({"action":"verify","node_id":"n1"}), &ctx).await.is_error);
    assert!(t.run(json!({"action":"skip"}), &ctx).await.is_error);
    assert!(t.run(json!({"action":"close"}), &ctx).await.is_error);
}

#[tokio::test]
async fn propose_without_interface_cannot_ask() {
    let (t, d) = tool(PermissionMode::Ask);
    let ctx = ToolContext::new(d.path().to_path_buf());
    let out = t.run(plan(), &ctx).await;
    assert!(out.is_error && out.content.contains("approval"), "{}", out.content);
}

#[tokio::test]
async fn auto_mode_propose_mounts_and_status_close_work() {
    let (t, d) = tool(PermissionMode::Auto);
    let ctx = ToolContext::new(d.path().to_path_buf());
    let out = t.run(plan(), &ctx).await;
    assert!(!out.is_error, "{}", out.content);
    assert_eq!(t.mounted.lock().unwrap().len(), 1);
    let out = t.run(json!({"action":"status"}), &ctx).await;
    assert!(!out.is_error, "{}", out.content);
    let out = t.run(json!({"action":"skip","node_id":"n2","reason":"not needed"}), &ctx).await;
    assert!(!out.is_error, "{}", out.content);
}

#[tokio::test]
async fn edit_and_cancel_answers_refuse_the_plan() {
    use crate::ask::ChannelAsker;
    use nexo_core::agent::AgentEvent;
    for (label, needle) in [(EDIT, "changes"), (CANCEL, "cancelled")] {
        let d = tempfile::tempdir().unwrap();
        let (handle, ends) = nexo_core::agent::channels();
        let mut rx = handle.events;
        let asker = ChannelAsker::new(ends.events);
        let mounted: MountedProjects = Arc::new(Mutex::new(Vec::new()));
        let t = WorkTool::with_store(
            mounted.clone(),
            Some(asker.clone()),
            mode(PermissionMode::Ask),
            ProjectStore::open(d.path().join("projects")),
        );
        let mut ctx = ToolContext::new(d.path().to_path_buf());
        ctx.call_id = "c1".into();
        let a2 = asker.clone();
        let answerer = tokio::spawn(async move {
            while let Some(ev) = rx.recv().await {
                if let AgentEvent::Question { question } = ev {
                    assert!(question.plan.unwrap().contains("research"));
                    a2.resolve(&question.id, Some(label.to_string()));
                    break;
                }
            }
        });
        let out = t.run(plan(), &ctx).await;
        answerer.await.unwrap();
        assert!(out.is_error && out.content.contains(needle), "{}", out.content);
        assert!(mounted.lock().unwrap().is_empty());
    }
}
