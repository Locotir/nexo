use super::*;

fn request(cwd: &std::path::Path) -> Request {
    Request {
        session: "session".into(),
        started_ms: 1,
        goal: format!("{}\nsecond line", "é".repeat(90)),
        cwd: cwd.into(),
        mounted: vec![],
        auto_mount_disabled: false,
        binding: None,
        event: Event::Working,
    }
}

#[test]
fn every_transition_updates_one_goal_node_and_preserves_unicode() {
    let dir = tempfile::tempdir().unwrap();
    let store = ProjectStore::open(dir.path().join("store"));
    let cwd = dir.path().join("repository").join("nested");
    std::fs::create_dir_all(&cwd).unwrap();
    std::fs::create_dir(dir.path().join("repository/.git")).unwrap();
    let mut req = request(&cwd);
    let binding = apply(&store, &req, None).unwrap().unwrap();
    assert_eq!(binding.project, "repository");
    assert_eq!(binding.node, "goal-1");
    let project = store.load(&binding.project).unwrap();
    assert_eq!(project.nodes[0].title, "é".repeat(80));
    assert_eq!(project.nodes[0].status, NodeStatus::Working);
    req.binding = Some(binding.clone());
    for (event, status, ask) in [
        (Event::Waiting("approve deployment".into()), NodeStatus::Waiting, Some("approve deployment")),
        (Event::Working, NodeStatus::Working, None),
        (Event::Paused, NodeStatus::Waiting, Some("paused")),
        (Event::Working, NodeStatus::Working, None),
        (Event::Done("finished".into()), NodeStatus::Done, None),
        (Event::Working, NodeStatus::Working, None),
        (Event::Cleared, NodeStatus::Todo, None),
    ] {
        req.event = event;
        let updated = apply(&store, &req, None).unwrap().unwrap();
        assert_eq!(updated.node, binding.node);
        let project = store.load(&binding.project).unwrap();
        assert_eq!(project.nodes.len(), 1);
        let node = &project.nodes[0];
        assert_eq!(node.status, status);
        assert_eq!(node.waiting_ask.as_deref(), ask);
        if status == NodeStatus::Done {
            assert_eq!(node.progress, Some(100));
            assert_eq!(node.summary, "finished");
        }
    }
    req.event = Event::Todo(vec![
        TodoItem { text: "done".into(), status: TodoStatus::Done },
        TodoItem { text: "running".into(), status: TodoStatus::InProgress },
        TodoItem { text: "next".into(), status: TodoStatus::Pending },
    ]);
    apply(&store, &req, None).unwrap();
    let node = store.load(&binding.project).unwrap().nodes.remove(0);
    assert_eq!(node.progress, Some(33));
    assert_eq!(node.summary, "1/3: running");
    req.event = Event::Todo(vec![]);
    apply(&store, &req, None).unwrap();
    assert_eq!(store.load(&binding.project).unwrap().nodes[0].progress, Some(0));
    req.started_ms += 1;
    req.mounted = vec![binding.project.clone()];
    req.event = Event::Working;
    let second = apply(&store, &req, Some(&binding)).unwrap().unwrap();
    assert_eq!(second.node, "goal-2");
    assert!(second.automatic, "a later goal must not turn a presentation-only mount into prompt context");
}

#[test]
fn first_mount_wins_unmount_disables_creation_and_fallback_uses_folder() {
    let dir = tempfile::tempdir().unwrap();
    let store = ProjectStore::open(dir.path().join("store"));
    store.create_project("first", "First", "").unwrap();
    store.create_project("second", "Second", "").unwrap();
    let cwd = dir.path().join("folder");
    std::fs::create_dir(&cwd).unwrap();
    let mut req = request(&cwd);
    req.auto_mount_disabled = true;
    assert!(apply(&store, &req, None).unwrap().is_none());
    assert!(store.load("folder").is_err());
    req.mounted = vec!["first".into(), "second".into()];
    assert_eq!(apply(&store, &req, None).unwrap().unwrap().project, "first");
    req.mounted.clear();
    req.auto_mount_disabled = false;
    assert_eq!(apply(&store, &req, None).unwrap().unwrap().project, "folder");
    assert!(store.load("second").unwrap().nodes.is_empty());
}

#[test]
fn summaries_are_bounded_on_character_boundaries() {
    assert_eq!(patch(&Event::Done("é".repeat(200))).summary.unwrap(), "é".repeat(140));
    let patch = patch(&Event::Todo(vec![TodoItem { text: "é".repeat(200), status: TodoStatus::InProgress }]));
    assert_eq!(patch.summary.unwrap().chars().count(), 140);
}

#[test]
fn concurrent_goal_reservations_cannot_overwrite_existing_nodes() {
    let dir = tempfile::tempdir().unwrap();
    let store = ProjectStore::open(dir.path());
    store.create_project("p", "P", "").unwrap();
    let threads: Vec<_> = (0..8)
        .map(|_| {
            let store = store.clone();
            std::thread::spawn(move || {
                store
                    .create_goal_node(
                        "p",
                        NodeUpsert {
                            title: Some("Goal".into()),
                            status: Some(NodeStatus::Working),
                            ..Default::default()
                        },
                    )
                    .unwrap()
                    .id
            })
        })
        .collect();
    let mut ids: Vec<_> = threads.into_iter().map(|t| t.join().unwrap()).collect();
    ids.sort();
    ids.dedup();
    assert_eq!(ids.len(), 8);
    assert_eq!(store.load("p").unwrap().nodes.len(), 8);
}

#[test]
fn old_projects_and_session_project_lines_load_without_new_fields() {
    let dir = tempfile::tempdir().unwrap();
    let store = ProjectStore::open(dir.path().join("store"));
    let project = store.create_project("old", "Old", "").unwrap();
    let mut json = serde_json::to_value(project).unwrap();
    json.as_object_mut().unwrap().remove("work");
    std::fs::write(store.root().join("old.json"), serde_json::to_vec(&json).unwrap()).unwrap();
    assert_eq!(store.load("old").unwrap().slug, "old");
    let mut session = crate::session::Session::create_in(dir.path(), dir.path(), "mock", "model").unwrap();
    let legacy = dir.path().join("legacy.jsonl");
    let mut bytes = std::fs::read(session.path()).unwrap();
    bytes.extend_from_slice(b"{\"type\":\"projects\",\"slugs\":[\"old\"]}\n");
    std::fs::write(&legacy, bytes).unwrap();
    let loaded = crate::session::Session::open_path(&legacy).unwrap();
    assert_eq!(loaded.mounted_projects(), &["old"]);
    assert!(!loaded.auto_mount_disabled());
    assert!(loaded.project_goal().is_none());
    session.record_projects(vec!["old".into()]).unwrap();
    session.disable_auto_mount().unwrap();
    session.record_projects(vec![]).unwrap();
    let binding = Binding {
        session: session.id().into(),
        started_ms: 1,
        goal: "Goal".into(),
        project: "old".into(),
        node: "goal-1".into(),
        automatic: false,
    };
    session.record_project_goal(binding.clone()).unwrap();
    let loaded = crate::session::Session::open_path(session.path()).unwrap();
    assert!(loaded.auto_mount_disabled());
    assert!(loaded.mounted_projects().is_empty());
    assert_eq!(loaded.project_goal(), Some(&binding));
    session.reset_with(&[]).unwrap();
    let loaded = crate::session::Session::open_path(session.path()).unwrap();
    assert!(loaded.auto_mount_disabled());
    assert_eq!(loaded.project_goal(), Some(&binding));
}
