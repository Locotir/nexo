use super::*;
use crossterm::event::KeyModifiers;
use ratatui::backend::TestBackend;
use ratatui::widgets::Paragraph;
use ratatui::Terminal;

fn key(code: KeyCode) -> KeyEvent {
    KeyEvent::new(code, KeyModifiers::NONE)
}

fn plain(lines: &[Line]) -> String {
    lines.iter().map(|l| l.spans.iter().map(|s| s.content.as_ref()).collect::<String>()).collect::<Vec<_>>().join("\n")
}

fn board(id: &str, title: &str, status: NodeStatus, deps: &[&str]) -> BoardNode {
    BoardNode {
        id: id.to_string(),
        title: title.to_string(),
        status,
        depends_on: deps.iter().map(|d| (*d).to_string()).collect(),
        spec: format!("spec of {id}"),
        check: Some(format!("check {id}")),
        attempt: 2,
        cost_micros: 12_500,
        evidence: Some(format!("evidence {id}")),
        summary: format!("error {id}"),
        ..Default::default()
    }
}

fn wait_for_read(view: &mut WorkView) {
    let deadline = Instant::now() + Duration::from_secs(5);
    while view.read.pending {
        view.poll_read();
        assert!(Instant::now() < deadline, "work read timed out");
        std::thread::sleep(Duration::from_millis(1));
    }
}

#[test]
fn background_work_open_refresh_and_stale_results_preserve_the_graph() {
    let dir = tempfile::tempdir().unwrap();
    let store = ProjectStore::open(dir.path());
    let mut project = store.create_project("board", "Live board", "Goal").unwrap();
    project.work = Some(nexo_core::projects::WorkMeta { state: WorkState::Running, ..Default::default() });
    project.nodes = vec![board("node", "First node", NodeStatus::Todo, &[])];
    std::fs::write(dir.path().join("board.json"), serde_json::to_vec(&project).unwrap()).unwrap();
    let mut view = WorkView::open_from(store.clone(), "", &["board".into()]);
    let (tx, rx) = std::sync::mpsc::channel();
    let source = store.clone();
    view.read.request(move || {
        rx.recv().unwrap();
        Some((source.latest_seq(), load_runs(&source, "", &["board".into()])))
    });
    assert!(plain(&view.modal_body(76, &Theme::dark()).1).contains("loading work…"));
    tx.send(()).unwrap();
    wait_for_read(&mut view);
    assert_eq!(view.runs.len(), 1);
    assert_eq!(view.current_node().unwrap().title, "First node");
    view.detail = true;
    let (tx, rx) = std::sync::mpsc::channel();
    view.read.request(move || {
        rx.recv().unwrap();
        Some((0, vec![]))
    });
    store
        .upsert_node(
            "board",
            nexo_core::projects::store::NodeUpsert {
                id: Some("node".into()),
                title: Some("Updated node".into()),
                ..Default::default()
            },
        )
        .unwrap();
    view.request(store);
    assert_eq!(view.current_node().unwrap().title, "First node", "keep last board while loading");
    wait_for_read(&mut view);
    assert_eq!(view.current_node().unwrap().title, "Updated node");
    assert!(view.detail, "keep the inspector open across refreshes");
    tx.send(()).unwrap();
    // A later poll must not replace the board with the obsolete empty result.
    view.poll_read();
    assert_eq!(view.runs.len(), 1);
}

fn all_statuses() -> WorkView {
    let nodes = vec![
        board("write", "write", NodeStatus::Working, &["plan"]),
        board("plan", "plan", NodeStatus::Todo, &[]),
        board("wait", "wait", NodeStatus::Waiting, &["plan"]),
        board("block", "block", NodeStatus::Blocked, &["plan"]),
        board("done", "done", NodeStatus::Done, &["plan"]),
        board("review", "review", NodeStatus::Review, &["plan"]),
        board("fail", "fail", NodeStatus::Failed, &["plan"]),
        board("skip", "skip", NodeStatus::Skipped, &["plan"]),
    ];
    // failed node has no evidence, so the detail shows the error
    let mut nodes = nodes;
    nodes[6].evidence = None;
    WorkView::from_runs(vec![WorkRun {
        slug: "run-a".into(),
        title: "ship it".into(),
        state: WorkState::Running,
        nodes: order_nodes(&nodes),
    }])
}

#[test]
fn renders_every_status_in_dependency_order() {
    let theme = Theme::dark();
    let view = all_statuses();
    let (_, lines, _, _) = view.modal_body(76, &theme);
    let text = plain(&lines);
    assert!(text.contains("ship it · running · 2/8"), "{text}");
    for glyph in ["○", "◐", "◉", "✗", "✓", "◑", "✖", "⊘"] {
        assert!(text.contains(glyph), "missing {glyph} in {text}");
    }
    assert!(text.contains("×2"), "{text}");
    assert!(text.contains("$0.0125") || text.contains("$0.01"), "{text}");
    let plan = text.find("plan").expect("plan");
    let write = text.find("write").expect("write");
    assert!(plan < write, "a dependency must come first:\n{text}");

    let backend = TestBackend::new(80, 24);
    let mut term = Terminal::new(backend).expect("terminal");
    let t = std::time::Instant::now();
    term.draw(|f| {
        let lines = view.modal_body(76, &theme).1;
        f.render_widget(Paragraph::new(ratatui::text::Text::from(lines)), f.area());
    })
    .expect("draw");
    eprintln!("WORK view draw: {} us", t.elapsed().as_micros());
}

#[test]
fn keys_move_and_open_the_detail() {
    let theme = Theme::dark();
    let mut view = all_statuses();
    assert_eq!(view.key(key(KeyCode::Down)), ModalOut::Nothing);
    let text = plain(&view.modal_body(76, &theme).1);
    assert!(text.contains("▸") && text.contains("write"), "{text}");
    assert_eq!(view.key(key(KeyCode::Enter)), ModalOut::Nothing);
    let detail = plain(&view.modal_body(76, &theme).1);
    assert!(detail.contains("spec of write"), "{detail}");
    assert!(detail.contains("check write"), "{detail}");
    assert!(detail.contains("evidence write"), "{detail}");
    assert_eq!(view.key(key(KeyCode::Esc)), ModalOut::Nothing, "Esc leaves the detail");
    assert_eq!(view.key(key(KeyCode::Esc)), ModalOut::Close);
}

#[test]
fn stop_asks_before_it_sends() {
    let theme = Theme::dark();
    let mut view = all_statuses();
    assert_eq!(view.key(key(KeyCode::Char('s'))), ModalOut::Nothing);
    let asked = plain(&view.modal_body(72, &theme).1);
    assert!(asked.contains("stop this run? y/n"), "{asked}");
    assert_eq!(view.key(key(KeyCode::Char('n'))), ModalOut::Nothing);
    assert!(!plain(&view.modal_body(72, &theme).1).contains("y/n"));
    view.key(key(KeyCode::Char('s')));
    assert_eq!(view.key(key(KeyCode::Esc)), ModalOut::Nothing, "Esc declines the stop");
    view.key(key(KeyCode::Char('s')));
    assert_eq!(
        view.key(key(KeyCode::Char('y'))),
        ModalOut::Send(AgentCommand::WorkControl { slug: "run-a".into(), action: "stop".into() })
    );
}

#[test]
fn empty_state_names_the_start_command() {
    let theme = Theme::dark();
    let view = WorkView::from_runs(Vec::new());
    let text = plain(&view.modal_body(60, &theme).1);
    assert_eq!(text, EMPTY);
}
