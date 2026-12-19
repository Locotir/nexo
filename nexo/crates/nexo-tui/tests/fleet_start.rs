//! The status bar's fleet chip never counts other live sessions: they belong to `/panel`, and a bar that says
//! `7 sessions` because other tools run tells the person nothing about this one. This binary owns its process,
//! so it may point the data folder at a fixture and set the process-wide mailbox; it never reads the real `~/.nexo`.

#![cfg(unix)]

use std::path::PathBuf;
use std::sync::{Arc, OnceLock};
use std::time::{Duration, Instant};

use nexo_core::agent::AgentEvent;
use nexo_core::mail::Inbound;
use nexo_core::mailbox::Mailbox;
use nexo_tui::{App, TuiOptions};
use tokio::sync::mpsc;

fn app() -> App {
    let (tx, _rx) = mpsc::unbounded_channel();
    let opts = TuiOptions {
        reduced_motion: false,
        cwd: PathBuf::from("/tmp/project"),
        provider: "deepseek".into(),
        model: "deepseek-chat".into(),
        models: vec![("deepseek".into(), "deepseek-chat".into())],
        providers: vec![],
        theme: "dark".into(),
        mouse: true,
        show_reasoning: true,
        timestamps: false,
        fold_after: 4,
        group_tools: true,
        complete_words: true,
        suggest: false,
        hints: true,
        keys: Default::default(),
        notify_after: 15,
        notify: true,
        away_summary: true,
        tab_progress: nexo_core::config::TabProgress::Auto,
        animations: false,
        detail: nexo_core::config::Detail::Full,
        figure: nexo_core::config::Figure::Galaxy,
        // an empty session drifts its stars for a while (src/app/tests/bursts.rs); these frames are about other things
        home_stars: false,
        bursts: true,
        todo_strip: false,
        status_line: vec![],
        status_command: String::new(),
        vim: false,
        prompt: None,
        session_id: Some("20261102-100000-ef56".into()),
        sessions: vec![],
        skills: vec![],
    };
    App::new(opts, tx)
}

/// The process-wide mailbox of this binary, set once in a fixture folder: its own session and another live one.
fn own_mailbox() -> Arc<Mailbox> {
    static OWN: OnceLock<(tempfile::TempDir, Arc<Mailbox>)> = OnceLock::new();
    OWN.get_or_init(|| {
        let home = tempfile::tempdir().unwrap();
        std::env::set_var("NEXO_DATA_DIR", home.path().join("data"));
        std::env::set_var("NEXO_CONFIG_DIR", home.path().join("config"));
        std::env::set_var("NEXO_CACHE_DIR", home.path().join("cache"));
        let root = nexo_core::mailbox::mail_root();
        assert!(root.starts_with(home.path()), "the fixture folder, never the real one: {root:?}");
        std::fs::create_dir_all(&root).unwrap();
        let own = Mailbox::open(&root, "20261115-100000-aaaa", "here", "/w", false, Inbound::Auto).unwrap();
        // another session: a heartbeat whose process is alive and is not this one (the test's parent)
        let peer = Mailbox::open(&root, "20261115-100000-bbbb", "other", "/w", false, Inbound::Auto).unwrap();
        let file = root.join("20261115-100000-bbbb").join("session.json");
        let mut v: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(&file).unwrap()).unwrap();
        v["pid"] = std::os::unix::process::parent_id().into();
        std::fs::write(&file, v.to_string()).unwrap();
        std::mem::forget(peer);
        nexo_tui::set_mailbox(own.clone());
        (home, own)
    })
    .1
    .clone()
}

#[test]
fn another_live_session_never_lights_the_chip() {
    own_mailbox();
    let mut a = app();
    // the watch starts at startup and polls once a second: a few polls see the other session
    let until = Instant::now() + Duration::from_secs(3);
    while Instant::now() < until {
        a.tick();
        assert!(a.fleet.is_none(), "{:?}", a.fleet);
        std::thread::sleep(Duration::from_millis(200));
    }
}

/// The heartbeat is written by a thread of its own: with every write taking a second, the events of a turn that
/// starts ten sub-agents still go through the screen's thread, and the file ends up saying the last step.
/// An event that waited on a write would take the whole second; the bound is half of it, not a few ms, because a
/// busy CI runner can take the thread away for tens of ms between two clock reads without any disk wait.
#[test]
fn a_slow_heartbeat_write_never_holds_an_agent_event() {
    let own = own_mailbox();
    const WRITE: Duration = Duration::from_secs(1);
    own.slow_writes(WRITE);
    let mut a = app();
    let mut worst = Duration::ZERO;
    let mut timed = |a: &mut App, ev: AgentEvent| {
        let t = Instant::now();
        a.handle_agent(ev);
        worst = worst.max(t.elapsed());
    };
    timed(&mut a, AgentEvent::TurnStart { turn: 1 });
    for i in 0..10 {
        let args = serde_json::json!({ "description": format!("task {i}") });
        timed(&mut a, AgentEvent::ToolCall { id: format!("c{i}"), name: "Task".into(), args, summary: String::new() });
        timed(&mut a, AgentEvent::ToolStart { id: format!("c{i}") });
    }
    assert!(worst < WRITE / 2, "an event waited on the disk: {worst:?}");
    own.slow_writes(Duration::ZERO);
    own.flush();
    let file = nexo_core::mailbox::mail_root().join("20261115-100000-aaaa").join("session.json");
    let v: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(file).unwrap()).unwrap();
    assert_eq!(v["step"], "Task task 9", "{v}");
}
