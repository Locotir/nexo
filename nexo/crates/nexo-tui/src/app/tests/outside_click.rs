//! A left click outside a window closes it as Esc would; a decision dialog stays.

use super::*;
use crate::modal::{Modal, PickItem, PickKind, Picker};
use ratatui::layout::Rect;

fn item(v: &str) -> PickItem {
    PickItem { label: v.into(), value: v.into(), hint: String::new() }
}

fn picker(kind: PickKind) -> Modal {
    Modal::Picker(Picker::new(kind, "T", vec![item("a"), item("b")], None))
}

fn click(app: &mut App, x: u16, y: u16) {
    crate::event::mouse(
        app,
        crossterm::event::MouseEvent {
            kind: crossterm::event::MouseEventKind::Down(crossterm::event::MouseButton::Left),
            column: x,
            row: y,
            modifiers: KeyModifiers::NONE,
        },
    );
}

#[test]
fn a_click_outside_every_window_closes_it_and_a_decision_dialog_stays() {
    let goal = crate::app::Goal { text: "g".into(), round: 1, max: 3, state: nexo_core::agent::GoalState::Active };
    let req = nexo_core::permission::PermissionRequest {
        agent: None,
        id: "1".into(),
        tool: "bash".into(),
        kind: nexo_core::tool::ToolKind::Exec,
        summary: "ls".into(),
        detail: nexo_core::tool::ToolDisplay::Plain,
        suggested_rules: vec![],
    };
    let cases: Vec<(&str, Modal, bool)> = vec![
        ("model", picker(PickKind::Model), true),
        ("effort", picker(PickKind::Effort), true),
        ("resume", picker(PickKind::Session), true),
        ("mode", picker(PickKind::PermissionMode), true),
        ("theme", picker(PickKind::Theme), true),
        ("help", Modal::Help { scroll: 0, query: String::new() }, true),
        ("usage", Modal::Info(Box::new(crate::overlay::Info::new(1))), true),
        ("jobs", Modal::Jobs(Box::new(crate::jobs_view::JobsView::new(vec![]))), true),
        ("mcp", Modal::Mcp(Box::new(crate::mcp_view::McpView::new(vec![]))), true),
        ("todo", Modal::Todo(Box::new(crate::todo_view::TodoView::new(vec![]))), true),
        ("sent", Modal::Sent(Box::new(crate::sent_view::SentView::new("m".into(), vec![]))), true),
        ("goal", Modal::Goal(Box::new(crate::goal_view::GoalView::new(goal, Default::default()))), true),
        ("agents", Modal::Agents(Box::new(crate::agents_view::AgentsView::with_rows(vec![], 0, true))), true),
        ("trust", Modal::Trust(crate::modal::Trust::new("/p".into(), "x".into(), None)), false),
        ("permission", Modal::permission(req), false),
    ];
    for (name, modal, closes) in cases {
        let (mut a, _rx) = app();
        a.modal = Some(modal);
        a.dialog_size.modal.drawn = Rect::new(20, 5, 30, 10);
        // inside: the window stays (a row click may act, but nothing closes on empty ground)
        assert!(!a.modal_outside_click(25, 8), "{name}: inside is not outside");
        click(&mut a, 0, 0);
        assert_eq!(a.modal.is_none(), closes, "{name}: click outside");
    }
}

#[test]
fn a_click_off_both_panes_of_the_diff_view_closes_it() {
    let (mut a, _rx) = app();
    let mut v = crate::diffview::DiffView::from_collected(Default::default());
    v.list_area = Rect::new(0, 1, 20, 10);
    v.body_area = Rect::new(20, 1, 40, 10);
    a.diffview = Some(v);
    click(&mut a, 5, 3);
    assert!(a.diffview.is_some(), "a click on the list stays");
    click(&mut a, 30, 3);
    assert!(a.diffview.is_some(), "a click on the body stays");
    click(&mut a, 70, 20);
    assert!(a.diffview.is_none(), "a click outside both panes closes it");
}

fn wheel(app: &mut App, up: bool, x: u16, y: u16) {
    let kind =
        if up { crossterm::event::MouseEventKind::ScrollUp } else { crossterm::event::MouseEventKind::ScrollDown };
    crate::event::mouse(app, crossterm::event::MouseEvent { kind, column: x, row: y, modifiers: KeyModifiers::NONE });
}

#[test]
fn the_help_scrolls_with_the_wheel_and_a_click_closes_it() {
    let (mut a, _rx) = app();
    a.modal = Some(Modal::Help { scroll: 0, query: String::new() });
    a.dialog_size.modal.drawn = Rect::new(20, 5, 30, 10);
    wheel(&mut a, false, 25, 8);
    let Some(Modal::Help { scroll, .. }) = &a.modal else { panic!("the wheel keeps the help open") };
    assert!(*scroll > 0, "the wheel scrolls the help");
    wheel(&mut a, true, 25, 8);
    let Some(Modal::Help { scroll, .. }) = &a.modal else { panic!("still open") };
    assert_eq!(*scroll, 0, "and back up");
    click(&mut a, 25, 8);
    assert!(a.modal.is_none(), "a click inside closes it");
}

#[test]
fn the_diff_view_wheel_moves_the_list_selection_or_scrolls_the_body() {
    let (mut a, _rx) = app();
    let mut v = crate::diffview::DiffView::from_collected(Default::default());
    v.list_area = Rect::new(0, 1, 20, 10);
    v.body_area = Rect::new(20, 1, 40, 10);
    a.diffview = Some(v);
    wheel(&mut a, false, 5, 3);
    wheel(&mut a, false, 30, 3);
    wheel(&mut a, true, 30, 3);
    assert!(a.diffview.is_some(), "the wheel never closes the diff view");
}

#[test]
fn a_click_on_a_help_row_runs_the_command_like_enter_and_the_row_lights_on_hover() {
    let (mut a, mut rx) = app();
    a.opts.animations = false;
    a.modal = Some(Modal::Help { scroll: 0, query: "compact".into() });
    frame(&mut a, 120, 40);
    let compact = crate::commands::COMMANDS.iter().position(|s| s.name == "compact").unwrap();
    let (r, _) = *a.picker_rows.iter().find(|(_, i)| *i == compact).expect("the help row is clickable");
    crate::event::mouse(
        &mut a,
        crossterm::event::MouseEvent {
            kind: crossterm::event::MouseEventKind::Moved,
            column: r.x + 1,
            row: r.y,
            modifiers: KeyModifiers::NONE,
        },
    );
    assert!(matches!(a.hover, crate::app::Hover::Picker(i) if i == compact), "the row under the pointer is hovered");
    click(&mut a, r.x + 1, r.y);
    assert!(a.modal.is_none(), "the help closes");
    assert!(rx.try_recv().is_err(), "an empty chat has nothing to compact");
    assert!(a.blocks.iter().any(|b| matches!(b, Block::Notice { .. })), "and /compact ran, as Enter on it would");
}
