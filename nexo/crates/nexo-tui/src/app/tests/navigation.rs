//! One way to move between windows: Esc and a click outside go one level up the stack of where the person came
//! from, Enter goes deeper or confirms and never closes, Ctrl+C acts on what is on screen. One test per trap.

use super::*;
use crate::agents_view::AgentsView;
use nexo_core::jobs::{JobInfo, JobKind, JobStatus};
use nexo_core::subs::{SubInfo, SubState};
use nexo_supervise::{AgentRow, SourceKind, State};

#[test]
fn hover_multiline_message_hits_each_content_row() {
    let (mut a, _rx) = bare();
    a.opts.animations = false;
    a.push(Block::User { text: "first line\nsecond line".into(), at: None, looped: None });
    a.push(Block::User { text: "another message".into(), at: None, looped: None });
    a.transcript_area = Rect::new(0, 1, 80, 20);
    a.layout(80);
    a.settle(20);
    let first = a.offsets[0];
    assert!(a.block_at_line(first + 1) == Some(0));
    a.pointer_moved(2, 1 + (first + 1) as u16);
    assert_eq!(a.hover, Hover::Head(0));
    a.pointer_moved(2, 1 + a.offsets[1] as u16);
    assert_ne!(a.hover, Hover::Head(0));
}

#[test]
fn hover_multiline_message_highlights_both_rows() {
    let (mut a, _rx) = bare();
    a.opts.animations = false;
    a.push(Block::User { text: "first line\nsecond line".into(), at: None, looped: None });
    let mut term = ratatui::Terminal::new(ratatui::backend::TestBackend::new(100, 24)).unwrap();
    term.draw(|f| crate::ui::draw(f, &mut a)).unwrap();
    let x = a.transcript_area.x + 2;
    let y = a.transcript_area.y + (a.offsets[0] - a.view_top()) as u16;
    let before = term.backend().buffer().clone();
    a.pointer_moved(x, y + 1);
    term.draw(|f| crate::ui::draw(f, &mut a)).unwrap();
    let after = term.backend().buffer();
    assert_ne!(before[(x, y)].style(), after[(x, y)].style(), "first row");
    assert_ne!(before[(x, y + 1)].style(), after[(x, y + 1)].style(), "second row");
}

const RUN: &str = "call_1#3";

fn with_run() -> (App, mpsc::UnboundedReceiver<AgentCommand>) {
    let (mut a, rx) = bare();
    a.handle_agent(AgentEvent::SubState { info: info(RUN, "survey the parser") });
    let job = |id: u32, kind| JobInfo {
        id,
        kind,
        label: "work".into(),
        status: JobStatus::Running,
        elapsed_ms: 0,
        lines: 0,
        held: false,
    };
    a.handle_agent(AgentEvent::Jobs { jobs: vec![job(3, JobKind::Agent), job(4, JobKind::Shell)] });
    a.session_id = Some("session".into());
    (a, rx)
}

fn info(id: &str, title: &str) -> SubInfo {
    SubInfo {
        id: id.into(),
        profile: "explore".into(),
        provider: None,
        model: None,
        reasoning_effort: None,
        title: title.into(),
        state: SubState::Background,
        started_ms: 1,
        ended_ms: None,
        tokens_in: 0,
        tokens_out: 0,
        cost_usd: 0.0,
    }
}

fn row(key: &str) -> AgentRow {
    AgentRow {
        key: key.into(),
        name: key.into(),
        source: SourceKind::Nexo,
        program: "nexo".into(),
        state: State::Working,
        since: 0,
        last_step: None,
        last_conclusion: None,
        idle_secs: None,
        cost_usd: None,
        model: None,
        cwd: None,
        permission_mode: None,
        parent: None,
        last_action: None,
        paused: false,
        ribbon: vec![],
        spark: vec![],
        todo: None,
        tests: None,
        subs: vec![],
        unread: 0,
        held: 0,
        retry_secs: None,
        ctx_pct: None,
        goal: None,
        lane: None,
    }
}

fn panel(keys: &[&str]) -> Modal {
    Modal::Agents(Box::new(AgentsView::with_rows(keys.iter().map(|k| row(k)).collect(), 0, true)))
}

#[test]
fn panel_monitors_open_output_and_return_to_panel() {
    let (mut a, mut rx) = with_run();
    a.handle_agent(AgentEvent::Monitors {
        ids: vec![4],
        states: vec![(4, nexo_core::agent::MonitorStatus::Listening)],
    });
    a.handle_agent(AgentEvent::JobTails {
        tails: vec![nexo_core::jobs::JobTail { id: 4, text: "recent output".into(), ended_ago_ms: None }],
    });
    a.modal = Some(panel(&["session"]));
    press(&mut a, KeyCode::Char('m'));
    let Some(Modal::Jobs(v)) = &a.modal else { panic!("monitor list") };
    assert!(v.is_monitors());
    assert_eq!(v.len(), 1);
    let text = v.lines(100, &crate::theme::Theme::dark()).0.iter().map(|l| l.to_string()).collect::<String>();
    assert!(text.contains("work") && text.contains("listening") && text.contains("recent output"), "{text}");
    press(&mut a, KeyCode::Enter);
    assert!(matches!(&a.modal, Some(Modal::Jobs(v)) if v.detail));
    press(&mut a, KeyCode::Esc);
    press(&mut a, KeyCode::Esc);
    assert!(matches!(a.modal, Some(Modal::Agents(_))));
    assert!(!drain(&mut rx).iter().any(|c| matches!(c, AgentCommand::KillJob { .. })));
}

/// The run's view, entered from /panel with Enter.
fn sub_from_panel() -> (App, mpsc::UnboundedReceiver<AgentCommand>) {
    let (mut a, mut rx) = with_run();
    a.modal = Some(panel(&["session.3"]));
    press(&mut a, KeyCode::Enter);
    assert!(a.in_sub() && a.modal.is_none());
    drain(&mut rx);
    (a, rx)
}

fn ctrl_c(a: &mut App) {
    crate::event::key(a, KeyEvent::new(KeyCode::Char('c'), KeyModifiers::CONTROL));
}

fn permission(a: &mut App) {
    permission_with(a, "p1", &[]);
}

fn permission_with(a: &mut App, id: &str, rules: &[&str]) {
    a.handle_agent(AgentEvent::PermissionAsk {
        request: nexo_core::permission::PermissionRequest {
            id: id.into(),
            tool: "bash".into(),
            kind: nexo_core::tool::ToolKind::Exec,
            summary: "rm -rf build".into(),
            detail: nexo_core::tool::ToolDisplay::Plain,
            suggested_rules: rules.iter().map(|r| r.to_string()).collect(),
            agent: None,
        },
    });
}

fn interrupted(cmds: &[AgentCommand]) -> bool {
    cmds.iter().any(|c| matches!(c, AgentCommand::Interrupt | AgentCommand::InterruptRun))
}

fn settings_at(a: &App) -> Option<String> {
    match &a.modal {
        Some(Modal::Picker(p)) if p.kind == PickKind::Settings => p.current().map(|i| i.value.clone()),
        _ => None,
    }
}

#[test]
fn quick_escs_after_leaving_a_run_neither_interrupt_nor_rewind_and_rewind_asks_twice() {
    let (mut a, mut rx) = sub_from_panel();
    a.fx.clock = Some(Instant::now());
    a.busy = true;
    for _ in 0..4 {
        press(&mut a, KeyCode::Esc);
    }
    assert!(!a.in_sub() && a.modal.is_none(), "back in the chat, no rewind picker");
    assert!(!interrupted(&drain(&mut rx)), "the turn goes on");
    let items = vec![PickItem { label: "first".into(), value: "0".into(), hint: String::new() }];
    let mut m = Modal::Picker(Picker::new(PickKind::Rewind, "Rewind", items, None));
    assert!(matches!(m.key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE)), ModalOut::Nothing));
    assert!(matches!(
        m.key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE)),
        ModalOut::Pick { kind: PickKind::Rewind, .. }
    ));
}

#[test]
fn a_permission_that_just_appeared_ignores_the_keys_that_answer_it() {
    let (mut a, mut rx) = with_run();
    let t0 = Instant::now();
    a.fx.clock = Some(t0);
    permission(&mut a);
    for code in [KeyCode::Enter, KeyCode::Esc, KeyCode::Char('y'), KeyCode::Char('n')] {
        press(&mut a, code);
    }
    assert!(matches!(a.modal, Some(Modal::Permission(_))), "the card stays");
    assert!(!drain(&mut rx).iter().any(|c| matches!(c, AgentCommand::Permission { .. })));
    a.fx.clock = Some(t0 + Duration::from_millis(500));
    press(&mut a, KeyCode::Enter);
    assert!(!matches!(a.modal, Some(Modal::Permission(_))), "read, then answered");
}

#[test]
fn this_sessions_row_says_enter_goes_back_to_the_chat() {
    let (mut a, _rx) = with_run();
    a.modal = Some(panel(&["session"]));
    let Some(Modal::Agents(v)) = &a.modal else { unreachable!() };
    assert!(v.footer_keys().contains(&"⏎ back to chat"), "{:?}", v.footer_keys());
}

#[test]
fn esc_in_a_runs_view_keeps_the_typed_text_in_history() {
    let (mut a, _rx) = sub_from_panel();
    a.input.set_text("half a thought");
    press(&mut a, KeyCode::Esc);
    assert!(a.in_sub() && a.input.is_empty());
    assert!(a.input.history().iter().any(|s| s == "half a thought"));
}

#[test]
fn ctrl_c_in_a_runs_view_stops_that_run_and_quitting_keeps_every_draft() {
    let (mut a, mut rx) = with_run();
    a.input.set_text("main draft");
    a.open_sub(RUN);
    drain(&mut rx);
    ctrl_c(&mut a);
    let sent = drain(&mut rx);
    assert!(matches!(sent.as_slice(), [AgentCommand::KillJob { id: Some(3) }]), "{sent:?}");
    assert!(a.in_sub() && !a.should_quit, "the main turn and nexo go on");
    a.input.set_text("sub draft");
    a.quit();
    let history = a.input.history();
    assert!(history.iter().any(|s| s == "main draft") && history.iter().any(|s| s == "sub draft"), "{history:?}");
}

#[test]
fn ctrl_c_in_a_panel_message_acts_as_esc_and_keeps_the_text() {
    let (mut a, _rx) = with_run();
    a.modal = Some(panel(&["nexo:peer"]));
    press(&mut a, KeyCode::Char('n'));
    assert!(matches!(&a.modal, Some(Modal::Agents(v)) if v.typing()), "a message is being typed");
    for c in "hold on".chars() {
        press(&mut a, KeyCode::Char(c));
    }
    ctrl_c(&mut a);
    let Some(Modal::Agents(v)) = &a.modal else { panic!("the panel stays") };
    assert!(!v.typing());
    assert!(v.said().is_some_and(|s| s.contains("message kept")), "{:?}", v.said());
}

#[test]
fn esc_in_a_run_opened_from_jobs_goes_back_to_jobs() {
    let (mut a, _rx) = with_run();
    a.open_jobs();
    press(&mut a, KeyCode::Down);
    press(&mut a, KeyCode::Enter);
    assert!(a.in_sub());
    press(&mut a, KeyCode::Esc);
    assert!(!a.in_sub() && matches!(a.modal, Some(Modal::Jobs(_))));
}

#[test]
fn enter_in_settings_switches_and_stays_and_its_pickers_come_back_to_it() {
    let (mut a, _rx) = with_run();
    a.modal = Some(a.settings_picker(None));
    let mouse = a.mouse_on;
    press(&mut a, KeyCode::Enter);
    assert_eq!(a.mouse_on, !mouse);
    assert_eq!(settings_at(&a).as_deref(), Some("mouse"), "Settings stays, on the same row");
    a.modal = Some(a.settings_picker(Some("theme")));
    press(&mut a, KeyCode::Enter);
    assert!(settings_at(&a).is_none(), "the theme picker is on show");
    press(&mut a, KeyCode::Esc);
    assert_eq!(settings_at(&a).as_deref(), Some("theme"));
}

#[test]
fn enter_closes_neither_help_info_chrome_nor_the_observe_window() {
    let (mut a, _rx) = with_run();
    for cmd in ["/help", "/context", "/chrome"] {
        a.modal = None;
        a.input.set_text(cmd);
        a.submit();
        assert!(a.modal.is_some(), "{cmd} opens a window");
        press(&mut a, KeyCode::Enter);
        assert!(a.modal.is_some(), "{cmd}: Enter leaves it open");
    }
    let mut v = AgentsView::with_rows(vec![row("nexo:peer")], 0, true);
    v.observe_selected("nexo:peer");
    let key = |v: &mut AgentsView, code| v.key(KeyEvent::new(code, KeyModifiers::NONE));
    assert!(matches!(key(&mut v, KeyCode::Enter), ModalOut::Nothing));
    assert!(matches!(key(&mut v, KeyCode::Esc), ModalOut::Nothing), "Esc leaves the observe window first");
    assert!(matches!(key(&mut v, KeyCode::Esc), ModalOut::Close));
}

#[test]
fn another_sessions_view_says_where_text_goes_and_esc_leaves_while_a_message_is_on_its_way() {
    use super::super::sub::RemoteDelivery;
    let (mut a, _rx) = with_run();
    let (_snap_tx, snap_rx) = std::sync::mpsc::sync_channel(1);
    a.open_remote_receiver("peer", snap_rx);
    assert_eq!(a.sub_label().map(|l| l.0).as_deref(), Some("to peer"));
    let (_tx, rx) = std::sync::mpsc::sync_channel(1);
    a.sub_view.as_mut().unwrap().remote.as_mut().unwrap().delivery =
        RemoteDelivery::Sending { text: "message".into(), request_id: "request".into(), rx };
    press(&mut a, KeyCode::Esc);
    assert!(!a.in_sub(), "one Esc steps back at once");
}

#[test]
fn the_runs_hints_name_the_real_way_back_and_a_narrow_rule_keeps_esc() {
    let (mut a, _rx) = sub_from_panel();
    a.input.set_text("/help");
    a.submit();
    assert!(a.toasts.iter().any(|t| t.text.contains("Esc: back to the panel")), "the toast names the panel");
    let rows = frame(&mut a, 30, 8);
    let rule = rows.iter().find(|r| r.contains("sub ·")).unwrap_or_else(|| panic!("{}", rows.join("\n")));
    assert!(rule.contains(" esc "), "{rule}");
}

#[test]
fn a_click_outside_steps_back_one_level_and_the_close_box_closes_them_all() {
    let (mut a, _rx) = with_run();
    a.modal = Some(a.settings_picker(Some("theme")));
    press(&mut a, KeyCode::Enter);
    frame(&mut a, 100, 40);
    click(&mut a, 0, 0);
    assert_eq!(settings_at(&a).as_deref(), Some("theme"), "the click went one level up");
    press(&mut a, KeyCode::Enter);
    a.modal_out(ModalOut::CloseAll);
    assert!(a.modal.is_none(), "the close box leaves nothing on the way back");
}

#[test]
fn a_second_panel_opened_inside_a_run_is_the_one_esc_comes_back_to() {
    let (mut a, _rx) = sub_from_panel();
    a.handle_agent(AgentEvent::SubState { info: info("call_2#5", "second") });
    a.modal = Some(panel(&["session.5", "session.3"]));
    press(&mut a, KeyCode::Down);
    press(&mut a, KeyCode::Enter);
    assert!(a.in_sub());
    press(&mut a, KeyCode::Esc);
    let Some(Modal::Agents(v)) = &a.modal else { panic!("a panel comes back") };
    assert_eq!(v.selected_key().as_deref(), Some("session.3"), "the second panel, not the stale first one");
}

fn click(a: &mut App, x: u16, y: u16) {
    let kind = crossterm::event::MouseEventKind::Down(crossterm::event::MouseButton::Left);
    pointer(a, kind, x, y);
}

/// A sub-agent row of this session, running or ended.
fn sub_row(key: &str, state: State) -> AgentRow {
    AgentRow { parent: Some("session".into()), state, ..row(key) }
}

#[test]
fn stopping_a_job_asks_with_the_same_keys_as_every_question() {
    let mut v = AgentsView::with_rows(vec![row("session"), sub_row("session.3", State::Working)], 0, true);
    let mut key = |code| v.key(KeyEvent::new(code, KeyModifiers::NONE));
    key(KeyCode::Down);
    key(KeyCode::Char('k'));
    assert!(matches!(key(KeyCode::Char('x')), ModalOut::Nothing), "another key waits");
    assert!(matches!(key(KeyCode::Enter), ModalOut::Send(AgentCommand::KillJob { id: Some(3) })), "Enter confirms");
    key(KeyCode::Char('k'));
    assert!(matches!(key(KeyCode::Char('n')), ModalOut::Nothing));
    assert!(matches!(key(KeyCode::Char('y')), ModalOut::Nothing), "n cancelled: y now does nothing to the job");
}

#[test]
fn esc_with_a_kept_filter_clears_it_first_then_steps_back() {
    let (mut a, _rx) = with_run();
    a.modal = Some(panel(&["session", "nexo:peer"]));
    press(&mut a, KeyCode::Char('/'));
    press(&mut a, KeyCode::Char('p'));
    press(&mut a, KeyCode::Enter);
    press(&mut a, KeyCode::Esc);
    assert!(matches!(a.modal, Some(Modal::Agents(_))), "the first Esc clears the filter");
    press(&mut a, KeyCode::Esc);
    assert!(a.modal.is_none());
}

#[test]
fn enter_on_a_run_says_whether_it_opens_the_live_run_or_its_log() {
    let rows = vec![row("session"), sub_row("session.3", State::Working), sub_row("session.4", State::Done)];
    let mut v = AgentsView::with_rows(rows, 0, true);
    let keys_at = |v: &mut AgentsView| {
        v.key(KeyEvent::new(KeyCode::Down, KeyModifiers::NONE));
        v.footer_keys()
    };
    assert!(keys_at(&mut v).contains(&"⏎ live"));
    assert!(keys_at(&mut v).contains(&"⏎ log"));
}

/// A text typed key by key, 150 ms apart, from `ms` on; the time after it.
fn write_at(a: &mut App, t0: Instant, mut ms: u64, text: &str) -> u64 {
    for c in text.chars() {
        ms += 150;
        a.fx.clock = Some(t0 + Duration::from_millis(ms));
        press(a, KeyCode::Char(c));
    }
    ms
}

fn permission_sent(rx: &mut mpsc::UnboundedReceiver<AgentCommand>) -> bool {
    drain(rx).iter().any(|c| matches!(c, AgentCommand::Permission { .. }))
}

fn card(a: &App) -> bool {
    matches!(a.modal, Some(Modal::Permission(_)))
}

#[test]
fn a_draft_keeps_the_keys_when_a_permission_opens_until_the_down_key() {
    let (mut a, mut rx) = with_run();
    let t0 = Instant::now();
    a.busy = true;
    let ms = write_at(&mut a, t0, 0, "please s");
    permission(&mut a);
    let ms = write_at(&mut a, t0, ms, "ay yes, any test 1 2");
    assert_eq!(a.input.text(), "please say yes, any test 1 2", "no letter is lost");
    // the card says what its keys do now, at every width
    for (w, h) in [(100, 30), (40, 16)] {
        let text = frame(&mut a, w, h).join("\n");
        assert!(text.contains("↓ to answer") && !text.contains("[y]") && !text.contains("Enter allow"), "{text}");
    }
    // Enter, however long after and however often, sends nothing and allows nothing
    for s in [1, 5, 9] {
        a.fx.clock = Some(t0 + Duration::from_millis(ms + s * 1000));
        press(&mut a, KeyCode::Enter);
    }
    let cmds = drain(&mut rx);
    assert!(card(&a) && !a.input.is_empty(), "the card and the draft stay");
    assert!(!cmds.iter().any(|c| matches!(c, AgentCommand::Permission { .. } | AgentCommand::Submit { .. })));
    press(&mut a, KeyCode::Down);
    assert!(frame(&mut a, 100, 30).join("\n").contains("[y] allow"));
    a.fx.clock = Some(t0 + Duration::from_millis(ms + 9400));
    press(&mut a, KeyCode::Char('y'));
    assert!(a.modal.is_none() && permission_sent(&mut rx), "then the card answers as always");
    assert_eq!(a.input.text(), "please say yes, any test 1 2");
}

#[test]
fn a_command_in_the_draft_never_replaces_an_open_card() {
    let (mut a, mut rx) = with_run();
    let t0 = Instant::now();
    a.fx.clock = Some(t0);
    permission(&mut a);
    let ms = write_at(&mut a, t0, 2000, "/model");
    a.fx.clock = Some(t0 + Duration::from_millis(ms + 3000));
    press(&mut a, KeyCode::Enter);
    assert!(card(&a) && !permission_sent(&mut rx));
    // nor does the late answer to a command sent before it, whichever card is open
    for permit in [true, false] {
        let (mut a, _rx) = with_run();
        match permit {
            true => permission(&mut a),
            false => a.handle_agent(AgentEvent::Question { question: question("q1", false, None) }),
        }
        a.handle_agent(AgentEvent::Sent { model: "m".into(), sections: vec![] });
        assert!(a.card_open(), "/sent");
        let entries = vec![(0, "s1".into(), "root".into()), (1, "s2".into(), "fork".into())];
        a.handle_agent(AgentEvent::SessionTree { entries });
        assert!(a.card_open(), "/tree");
        a.handle_agent(AgentEvent::Trash { sessions: vec![("old".into(), "an old one".into())] });
        assert!(a.card_open(), "/trash");
    }
}

#[test]
fn a_message_begun_over_an_open_card_goes_to_the_draft_but_one_slip_does_not_lock_the_card() {
    let (mut a, mut rx) = with_run();
    let t0 = Instant::now();
    a.fx.clock = Some(t0);
    permission(&mut a);
    write_at(&mut a, t0, 3000, "wait, say what it does");
    assert!(card(&a) && !permission_sent(&mut rx));
    assert_eq!(a.input.text(), "wait, say what it does", "from its first letter");
    // one letter by mistake: the next deliberate key answers
    let (mut a, mut rx) = with_run();
    a.fx.clock = Some(t0);
    permission(&mut a);
    let ms = write_at(&mut a, t0, 3000, "x");
    a.fx.clock = Some(t0 + Duration::from_millis(ms + 1500));
    press(&mut a, KeyCode::Char('y'));
    assert!(a.modal.is_none() && permission_sent(&mut rx) && a.input.is_empty());
}

#[test]
fn enter_after_a_queued_message_does_not_allow_what_opened_meanwhile() {
    let (mut a, mut rx) = with_run();
    queue_two(&mut a, &mut rx);
    let t0 = Instant::now();
    a.fx.clock = Some(t0);
    permission(&mut a);
    a.fx.clock = Some(t0 + Duration::from_secs(3));
    press(&mut a, KeyCode::Enter);
    assert!(card(&a) && !permission_sent(&mut rx));
    // the key of the card itself answers at once
    press(&mut a, KeyCode::Char('y'));
    assert!(a.modal.is_none() && permission_sent(&mut rx));
}

#[test]
fn a_key_with_a_modifier_answers_no_card() {
    let keys = [
        (KeyCode::Enter, KeyModifiers::ALT),
        (KeyCode::Enter, KeyModifiers::CONTROL),
        (KeyCode::Enter, KeyModifiers::SHIFT),
        (KeyCode::Char('y'), KeyModifiers::CONTROL),
        (KeyCode::Char('a'), KeyModifiers::CONTROL),
        (KeyCode::Char('y'), KeyModifiers::ALT),
        (KeyCode::Char('1'), KeyModifiers::ALT),
    ];
    let t0 = Instant::now();
    for (code, m) in keys {
        let (mut a, mut rx) = with_run();
        a.fx.clock = Some(t0);
        permission_with(&mut a, "p1", &["bash(rm:*)"]);
        a.fx.clock = Some(t0 + Duration::from_secs(3));
        crate::event::key(&mut a, KeyEvent::new(code, m));
        assert!(card(&a) && !permission_sent(&mut rx), "{m:?} {code:?}");
        let (mut a, mut rx) = with_run();
        a.handle_agent(AgentEvent::Question { question: question("q1", false, None) });
        crate::event::key(&mut a, KeyEvent::new(code, m));
        assert!(a.modal.is_some() && answer_of(&mut rx).is_none(), "{m:?} {code:?}");
    }
}

#[test]
fn a_question_takes_no_half_sentence_and_its_time_limit_stops_while_the_person_writes() {
    let (mut a, mut rx) = with_run();
    let t0 = Instant::now();
    let ms = write_at(&mut a, t0, 0, "keep the ");
    let mut q = question("q1", false, None);
    q.options.clear();
    q.auto_at_ms = Some(u64::MAX);
    a.handle_agent(AgentEvent::Question { question: q });
    write_at(&mut a, t0, ms, "2 names");
    press(&mut a, KeyCode::Enter);
    assert!(frame(&mut a, 100, 30).join("\n").contains("↓ to answer"));
    assert_eq!(a.input.text(), "keep the 2 names");
    let sent = drain(&mut rx);
    assert!(sent.iter().any(|c| matches!(c, AgentCommand::QuestionInteracted { id } if id == "q1")), "{sent:?}");
    assert!(!sent.iter().any(|c| matches!(c, AgentCommand::Answer { .. })));
    press(&mut a, KeyCode::Down);
    write_at(&mut a, t0, ms + 5000, "both");
    press(&mut a, KeyCode::Enter);
    assert_eq!(answer_of(&mut rx), Some(("q1".into(), Some("both".into()))));
}

#[test]
fn any_key_over_a_question_stops_its_time_limit() {
    let first =
        [("a draft", KeyCode::Down), ("a draft", KeyCode::Enter), ("", KeyCode::Char('x')), ("", KeyCode::Down)];
    for (draft, code) in first {
        let (mut a, mut rx) = with_run();
        a.input.set_text(draft);
        let mut q = question("q1", false, None);
        q.auto_at_ms = Some(u64::MAX);
        a.handle_agent(AgentEvent::Question { question: q });
        drain(&mut rx);
        press(&mut a, code);
        press(&mut a, code);
        let sent = drain(&mut rx);
        assert!(
            matches!(sent.as_slice(), [AgentCommand::QuestionInteracted { id }] if id == "q1"),
            "{code:?}: {sent:?}"
        );
        assert!(matches!(&a.modal, Some(Modal::Question(q)) if q.q.auto_at_ms.is_none()), "{code:?}");
    }
}

#[test]
fn no_key_answers_a_card_in_its_first_moment_and_a_word_typed_on_never_does() {
    let t0 = Instant::now();
    let at = |a: &mut App, ms: u64, code| {
        a.fx.clock = Some(t0 + Duration::from_millis(ms));
        press(a, code);
    };
    let rules = ["r1", "r2", "r3", "r4", "r5", "r6", "r7", "r8", "r9"];
    let fresh = || {
        let (mut a, rx) = with_run();
        a.fx.clock = Some(t0);
        permission_with(&mut a, "p1", &rules);
        (a, rx)
    };
    for code in "yYnNaA123456789".chars().map(KeyCode::Char).chain([KeyCode::Enter]) {
        let (mut a, mut rx) = fresh();
        at(&mut a, 399, code);
        assert!(card(&a) && !permission_sent(&mut rx), "{code:?}");
        at(&mut a, 799, code);
        assert!(a.modal.is_none() && permission_sent(&mut rx), "{code:?} answers after the wait, and no later");
    }
    let (mut a, mut rx) = fresh();
    for (i, c) in "any".chars().enumerate() {
        at(&mut a, 250 * (i as u64 + 1), KeyCode::Char(c));
    }
    assert!(card(&a) && !permission_sent(&mut rx), "the y of any");
    // Esc again and again is a no: it does not put its own answer off
    let (mut a, mut rx) = fresh();
    for ms in [150, 300, 450] {
        at(&mut a, ms, KeyCode::Esc);
    }
    assert!(a.modal.is_none() && permission_sent(&mut rx));
}

/// An answer of the terminal that came after nobody waits for it any more: Alt+], then its characters.
#[test]
fn the_bytes_of_an_answer_read_as_keys_allow_nothing() {
    let (mut a, mut rx) = with_run();
    let t0 = Instant::now();
    a.fx.clock = Some(t0);
    permission_with(&mut a, "p1", &["r1", "r2"]);
    a.fx.clock = Some(t0 + Duration::from_millis(1000));
    crate::event::key(&mut a, KeyEvent::new(KeyCode::Char(']'), KeyModifiers::ALT));
    "11;rgb:1111/1111/1111".chars().for_each(|c| press(&mut a, KeyCode::Char(c)));
    assert!(card(&a) && !permission_sent(&mut rx));
}

#[test]
fn the_arrows_and_enter_meant_for_an_open_list_do_not_allow() {
    let (mut a, mut rx) = with_run();
    let t0 = Instant::now();
    a.fx.clock = Some(t0);
    a.input.set_text("/");
    a.refresh_palette();
    assert!(a.palette.is_some());
    permission(&mut a);
    for (ms, code) in [(1000, KeyCode::Down), (1250, KeyCode::Down), (1500, KeyCode::Enter)] {
        a.fx.clock = Some(t0 + Duration::from_millis(ms));
        press(&mut a, code);
    }
    assert!(card(&a) && !permission_sent(&mut rx));
    a.fx.clock = Some(t0 + Duration::from_millis(1900));
    press(&mut a, KeyCode::Enter);
    assert!(a.modal.is_none() && permission_sent(&mut rx));
}

#[test]
fn the_box_does_not_say_enter_sends_while_enter_would_allow() {
    let (mut a, mut rx) = with_run();
    queue_two(&mut a, &mut rx);
    let says = |a: &mut App| frame(a, 100, 30).join("\n").contains("Enter sends now");
    assert!(says(&mut a));
    permission(&mut a);
    assert!(!says(&mut a));
    a.modal_out(ModalOut::Permission { id: "p1".into(), decision: nexo_core::permission::PermissionDecision::Allow });
    assert!(says(&mut a), "it is true again");
}

#[test]
fn one_down_key_is_enough_for_all_the_cards_that_wait() {
    let (mut a, mut rx) = with_run();
    let t0 = Instant::now();
    let at = |a: &mut App, ms: u64, code| {
        a.fx.clock = Some(t0 + Duration::from_millis(ms));
        press(a, code);
    };
    a.fx.clock = Some(t0);
    a.input.set_text("look at this");
    for id in ["p1", "p2", "p3"] {
        permission_with(&mut a, id, &[]);
    }
    let on = |a: &App, id: &str| matches!(&a.modal, Some(Modal::Permission(p)) if p.req.id == id);
    at(&mut a, 1000, KeyCode::Down);
    at(&mut a, 1500, KeyCode::Char('y'));
    assert!(on(&a, "p2") && permission_sent(&mut rx));
    at(&mut a, 1600, KeyCode::Char('y'));
    assert!(on(&a, "p2") && !permission_sent(&mut rx), "each card still has its first moment");
    at(&mut a, 2100, KeyCode::Char('y'));
    assert!(on(&a, "p3") && permission_sent(&mut rx));
    at(&mut a, 2600, KeyCode::Char('y'));
    assert!(a.modal.is_none() && permission_sent(&mut rx));
    assert_eq!(a.input.text(), "look at this", "no answer lands in the draft");
    // one that goes on writing after `↓` has not answered yet: the card behind this one asks again
    a.fx.clock = Some(t0 + Duration::from_secs(10));
    permission_with(&mut a, "q1", &[]);
    permission_with(&mut a, "q2", &[]);
    at(&mut a, 11_000, KeyCode::Down);
    at(&mut a, 12_000, KeyCode::Char('w'));
    at(&mut a, 12_100, KeyCode::Char('e'));
    at(&mut a, 13_000, KeyCode::Esc);
    assert!(on(&a, "q2") && a.draft_has_the_keys());
    a.modal = None;
    // a card that opens later finds a draft being written, and so does one that waited behind a window
    permission_with(&mut a, "p4", &[]);
    assert!(a.draft_has_the_keys());
    a.modal = None;
    a.open_jobs();
    permission_with(&mut a, "p5", &[]);
    assert!(!on(&a, "p5"));
    press(&mut a, KeyCode::Esc);
    assert!(on(&a, "p5") && a.draft_has_the_keys());
}

#[test]
fn a_paste_over_a_card_joins_the_draft_and_answers_nothing() {
    let t0 = Instant::now();
    for (draft, after) in [("see ", "see yes\nno"), ("", "")] {
        let (mut a, mut rx) = with_run();
        a.fx.clock = Some(t0);
        a.input.set_text(draft);
        permission(&mut a);
        a.fx.clock = Some(t0 + Duration::from_secs(3));
        crate::event::handle(&mut a, crossterm::event::Event::Paste("yes\nno".into()));
        assert!(card(&a) && !permission_sent(&mut rx), "{draft:?}");
        assert_eq!(a.input.full_text(), after);
    }
}
