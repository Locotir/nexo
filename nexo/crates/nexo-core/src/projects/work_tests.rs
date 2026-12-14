use super::work::*;
use super::*;
use serde_json::json;

fn plan(id: &str, deps: &[&str]) -> NodePlan {
    NodePlan {
        id: id.into(),
        title: format!("Do {id}"),
        spec: format!("spec of {id}"),
        depends_on: deps.iter().map(|s| s.to_string()).collect(),
        ..Default::default()
    }
}

fn run(dir: &std::path::Path, nodes: &[NodePlan]) -> (ProjectStore, String) {
    let store = ProjectStore::open(dir);
    let slug = start_run(&store, "ship it", "s1", nodes, &[], &json!({}), "").unwrap();
    (store, slug)
}

fn report(status: NodeStatus) -> NodeReport {
    NodeReport { status, summary: "did it".into(), ..Default::default() }
}

#[test]
fn transitions_claim_report_verify() {
    let dir = tempfile::tempdir().unwrap();
    let (store, slug) = run(dir.path(), &[plan("a", &[]), plan("b", &["a"])]);
    assert!(matches!(claim(&store, &slug, "b", "w"), Err(ClaimError::NotReady(_))));
    let lease = claim(&store, &slug, "a", "w1").unwrap();
    assert_eq!(lease.token.len(), 16);
    assert!(matches!(claim(&store, &slug, "a", "w2"), Err(ClaimError::Taken(_))));
    let n = settle(&store, &slug, "a", &lease.token, &report(NodeStatus::Done), vec![]).unwrap();
    assert_eq!(n.status, NodeStatus::Review);
    assert!(matches!(claim(&store, &slug, "a", "w2"), Err(ClaimError::Done(_))));
    let ev = Evidence { kind: EvidenceKind::Test, text: "ok".into(), ..Default::default() };
    assert_eq!(verify(&store, &slug, "a", true, ev).unwrap().status, NodeStatus::Done);
    let p = store.load(&slug).unwrap();
    assert_eq!(frontier(&p).iter().map(|n| n.id.as_str()).collect::<Vec<_>>(), vec!["b"]);
    assert!(verify(&store, &slug, "b", true, Evidence::default()).is_err());
}

#[test]
fn verify_fail_retries_then_fails() {
    let dir = tempfile::tempdir().unwrap();
    let (store, slug) = run(dir.path(), &[plan("a", &[])]);
    for round in 1..=2u8 {
        let l = claim(&store, &slug, "a", "w").unwrap();
        settle(&store, &slug, "a", &l.token, &report(NodeStatus::Done), vec![]).unwrap();
        let n = verify(&store, &slug, "a", false, Evidence::default()).unwrap();
        assert_eq!(n.status, if round == 1 { NodeStatus::Todo } else { NodeStatus::Failed });
    }
}

#[test]
fn verify_ok_with_nonzero_exit_is_refused() {
    let dir = tempfile::tempdir().unwrap();
    let (store, slug) = run(dir.path(), &[plan("a", &[])]);
    let l = claim(&store, &slug, "a", "w").unwrap();
    settle(&store, &slug, "a", &l.token, &report(NodeStatus::Done), vec![]).unwrap();
    let ev = Evidence { kind: EvidenceKind::Test, text: "1 failed".into(), exit: Some(101), ..Default::default() };
    assert!(verify(&store, &slug, "a", true, ev).is_err());
    assert_eq!(store.load(&slug).unwrap().node("a").unwrap().status, NodeStatus::Review);
    let ev = Evidence { kind: EvidenceKind::Test, text: "ok".into(), exit: Some(0), ..Default::default() };
    assert_eq!(verify(&store, &slug, "a", true, ev).unwrap().status, NodeStatus::Done);
}

#[test]
fn stale_token_writes_nothing() {
    let dir = tempfile::tempdir().unwrap();
    let (store, slug) = run(dir.path(), &[plan("a", &[])]);
    let l = claim(&store, &slug, "a", "w").unwrap();
    assert!(settle(&store, &slug, "a", "deadbeefdeadbeef", &report(NodeStatus::Done), vec![]).is_err());
    assert!(heartbeat(&store, &slug, "a", "nope").is_err());
    let n = store.load(&slug).unwrap().node("a").cloned().unwrap();
    assert_eq!(n.status, NodeStatus::Working);
    assert_eq!(n.summary, "");
    assert!(heartbeat(&store, &slug, "a", &l.token).is_ok());
}

#[test]
fn reap_returns_expired_to_todo() {
    let dir = tempfile::tempdir().unwrap();
    let (store, slug) = run(dir.path(), &[plan("a", &[])]);
    claim(&store, &slug, "a", "w").unwrap();
    assert!(reap(&store, 1).is_empty());
    let got = reap(&store, now_unix_secs() + 1000);
    assert_eq!(got, vec![(slug.clone(), "a".to_string())]);
    let n = store.load(&slug).unwrap().node("a").cloned().unwrap();
    assert_eq!(n.status, NodeStatus::Todo);
    assert_eq!(n.attempt, 1);
}

#[test]
fn fingerprint_reject_on_replan() {
    let dir = tempfile::tempdir().unwrap();
    let (store, slug) = run(dir.path(), &[plan("a", &[])]);
    let l = claim(&store, &slug, "a", "w").unwrap();
    settle(&store, &slug, "a", &l.token, &report(NodeStatus::Done), vec![]).unwrap();
    verify(&store, &slug, "a", true, Evidence::default()).unwrap();
    let mut dup = plan("z", &[]);
    dup.title = "do A!".into();
    dup.spec = "Spec of  a".into();
    let err = replan(&store, &slug, &[dup], &[], &[], "again", "").unwrap_err();
    assert!(err.contains("reuse a"), "{err}");
    assert_eq!(replan(&store, &slug, &[plan("c", &[])], &[], &[], "more", "").unwrap(), 2);
    assert!(Ledger::open(&store, &slug).read().iter().any(|e| e.act == "reject"));
}

#[test]
fn cycle_and_bad_plans_rejected() {
    assert!(validate_plan(&[plan("a", &["b"]), plan("b", &["a"])]).is_err());
    assert!(validate_plan(&[plan("a", &["x"])]).is_err());
    assert!(validate_plan(&[plan("a", &[]), plan("a", &[])]).is_err());
    assert!(validate_plan(&[]).is_err());
    assert!(validate_plan(&[plan("a", &[]), plan("b", &["a"])]).is_ok());
}

#[test]
fn old_json_loads() {
    let raw = r#"{"slug":"x","title":"X","nodes":[{"id":"a","title":"A","status":"done"}]}"#;
    let p: Project = serde_json::from_str(raw).unwrap();
    assert!(p.work.is_none());
    let n = &p.nodes[0];
    assert_eq!(n.kind, NodeKind::Task);
    assert_eq!(n.attempt, 0);
    assert!(n.lease.is_none());
    assert!(!serde_json::to_string(&p).unwrap().contains("lease"));
}

#[test]
fn set_state_valid_and_invalid() {
    let dir = tempfile::tempdir().unwrap();
    let (store, slug) = run(dir.path(), &[plan("a", &[])]);
    let state = |s: &ProjectStore| s.load(&slug).unwrap().work.unwrap().state;
    set_state(&store, &slug, WorkState::Paused).unwrap();
    assert_eq!(state(&store), WorkState::Paused);
    assert!(matches!(claim(&store, &slug, "a", "w"), Err(ClaimError::NotReady(_))));
    set_state(&store, &slug, WorkState::Running).unwrap();
    assert!(set_state(&store, &slug, WorkState::Done).is_err());
    set_state(&store, &slug, WorkState::Stopped).unwrap();
    assert!(set_state(&store, &slug, WorkState::Running).is_err());
    assert!(store.load(&slug).unwrap().work.unwrap().ended_at.is_some());
}

#[test]
fn add_cost_and_set_job() {
    let dir = tempfile::tempdir().unwrap();
    let (store, slug) = run(dir.path(), &[plan("a", &[])]);
    add_cost(&store, &slug, "a", 0.25).unwrap();
    add_cost(&store, &slug, "a", 0.5).unwrap();
    add_cost(&store, &slug, "a", f64::NAN).unwrap();
    set_job(&store, &slug, "a", Some(7)).unwrap();
    let p = store.load(&slug).unwrap();
    assert_eq!(p.node("a").unwrap().cost_micros, 750_000);
    assert_eq!(p.node("a").unwrap().job, Some(7));
    assert_eq!(p.work.unwrap().spent.cost_micros, 750_000);
    assert!(add_cost(&store, &slug, "zz", 1.0).is_err());
    set_job(&store, &slug, "a", None).unwrap();
    assert_eq!(store.load(&slug).unwrap().node("a").unwrap().job, None);
}
