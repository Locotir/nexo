//! `/context` shows what the curator masked and the model recalled, in one line, only when there is something to say.

use std::path::PathBuf;

use nexo_core::agent::AgentEvent;
use nexo_core::CuratorMeter;
use nexo_tui::modal::Modal;
use nexo_tui::overlay::{meter_text, Info};
use nexo_tui::ui::rows_of;
use nexo_tui::{draw_frame, App, TuiOptions};
use ratatui::backend::TestBackend;
use ratatui::Terminal;
use tokio::sync::mpsc;

fn app() -> App {
    let (tx, _rx) = mpsc::unbounded_channel();
    let opts = TuiOptions {
        cwd: PathBuf::from("/tmp/project"),
        provider: "deepseek".into(),
        model: "deepseek-chat".into(),
        models: vec![("deepseek".into(), "deepseek-chat".into())],
        animations: false,
        ..Default::default()
    };
    let mut a = App::new(opts, tx);
    a.root = false;
    a.handle_agent(AgentEvent::Ready {
        session_id: "20261102-100000-ef56".into(),
        provider: "deepseek".into(),
        model: "deepseek-chat".into(),
        cwd: PathBuf::from("/tmp/project"),
        permission_mode: nexo_core::permission::PermissionMode::Ask,
    });
    a
}

fn context(a: &mut App, policy: &str) {
    a.handle_agent(AgentEvent::Context {
        view_tokens: 6540,
        history_tokens: 9000,
        history_bytes: 36_000,
        view_bytes: 26_160,
        messages_in_view: 3,
        messages_total: 4,
        policy: policy.into(),
        note: None,
        label: policy.into(),
        detail: None,
    });
}

fn screen(a: &mut App) -> String {
    a.modal = Some(Modal::Info(Box::new(Info::new(0).still(true))));
    let mut t = Terminal::new(TestBackend::new(100, 40)).unwrap();
    draw_frame(&mut t, a).unwrap();
    rows_of(t.backend().buffer()).join("\n")
}

fn meter(masked: [u64; 5], recalled: [u64; 5], reread: u64) -> CuratorMeter {
    CuratorMeter { masked, recalled, reread }
}

#[test]
fn the_line_shows_the_numbers_after_masking_and_recall() {
    let mut a = app();
    context(&mut a, "curator");
    assert!(!screen(&mut a).contains("masked"), "nothing masked yet");
    a.handle_agent(AgentEvent::Meter { meter: meter([12, 0, 18, 0, 12], [1, 0, 2, 0, 0], 2) });
    let s = screen(&mut a);
    assert!(s.contains("curator: 42 masked · 3 recalled (7 %) · 2 re-read"), "{s}");
    assert!(s.contains("read 1/12 · exec 2/18"), "{s}");
    assert!(!s.contains("write 0") && !s.contains("search 0") && !s.contains("other"), "{s}");
}

#[test]
fn nothing_is_shown_when_the_curator_is_off_or_nothing_was_masked() {
    let mut a = app();
    context(&mut a, "curator");
    a.handle_agent(AgentEvent::Meter { meter: meter([5, 0, 0, 0, 0], [0; 5], 0) });
    let s = screen(&mut a);
    assert!(s.contains("curator: 5 masked"), "{s}");
    assert!(!s.contains("recalled") && !s.contains("re-read"), "no zeros: {s}");
    // the policy changed: the meter goes with the curator
    context(&mut a, "plain");
    assert!(!screen(&mut a).contains("masked"));
    // a meter with no masked output says nothing
    a.handle_agent(AgentEvent::Meter { meter: CuratorMeter::default() });
    context(&mut a, "curator");
    assert!(!screen(&mut a).contains("masked"));
}

#[test]
fn the_share_is_rounded_and_never_zero_once_something_came_back() {
    let line = |m, r| meter_text(&meter([m, 0, 0, 0, 0], [r, 0, 0, 0, 0], 0)).unwrap();
    assert!(line(3, 1).starts_with("curator: 3 masked · 1 recalled (33 %)"));
    assert!(line(3, 2).contains("(67 %)"));
    assert!(line(1000, 1).contains("(1 %)"));
    assert!(line(8, 8).contains("(100 %)"));
    assert_eq!(meter_text(&CuratorMeter::default()), None);
}
