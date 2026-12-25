//! `[ui] detail = "quiet"` (the default): the screen under the draft is the rule and the status bar, no row of
//! key hints; the status bar loses the billed-token total and the curator figures and ends with `? help`; the
//! permission dialog opens as the question and three keys, its list of rules waits behind `a`; the welcome box
//! has name, model and folder. `detail = "full"` keeps every one of them as before.

use std::path::PathBuf;
use std::time::{Duration, Instant};

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use nexo_core::agent::AgentCommand;
use nexo_core::config::Detail;
use nexo_core::permission::{PermissionDecision, PermissionRequest};
use nexo_core::tool::{ToolDisplay, ToolKind};
use nexo_tui::app::HintHit;
use nexo_tui::modal::Modal;
use nexo_tui::ui::rows_of;
use nexo_tui::{draw_frame, event, App, TuiOptions};
use ratatui::backend::TestBackend;
use ratatui::Terminal;
use tokio::sync::mpsc;

fn app(detail: Detail) -> (App, mpsc::UnboundedReceiver<AgentCommand>) {
    let (tx, rx) = mpsc::unbounded_channel();
    let opts = TuiOptions {
        cwd: PathBuf::from("/tmp/project"),
        provider: "deepseek".into(),
        model: "deepseek-chat".into(),
        models: vec![("deepseek".into(), "deepseek-chat".into())],
        theme: "dark".into(),
        timestamps: false,
        suggest: false,
        hints: true,
        animations: false,
        detail,
        session_id: Some("20261027-120000-ab12".into()),
        ..TuiOptions::default()
    };
    let mut a = App::new(opts, tx);
    a.root = false;
    (a, rx)
}

fn render(a: &mut App, w: u16, h: u16) -> Vec<String> {
    let mut t = Terminal::new(TestBackend::new(w, h)).unwrap();
    draw_frame(&mut t, a).unwrap();
    rows_of(t.backend().buffer())
}

fn busy(a: &mut App) {
    a.busy = true;
    a.turn_started = Some(Instant::now() - Duration::from_secs(10));
}

fn key(a: &mut App, c: char) {
    event::key(a, KeyEvent::new(KeyCode::Char(c), KeyModifiers::NONE));
}

fn ask(rules: bool) -> PermissionRequest {
    PermissionRequest {
        agent: None,
        id: "p1".into(),
        tool: "bash".into(),
        kind: ToolKind::Exec,
        summary: "cargo test".into(),
        detail: ToolDisplay::Shell {
            command: "cargo test".into(),
            stdout: String::new(),
            stderr: String::new(),
            exit_code: None,
        },
        suggested_rules: if rules {
            vec!["bash(cargo test*)".into(), "bash(cargo *)".into(), "bash".into()]
        } else {
            Vec::new()
        },
    }
}

/// The rows of the dialog drawn in `rows`: from its top edge to its bottom edge.
fn dialog_height(rows: &[String]) -> usize {
    let top = rows.iter().position(|r| r.contains("permission")).expect("the dialog is drawn");
    let bottom = rows.iter().skip(top).position(|r| r.contains('╰')).expect("its bottom edge");
    bottom + 1
}

const KEY_WORDS: [&str; 4] = ["Enter send", "Ctrl+J newline", "Esc interrupt", "Enter add a message"];

#[test]
fn the_idle_screen_has_two_chrome_rows_at_both_sizes() {
    for (w, h) in [(120, 36), (80, 24)] {
        let (mut a, _rx) = app(Detail::Quiet);
        let rows = render(&mut a, w, h);
        let n = rows.len();
        // the rule, the draft, the status bar: the draft is the row right above the bar
        assert!(rows[n - 3].starts_with('─'), "{w}x{h} rule: {:?}", rows[n - 3]);
        assert!(rows[n - 2].starts_with('›'), "{w}x{h} draft: {:?}", rows[n - 2]);
        assert!(rows[n - 1].contains("nexo"), "{w}x{h} bar: {:?}", rows[n - 1]);
        let text = rows.join("\n");
        for k in KEY_WORDS {
            assert!(!text.contains(k), "{w}x{h}: {k}\n{text}");
        }
    }
}

#[test]
fn the_busy_screen_has_two_chrome_rows_and_a_short_placeholder() {
    for (w, h) in [(120, 36), (80, 24)] {
        let (mut a, _rx) = app(Detail::Quiet);
        busy(&mut a);
        let rows = render(&mut a, w, h);
        let n = rows.len();
        assert!(rows[n - 3].starts_with("─ •") && !rows[n - 3].contains("Esc"), "{:?}", rows[n - 3]);
        assert!(rows[n - 2].starts_with('›') && rows[n - 2].contains("add a message"), "{:?}", rows[n - 2]);
        assert!(!rows[n - 2].contains("joins the turn"));
        assert!(rows[n - 1].contains("nexo"));
        // the interrupt key is never spelled out
        assert!(!rows.join("\n").contains("Esc interrupt"));
    }
}

#[test]
fn full_keeps_the_keys_row_and_the_long_placeholder() {
    for (w, h) in [(120, 36), (80, 24)] {
        let (mut a, _rx) = app(Detail::Full);
        let rows = render(&mut a, w, h);
        let n = rows.len();
        assert!(rows[n - 2].starts_with(" ? help"), "{:?}", rows[n - 2]);
        for gone in ["Enter send", "Ctrl+J", "mouse off", "/settings mouse"] {
            assert!(!rows[n - 2].contains(gone), "{gone}: {:?}", rows[n - 2]);
        }
        assert!(rows[n - 3].starts_with('›'), "the draft sits above the keys row");
        busy(&mut a);
        let rows = render(&mut a, w, h);
        assert!(rows[n - 2].trim().is_empty() || !rows[n - 2].contains("Enter"), "{:?}", rows[n - 2]);
        assert!(!rows.join("\n").contains("Enter add a message") && !rows.join("\n").contains("PgUp"));
        assert!(rows[n - 3].contains("add to this turn"), "{:?}", rows[n - 3]);
        assert!(!rows[n - 1].contains("? help"), "full has no help chip in the bar");
    }
}

#[test]
fn the_bar_ends_with_help_and_drops_it_first() {
    let (mut a, _rx) = app(Detail::Quiet);
    let bar = |a: &mut App, w, h| render(a, w, h).pop().unwrap();
    let wide = bar(&mut a, 120, 36);
    assert!(wide.contains("? help"), "{wide:?}");
    let (mut b, _rx) = app(Detail::Quiet);
    let wide_b = bar(&mut b, 120, 36);
    assert!(wide_b.contains("deepseek/deepseek-chat"));
    // a bar with no room left for it keeps the model and loses only the help
    let tight = bar(&mut a, 36, 24);
    assert!(!tight.contains("? help") && tight.contains("deepseek"), "{tight:?}");
}

#[test]
fn the_bar_keeps_the_cost_and_drops_the_billed_total_and_the_curator_figures() {
    let (mut a, _rx) = app(Detail::Quiet);
    a.cost = 0.0042;
    a.cost_shown = 0.0042;
    a.session_usage.input = 14_100;
    a.session_usage.output = 412;
    a.context = Some(nexo_tui::app::ContextInfo {
        policy: "curator".into(),
        label: "race +2 in -1 out".into(),
        history_tokens: 14_900,
        ..Default::default()
    });
    let bar = render(&mut a, 120, 36).pop().unwrap();
    assert!(bar.contains("$0.0042"), "{bar:?}");
    assert!(!bar.contains("billed") && !bar.contains('Σ'), "{bar:?}");
    assert!(!bar.contains("race"), "{bar:?}");
    let (mut f, _rx) = app(Detail::Full);
    f.cost = 0.0042;
    f.cost_shown = 0.0042;
    f.session_usage.input = 14_100;
    f.session_usage.output = 412;
    f.context = a.context.clone();
    let bar = render(&mut f, 120, 36).pop().unwrap();
    assert!(bar.contains("billed") && bar.contains("race +2 in -1 out"), "{bar:?}");
}

#[test]
fn a_hand_listed_bar_still_gets_the_pieces_it_names() {
    let (mut a, _rx) = app(Detail::Quiet);
    a.opts.status_line = ["model", "context", "curator", "tokens", "cost"].map(String::from).to_vec();
    a.cost = 0.5;
    a.cost_shown = 0.5;
    a.session_usage.input = 2_000;
    a.context =
        Some(nexo_tui::app::ContextInfo { policy: "curator".into(), label: "race idle".into(), ..Default::default() });
    let bar = render(&mut a, 120, 36).pop().unwrap();
    assert!(bar.contains("billed") && bar.contains("race idle"), "{bar:?}");
}

#[test]
fn the_spinner_shows_while_the_curator_counts_a_loaded_session() {
    // opening a long session takes a moment: the default screen says so too, and stops when the figure is in
    for detail in [Detail::Quiet, Detail::Full] {
        let (mut a, _rx) = app(detail);
        assert!(!render(&mut a, 120, 36).pop().unwrap().contains("counting"), "nothing loaded, nothing to wait for");
        a.context_wait = true;
        let bar = render(&mut a, 120, 36).pop().unwrap();
        assert!(bar.contains("counting"), "{bar:?}");
    }
}

#[test]
fn a_message_and_the_queued_notice_ride_in_the_bar_and_take_no_row() {
    let (mut a, _rx) = app(Detail::Quiet);
    busy(&mut a);
    let bare = render(&mut a, 120, 36);
    a.flash("goal: make the weight tests pass");
    a.queued = 2;
    let rows = render(&mut a, 120, 36);
    assert_eq!(rows.len(), bare.len());
    let bar = rows.last().unwrap();
    assert!(bar.contains("goal: make the weight tests pass") && bar.contains("2 queued"), "{bar:?}");
    // nothing above the bar moved: the same rule and draft rows
    let n = rows.len();
    assert_eq!(rows[n - 3][..4], bare[n - 3][..4]);
    assert!(!rows[..n - 1].join("\n").contains("queued"), "no row of its own");
    // a click on the notice takes the queue back
    let hit = a.hint_hits.iter().find(|(_, h)| *h == HintHit::Queued).map(|(r, _)| *r).expect("the notice answers");
    assert_eq!(hit.y as usize, n - 1, "it sits on the status bar");
}

#[test]
fn a_narrow_bar_keeps_the_message_and_loses_pieces_of_its_own() {
    let (mut a, _rx) = app(Detail::Quiet);
    a.flash("saved");
    let bar = render(&mut a, 60, 24).pop().unwrap();
    assert!(bar.contains("saved") && bar.contains("deepseek"), "{bar:?}");
    assert!(unicode_width(&bar) <= 60);
}

fn unicode_width(s: &str) -> usize {
    s.chars().count()
}

#[test]
fn the_keys_row_returns_only_where_keys_need_saying() {
    let (mut a, _rx) = app(Detail::Quiet);
    let bare = render(&mut a, 120, 36);
    // a list that is not obvious says its keys
    key(&mut a, '/');
    let rows = render(&mut a, 120, 36);
    assert!(rows.join("\n").contains("/help") && !rows.join("\n").contains("↑↓ choose"));
    assert_eq!(rows.len(), bare.len());
}

#[test]
fn the_permission_dialog_opens_as_the_question_and_three_keys() {
    for (w, h) in [(120, 36), (80, 24)] {
        let (mut a, _rx) = app(Detail::Quiet);
        a.modal = Some(Modal::permission(ask(true)));
        let rows = render(&mut a, w, h);
        let text = rows.join("\n");
        assert!(dialog_height(&rows) <= 7, "{w}x{h}: {} rows\n{text}", dialog_height(&rows));
        assert!(text.contains("$ cargo test") && text.contains("[y] allow") && text.contains("[n] deny"), "{text}");
        assert!(!text.contains("Allow always with a rule"), "{text}");
        assert!(!text.contains("y/Enter allow"), "the dialog shows its keys: no line repeats them\n{text}");
    }
}

#[test]
fn the_first_a_opens_the_rules_and_a_digit_picks_one() {
    let (mut a, mut rx) = app(Detail::Quiet);
    a.modal = Some(Modal::permission(ask(true)));
    let closed = dialog_height(&render(&mut a, 120, 36));
    // a digit before the list shows answers nothing
    key(&mut a, '2');
    assert!(rx.try_recv().is_err() && a.modal.is_some());
    key(&mut a, 'a');
    assert!(rx.try_recv().is_err(), "the first a only opens the list");
    let rows = render(&mut a, 120, 36);
    let text = rows.join("\n");
    assert!(text.contains("Allow always with a rule") && text.contains("bash(cargo *)"), "{text}");
    assert!(dialog_height(&rows) > closed, "the dialog grew to hold the rules");
    key(&mut a, '2');
    match rx.try_recv() {
        Ok(AgentCommand::Permission { id, decision: PermissionDecision::AllowAlways { rule, persist } }) => {
            assert_eq!((id.as_str(), rule.as_str(), persist), ("p1", "bash(cargo *)", false));
        }
        other => panic!("{other:?}"),
    }
}

#[test]
fn a_second_a_takes_the_first_rule_and_y_and_n_still_answer_at_once() {
    let (mut a, mut rx) = app(Detail::Quiet);
    a.modal = Some(Modal::permission(ask(true)));
    render(&mut a, 120, 36);
    key(&mut a, 'a');
    render(&mut a, 120, 36);
    key(&mut a, 'a');
    assert!(matches!(
        rx.try_recv(),
        Ok(AgentCommand::Permission { decision: PermissionDecision::AllowAlways { rule, .. }, .. }) if rule == "bash(cargo test*)"
    ));
    for (c, allow) in [('y', true), ('n', false)] {
        let (mut a, mut rx) = app(Detail::Quiet);
        a.modal = Some(Modal::permission(ask(true)));
        render(&mut a, 120, 36);
        key(&mut a, c);
        match rx.try_recv() {
            Ok(AgentCommand::Permission { decision, .. }) => {
                assert_eq!(matches!(decision, PermissionDecision::Allow), allow, "{decision:?}");
            }
            other => panic!("{other:?}"),
        }
    }
}

#[test]
fn without_suggested_rules_a_alone_allows_always() {
    let (mut a, mut rx) = app(Detail::Quiet);
    a.modal = Some(Modal::permission(ask(false)));
    render(&mut a, 120, 36);
    key(&mut a, 'a');
    assert!(matches!(
        rx.try_recv(),
        Ok(AgentCommand::Permission { decision: PermissionDecision::AllowAlways { rule, .. }, .. }) if rule == "bash"
    ));
}

/// Without a rule the agent allows such a call only once: no button says that it would hold for the session.
#[test]
fn the_card_offers_this_session_only_when_there_is_a_rule_for_it() {
    for detail in [Detail::Quiet, Detail::Full] {
        for (rules, w) in [(true, 120), (false, 120), (true, 40), (false, 40)] {
            let (mut a, _rx) = app(detail);
            a.modal = Some(Modal::permission(ask(rules)));
            let text = render(&mut a, w, 36).join("\n");
            assert!(text.contains("[y] allow") && text.contains("[n] deny"), "{text}");
            assert_eq!(text.contains("[a]"), rules, "{w}: {text}");
            assert!(rules || !text.contains("A saves"), "{text}");
            let Some(Modal::Permission(p)) = &a.modal else { panic!("the card") };
            assert_eq!(p.buttons.iter().any(|(_, k)| *k == 'a'), rules, "nor is there a place to click it");
        }
    }
}

#[test]
fn full_shows_the_rules_and_the_key_line_at_once() {
    let (mut a, mut rx) = app(Detail::Full);
    a.modal = Some(Modal::permission(ask(true)));
    let rows = render(&mut a, 120, 36);
    let text = rows.join("\n");
    // 10, not 12: the `bash  cargo test` line and its gap repeated the `$ cargo test` under it
    assert_eq!(dialog_height(&rows), 10, "{text}");
    assert!(text.contains("Allow always with a rule") && text.contains("[y] allow"), "{text}");
    // the digit and the a key answer at once
    key(&mut a, 'a');
    assert!(matches!(rx.try_recv(), Ok(AgentCommand::Permission { .. })));
}

#[test]
fn the_welcome_box_has_name_model_and_folder_only() {
    let (mut a, _rx) = app(Detail::Quiet);
    let rows = render(&mut a, 120, 36);
    let top = rows.iter().position(|r| r.trim_start().starts_with('╭')).expect("the welcome box");
    let bottom = rows.iter().skip(top).position(|r| r.trim_start().starts_with('╰')).unwrap();
    assert_eq!(bottom - 1, 3, "three lines inside the frame\n{}", rows[top..=top + bottom].join("\n"));
    let text = rows.join("\n");
    assert!(text.contains("nexo") && text.contains("deepseek/deepseek-chat") && text.contains("/tmp/project"));
    assert!(!text.contains("/resume picks a session"), "{text}");
    // full, with a model: the key under the card says it, so the card has no line of commands; `?` is on the
    // hint row, so the start keys do not say it again
    let (mut f, _rx) = app(Detail::Full);
    let full = render(&mut f, 120, 36).join("\n");
    assert!(!full.contains("/resume picks a session") && full.contains("commands"), "{full}");
    assert!(!full.contains("all keys and commands"), "{full}");
}

#[test]
fn a_warning_on_a_bar_too_narrow_for_notes_still_reaches_a_toast_once() {
    let (mut a, _rx) = app(Detail::Quiet);
    a.flash_level(nexo_core::agent::Level::Error, "the provider refused the key: check DEEPSEEK_API_KEY");
    render(&mut a, 30, 24);
    assert_eq!(a.toasts.texts(), vec!["the provider refused the key: check DEEPSEEK_API_KEY"]);
    render(&mut a, 30, 24);
    assert_eq!(a.toasts.len(), 1, "once, not on every frame");
}

#[test]
fn a_window_with_no_room_for_a_rule_does_not_hide_a_step_behind_a() {
    let (mut a, mut rx) = app(Detail::Quiet);
    a.modal = Some(Modal::permission(ask(true)));
    // 7 rows: the dialog has no line left for a rule, so there is nothing for the first `a` to open
    let before = render(&mut a, 80, 7);
    key(&mut a, 'a');
    assert!(
        matches!(rx.try_recv(), Ok(AgentCommand::Permission { decision: PermissionDecision::AllowAlways { .. }, .. })),
        "`a` answers at once when no rule can be drawn: {before:?}"
    );
}

#[test]
fn the_start_screen_lists_the_keys_under_the_card_and_collapses_when_narrow() {
    for (w, h) in [(100u16, 30u16), (200, 50)] {
        let (mut a, _rx) = app(Detail::Full);
        let text = render(&mut a, w, h).join("\n");
        // the input box says "ask anything", the start keys only what nothing else on screen says
        for want in ["ask anything", "commands"] {
            assert!(text.contains(want), "{w}x{h}: {want}\n{text}");
        }
        for gone in ["all keys and commands", "Enter sends", "type to ask"] {
            assert!(!text.contains(gone), "{w}x{h}: {gone} is said elsewhere\n{text}");
        }
        // the palette is a second way to the commands: it is in ? help, not on the start screen
        assert!(!text.contains("Ctrl+Space"), "{w}x{h}\n{text}");
        assert!(!text.contains("ago"), "no earlier session, no last-session row\n{text}");
    }
    let (mut a, _rx) = app(Detail::Full);
    let text = render(&mut a, 70, 24).join("\n");
    assert!(text.contains("/ commands"), "{text}");
    for gone in ["type to ask", "all keys and commands", "Enter sends"] {
        assert!(!text.contains(gone), "narrow: {gone} is said elsewhere\n{text}");
    }
    assert!(!text.contains("Ctrl+Space"), "{text}");
    let (mut q, _rx) = app(Detail::Quiet);
    assert!(!render(&mut q, 100, 30).join("\n").contains("Ctrl+Space"));
}

#[test]
fn the_start_screen_names_the_last_session() {
    let (tx, _rx) = mpsc::unbounded_channel();
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_millis() as i64;
    let opts = TuiOptions {
        cwd: PathBuf::from("/tmp/project"),
        provider: "deepseek".into(),
        model: "deepseek-chat".into(),
        models: vec![("deepseek".into(), "deepseek-chat".into())],
        theme: "dark".into(),
        animations: false,
        detail: Detail::Full,
        session_id: Some("20261027-120000-ab12".into()),
        sessions: vec![nexo_core::agent::SessionRow {
            id: "20261026-090000-cd34".into(),
            title: "fix the parser".into(),
            cwd: PathBuf::from("/tmp/project"),
            here: true,
            messages: 4,
            updated_ms: now - 3 * 3_600_000,
        }],
        ..TuiOptions::default()
    };
    let mut a = App::new(opts, tx);
    a.root = false;
    let text = render(&mut a, 100, 30).join("\n");
    assert!(text.contains("/resume") && text.contains("fix the parser") && text.contains("3h ago"), "{text}");
}

#[test]
fn the_help_key_column_fits_the_longest_key_and_goes_two_columns_when_wide() {
    for (w, h) in [(100u16, 30u16), (70, 24)] {
        let (mut a, _rx) = app(Detail::Full);
        a.modal = Some(Modal::Help { scroll: 0, query: String::new() });
        let rows = render(&mut a, w, h);
        let line = rows.iter().find(|r| r.contains("Ctrl+J / Alt+Enter")).unwrap_or_else(|| panic!("{rows:?}"));
        // the key column is the longest key of the table plus two, so the text starts at least two columns after
        let at = line.find("Ctrl+J / Alt+Enter").unwrap() + "Ctrl+J / Alt+Enter".len();
        let gap = line[at..].len() - line[at..].trim_start().len();
        assert!(gap >= 2 && line[at..].trim_start().starts_with("new line"), "{w}: two spaces before the text: {line}");
    }
    let (mut a, _rx) = app(Detail::Full);
    a.modal = Some(Modal::Help { scroll: 0, query: String::new() });
    let rows = render(&mut a, 200, 50);
    let stop = rows.iter().find(|r| r.contains("Stop") && r.contains("Blocks")).unwrap_or_else(|| panic!("{rows:?}"));
    assert!(stop.find("Stop").unwrap() < stop.find("Blocks").unwrap(), "{stop}");
}

#[test]
fn the_welcome_card_gives_its_rows_to_the_conversation_once_it_starts() {
    let (mut a, _rx) = app(Detail::Full);
    let start = render(&mut a, 80, 24);
    let card_end = start.iter().position(|r| r.trim_start().starts_with('╰')).expect("the welcome card");
    a.push(nexo_tui::render::blocks::Block::User { text: "fix the parser".into(), at: None, looped: None });
    let rows = render(&mut a, 80, 24);
    let text = rows.join("\n");
    assert!(!text.contains("●─╮") && !text.contains("╭──"), "the card is gone after the first message\n{text}");
    let asked = rows.iter().position(|r| r.contains("fix the parser")).expect(&text);
    // the message takes the card's place at the top instead of sitting under it
    assert!(asked < 3 && asked < card_end, "the card's {card_end} rows went to the conversation\n{text}");
}

#[test]
fn the_start_keys_never_repeat_what_the_input_box_and_the_help_row_say() {
    for (w, h) in [(40u16, 12u16), (70, 24), (80, 24), (120, 40), (200, 60)] {
        for detail in [Detail::Full, Detail::Quiet] {
            let (mut a, _rx) = app(detail);
            let mut seen = render(&mut a, w, h).join("\n");
            a.push(nexo_tui::render::blocks::Block::User { text: "hi".into(), at: None, looped: None });
            seen.push_str(&render(&mut a, w, h).join("\n"));
            for gone in ["type to ask", "all keys and commands", "Enter sends", "ask anything · Enter"] {
                assert!(!seen.contains(gone), "{w}x{h} {detail:?}: {gone}\n{seen}");
            }
        }
    }
}
