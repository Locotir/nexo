use super::*;
use crate::modal::PickKind;
use nexo_core::projects::store::NodeUpsert;
use nexo_core::projects::NodeStatus;

fn open(store: &ProjectStore) -> Picker {
    let items = project_items(&store.list_summaries(false));
    let mut p = Picker::new(PickKind::Project, "Mount projects", items, None).multiple().following(store.clone());
    check(&mut p);
    p
}

/// One check as the run loop does it: due at once, then polled until the read lands. True when it redrew.
fn check(p: &mut Picker) -> bool {
    p.feed.as_mut().unwrap().cadence.force();
    let mut changed = p.poll_feed();
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
    while p.feed_pending() == Some(true) {
        changed |= p.poll_feed();
        assert!(std::time::Instant::now() < deadline, "picker check timed out");
        std::thread::sleep(std::time::Duration::from_millis(1));
    }
    changed
}

fn values(p: &Picker) -> Vec<&str> {
    p.ranked.iter().map(|&i| p.items[i].value.as_str()).collect()
}

#[test]
fn an_open_project_picker_follows_the_store_and_keeps_filter_and_cursor() {
    let dir = tempfile::tempdir().unwrap();
    let store = ProjectStore::open(dir.path());
    for slug in ["alpha-web", "beta-web", "gamma-web", "delta-cli"] {
        store.create_project(slug, slug, "Goal").unwrap();
    }
    let mut p = open(&store);
    p.query = "web".into();
    p.refilter();
    p.selected = values(&p).iter().position(|v| *v == "gamma-web").unwrap();
    p.toggle();

    // nothing changed: the check finds the same fingerprint and asks for no redraw
    for _ in 0..3 {
        assert!(!check(&mut p), "an idle check must not redraw");
    }
    assert_eq!(p.fresh, 0);

    // another program adds one, removes one and moves the board of a third
    store.create_project("omega-web", "omega-web", "Goal").unwrap();
    store.delete_project("alpha-web").unwrap();
    store
        .upsert_node(
            "beta-web",
            NodeUpsert { title: Some("Ship".into()), status: Some(NodeStatus::Waiting), ..Default::default() },
        )
        .unwrap();
    assert!(check(&mut p), "a change on disk redraws within one check");
    let shown = values(&p);
    assert!(shown.contains(&"omega-web") && !shown.contains(&"alpha-web"), "{shown:?}");
    let beta = p.items.iter().find(|i| i.value == "beta-web").unwrap();
    assert!(beta.hint.contains("0/1 done") && beta.hint.contains("1 WAITING"), "{}", beta.hint);
    assert_eq!(p.query, "web", "the typed filter stays");
    assert!(!shown.contains(&"delta-cli"), "the filter still applies to the new rows");
    assert_eq!(p.current().unwrap().value, "gamma-web", "the cursor stays on the same project");
    assert_eq!(p.ticked, vec!["gamma-web".to_string()], "a tick stays");
    assert_eq!(p.fresh, 3, "added, removed and changed rows count as updates");

    // the hint shows by the filter and a key clears it
    let mut modal = crate::modal::Modal::Picker(p);
    modal.key(crossterm::event::KeyEvent::from(crossterm::event::KeyCode::Down));
    let crate::modal::Modal::Picker(mut p) = modal else { unreachable!() };
    assert_eq!(p.fresh, 0, "a key clears the hint");

    // the project under the cursor goes: the cursor lands on the row nearest to where it was
    let at = p.selected;
    let gone = p.current().unwrap().value.clone();
    store.delete_project(&gone).unwrap();
    assert!(check(&mut p));
    assert!(!values(&p).contains(&gone.as_str()));
    assert_eq!(p.selected, at.min(p.ranked.len() - 1));
    assert!(!check(&mut p), "idle again after the change");
}

#[test]
fn a_picker_without_a_store_never_checks() {
    let mut p = Picker::new(PickKind::Project, "Mount projects", vec![], None);
    assert_eq!(p.feed_pending(), None);
    assert!(!p.poll_feed());
}

/// UI-thread cost of one picker check: scheduling it and applying its result.
#[test]
#[ignore = "manual measurement"]
fn picker_check_ui_thread_cost() {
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
    let mut p = open(&store);
    let (mut idle, mut apply) = (Vec::new(), Vec::new());
    for round in 0..21 {
        if round % 2 == 1 {
            store.upsert_node("p3", NodeUpsert { title: Some(format!("R{round}")), ..Default::default() }).unwrap();
        }
        p.feed.as_mut().unwrap().cadence.force();
        let t = std::time::Instant::now();
        p.poll_feed();
        let mut spent = t.elapsed();
        while p.feed_pending() == Some(true) {
            std::thread::sleep(std::time::Duration::from_micros(200));
            let t = std::time::Instant::now();
            p.poll_feed();
            spent += t.elapsed();
        }
        if round % 2 == 1 { &mut apply } else { &mut idle }.push(spent.as_secs_f64() * 1e6);
    }
    for v in [&mut idle, &mut apply] {
        v.sort_by(f64::total_cmp);
    }
    eprintln!(
        "BENCH picker check UI thread: idle median={:.0}us max={:.0}us; change median={:.0}us max={:.0}us",
        idle[idle.len() / 2],
        idle[idle.len() - 1],
        apply[apply.len() / 2],
        apply[apply.len() - 1]
    );
}
