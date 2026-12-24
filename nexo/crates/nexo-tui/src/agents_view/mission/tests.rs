#[test]
#[ignore = "manual project store latency measurement"]
fn mission_io_latency() {
    let dir = tempfile::tempdir().unwrap();
    let store = super::ProjectStore::open(dir.path());
    let template = store.create_project("template", "Project", "Goal").unwrap();
    for i in 0..60 {
        let mut project = template.clone();
        project.slug = format!("project-{i}");
        project.nodes = (0..200)
            .map(|n| nexo_core::projects::BoardNode {
                id: format!("node-{n}"),
                title: format!("Node {n}"),
                ..Default::default()
            })
            .collect();
        std::fs::write(dir.path().join(format!("{}.json", project.slug)), serde_json::to_vec(&project).unwrap())
            .unwrap();
    }
    let mut samples = Vec::new();
    for _ in 0..11 {
        let start = std::time::Instant::now();
        let mut state = super::MissionState::new(store.clone(), vec![]);
        samples.push(start.elapsed().as_secs_f64() * 1000.0);
        while state.read.pending {
            state.poll_read();
            std::thread::sleep(std::time::Duration::from_millis(1));
        }
        assert_eq!(state.projects.len(), 61);
    }
    samples.sort_by(f64::total_cmp);
    eprintln!("BENCH mission open: median={:.3}ms max={:.3}ms", samples[5], samples[10]);
}

use super::*;
use ratatui::backend::TestBackend;
use ratatui::Terminal;

fn key(code: KeyCode) -> KeyEvent {
    KeyEvent::new(code, KeyModifiers::NONE)
}

fn wait_for_read(view: &mut AgentsView) {
    let m = view.mission.as_mut().unwrap();
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
    while m.read.pending {
        m.poll_read();
        assert!(std::time::Instant::now() < deadline, "mission read timed out");
        std::thread::sleep(std::time::Duration::from_millis(1));
    }
}

fn render_text(view: &mut AgentsView, w: u16, h: u16) -> String {
    let mut term = Terminal::new(TestBackend::new(w, h)).unwrap();
    let theme = Theme::by_name("dark").unwrap();
    let now = std::time::Instant::now();
    term.draw(|f| view.draw(f, Rect::new(0, 0, w, h), &theme, now, false)).unwrap();
    let buf = term.backend().buffer();
    (0..h).map(|y| (0..w).map(|x| buf[(x, y)].symbol()).collect::<String>()).collect::<Vec<_>>().join("\n")
}

#[test]
fn mission_first_open_loads_and_refresh_keeps_the_last_board() {
    let dir = tempfile::tempdir().unwrap();
    let store = ProjectStore::open(dir.path());
    store.create_project("board", "First title", "Goal").unwrap();
    let mut view = AgentsView::new(None, true).with_mission_store(store.clone(), vec![]);
    let (tx, rx) = std::sync::mpsc::channel();
    let source = store.clone();
    let m = view.mission.as_mut().unwrap();
    m.read.request(move || {
        rx.recv().unwrap();
        Some(MissionData { stamp: 1, projects: source.list_projects(false), inbox: source.inbox_items() })
    });
    assert!(render_text(&mut view, 100, 24).contains("loading projects…"));
    tx.send(()).unwrap();
    wait_for_read(&mut view);
    assert_eq!(view.mission.as_ref().unwrap().projects[0].title, "First title");
    let m = view.mission.as_mut().unwrap();
    m.read.request(|| Some(MissionData { stamp: 2, projects: vec![], inbox: vec![] }));
    m.reload(true);
    assert_eq!(m.projects[0].title, "First title", "refresh retains the last board");
    wait_for_read(&mut view);
    assert_eq!(view.mission.as_ref().unwrap().projects[0].title, "First title");
}

#[test]
fn background_open_selects_the_session_run_and_refresh_preserves_the_cursor() {
    let dir = tempfile::tempdir().unwrap();
    let store = ProjectStore::open(dir.path());
    store.create_project("other", "Other", "Goal").unwrap();
    let mut project = store.create_project("run", "Session run", "Goal").unwrap();
    project.work = Some(nexo_core::projects::WorkMeta {
        state: nexo_core::projects::WorkState::Running,
        session: "session".into(),
        ..Default::default()
    });
    std::fs::write(dir.path().join("run.json"), serde_json::to_vec(&project).unwrap()).unwrap();
    let first = store.upsert_node("run", NodeUpsert { title: Some("First".into()), ..Default::default() }).unwrap();
    let second = store.upsert_node("run", NodeUpsert { title: Some("Second".into()), ..Default::default() }).unwrap();
    let mut view = AgentsView::new(None, true).with_mission_store(store.clone(), vec![]).with_session_graph(
        Some("Session goal".into()),
        vec![],
        "session",
    );
    wait_for_read(&mut view);
    let m = view.mission.as_mut().unwrap();
    assert_eq!(m.active_slug.as_deref(), Some("run"));
    m.graph_sel = m
        .active_project()
        .unwrap()
        .tree_rows()
        .iter()
        .position(|row| m.active_project().unwrap().nodes[row.index].id == second.id)
        .unwrap();
    store
        .upsert_node("run", NodeUpsert { id: Some(first.id), status: Some(NodeStatus::Done), ..Default::default() })
        .unwrap();
    m.reload(false);
    wait_for_read(&mut view);
    assert_eq!(view.mission.as_ref().unwrap().selected_node().unwrap().id, second.id);
}

#[test]
fn three_tab_cycle_and_empty_inbox_start() {
    let dir = tempfile::tempdir().unwrap();
    let store = ProjectStore::open(dir.path());
    let mut view = AgentsView::new(None, true).with_mission_store(store, vec![]);
    wait_for_read(&mut view);
    assert_eq!(view.mission_tab(), Some(MissionTab::Graph));
    for tab in [MissionTab::Inbox, MissionTab::Knowledge, MissionTab::Graph] {
        view.key(key(KeyCode::Tab));
        assert_eq!(view.mission_tab(), Some(tab));
    }
    view.key(key(KeyCode::BackTab));
    assert_eq!(view.mission_tab(), Some(MissionTab::Knowledge));
}

#[test]
fn session_goal_and_todos_render_without_project() {
    use nexo_core::tool::{TodoItem, TodoStatus};
    let dir = tempfile::tempdir().unwrap();
    let store = ProjectStore::open(dir.path());
    let todo = vec![
        TodoItem { text: "First".into(), status: TodoStatus::Done },
        TodoItem { text: "Second".into(), status: TodoStatus::InProgress },
        TodoItem { text: "Third".into(), status: TodoStatus::Pending },
    ];
    let mut view = AgentsView::new(None, true).with_mission_store(store, vec![]).with_session_graph(
        Some("Ship it".into()),
        todo,
        "",
    );
    wait_for_read(&mut view);
    let screen = render_text(&mut view, 100, 24);
    for text in ["Ship it", "First", "done", "Second", "in progress", "Third", "pending"] {
        assert!(screen.contains(text), "missing {text}:\n{screen}");
    }
}

#[test]
fn mission_control_renders_graph_inbox_and_knowledge_and_triages_in_place() {
    let dir = tempfile::tempdir().unwrap();
    let store = ProjectStore::open(dir.path());
    store.create_project("stores", "App & MS Store", "Ship store updates").unwrap();
    let n1 = store
        .upsert_node(
            "stores",
            NodeUpsert {
                title: Some("Submit PDF Pro 1.0.4".into()),
                status: Some(NodeStatus::Waiting),
                waiting_ask: Some("Approve Microsoft Partner Center submission?".into()),
                ..Default::default()
            },
        )
        .unwrap();
    store
        .consolidate_proposals(
            "stores",
            Some(&n1.id),
            "agent:sub-1",
            &[nexo_core::projects::KnowledgeProposal {
                kind: KnowledgeKind::Rule,
                title: "Owner approval required".into(),
                body: "Always ask before sending any package to review.".into(),
                tags: vec!["store".into()],
                supersedes: None,
            }],
        )
        .unwrap();

    let mut view = AgentsView::new(None, true).with_mission_store(store.clone(), vec!["stores".into()]);
    wait_for_read(&mut view);
    assert_eq!(view.mission_tab(), Some(MissionTab::Inbox));
    view.key(key(KeyCode::Char('1')));

    // 1. Graph tab shows DAG tree, WAITING badge in header, and Action Required inspector.
    let screen = render_text(&mut view, 120, 28);
    assert!(screen.contains("2 Inbox [2 WAITING]"), "header must highlight waiting count:\n{screen}");
    assert!(screen.contains("Submit PDF Pro 1.0.4"), "DAG node missing:\n{screen}");
    assert!(screen.contains("ACTION REQUIRED"), "inspector must show action required:\n{screen}");

    // 2. Tab -> Inbox shows both the waiting node and proposed rule; `a` approves both cleanly.
    view.key(key(KeyCode::Tab));
    assert_eq!(view.mission_tab(), Some(MissionTab::Inbox));
    let inbox_screen = render_text(&mut view, 120, 28);
    assert!(inbox_screen.contains("[stores]"), "inbox item must show project badge:\n{inbox_screen}");
    view.key(key(KeyCode::Char('a'))); // approves waiting node
    view.key(key(KeyCode::Char('a'))); // approves proposed rule
    assert!(store.inbox_items().is_empty(), "both inbox items must be cleared after two approvals");

    // 3. Tab -> Knowledge shows the newly activated rule; `x` deprecates it.
    view.key(key(KeyCode::Tab));
    assert_eq!(view.mission_tab(), Some(MissionTab::Knowledge));
    wait_for_read(&mut view);
    let kb_screen = render_text(&mut view, 120, 28);
    assert!(kb_screen.contains("Owner approval required"), "activated rule must appear:\n{kb_screen}");
    view.key(key(KeyCode::Char('x')));
    let p = store.load("stores").unwrap();
    assert_eq!(p.knowledge[0].status, KnowledgeStatus::Superseded);

    // 4. Tab returns to Graph.
    view.key(key(KeyCode::Tab));
    assert_eq!(view.mission_tab(), Some(MissionTab::Graph));
}

fn seeded(dir: &std::path::Path) -> AgentsView {
    let store = ProjectStore::open(dir);
    store.create_project("stores", "App & MS Store", "Ship store updates").unwrap();
    for (t, st) in
        [("Write notes", NodeStatus::Todo), ("Submit build", NodeStatus::Waiting), ("Tag release", NodeStatus::Todo)]
    {
        store
            .upsert_node(
                "stores",
                NodeUpsert {
                    title: Some(t.into()),
                    status: Some(st),
                    waiting_ask: (st == NodeStatus::Waiting).then(|| "Approve it?".to_string()),
                    ..Default::default()
                },
            )
            .unwrap();
    }
    let mut view = AgentsView::new(None, true).with_mission_store(store, vec!["stores".into()]);
    wait_for_read(&mut view);
    view.key(key(KeyCode::Char('1')));
    view
}

fn at(view: &AgentsView, tab: MissionTab) -> (u16, u16) {
    let r = view.mission.as_ref().unwrap().tab_hits.iter().find(|(_, t)| *t == tab).unwrap().0;
    (r.x + 1, r.y)
}

#[test]
fn the_tab_bar_answers_the_mouse_like_the_keys() {
    for w in [40u16, 80, 160] {
        let dir = tempfile::tempdir().unwrap();
        let mut v = seeded(dir.path());
        let screen = render_text(&mut v, w, 24);
        assert!(screen.contains("←→ tabs") || w < 60, "{w}: the hint row lists the keys\n{screen}");
        let now = std::time::Instant::now();
        for tab in [MissionTab::Inbox, MissionTab::Knowledge, MissionTab::Graph] {
            let (x, y) = at(&v, tab);
            assert_eq!(v.click_at(x, y, now), ModalOut::Nothing);
            assert_eq!(v.mission_tab(), Some(tab), "{w}: a click on the tab switches to it");
            render_text(&mut v, w, 24);
        }
        // the tab bar never leaves the window
        for (r, _) in &v.mission.as_ref().unwrap().tab_hits {
            assert!(r.x + r.width <= w, "{w}: {r:?}");
        }
        // ←/→ do the same as Tab
        v.key(key(KeyCode::Right));
        assert_eq!(v.mission_tab(), Some(MissionTab::Inbox));
        v.key(key(KeyCode::Left));
        assert_eq!(v.mission_tab(), Some(MissionTab::Graph));
    }
}

#[test]
fn a_click_selects_a_row_the_second_opens_it_the_wheel_moves_and_outside_closes() {
    let dir = tempfile::tempdir().unwrap();
    let mut v = seeded(dir.path());
    render_text(&mut v, 100, 24);
    let rows = v.mission.as_ref().unwrap().row_hits.clone();
    assert!(rows.len() >= 3, "{rows:?}");
    let (r, i) = rows[1];
    let t0 = std::time::Instant::now();
    v.click_at(r.x + 2, r.y, t0);
    assert_eq!(v.mission.as_ref().unwrap().graph_sel, i, "one click selects");
    // the pointer over another row lights it
    assert!(v.on_hover(rows[2].0.x + 2, rows[2].0.y));
    assert_eq!(v.mission.as_ref().unwrap().hover, Some(Hot::Row(rows[2].1)));
    v.scroll_by(-1);
    assert_eq!(v.mission.as_ref().unwrap().graph_sel, i - 1, "the wheel moves the selection");
    // two clicks on a row with a worker would jump; here Enter does nothing, but it must not close
    v.click_at(r.x + 2, r.y, t0);
    let out = v.click_at(r.x + 2, r.y, t0 + std::time::Duration::from_millis(100));
    assert_eq!(out, ModalOut::Nothing);
    // outside the window is Esc
    render_text(&mut v, 100, 24);
    // a click outside the window closes the panel, exactly as Esc does (also the only way in with the mouse off)
    render_text(&mut v, 100, 24);
    v.window = ratatui::layout::Rect::new(10, 5, 20, 10);
    assert_eq!(v.click_at(0, 0, t0), ModalOut::Close, "outside closes");
    assert_eq!(
        v.key(crossterm::event::KeyEvent::from(crossterm::event::KeyCode::Esc)),
        ModalOut::Close,
        "Esc closes the same"
    );
}

#[test]
fn the_footer_drops_whole_hints_by_priority_and_never_cuts_a_word() {
    let base: &[(&str, u8)] = &[("←→ tabs", 1), ("↑↓ move", 4), ("Enter open", 3), ("Esc close", 0)];
    let ctx: &[(&str, u8)] = &[("n new node", 2), ("d done", 5), ("P new project", 8)];
    let full = fit_hints(base, ctx, 200);
    assert_eq!(full, "←→ tabs · ↑↓ move · Enter open · Esc close  │  n new node · d done · P new project");
    // the new project hint goes first, then done, and so on; the order of the rest stays
    assert_eq!(
        fit_hints(base, ctx, width(&full) - 1),
        "←→ tabs · ↑↓ move · Enter open · Esc close  │  n new node · d done"
    );
    assert_eq!(fit_hints(base, ctx, 44), "←→ tabs · Esc close  │  n new node");
    let tight = fit_hints(base, ctx, 18);
    assert_eq!(tight, "Esc close", "the close key is the last to go");
    for room in 0..120 {
        let t = fit_hints(base, ctx, room);
        assert!(width(&t) <= room || t == "Esc close", "{room}: {t}");
        assert!(!t.contains('…'), "{room}: {t}");
    }
}

#[test]
fn the_panel_footer_keeps_whole_hints_and_a_big_screen_gives_the_empty_pane_a_use() {
    for (w, h) in [(100u16, 30u16), (200, 50)] {
        let dir = tempfile::tempdir().unwrap();
        let mut v = seeded(dir.path());
        let screen = render_text(&mut v, w, h);
        let rows: Vec<&str> = screen.lines().collect();
        let foot = rows.iter().find(|r| r.contains("Esc close")).unwrap_or_else(|| panic!("{w}x{h}\n{screen}"));
        assert!(!foot.contains('…'), "{w}x{h}: no hint is cut: {foot}\n{screen}");
        // the tree has three nodes: the pane says what else it takes and the keys
        assert!(screen.contains("add a node") && screen.contains("start another project"), "{w}x{h}\n{screen}");
        let col =
            rows.iter().find_map(|r| r.chars().position(|c| c == '┬').filter(|_| r.contains("├") || r.contains("┬")));
        let col = col.unwrap_or_else(|| panic!("{w}x{h}: divider\n{screen}"));
        if w >= 200 {
            assert!(col <= usize::from(w) * 55 / 100, "{w}x{h}: the detail pane gets half the width, divider at {col}");
        } else {
            assert!(col > usize::from(w) * 60 / 100, "{w}x{h}: divider at {col}");
        }
    }
}

/// `NEXO_SHOW=1 cargo test show_the_panel -- --nocapture` prints the panel as text at 80 and 160 columns.
#[test]
fn show_the_panel() {
    if std::env::var_os("NEXO_SHOW").is_none() {
        return;
    }
    for w in [80u16, 160] {
        let dir = tempfile::tempdir().unwrap();
        let mut v = seeded(dir.path());
        println!("--- {w} cols, Graph tab ---\n{}", render_text(&mut v, w, 16));
    }
}

/// Let the background check run now instead of after its interval, then wait for it to settle.
fn live_check(view: &mut AgentsView) -> bool {
    let m = view.mission.as_mut().unwrap();
    m.cadence.force();
    let changed = view.poll_project_read();
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
    let mut changed = changed;
    while view.project_read_pending() == Some(true) {
        changed |= view.poll_project_read();
        assert!(std::time::Instant::now() < deadline, "live check timed out");
        std::thread::sleep(std::time::Duration::from_millis(1));
    }
    changed
}

#[test]
fn an_open_board_follows_the_store_keeps_the_cursor_and_stays_still_when_idle() {
    let dir = tempfile::tempdir().unwrap();
    let store = ProjectStore::open(dir.path());
    store.create_project("board", "Board", "Goal").unwrap();
    let ids: Vec<String> = (0..30)
        .map(|i| store.upsert_node("board", NodeUpsert { title: Some(format!("Node {i}")), ..Default::default() }))
        .map(|n| n.unwrap().id)
        .collect();
    let mut view = AgentsView::new(None, true).with_mission_store(store.clone(), vec![]);
    wait_for_read(&mut view);
    let row_of = |v: &AgentsView, id: &str| {
        let p = v.mission.as_ref().unwrap().active_project().unwrap();
        p.tree_rows().iter().position(|r| p.nodes[r.index].id == id).unwrap()
    };
    let m = view.mission.as_mut().unwrap();
    m.graph_sel = 20;
    m.graph_scroll = 15;
    let picked = m.selected_node().unwrap().id.clone();

    // nothing changed: the check finds the same stamp, applies nothing and asks for no redraw
    for _ in 0..3 {
        assert!(!live_check(&mut view), "an idle check must not redraw");
    }
    assert_eq!(view.mission.as_ref().unwrap().fresh, 0);

    // another program writes the board: a node above the cursor goes, a waiting ask comes, a card lands
    store.remove_node("board", &ids[0]).unwrap();
    store
        .upsert_node(
            "board",
            NodeUpsert {
                id: Some(ids[25].clone()),
                status: Some(NodeStatus::Waiting),
                waiting_ask: Some("Which port?".into()),
                progress: Some(40),
                ..Default::default()
            },
        )
        .unwrap();
    store.add_human_knowledge("board", KnowledgeKind::Decision, "Use port 8080", "body", vec![], None).unwrap();
    store.create_project("fresh", "Fresh project", "Goal").unwrap();
    assert!(live_check(&mut view), "a change on disk redraws within one check");
    let m = view.mission.as_ref().unwrap();
    assert_eq!(m.selected_node().unwrap().id, picked, "the cursor stays on the same node");
    assert_eq!(m.graph_sel, row_of(&view, &picked));
    assert_eq!(m.graph_sel - m.graph_scroll, 5, "the selected row stays at the same place on screen");
    assert!(m.projects.iter().any(|p| p.slug == "fresh"));
    assert!(m.inbox.iter().any(|e| matches!(e, InboxEntry::Node { node, .. } if node.id == ids[25])));
    assert!(m.active_project().unwrap().knowledge.iter().any(|k| k.title == "Use port 8080"));
    assert!(m.fresh >= 4, "removed node, waiting node, card and project count as updates: {}", m.fresh);
    assert!(render_text(&mut view, 120, 24).contains("updated"));
    view.key(key(KeyCode::Down));
    assert_eq!(view.mission.as_ref().unwrap().fresh, 0, "a key clears the hint");

    // a project file rewritten by hand, without touching the sequence, is seen too
    let mut p = store.load("fresh").unwrap();
    p.title = "Renamed by hand".into();
    std::fs::write(dir.path().join("fresh.json"), serde_json::to_vec_pretty(&p).unwrap()).unwrap();
    assert!(live_check(&mut view));
    assert!(view.mission.as_ref().unwrap().projects.iter().any(|p| p.title == "Renamed by hand"));
}

/// UI-thread cost of one live check: scheduling it and applying its result.
#[test]
#[ignore = "manual measurement"]
fn live_check_ui_thread_cost() {
    let dir = tempfile::tempdir().unwrap();
    let store = ProjectStore::open(dir.path());
    for i in 0..20 {
        store.create_project(&format!("p{i}"), "Project", "Goal").unwrap();
        for n in 0..50 {
            store
                .upsert_node(&format!("p{i}"), NodeUpsert { title: Some(format!("N{n}")), ..Default::default() })
                .unwrap();
        }
    }
    let mut view = AgentsView::new(None, true).with_mission_store(store.clone(), vec![]);
    wait_for_read(&mut view);
    let (mut idle, mut apply) = (Vec::new(), Vec::new());
    for round in 0..21 {
        if round % 2 == 1 {
            store.upsert_node("p3", NodeUpsert { title: Some(format!("R{round}")), ..Default::default() }).unwrap();
        }
        let m = view.mission.as_mut().unwrap();
        m.cadence.force();
        let t = std::time::Instant::now();
        view.poll_project_read();
        let schedule = t.elapsed();
        let mut spent = schedule;
        while view.project_read_pending() == Some(true) {
            std::thread::sleep(std::time::Duration::from_micros(200));
            let t = std::time::Instant::now();
            view.poll_project_read();
            spent += t.elapsed();
        }
        if round % 2 == 1 { &mut apply } else { &mut idle }.push(spent.as_secs_f64() * 1e6);
    }
    for v in [&mut idle, &mut apply] {
        v.sort_by(f64::total_cmp);
    }
    eprintln!(
        "BENCH live check UI thread: idle median={:.0}us max={:.0}us; change median={:.0}us max={:.0}us",
        idle[idle.len() / 2],
        idle[idle.len() - 1],
        apply[apply.len() / 2],
        apply[apply.len() - 1]
    );
}

#[test]
fn the_empty_panel_says_what_a_project_is_and_the_one_key_that_makes_it() {
    let dir = tempfile::tempdir().unwrap();
    let mut view = AgentsView::new(None, true).with_mission_store(ProjectStore::open(dir.path()), vec![]);
    wait_for_read(&mut view);
    let s = render_text(&mut view, 100, 24);
    assert!(s.contains("No projects yet.") && s.contains("task board") && s.contains("`n`"), "{s}");
    assert!(!s.contains("nexo-race") && !s.contains("detached"), "{s}");
}
