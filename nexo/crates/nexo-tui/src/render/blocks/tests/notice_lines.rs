//! Notices: the table that reads them, and the line each one becomes.

use super::*;
use crate::render::blocks::notice::{self, Step};

const COMPACTED: &str = "history compacted: 214 messages, ~412000 tokens → 12 messages, ~38000 tokens";

fn info(text: &str) -> Block {
    Block::Notice { level: Level::Info, text: text.into() }
}

fn warn(text: &str) -> Block {
    Block::Notice { level: Level::Warn, text: text.into() }
}

fn rows_at(b: &Block, cols: usize) -> Vec<String> {
    texts(&b.render(cols, &Theme::nexo(), opts()))
}

/// The style of the first span of `line` that says `word`.
fn style_of(line: &Line, word: &str) -> Style {
    let all = markdown::text_of(line);
    line.spans.iter().find(|s| s.content.trim() == word).unwrap_or_else(|| panic!("no span {word:?} in {all:?}")).style
}

/// The words of `line` after its icon and label, with the style each is drawn in.
fn said(line: &Line, skip: usize) -> Vec<(String, Style)> {
    line.spans
        .iter()
        .skip(skip)
        .filter(|s| !s.content.trim().is_empty())
        .map(|s| (s.content.trim().to_string(), s.style))
        .collect()
}

#[test]
fn the_table_reads_a_notice_by_how_it_starts() {
    use notice::*;
    let cases = [
        ("compacting the history…", COMPACTING, "compact", "summarising the history"),
        (self::COMPACTED, notice::COMPACTED, "compact", "412k → 38k tokens · 214 → 12 messages"),
        (
            "context trimmed: ~300000 tokens → ~48000 tokens · 42 outputs masked, 18 messages hidden (recallable)",
            notice::COMPACTED,
            "compact",
            "300k → 48k tokens · 42 outputs masked, 18 messages hidden (recallable)",
        ),
        ("nothing to compact", COMPACT, "compact", "nothing to do"),
        ("compaction stopped", COMPACT_STOPPED, "compact", "stopped"),
        ("compaction waits for the turn to end", COMPACT, "compact", "waits for the turn to end"),
        (
            "earlier conversation summarised · 12 lines",
            COMPACT,
            "compact",
            "earlier conversation summarised · 12 lines",
        ),
        ("goal cleared", GOAL, "goal", "cleared"),
        (
            "goal paused: the turn failed · /goal resume tries again",
            GOAL,
            "goal",
            "paused: the turn failed · /goal resume tries again",
        ),
        ("the goal is already paused · /goal resume goes on", GOAL, "goal", "already paused · /goal resume goes on"),
        ("◎ goal set: ship the release", GOAL, "goal", "set: ship the release"),
        ("no goal to pause", GOAL, "goal", "no goal to pause"),
        ("loop #3: running scheduled prompt", LOOP, "loop #3", "running scheduled prompt"),
        (
            "loop #12 paused: prompt was blocked; /loop resume 12 to resume",
            LOOP,
            "loop #12",
            "paused: prompt was blocked; /loop resume 12 to resume",
        ),
        ("loop: no active loops", LOOP, "loop", "no active loops"),
        ("⟳ checkpoint 4 · $1.23 · 37 calls · continue", CHECKPOINT, "checkpoint", "4 · $1.23 · 37 calls · continue"),
        ("work: planning \"ship the release\"", WORK, "work", "planning \"ship the release\""),
        ("work approve: release-1", WORK, "work", "approve: release-1"),
        ("job 7 stopped by the review after 3m05s", JOB, "job 7", "stopped by the review after 3m05s"),
        ("supervisor: checking in with this session", SUPERVISOR, "supervisor", "checking in with this session"),
        (
            "session 20261102-100000-ef56 is the one in use",
            SESSION,
            "session",
            "20261102-100000-ef56 is the one in use",
        ),
        ("the session is being saved again", SESSION, "session", "being saved again"),
        ("mcp: no server named docs", MCP, "mcp", "no server named docs"),
        ("running the queued request", NOTE, "", "running the queued request"),
        ("/doctor: checking...", COMMAND, "/doctor", "checking..."),
    ];
    for (text, topic, label, message) in cases {
        let got = read(text).unwrap_or_else(|| panic!("{text:?} is not in the table"));
        assert_eq!((got.topic, got.label.as_str(), got.message.as_str()), (topic, label, message), "{text:?}");
    }
    // only the notes that say where the run stands are dim
    for (text, quiet) in [
        ("goal cleared", true),
        ("running the 3 queued requests as one", true),
        ("compaction stopped", true),
        ("no goal to pause", false),
        (self::COMPACTED, false),
        ("loop #3: running scheduled prompt", false),
    ] {
        assert_eq!(read(text).map(|k| k.quiet), Some(quiet), "{text:?}");
    }
    // what the table does not know, a near miss, and a list (whose first line stays as written)
    for text in [
        "compacted 2 messages",
        "hello",
        "exported to /tmp/a.md",
        "job control is off",
        "loop #x: no number",
        "/ultracode <task>: describe the work to coordinate",
        "/tmp/a.md: saved",
        "/fast takes on or off, not `maybe`",
        "3 skills:\n  /a  (project)  one",
        "loop #3 every 60s: a\nloop #4 every 120s: b",
    ] {
        assert_eq!(read(text), None, "{text:?}");
    }
}

#[test]
fn the_steps_of_a_compaction_are_told_apart() {
    assert_eq!(notice::compaction_step("compacting the history…"), Some(Step::Started));
    assert_eq!(notice::compaction_step(COMPACTED), Some(Step::Done));
    assert_eq!(notice::compaction_step("nothing to compact"), Some(Step::Nothing));
    for text in ["compacted 2 messages", "compaction stopped", "compacting the history", "goal cleared"] {
        assert_eq!(notice::compaction_step(text), None, "{text:?}");
    }
    assert!(notice::compaction_failed("Could not compact the conversation"));
    assert!(notice::compaction_failed("Could not save the compacted conversation"));
    assert!(!notice::compaction_failed("Compacted conversation saved but could not be reopened"));
    assert!(!notice::compaction_failed("The provider refused the request"));
    // the short result made from the event is the one the agent's own line replaces
    let stub = notice::compacted_stub(412_000, 38_000);
    assert_eq!(notice::stub_of(COMPACTED).as_deref(), Some(stub.as_str()));
    assert_eq!(notice::compaction_step(&stub), Some(Step::Done));
    assert_eq!(rows_at(&info(&stub), 79), ["✓ compact     412k → 38k tokens"]);
    assert_eq!(notice::stub_of("history compacted: all of it"), None);
}

#[test]
fn a_known_notice_is_an_icon_a_label_and_its_words_in_one_column() {
    let cases = [
        (COMPACTED, "✓ compact     412k → 38k tokens · 214 → 12 messages"),
        ("goal cleared", "◎ goal        cleared"),
        ("loop #3: running scheduled prompt", "↻ loop #3     running scheduled prompt"),
        ("⟳ checkpoint 4 · $1.23 · 37 calls · continue", "⚑ checkpoint  4 · $1.23 · 37 calls · continue"),
        ("nothing to compact", "◇ compact     nothing to do"),
        ("compaction stopped", "■ compact     stopped"),
        ("supervisor: checking in with this session", "◉ supervisor  checking in with this session"),
        ("job 7 stopped by the review after 3m05s", "⚙ job 7       stopped by the review after 3m05s"),
        ("work approve: release-1", "▣ work        approve: release-1"),
        ("the session is being saved again", "◈ session     being saved again"),
        ("/doctor: checking...", "◇ /doctor     checking..."),
        ("/mcp__docs__review: no such prompt", "◇ /mcp__docs__review  no such prompt"),
        ("running the queued request", "· running the queued request"),
        // not in the table: the words as they are
        ("compacted 2 messages", "◇ compacted 2 messages"),
        ("exported to /tmp/a.md", "◇ exported to /tmp/a.md"),
    ];
    for (text, want) in cases {
        assert_eq!(rows_at(&info(text), 79), [want], "{text:?}");
    }
    // a size the agent wrote whole is said short; one that does not parse stays as written
    for (text, want) in [
        ("history compacted: 3 messages, ~940 tokens → 1 messages, ~7400 tokens", "940 → 7.4k tokens · 3 → 1 messages"),
        ("history compacted: 9 messages, ~9960 tokens → 2 messages, ~1000 tokens", "10k → 1k tokens · 9 → 2 messages"),
        (
            "history compacted: 900 messages, ~1250000 tokens → 40 messages, ~999600 tokens",
            "1.2M → 1M tokens · 900 → 40 messages",
        ),
        ("history compacted: all of it", "all of it"),
    ] {
        assert_eq!(rows_at(&info(text), 99), [format!("✓ compact     {want}")], "{text:?}");
    }
}

#[test]
fn the_colour_is_on_the_icon_and_the_label_and_the_words_stay_readable() {
    let theme = Theme::nexo();
    let fg = Style::default().fg(theme.fg);
    let line = &info(COMPACTED).render(79, &theme, opts())[0];
    assert_eq!(line.spans[0].style, theme.style(theme.success));
    assert_eq!(style_of(line, "compact"), theme.bold(theme.success));
    for figure in ["412k", "38k", "214", "12"] {
        assert_eq!(style_of(line, figure), theme.style(theme.accent), "{figure}");
    }
    for word in ["→", "tokens", "messages"] {
        assert_eq!(style_of(line, word), fg, "{word}");
    }
    assert_eq!(style_of(line, "·"), theme.dim2());
    // each topic has its colour, on the icon and on the bold label
    for (text, label, colour) in [
        ("loop #3: running scheduled prompt", "loop #3", theme.accent2),
        ("⟳ checkpoint 4 · $1.23 · 37 calls · continue", "checkpoint", theme.accent2),
        ("goal cleared", "goal", theme.accent),
    ] {
        let line = &info(text).render(79, &theme, opts())[0];
        assert_eq!(line.spans[0].style, theme.style(colour), "{text:?}");
        assert_eq!(style_of(line, label), theme.bold(colour), "{text:?}");
    }
    let line = &info("⟳ checkpoint 4 · $1.23 · 37 calls · continue").render(79, &theme, opts())[0];
    for figure in ["4", "$1.23", "37"] {
        assert_eq!(style_of(line, figure), theme.style(theme.accent), "{figure}");
    }
    // a notice the table does not know: a dim icon and its words in the text colour, never all in one colour
    let line = &info("exported to /tmp/a.md").render(79, &theme, opts())[0];
    assert_eq!(line.spans[0].style, theme.dim());
    assert!(said(line, 1).iter().all(|(_, s)| *s == fg), "{:?}", said(line, 1));
    // an id, a date, a path and a name are not figures; a count beside them is
    let b = info("session 20261102-100000-ef56: 3 lines of v1.2 in /tmp/9 were kept (2026-11-02)");
    let line = &b.render(120, &theme, opts())[0];
    let lit: Vec<String> =
        said(line, 2).into_iter().filter(|(_, s)| *s == theme.style(theme.accent)).map(|(t, _)| t).collect();
    assert_eq!(lit, ["3"]);
    // what the text itself marks keeps its own style
    let line = &info("run `nexo 2` again").render(79, &theme, opts())[0];
    assert!(said(line, 1).iter().all(|(_, s)| *s != theme.style(theme.accent)), "{:?}", said(line, 1));
}

#[test]
fn a_warning_keeps_its_colour_on_the_icon_and_the_label_only() {
    let theme = Theme::nexo();
    let fg = Style::default().fg(theme.fg);
    let b = warn("compaction waits for the turn to end");
    assert_eq!(rows_at(&b, 79), ["▲ compact     waits for the turn to end"]);
    let line = &b.render(79, &theme, opts())[0];
    assert_eq!(line.spans[0].style, theme.style(theme.warn));
    assert_eq!(style_of(line, "compact"), theme.bold(theme.warn));
    assert!(said(line, 2).iter().all(|(_, s)| *s == fg), "{:?}", said(line, 2));
    // one the table does not know
    let b = warn("interrupted · the reply above stops here; send a message to go on");
    assert_eq!(rows_at(&b, 79), ["▲ interrupted · the reply above stops here; send a message to go on"]);
    let line = &b.render(79, &theme, opts())[0];
    assert_eq!(line.spans[0].style, theme.style(theme.warn));
    assert_eq!(style_of(line, "·"), theme.dim2());
    assert!(said(line, 1).iter().all(|(t, s)| *s == fg || t == "·"), "{:?}", said(line, 1));
    // an error drawn as a notice (the app makes a card of the ones it is sent)
    let b = Block::Notice { level: Level::Error, text: "goal cleared".into() };
    assert_eq!(rows_at(&b, 79), ["✗ goal        cleared"]);
    let line = &b.render(79, &theme, opts())[0];
    assert_eq!(line.spans[0].style, theme.style(theme.error));
    assert_eq!(style_of(line, "cleared"), fg);
}

#[test]
fn a_long_notice_wraps_under_its_words() {
    let text =
        "goal paused: the turn reached the tool-round limit (agent.max_turns) · /goal resume goes on, or say what next";
    // a wide screen: one column for every message, and the rows that follow hang under it
    let rows = rows_at(&info(text), 79);
    assert!(rows.len() > 1 && rows.iter().all(|r| width(r) <= 79), "{rows:?}");
    assert!(rows[0].starts_with("◎ goal        paused: the turn reached"), "{rows:?}");
    assert!(rows[1..].iter().all(|r| r.starts_with("              ") && !r.starts_with("               ")), "{rows:?}");
    // a narrow one: the words follow the label, and wrap under it
    let rows = rows_at(&info(text), 38);
    assert!(rows.len() > 2 && rows.iter().all(|r| width(r) <= 38), "{rows:?}");
    assert!(rows[0].starts_with("◎ goal  paused: the turn"), "{rows:?}");
    assert!(rows[1..].iter().all(|r| r.starts_with("  ") && !r.starts_with("   ")), "{rows:?}");
    assert!(rows[1..].iter().all(|r| !r.contains('◎')), "{rows:?}");
    // too narrow for a label beside the words: the notice keeps all its own
    let rows = rows_at(&info("⟳ checkpoint 4 · $1.23 · 37 calls · continue"), 16);
    assert!(rows.iter().all(|r| width(r) <= 16), "{rows:?}");
    let words = rows.join(" ").split_whitespace().collect::<Vec<_>>().join(" ");
    assert_eq!(words, "⚑ ⟳ checkpoint 4 · $1.23 · 37 calls · continue");
    // a label longer than the column pushes its own message only
    let rows = rows_at(&info("/mcp__docs__review: the server answered with an error and nothing more to say"), 60);
    assert!(rows.len() > 1 && rows[0].starts_with("◇ /mcp__docs__review  the server"), "{rows:?}");
    assert!(rows[1].starts_with(&" ".repeat(22)) && !rows[1].starts_with(&" ".repeat(23)), "{rows:?}");
}

#[test]
fn a_list_keeps_its_first_line_as_written_and_its_lines_under_it() {
    let theme = Theme::nexo();
    let fg = Style::default().fg(theme.fg);
    let b = info("loop #3 every 60s: check the build\nloop #4 every 120s: read the mail");
    assert_eq!(rows_at(&b, 79), ["◇ loop #3 every 60s: check the build", "  loop #4 every 120s: read the mail"]);
    let lines = b.render(79, &theme, opts());
    assert_eq!(lines[0].spans[0].style, theme.dim());
    for line in &lines {
        assert!(said(line, 1).iter().all(|(_, s)| *s == fg), "{:?}", said(line, 1));
    }
    // the task given to a sub-agent is drawn as written
    let b = info(&format!("{TASK_HEAD}\nfix *a* and `b` and **c**"));
    assert_eq!(rows_at(&b, 79), [format!("◇ {TASK_HEAD}"), "  fix *a* and `b` and **c**".to_string()]);
}

#[test]
fn a_running_line_turns_and_counts_and_ends_as_a_notice() {
    let theme = Theme::nexo();
    let b = Block::Progress { text: "compacting the history…".into(), started: Some(Instant::now()) };
    assert!(b.is_live());
    let frames: Vec<String> =
        (0..3).map(|spinner| texts(&b.render(79, &theme, RenderOpts { spinner, ..opts() })).join("\n")).collect();
    assert_eq!(frames[0], "⟳ compact     summarising the history · 0s  ⠋");
    assert_eq!(frames[1], "⟳ compact     summarising the history · 0s  ⠙");
    assert_ne!(frames[1], frames[2], "each beat is another frame");
    let line = &b.render(79, &theme, opts())[0];
    assert_eq!(line.spans[0].style, theme.style(theme.accent));
    assert_eq!(style_of(line, "compact"), theme.bold(theme.accent));
    assert_eq!(style_of(line, "history"), Style::default().fg(theme.fg));
    // a clock that was never started shows none; a narrow screen keeps the agent's own words
    let b = Block::Progress { text: "compacting the history…".into(), started: None };
    assert_eq!(rows_at(&b, 79), ["⟳ compact     summarising the history  ⠋"]);
    let words = rows_at(&b, 16).join(" ").split_whitespace().collect::<Vec<_>>().join(" ");
    assert_eq!(words, "⟳ compacting the history… ⠋");
    // a line the table does not know still turns
    let b = Block::Progress { text: "reading the index".into(), started: None };
    assert_eq!(rows_at(&b, 79), ["◇ reading the index  ⠋"]);
    assert!(!info("compacting the history…").is_live(), "a notice never moves by itself");
}

#[test]
fn a_theme_without_colours_tells_the_label_by_its_weight() {
    let theme = Theme::mono();
    for b in [info(COMPACTED), info("goal cleared"), warn("compaction waits for the turn to end"), info("hello 3")] {
        let lines = b.render(79, &theme, opts());
        for s in lines.iter().flat_map(|l| &l.spans) {
            assert!(matches!(s.style.fg, None | Some(Color::Reset)), "{s:?}");
            assert_eq!(s.style.bg, None, "{s:?}");
        }
    }
    let line = &info("goal cleared").render(79, &theme, opts())[0];
    assert!(style_of(line, "goal").add_modifier.contains(Modifier::BOLD));
    assert!(style_of(line, "cleared").add_modifier.contains(Modifier::DIM), "a status note is dim");
    let line = &info(COMPACTED).render(79, &theme, opts())[0];
    assert!(style_of(line, "compact").add_modifier.contains(Modifier::BOLD));
    assert!(!style_of(line, "tokens").add_modifier.contains(Modifier::DIM));
}

#[test]
fn every_icon_of_a_notice_has_an_ascii_stand_in() {
    use notice::*;
    let topics =
        [COMPACTING, notice::COMPACTED, COMPACT, COMPACT_STOPPED, GOAL, LOOP, CHECKPOINT, WORK, JOB, SUPERVISOR];
    for icon in topics.iter().chain(&[SESSION, MCP, COMMAND, NOTE]).map(|t| t.icon).chain(["▲", "✗", "◇"]) {
        let mut chars = icon.chars();
        let (Some(c), None) = (chars.next(), chars.next()) else { panic!("{icon:?} is not one character") };
        assert_eq!(width(icon), 1, "{icon} takes one column");
        let a = crate::ascii::fold_char(c).unwrap_or_else(|| panic!("{icon} has no ASCII stand-in"));
        assert!(a.is_ascii_graphic(), "{icon} -> {a:?}");
        assert!(crate::select::strip_rail(&format!("{icon} words")) == "words" || icon == "·", "{icon} is a rail");
    }
    // a whole line of the fallback: no symbol of the notice is left
    let b = Block::Progress { text: "compacting the history…".into(), started: None };
    let line = &b.render(79, &Theme::nexo(), opts())[0];
    let mut buf = ratatui::buffer::Buffer::empty(ratatui::layout::Rect::new(0, 0, 60, 1));
    buf.set_line(0, 0, line, 60);
    crate::ascii::fold(&mut buf);
    let row: String = (0..60).map(|x| buf[(x, 0)].symbol().to_string()).collect();
    let row = row.trim_end();
    assert!(row.is_ascii() && row.starts_with("~ compact     summarising the history  "), "{row:?}");
    assert!(row.ends_with(['|', '/', '-', '\\']), "the spinner is one of the four strokes: {row:?}");
}
