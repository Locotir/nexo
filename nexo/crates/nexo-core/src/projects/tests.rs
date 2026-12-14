use super::store::NodeUpsert;
use super::*;

#[test]
fn project_crud_dag_progress_and_seq_events() {
    let dir = tempfile::tempdir().unwrap();
    let store = ProjectStore::open(dir.path());
    assert_eq!(store.latest_seq(), 0);

    let p = store.create_project("nexo-race", "Nexo & RACE", "Ship Mission Control").unwrap();
    assert_eq!(p.slug, "nexo-race");
    assert_eq!(store.latest_seq(), 1);

    let root = store
        .upsert_node("nexo-race", NodeUpsert { title: Some("Redesign /panel".into()), ..Default::default() })
        .unwrap();
    let c1 = store
        .upsert_node(
            "nexo-race",
            NodeUpsert {
                parent_id: Some(root.id.clone()),
                title: Some("Build store".into()),
                status: Some(NodeStatus::Done),
                ..Default::default()
            },
        )
        .unwrap();
    let c2 = store
        .upsert_node(
            "nexo-race",
            NodeUpsert {
                parent_id: Some(root.id.clone()),
                depends_on: Some(vec![c1.id.clone()]),
                title: Some("Wire completion gate".into()),
                ..Default::default()
            },
        )
        .unwrap();
    let c3 = store
        .upsert_node(
            "nexo-race",
            NodeUpsert {
                parent_id: Some(root.id.clone()),
                depends_on: Some(vec![c2.id.clone()]),
                title: Some("Draw DAG tab".into()),
                ..Default::default()
            },
        )
        .unwrap();

    let loaded = store.load("nexo-race").unwrap();
    assert_eq!(loaded.effective_progress(&root.id), Some(33));
    assert!(loaded.unresolved_deps(loaded.node(&c2.id).unwrap()).is_empty());
    assert_eq!(loaded.unresolved_deps(loaded.node(&c3.id).unwrap()), vec![c2.id.clone()]);
    assert_eq!(loaded.tree_rows().len(), 4);
    assert!(store.events_after(0, 20).len() >= 5);
}

#[test]
fn lifecycle_completion_gate_and_scribe_trust_tiers() {
    let dir = tempfile::tempdir().unwrap();
    let store = ProjectStore::open(dir.path());
    store.create_project("stores", "Microsoft & App Store", "Manage releases").unwrap();
    let n = store
        .upsert_node("stores", NodeUpsert { title: Some("Submit PDF Pro 1.0.4".into()), ..Default::default() })
        .unwrap();

    // Layer A: runtime claims working + live activity.
    let claimed = store.claim_node_working("stores", &n.id, "sub-1", "worker").unwrap();
    assert_eq!(claimed.status, NodeStatus::Working);
    store.touch_node_activity("stores", &n.id, "running pc_api check").unwrap();
    assert_eq!(
        store.load("stores").unwrap().node(&n.id).unwrap().live_activity.as_deref(),
        Some("running pc_api check")
    );

    // Human rule active immediately.
    let old_rule = store
        .add_human_knowledge(
            "stores",
            KnowledgeKind::Rule,
            "Approval before submission",
            "Never submit a Store build without explicit owner approval.",
            vec!["store".into()],
            None,
        )
        .unwrap();
    assert_eq!(old_rule.status, KnowledgeStatus::Active);

    // Layer B + C: worker reports Waiting with knowledge proposals.
    let report = NodeReport {
        status: NodeStatus::Waiting,
        summary: "MSIX signed and verified; ready for Microsoft Partner Center submission.".into(),
        evidence: Some("build-pdf-1.0.4.msix".into()),
        waiting_ask: Some("Approve Microsoft Store review submission for PDF Pro 1.0.4?".into()),
        knowledge_proposals: vec![
            KnowledgeProposal {
                kind: KnowledgeKind::Rule,
                title: "Approval before submission".into(),
                body: "Always verify MSIX signature and ask owner before submission.".into(),
                tags: vec!["store".into()],
                supersedes: None,
            },
            KnowledgeProposal {
                kind: KnowledgeKind::Ref,
                title: "PDF Pro Partner Center ID".into(),
                body: "Store ID 9NBLGGH5PDF1, current package version 1.0.4.".into(),
                tags: vec!["pdf-pro".into()],
                supersedes: None,
            },
        ],
    };
    let (reported, scribe) = store.complete_node_report("stores", &n.id, "agent:sub-1", &report).unwrap();
    assert_eq!(reported.status, NodeStatus::Waiting);
    assert!(reported.live_activity.is_none());
    // Agent Rule -> Proposed (auto-linked to supersede old_rule); low-risk Ref -> Active immediately.
    assert_eq!(scribe.added_proposed.len(), 1);
    assert_eq!(scribe.added_active.len(), 1);

    // Duplicate proposal is skipped cleanly by Scribe.
    let dup = store.consolidate_proposals("stores", Some(&n.id), "agent:sub-2", &report.knowledge_proposals).unwrap();
    assert_eq!(dup.skipped_duplicates, 2);

    // Cross-project Inbox shows both the Waiting node AND the Proposed rule.
    let inbox = store.inbox_items();
    assert_eq!(inbox.len(), 2);

    // Approving proposed rule promotes it to Active AND marks old_rule Superseded.
    let prop_id = &scribe.added_proposed[0];
    let promoted = store.approve_knowledge("stores", prop_id).unwrap();
    assert_eq!(promoted.status, KnowledgeStatus::Active);
    let p = store.load("stores").unwrap();
    assert_eq!(p.knowledge_entry(&old_rule.id).unwrap().status, KnowledgeStatus::Superseded);

    // Approving waiting node clears waiting_ask.
    let unblocked = store.approve_node("stores", &n.id, Some("ship it"), false).unwrap();
    assert_eq!(unblocked.status, NodeStatus::Todo);
    assert!(unblocked.waiting_ask.is_none());
    assert!(store.inbox_items().is_empty());
}

#[test]
fn coordinator_digest_and_worker_package_respect_budget_and_relevance() {
    let dir = tempfile::tempdir().unwrap();
    let store = ProjectStore::open(dir.path());
    store.create_project("nexo-race", "Nexo & RACE", "Improve context engine and panel").unwrap();
    store.create_project("mail", "Email Triage", "Keep inbox zero").unwrap();

    let n1 = store
        .upsert_node(
            "nexo-race",
            NodeUpsert {
                title: Some("Fix Anthropic window fit".into()),
                status: Some(NodeStatus::Done),
                summary: Some("Fixed in 77f416b7".into()),
                evidence: Some("77f416b7".into()),
                ..Default::default()
            },
        )
        .unwrap();
    let n2 = store
        .upsert_node(
            "nexo-race",
            NodeUpsert {
                title: Some("Build /panel DAG view".into()),
                depends_on: Some(vec![n1.id.clone()]),
                status: Some(NodeStatus::Working),
                ..Default::default()
            },
        )
        .unwrap();
    store
        .add_human_knowledge(
            "nexo-race",
            KnowledgeKind::Rule,
            "Zero new C deps",
            "Keep nexo pure Rust for CI.",
            vec!["rust".into()],
            None,
        )
        .unwrap();
    store
        .upsert_node(
            "mail",
            NodeUpsert {
                title: Some("Reply to Mateo".into()),
                status: Some(NodeStatus::Waiting),
                waiting_ask: Some("Send draft reply?".into()),
                ..Default::default()
            },
        )
        .unwrap();

    let digest = coordinator_digest(&store, &["nexo-race".into(), "mail".into()], "check mail reply and panel", 400)
        .expect("digest produced");
    assert!(digest.contains("<mounted-projects>"));
    assert!(digest.contains("Nexo & RACE"));
    assert!(digest.contains("Email Triage"));
    assert!(digest.contains("Zero new C deps"));
    assert!(digest.len() <= 400 * 4 + 64);

    let pkg = worker_node_package(&store, "nexo-race", &n2.id, 500).expect("worker package");
    assert!(pkg.contains("Build /panel DAG view"));
    assert!(pkg.contains("Fixed in 77f416b7"));
    assert!(pkg.contains("Zero new C deps"));
    assert!(pkg.contains("node_report"));
}

#[test]
fn touch_and_heartbeat_updates_activity_and_extends_lease_in_one_write() {
    let dir = tempfile::tempdir().unwrap();
    let store = ProjectStore::open(dir.path());
    store.create_project("demo", "Demo", "Goal").unwrap();
    let n = store
        .upsert_node(
            "demo",
            NodeUpsert { title: Some("Task A".into()), status: Some(NodeStatus::Todo), ..Default::default() },
        )
        .unwrap();
    let mut p = store.load("demo").unwrap();
    let tok = "lease-tok-123".to_string();
    p.node_mut(&n.id).unwrap().lease = Some(Lease { owner: "w1".into(), token: tok.clone(), until: 1 });
    store.save_unlocked(&p).unwrap();

    let seq_before = store.latest_seq();
    work::touch_and_heartbeat(&store, "demo", &n.id, "grep /foo/", Some(&tok)).unwrap();
    assert_eq!(store.latest_seq(), seq_before + 1, "must perform a single locked mutation");
    let loaded = store.load("demo").unwrap();
    let node = loaded.node(&n.id).unwrap();
    assert_eq!(node.live_activity.as_deref(), Some("grep /foo/"));
    assert!(node.heartbeat_at.is_some());
    assert!(node.lease.as_ref().unwrap().until > 1);
}

#[test]
fn a_superseded_card_cannot_get_a_second_active_replacement() {
    let dir = tempfile::tempdir().unwrap();
    let store = ProjectStore::open(dir.path());
    store.create_project("demo", "Demo", "Goal").unwrap();
    let human = |title: &str, sup: Option<String>| {
        store.add_human_knowledge("demo", KnowledgeKind::Rule, title, "body", vec![], sup)
    };
    let old = human("Old rule", None).unwrap();
    let first = human("First replacement", Some(old.id.clone())).unwrap();
    assert!(human("Second replacement", Some(old.id.clone())).is_err());

    let prop = KnowledgeProposal {
        kind: KnowledgeKind::Rule,
        title: "Agent replacement".into(),
        body: "other body".into(),
        tags: vec![],
        supersedes: Some(old.id.clone()),
    };
    assert!(store.approve_knowledge("demo", &old.id).is_err());
    let rev = store.load("demo").unwrap().rev;
    let fresh = KnowledgeProposal { title: "Unrelated".into(), supersedes: None, ..prop.clone() };
    assert!(store.consolidate_proposals("demo", None, "human", &[fresh, prop.clone()]).is_err());
    assert_eq!(store.load("demo").unwrap().rev, rev, "a conflict must not partially commit the batch");
    let out = store.consolidate_proposals("demo", None, "agent:w", &[prop]).unwrap();
    assert!(store.approve_knowledge("demo", &out.added_proposed[0]).is_err());

    let p = store.load("demo").unwrap();
    let active: Vec<_> = p
        .knowledge
        .iter()
        .filter(|k| k.status == KnowledgeStatus::Active && k.supersedes.as_deref() == Some(old.id.as_str()))
        .map(|k| k.id.as_str())
        .collect();
    assert_eq!(active, vec![first.id.as_str()]);
}
