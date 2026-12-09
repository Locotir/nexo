//! The line that says a compaction is running: it turns while the work runs, and the outcome takes its place.

use super::*;

const START: &str = "compacting the history…";
const DONE: &str = "history compacted: 214 messages, ~412000 tokens → 12 messages, ~38000 tokens";
const STOPPED: &str = "compaction stopped";

fn say(a: &mut App, text: &str) {
    a.handle_agent(AgentEvent::Notice { level: Level::Info, text: text.into(), problem: None });
}

fn fail(a: &mut App, title: &str, why: &str) {
    let problem = Some(Box::new(nexo_core::Problem::new(title, why)));
    a.handle_agent(AgentEvent::Notice { level: Level::Error, text: title.into(), problem });
}

/// How many lines still say that work is running.
fn turning(a: &App) -> usize {
    a.blocks.iter().filter(|b| matches!(b, Block::Progress { .. })).count()
}

/// The texts of the notices, in order.
fn notices(a: &App) -> Vec<&str> {
    a.blocks
        .iter()
        .filter_map(|b| match b {
            Block::Notice { text, .. } => Some(text.as_str()),
            _ => None,
        })
        .collect()
}

fn on_screen(a: &mut App, what: &str) -> bool {
    frame(a, 100, 30).iter().any(|r| r.contains(what))
}

/// A session with one exchange behind it, as the agent would compact. Nothing fades in: a new block would ask
/// for frames of its own.
fn talked() -> (App, mpsc::UnboundedReceiver<AgentCommand>) {
    let (mut a, rx) = app();
    a.opts.animations = false;
    a.handle_agent(AgentEvent::History { index: 0, message: Message::user("read the parser") });
    a.handle_agent(AgentEvent::History { index: 1, message: Message::assistant("It is read.") });
    (a, rx)
}

#[test]
fn the_result_takes_the_place_of_the_running_line() {
    let (mut a, _rx) = talked();
    let before = a.blocks.len();
    say(&mut a, START);
    assert_eq!((a.blocks.len(), turning(&a)), (before + 1, 1));
    assert!(a.tail_is_live(), "the line asks for the beat");
    assert!(on_screen(&mut a, "⟳ compact     summarising the history"));
    // the event says it is done: the line tells the sizes at once
    a.handle_agent(AgentEvent::Compacted { before_tokens: 412_000, after_tokens: 38_000 });
    assert_eq!((a.blocks.len(), turning(&a)), (before + 1, 0), "replaced where it was, nothing added");
    assert!(!a.tail_is_live());
    assert!(on_screen(&mut a, "✓ compact     412k → 38k tokens"));
    assert!(!on_screen(&mut a, "summarising"), "the running line is gone");
    // the agent's own line, which also counts the messages, takes that place
    say(&mut a, DONE);
    assert_eq!(a.blocks.len(), before + 1);
    assert_eq!(notices(&a), [DONE], "the block holds the agent's words");
    assert!(on_screen(&mut a, "✓ compact     412k → 38k tokens · 214 → 12 messages"));
    assert!(!on_screen(&mut a, "history compacted"), "the label says it");
}

#[test]
fn the_agents_line_alone_ends_the_running_line() {
    let (mut a, _rx) = talked();
    let before = a.blocks.len();
    say(&mut a, START);
    say(&mut a, DONE);
    assert_eq!((a.blocks.len(), turning(&a)), (before + 1, 0));
    assert_eq!(notices(&a), [DONE]);
    // a result that finds no line to replace is a notice like any other, as is the word that there is none to do
    say(&mut a, DONE);
    say(&mut a, "nothing to compact");
    assert_eq!(notices(&a), [DONE, DONE, "nothing to compact"]);
    // a result of other sizes does not take the place of an earlier one
    a.handle_agent(AgentEvent::Compacted { before_tokens: 9, after_tokens: 3 });
    assert_eq!(a.blocks.len(), before + 3, "the event alone adds no line");
}

#[test]
fn nothing_to_compact_ends_the_running_line() {
    let (mut a, _rx) = talked();
    let before = a.blocks.len();
    say(&mut a, START);
    say(&mut a, "nothing to compact");
    assert_eq!((a.blocks.len(), turning(&a)), (before + 1, 0));
    assert_eq!(notices(&a), ["nothing to compact"]);
    assert!(on_screen(&mut a, "◇ compact     nothing to do"));
}

#[test]
fn a_failure_stops_the_running_line() {
    for (title, why) in [
        ("Could not compact the conversation", "interrupted"),
        ("Could not compact the conversation", "the provider answered 529"),
        ("Could not save the compacted conversation", "no space left on device"),
    ] {
        let (mut a, _rx) = talked();
        let before = a.blocks.len();
        say(&mut a, START);
        fail(&mut a, title, why);
        assert_eq!(turning(&a), 0, "{title}");
        assert_eq!(notices(&a), [STOPPED], "{title}");
        assert!(matches!(&a.blocks[before], Block::Notice { .. }), "the line stopped where it was");
        assert!(matches!(a.blocks.last(), Some(Block::Problem { .. })), "the card says why, under it");
        assert!(!a.tail_is_live());
        assert!(on_screen(&mut a, "■ compact     stopped") && on_screen(&mut a, title), "{title}");
        assert!(!on_screen(&mut a, "summarising"), "{title}");
    }
    // another failure leaves it running, and so does the card that comes before a result
    let (mut a, _rx) = talked();
    say(&mut a, START);
    fail(&mut a, "A hook failed", "exit 1");
    fail(&mut a, "Compacted conversation saved but could not be reopened", "permission denied");
    assert_eq!(turning(&a), 1);
    a.handle_agent(AgentEvent::Compacted { before_tokens: 412_000, after_tokens: 38_000 });
    say(&mut a, DONE);
    assert_eq!((turning(&a), notices(&a)), (0, vec![DONE]));
}

#[test]
fn the_end_of_the_turn_stops_a_line_left_running() {
    for reason in [TurnEnd::Done, TurnEnd::Error, TurnEnd::Interrupted, TurnEnd::MaxTurns] {
        let (mut a, _rx) = talked();
        a.handle_agent(AgentEvent::TurnStart { turn: 2 });
        say(&mut a, START);
        assert_eq!(turning(&a), 1);
        a.handle_agent(AgentEvent::TurnEnd { reason });
        assert_eq!(turning(&a), 0, "{reason:?}");
        assert_eq!(notices(&a).first(), Some(&STOPPED), "{reason:?}");
        assert!(!a.tail_is_live(), "{reason:?}");
    }
    // a reply that starts means the compaction before its request is over
    let (mut a, _rx) = talked();
    a.handle_agent(AgentEvent::TurnStart { turn: 2 });
    say(&mut a, START);
    a.handle_agent(AgentEvent::AssistantStart);
    assert_eq!((turning(&a), notices(&a)), (0, vec![STOPPED]));
    // a second compaction never leaves the first one turning above it
    let (mut a, _rx) = talked();
    say(&mut a, START);
    say(&mut a, START);
    assert_eq!((turning(&a), notices(&a)), (1, vec![STOPPED]));
    assert!(matches!(a.blocks.last(), Some(Block::Progress { .. })));
    say(&mut a, DONE);
    assert_eq!((turning(&a), notices(&a)), (0, vec![STOPPED, DONE]));
}

#[test]
fn the_running_line_turns_on_the_beat_and_keeps_its_row() {
    let (mut a, _rx) = talked();
    say(&mut a, START);
    // the words of the history are indexed first; then nothing else runs, and the line itself asks for the beat
    for _ in 0..200 {
        if a.load() != crate::frame::Load::Work {
            break;
        }
        a.tick();
    }
    assert_eq!(a.load(), crate::frame::Load::Beat);
    a.spinner = 0;
    let row_of = |a: &mut App| {
        let rows = frame(a, 100, 30);
        let at = rows.iter().position(|r| r.contains("summarising the history")).expect("the line is on screen");
        (at, rows[at].trim().to_string(), rows.len())
    };
    let first = row_of(&mut a);
    a.tick();
    let second = row_of(&mut a);
    assert_eq!((first.0, first.2), (second.0, second.2), "the same row of the same frame");
    assert_ne!(first.1, second.1, "the spinner moved");
    assert!(first.1.ends_with('⠋') && second.1.ends_with('⠙'), "{first:?} {second:?}");
    // it says nothing of what the agent is doing, and hides no call that runs
    a.handle_agent(AgentEvent::TurnStart { turn: 2 });
    let plain = a.activity();
    a.push(running("c1"));
    let with_call = a.activity();
    assert_ne!(plain, with_call);
    say(&mut a, START);
    assert_eq!(a.activity(), with_call);
    // once it ends nothing asks for the beat any more
    say(&mut a, DONE);
    a.handle_agent(AgentEvent::TurnEnd { reason: TurnEnd::Done });
    assert!(!a.tail_is_live());
}

#[test]
fn a_reply_goes_on_past_the_running_line() {
    let (mut a, _rx) = talked();
    a.handle_agent(AgentEvent::TurnStart { turn: 2 });
    a.handle_agent(AgentEvent::TextDelta { text: "one ".into() });
    say(&mut a, START);
    a.handle_agent(AgentEvent::TextDelta { text: "two".into() });
    let replies: Vec<&str> = a
        .blocks
        .iter()
        .filter_map(|b| match b {
            Block::Assistant { text, streaming: true, .. } => Some(text.as_str()),
            _ => None,
        })
        .collect();
    assert_eq!(replies, ["one two"], "the reply stays one block, the line under it");
    assert_eq!(turning(&a), 1);
}

#[test]
fn the_scrollback_never_gets_a_line_that_still_runs() {
    let (mut a, _rx) = talked();
    assert_eq!(crate::inline::settled_count(&a), a.blocks.len());
    say(&mut a, START);
    say(&mut a, "exported to /tmp/a.md");
    let at = a.blocks.iter().position(|b| matches!(b, Block::Progress { .. })).unwrap();
    assert_eq!(crate::inline::settled_count(&a), at, "the line and what follows it wait for its outcome");
    say(&mut a, DONE);
    assert_eq!(crate::inline::settled_count(&a), a.blocks.len());
    assert!(matches!(&a.blocks[at], Block::Notice { text, .. } if text == DONE));
}
