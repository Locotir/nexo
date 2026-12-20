//! Demand-driven replay layout regression tests.
use super::super::*;
use super::bare;
use crate::draw_frame;
use crate::ui::rows_of;
use nexo_core::agent::AgentEvent;
use nexo_core::message::{Message, Part, Role};
use nexo_core::stream::Usage;
use nexo_core::tool::ToolOutput;
use ratatui::backend::TestBackend;
use ratatui::Terminal;
use tokio::sync::mpsc;

fn replay(n: usize) -> (App, mpsc::UnboundedReceiver<AgentCommand>) {
    let (mut a, rx) = bare();
    a.opts.animations = false;
    a.handle_agent(AgentEvent::HistoryCleared);
    for i in 0..n {
        a.handle_agent(AgentEvent::History {
            index: i,
            message: Message::assistant(format!("message {i}: old searchable text\n```rust\nfn example() {{}}\n```")),
        });
    }
    (a, rx)
}
fn replay_tail(a: &mut App, _n: usize) {
    a.handle_agent(AgentEvent::Usage {
        turn: Usage::default(),
        call: Usage::default(),
        session: Usage::default(),
        cost_usd: 0.0,
    });
}
#[test]
fn resume_draws_tail_without_wrapping_old_blocks() {
    let (mut a, _rx) = replay(3200);
    replay_tail(&mut a, 3200);
    let mut t = Terminal::new(TestBackend::new(100, 30)).unwrap();
    draw_frame(&mut t, &mut a).unwrap();
    let text = rows_of(t.backend().buffer()).join("\n");
    assert!(text.contains("message 3199"), "{text}");
    assert!(!text.contains("Loading session"));
    assert!(a.cache[1].is_none());
    assert!(a.cache.iter().filter(|c| c.is_some()).count() < 100);
    a.scroll_to_top();
    draw_frame(&mut t, &mut a).unwrap();
    assert!(rows_of(t.backend().buffer()).join("\n").contains("message 0"));
    while a.scroll < a.max_scroll(a.transcript_area.height as usize) {
        a.scroll_by(20);
        draw_frame(&mut t, &mut a).unwrap();
    }
    // the welcome card of a resumed session takes no rows, so it is never wrapped
    assert!(a.cache.iter().enumerate().all(|(i, c)| c.is_some() || a.hidden(i)));
    a.layout(a.last_width);
    let exact: usize = (0..a.blocks.len())
        .map(|i| {
            let n = a.shown(i, a.last_width);
            n + a.gap_after(i, n)
        })
        .sum();
    assert_eq!(a.total_lines, exact);
}
#[test]
fn search_and_copy_resolve_unseen_blocks() {
    let (mut a, _rx) = replay(200);
    replay_tail(&mut a, 200);
    let mut t = Terminal::new(TestBackend::new(100, 30)).unwrap();
    draw_frame(&mut t, &mut a).unwrap();
    assert!(a.cache[1].is_none());
    // Resolve the unseen block before constructing absolute selection coordinates.
    let height = a.height(1, a.last_width);
    a.layout(a.last_width);
    let line = a.offsets[1];
    let mut selection = crate::select::Selection::new(crate::select::Pos { line, col: 0 });
    selection.head.line += height - 1;
    selection.head.col = usize::MAX - 1;
    a.selection = Some(selection);
    let copied = a.selection_text().unwrap();
    assert!(copied.contains("message 0:"));
    a.open_search();
    a.search.as_mut().unwrap().query = "message 17:".into();
    a.rematch();
    a.search_first();
    draw_frame(&mut t, &mut a).unwrap();
    assert!(rows_of(t.backend().buffer()).join("\n").contains("message 17:"));
    a.search_jump(true);
    draw_frame(&mut t, &mut a).unwrap();
    assert!(rows_of(t.backend().buffer()).join("\n").contains("message 17:"));
}

#[test]
fn replay_bookmarks_follow_group_headers_and_late_results() {
    let (mut a, _rx) = bare();
    a.opts.group_tools = true;
    for i in 0..6 {
        let message = match i {
            2 => Message::user("next"),
            4 => Message::tool_results(vec![Part::tool_result("c0", "late", false)]),
            _ => Message::new(Role::Assistant, vec![Part::tool_call(format!("c{i}"), "read", serde_json::json!({}))]),
        };
        a.handle_agent(AgentEvent::History { index: i, message });
    }
    for (index, id) in [(0, "c0"), (3, "c3"), (4, "c0")] {
        let at = a.history_blocks[&index];
        assert_eq!(a.tasks.tools[id], at);
        assert!(matches!(&a.blocks[at], Block::Tool { id: actual, .. } if actual == id));
        assert!(a.group_of(at).is_some());
    }
}

#[test]
fn grouped_tool_results_remain_visible_after_replay() {
    let (mut a, _rx) = bare();
    a.opts.group_tools = true;
    a.handle_agent(AgentEvent::HistoryCleared);
    a.handle_agent(AgentEvent::HistoryReplay { total: 3, history_tokens: None });
    a.handle_agent(AgentEvent::History { index: 0, message: Message::user("look around") });
    a.handle_agent(AgentEvent::History {
        index: 1,
        message: Message::new(
            Role::Assistant,
            vec![
                Part::tool_call("c1", "bash", serde_json::json!({"command": "ls src"})),
                Part::tool_call("c2", "bash", serde_json::json!({"command": "rg count"})),
            ],
        ),
    });
    a.handle_agent(AgentEvent::History {
        index: 2,
        message: Message::tool_results(vec![
            Part::tool_result("c1", "main.rs\nlib.rs\napp.rs", false),
            Part::tool_result("c2", "src/app.rs:12: count\nsrc/lib.rs:4: count", false),
        ]),
    });
    a.handle_agent(AgentEvent::ToolCall {
        id: "c1".into(),
        name: "bash".into(),
        args: serde_json::json!({"command": "ls src"}),
        summary: "ls src".into(),
    });
    a.handle_agent(AgentEvent::ToolDone {
        id: "c1".into(),
        output: ToolOutput::ok("main.rs\nlib.rs\napp.rs"),
        elapsed_ms: 0,
    });
    a.handle_agent(AgentEvent::ToolCall {
        id: "c2".into(),
        name: "bash".into(),
        args: serde_json::json!({"command": "rg count"}),
        summary: "rg count".into(),
    });
    a.handle_agent(AgentEvent::ToolDone {
        id: "c2".into(),
        output: ToolOutput::ok("src/app.rs:12: count\nsrc/lib.rs:4: count"),
        elapsed_ms: 0,
    });
    let width = 99;
    assert!(a.blocks.iter().any(|b| matches!(b, Block::Group { .. })), "the calls fold into a group");
    let n = a.blocks.len();
    replay_tail(&mut a, n);
    for _ in 0..8 {
        a.tick_frame(false);
    }
    assert!(a.resume_load.is_none(), "replay ends without a layout gate");
    a.transcript_area = ratatui::layout::Rect::new(0, 0, width as u16, 24);
    a.layout(width);
    let group = a.blocks.iter().position(|b| matches!(b, Block::Group { .. })).unwrap();
    if a.hidden(group) {
        // Batched calls own their rows, so their redundant group header is hidden.
        for i in group + 1..=group + 2 {
            assert!(!a.hidden(i), "batched call {i} is visible");
            assert_eq!(a.block_at_line(a.offsets[i]), Some(i), "batched call {i} is laid out");
        }
    } else {
        assert_eq!(a.block_at_line(a.offsets[group]), Some(group), "the group is visible after layout");
    }
}

/// The syntax and theme sets load once on a worker; the replay's first draw then highlights
/// without paying that load, which took most of an 88 ms first draw in a release build.
#[test]
fn highlighter_warms_off_the_ui_thread() {
    use crate::render::code::{warm_sets, Sets};
    // fresh sets, so another test's highlighting cannot have loaded them first
    let sets: &'static Sets = Box::leak(Box::new(Sets::new()));
    assert!(!sets.loaded());
    warm_sets(sets).join().unwrap();
    assert!(sets.loaded(), "the worker loaded both sets");
    crate::render::code::warm().join().unwrap();
    let lines = crate::render::code::highlight("fn main() {}\n", "rust", &crate::theme::Theme::nexo());
    assert!(!lines.is_empty());
}

/// A wheel scroll up a resumed history glides on: the blocks it brings near the view are wrapped
/// a few at a time and grow above it, and the text under the reader moves with them instead of the
/// glide stopping at each one.
#[test]
fn a_scroll_up_a_resumed_history_glides_on() {
    let (mut a, _rx) = replay(1200);
    replay_tail(&mut a, 1200);
    a.opts.animations = true;
    let mut clock = a.now();
    a.fx.clock = Some(clock);
    let mut t = Terminal::new(TestBackend::new(100, 30)).unwrap();
    draw_frame(&mut t, &mut a).unwrap();
    for step in 0..300 {
        a.scroll_by(-3);
        clock += std::time::Duration::from_millis(16);
        a.fx.clock = Some(clock);
        draw_frame(&mut t, &mut a).unwrap();
        assert!(a.scroll_fx.is_moving(a.now()), "the glide stopped at step {step}");
    }
    let wrapped = a.cache.iter().filter(|c| c.as_ref().is_some_and(|c| c.2.is_some())).count();
    assert!(wrapped < 200, "{wrapped} blocks hold lines; only those near the view should");
}

#[test]
fn a_view_near_the_end_of_a_tall_block_wraps_the_blocks_below_it() {
    let (mut a, _rx) = replay(0);
    let first = a.blocks.len();
    let tall = "one paragraph\n\n".repeat(300);
    a.handle_agent(AgentEvent::History { index: 0, message: Message::assistant(tall) });
    for index in 1..300 {
        a.handle_agent(AgentEvent::History { index, message: Message::assistant("next\n\nparagraph") });
    }
    replay_tail(&mut a, 300);
    a.transcript_area.height = 30;
    // The tall block has been measured, its neighbour is still a placeholder.
    let height = a.height(first, 100);
    assert!(height > 4 * 30);
    a.layout(100);
    assert!(a.cache[first + 1].is_none());
    a.scroll_by(height as i32 - 2);
    a.layout(100);
    assert!(a.cache[first + 1].is_some(), "the next block is in view, not an estimated row");
}

// The agent replays a `/loop` prompt's mark before its message: a resumed session draws it as the loop's, and the
// person's words after it with their own rail.
#[test]
fn a_resumed_loop_prompt_keeps_its_mark_and_the_person_keeps_theirs() {
    let (mut a, _rx) = bare();
    a.handle_agent(AgentEvent::HistoryCleared);
    a.handle_agent(AgentEvent::HistoryReplay { total: 4, history_tokens: None });
    a.handle_agent(AgentEvent::Loop { id: 2, phase: nexo_core::agent::LoopPhase::Running });
    a.handle_agent(AgentEvent::History { index: 0, message: Message::user("looped chores") });
    a.handle_agent(AgentEvent::History { index: 1, message: Message::assistant("done") });
    a.handle_agent(AgentEvent::History { index: 2, message: Message::user("typed by hand") });
    a.handle_agent(AgentEvent::History { index: 3, message: Message::assistant("ok") });
    let users: Vec<(String, Option<u64>)> = a
        .blocks
        .iter()
        .filter_map(|b| match b {
            Block::User { text, looped, .. } => Some((text.clone(), *looped)),
            _ => None,
        })
        .collect();
    assert_eq!(users, [("looped chores".to_string(), Some(2)), ("typed by hand".to_string(), None)]);
    assert_eq!(a.activity(), None, "a replayed mark leaves no preparation behind");
}

#[test]
fn preview_is_draw_only_and_yields_to_the_complete_replay() {
    let (mut a, _rx) = bare();
    a.handle_agent(AgentEvent::HistoryCleared);
    let welcome = a.blocks.len();
    a.handle_agent(AgentEvent::HistoryReplay { total: 3, history_tokens: None });
    let message = |index| AgentEvent::History { index, message: Message::assistant(format!("row {index}")) };
    a.handle_agent(AgentEvent::HistoryPreview { events: vec![message(2)] });
    a.handle_agent(message(0));
    a.handle_agent(message(1));
    a.input.set_text("draft");
    let mut t = Terminal::new(TestBackend::new(100, 30)).unwrap();
    draw_frame(&mut t, &mut a).unwrap();
    let screen = rows_of(t.backend().buffer()).join("\n");
    assert!(screen.contains("row 2") && screen.contains("draft") && !screen.contains("row 0"));
    assert!(a.offsets.is_empty());
    assert_eq!(a.blocks.len(), welcome + 2);
    a.handle_agent(message(2));
    assert!(a.preview.is_none());
    assert_eq!(a.blocks.len(), welcome + 3);
    draw_frame(&mut t, &mut a).unwrap();
    let screen = rows_of(t.backend().buffer()).join("\n");
    assert!(screen.contains("row 0") && screen.contains("row 2"));
    assert_eq!(a.input.text(), "draft");
}

#[test]
fn scrolling_the_preview_carries_over_and_a_new_session_discards_it() {
    let (mut a, _rx) = bare();
    let row = |index| AgentEvent::History { index, message: Message::assistant(format!("row {index}")) };
    a.handle_agent(AgentEvent::HistoryCleared);
    a.handle_agent(AgentEvent::HistoryReplay { total: 60, history_tokens: None });
    a.handle_agent(AgentEvent::HistoryPreview { events: (30..60).map(row).collect() });
    let mut t = Terminal::new(TestBackend::new(100, 25)).unwrap();
    draw_frame(&mut t, &mut a).unwrap();
    a.scroll_by(-5);
    for i in 0..60 {
        a.handle_agent(row(i));
    }
    draw_frame(&mut t, &mut a).unwrap();
    assert!(!a.follow);
    assert_eq!(a.scroll + 5, a.max_scroll(a.transcript_area.height as usize));
    a.scroll_to_end();
    a.handle_agent(AgentEvent::HistoryReplay { total: 60, history_tokens: None });
    a.handle_agent(AgentEvent::HistoryPreview { events: vec![row(59)] });
    a.scroll_by(-2);
    a.handle_agent(AgentEvent::HistoryCleared);
    assert!(a.preview.is_none() && a.follow);
    assert_eq!((a.preview_scroll, a.replay_remaining, a.words.pending()), (0, 0, 0));
}

#[test]
fn an_old_message_with_the_same_words_cannot_acknowledge_new_input() {
    let (mut a, _rx) = bare();
    a.handle_agent(AgentEvent::HistoryReplay { total: 1, history_tokens: None });
    a.pending_stamps.push_back("again".into());
    a.unechoed.push(("again".into(), a.now(), false));
    a.handle_agent(AgentEvent::History { index: 0, message: Message::user("again") });
    assert_eq!((a.pending_stamps.len(), a.unechoed.len()), (1, 1));
    a.handle_agent(AgentEvent::History { index: 1, message: Message::user("again") });
    assert!(a.pending_stamps.is_empty() && a.unechoed.is_empty());
    assert_eq!(a.user_messages.len(), 2);
}
