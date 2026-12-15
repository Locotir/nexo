use super::*;

#[test]
fn a_sent_message_shows_in_the_empty_boxs_placeholder_until_it_arrives() {
    let (mut a, mut rx) = opened(vec![reply("x")]);
    send_text(&mut a, "also check the lexer");
    drain(&mut rx);
    let rows = pending_text(&mut a, 100);
    assert!(on_screen(&rows, "sent · arrives at its next step"), "{}", rows.join("\n"));
    assert!(!on_screen(&rows, "also check the lexer"), "the message is not drawn a second time");
    item(&mut a, RUN, person("also check the lexer"));
    let rows = pending_text(&mut a, 100);
    assert!(on_screen(&rows, "message this sub-agent"), "{}", rows.join("\n"));
    assert!(!on_screen(&rows, "sent ·"));
}

#[test]
fn a_not_delivered_notice_lowers_the_count_and_two_sends_count_two() {
    let (mut a, mut rx) = opened(vec![reply("x")]);
    send_text(&mut a, "one");
    send_text(&mut a, "two");
    drain(&mut rx);
    assert!(on_screen(&pending_text(&mut a, 100), "2 sent · arrive at its next step"));
    item(&mut a, RUN, person("one"));
    assert!(on_screen(&pending_text(&mut a, 100), "sent · arrives at its next step"));
    a.handle_agent(AgentEvent::SubNotDelivered { id: RUN.into(), why: "it ended".into(), text: "two".into() });
    assert_eq!(a.input.full_text(), "two");
}

#[test]
fn leaving_the_view_forgets_the_pending_count_and_the_placeholder_is_cut_when_narrow() {
    let (mut a, mut rx) = opened(vec![reply("x")]);
    send_text(&mut a, "one");
    send_text(&mut a, "two");
    drain(&mut rx);
    let rows = pending_text(&mut a, 40);
    assert!(on_screen(&rows, "2 sent · arrive at its next step"), "{}", rows.join("\n"));
    let rows = pending_text(&mut a, 26);
    let line = rows.iter().find(|r| r.contains("sent")).unwrap_or_else(|| panic!("{:?}", rows));
    assert!(line.contains('…'), "{line}");
    press(&mut a, KeyCode::Esc);
    a.open_sub(RUN);
    answer(&mut a, RUN, vec![reply("x")], 0);
    assert!(on_screen(&pending_text(&mut a, 100), "message this sub-agent"));
}

#[test]
fn events_of_another_run_change_nothing_in_the_open_view() {
    let (mut a, _rx) = opened(vec![reply("mine")]);
    let other = "call_2#5";
    a.handle_agent(AgentEvent::SubState { info: info(other, "other", SubState::Background) });
    frame(&mut a, 100, 30);
    a.dirty = false;
    let blocks = a.blocks.len();
    item(&mut a, other, reply("elsewhere"));
    a.handle_agent(AgentEvent::SubDelta { id: other.into(), text: "x".into() });
    assert!(!a.dirty);
    assert_eq!(a.blocks.len(), blocks);
    assert!(!on_screen(&frame(&mut a, 100, 30), "elsewhere"));
}

#[test]
fn a_resize_while_the_view_is_open_leaves_the_main_chat_where_a_plain_resize_would() {
    let build = || {
        let (mut a, rx) = bare();
        for i in 0..80 {
            a.push(Block::User {
                text: format!("main line {i} with some words to wrap around the screen"),
                at: None,
                looped: None,
            });
        }
        a.handle_agent(AgentEvent::SubState { info: info(RUN, "survey", SubState::Background) });
        frame(&mut a, 100, 30);
        a.scroll = 12;
        a.follow = false;
        (a, rx)
    };
    let (mut plain, _r1) = build();
    crate::event::handle(&mut plain, crossterm::event::Event::Resize(60, 20));
    let want = frame(&mut plain, 60, 20);
    let (mut a, _r2) = build();
    a.open_sub(RUN);
    answer(&mut a, RUN, vec![reply("sub text")], 0);
    frame(&mut a, 100, 30);
    crate::event::handle(&mut a, crossterm::event::Event::Resize(60, 20));
    frame(&mut a, 60, 20);
    press(&mut a, KeyCode::Esc);
    assert_eq!(frame(&mut a, 60, 20), want);
    assert_eq!(a.scroll, plain.scroll);
    assert_eq!(a.follow, plain.follow);
}

#[test]
fn right_and_l_on_a_run_row_open_the_jobs_detail_and_a_click_opens_the_conversation() {
    for code in [KeyCode::Right, KeyCode::Char('l')] {
        let (mut a, _rx) = with_run();
        a.open_jobs();
        press(&mut a, KeyCode::Down);
        press(&mut a, code);
        assert!(!a.in_sub(), "{code:?} stays in the window");
        assert!(matches!(&a.modal, Some(Modal::Jobs(v)) if v.detail), "{code:?} opens the job's own output");
    }
    let (mut a, mut rx) = with_run();
    a.open_jobs();
    press(&mut a, KeyCode::Down);
    drain(&mut rx);
    let Some(Modal::Jobs(v)) = &mut a.modal else { panic!("the jobs window") };
    let out = v.click_row(1);
    assert!(matches!(out, ModalOut::OpenSub(ref id) if id == RUN), "a click on the run row opens it");
}

#[test]
fn panel_enter_opens_local_run_and_returns_to_same_panel() {
    use nexo_supervise::SourceKind;
    let (mut a, mut rx) = with_run();
    a.session_id = Some("session".into());
    a.input.set_text("main draft");
    let panel = crate::agents_view::AgentsView::with_rows(vec![panel_row("session.3", SourceKind::Nexo)], 0, true);
    a.modal = Some(Modal::Agents(Box::new(panel)));
    drain(&mut rx);
    press(&mut a, KeyCode::Enter);
    assert!(a.in_sub() && a.modal.is_none());
    flush_refresh(&mut a);
    assert!(matches!(drain(&mut rx).as_slice(), [AgentCommand::SubTranscript { id, .. }] if id == RUN));
    item(&mut a, RUN, reply("live"));
    answer(&mut a, RUN, vec![reply("live")], 0);
    item(&mut a, RUN, reply("next"));
    assert_eq!(texts(&a, "next"), 1);
    flush_refresh(&mut a);
    let snapshots = drain(&mut rx);
    assert!(matches!(snapshots.as_slice(), [AgentCommand::SubTranscript { id, .. }] if id == RUN), "{snapshots:?}");
    a.input.set_text("intervene");
    a.submit();
    assert!(
        matches!(drain(&mut rx).as_slice(), [AgentCommand::SubSubmit { id, text }] if id == RUN && text == "intervene")
    );
    press(&mut a, KeyCode::Esc);
    assert!(!a.in_sub());
    assert_eq!(a.input.text(), "main draft");
    assert!(matches!(&a.modal, Some(Modal::Agents(v)) if v.selected_key().as_deref() == Some("session.3")));
}

#[test]
fn panel_does_not_confuse_foreign_or_ambiguous_jobs_with_local_runs() {
    use nexo_supervise::SourceKind;
    for (key, source, duplicate) in [
        ("other.3", SourceKind::Nexo, false),
        ("session.3", SourceKind::External, false),
        ("session.3", SourceKind::Nexo, true),
    ] {
        let (mut a, mut rx) = with_run();
        a.session_id = Some("session".into());
        if duplicate {
            a.handle_agent(AgentEvent::SubState { info: info("other#3", "same title", SubState::Background) });
        }
        a.modal = Some(Modal::Agents(Box::new(crate::agents_view::AgentsView::with_rows(
            vec![panel_row(key, source)],
            0,
            true,
        ))));
        drain(&mut rx);
        press(&mut a, KeyCode::Enter);
        assert!(!a.in_sub(), "{key:?} {source:?}");
        assert!(drain(&mut rx).is_empty());
    }
}

#[test]
fn tool_payloads_in_snapshot_and_live_are_shown_safely() {
    let (mut a, _rx) = opened(vec![SubItem::Call {
        id: "safe".into(),
        name: "read".into(),
        summary: "file".into(),
        args: "{\"path\":\"hello\\u001bworld\"}".into(),
    }]);
    a.handle_sub(AgentEvent::Sub {
        id: RUN.into(),
        item: SubItem::Result { id: "safe".into(), ok: true, bytes: 9, output: "out\u{1b}put".into() },
    });
    let tool = a
        .blocks
        .iter()
        .find_map(|b| match b {
            Block::Tool { args, output, .. } => Some((args, output)),
            _ => None,
        })
        .unwrap();
    assert_eq!(tool.0["path"], "helloworld");
    assert_eq!(tool.1.as_ref().unwrap().content, "output");
}

#[test]
fn rejected_messages_preserve_existing_draft_and_each_other() {
    let (mut a, _) = opened(vec![reply("x")]);
    a.input.set_text("draft");
    for text in ["first", "second"] {
        a.handle_agent(AgentEvent::SubNotDelivered { id: RUN.into(), why: "full".into(), text: text.into() });
    }
    assert_eq!(a.input.full_text(), "draft\n\nfirst\n\nsecond");
}

#[test]
fn stale_reply_after_reopen_cannot_replace_current_snapshot() {
    let (mut a, mut rx) = with_run();
    a.open_sub(RUN);
    let old = a.sub_view.as_ref().unwrap().asking.unwrap();
    a.close_sub();
    a.open_sub(RUN);
    let new = a.sub_view.as_ref().unwrap().asking.unwrap();
    assert_ne!(old, new);
    drain(&mut rx);
    a.handle_agent(AgentEvent::SubTranscript {
        id: RUN.into(),
        request: old,
        transcript: Some(SubTranscript { items: vec![reply("obsolete")], dropped: 0, partial: String::new() }),
    });
    assert_eq!(texts(&a, "obsolete"), 0);
    assert_eq!(a.sub_view.as_ref().unwrap().asking, Some(new));
    answer(&mut a, RUN, vec![reply("current")], 0);
    assert_eq!(texts(&a, "current"), 1);
}

#[test]
fn refresh_keeps_search_and_selection_on_unchanged_prefix() {
    let (mut a, mut rx) = opened(vec![reply("find me")]);
    frame(&mut a, 100, 30);
    a.open_search();
    a.search.as_mut().unwrap().query = "find".into();
    a.rematch();
    a.selected = Some(0);
    a.selection = Some(crate::select::Selection::new(crate::select::Pos { line: 0, col: 0 }));
    a.handle_agent(AgentEvent::SubDelta { id: RUN.into(), text: "x".into() });
    flush_refresh(&mut a);
    drain(&mut rx);
    answer(&mut a, RUN, vec![reply("find me"), reply("new")], 0);
    assert_eq!(a.search.as_ref().unwrap().query, "find");
    assert!(!a.search.as_ref().unwrap().matches.is_empty());
    assert_eq!(a.selected, Some(0));
    assert!(a.selection.is_some());
}

#[test]
fn refresh_drops_interaction_state_when_prefix_changes() {
    let (mut a, _rx) = opened(vec![reply("old")]);
    frame(&mut a, 100, 30);
    a.selected = Some(0);
    a.reveal = Some(0);
    a.selection = Some(crate::select::Selection::new(crate::select::Pos { line: 0, col: 0 }));
    a.sub_view.as_mut().unwrap().asking = Some(42);
    answer(&mut a, RUN, vec![reply("changed")], 0);
    assert!(a.selected.is_none() && a.reveal.is_none() && a.selection.is_none());
}

#[test]
fn fast_responses_do_not_trigger_a_snapshot_per_delta() {
    let (mut a, mut rx) = opened(vec![]);
    for _ in 0..100 {
        a.handle_agent(AgentEvent::SubDelta { id: RUN.into(), text: "x".into() });
        a.sub_tick();
    }
    assert!(drain(&mut rx).is_empty(), "refresh is rate limited after the opening answer");
    flush_refresh(&mut a);
    let sent = drain(&mut rx);
    assert_eq!(sent.len(), 1);
    answer(&mut a, RUN, vec![], 0);
    for _ in 0..100 {
        a.handle_agent(AgentEvent::SubDelta { id: RUN.into(), text: "x".into() });
        a.sub_tick();
    }
    assert!(drain(&mut rx).is_empty());
    flush_refresh(&mut a);
    assert_eq!(drain(&mut rx).len(), 1);
}

#[test]
fn remote_snapshots_refresh_isolate_local_events_and_restore_panel() {
    use crate::app::sub::RemoteUpdate;
    use nexo_core::agent::channels;
    use nexo_supervise::SourceKind;
    let (mut a, mut commands) = with_run();
    a.input.set_text("main draft");
    let panel =
        Box::new(crate::agents_view::AgentsView::with_rows(vec![panel_row("remote", SourceKind::Nexo)], 0, true));
    let (tx, rx) = std::sync::mpsc::sync_channel(1);
    a.open_remote_receiver(RUN, rx); // deliberately collide with a local run identity
    *a.back.last_mut().unwrap() = crate::app::types::Back::Sub(Some(Modal::Agents(panel)));
    let (observer, ends) = channels();
    ends.events.send(AgentEvent::SessionChanged { session_id: RUN.into(), title: String::new() }).unwrap();
    ends.events.send(AgentEvent::TextDelta { text: "first".into() }).unwrap();
    let first = observer.observation.snapshot();
    tx.send(Ok(RemoteUpdate::Initial(first.clone()))).unwrap();
    a.sub_tick();
    assert_eq!(texts(&a, "first"), 1);
    item(&mut a, RUN, reply("local event"));
    assert_eq!(texts(&a, "local event"), 0);
    assert!(drain(&mut commands).is_empty());
    ends.events.send(AgentEvent::TextDelta { text: " second".into() }).unwrap();
    let second = observer.observation.snapshot_since(&first).unwrap();
    tx.send(Ok(RemoteUpdate::Delta(second.clone()))).unwrap();
    a.sub_tick();
    assert_eq!(texts(&a, "first second"), 1);
    tx.send(Err("offline".into())).unwrap();
    a.sub_tick();
    assert!(format!("{:?}", a.blocks).contains("offline"));
    let empty = observer.observation.snapshot_since(&second).unwrap();
    tx.send(Ok(RemoteUpdate::Delta(empty))).unwrap();
    a.sub_tick();
    assert!(!format!("{:?}", a.blocks).contains("offline"));
    assert!(drain(&mut commands).is_empty());
    a.input.clear();
    a.esc_sub();
    assert_eq!(a.input.full_text(), "main draft");
    assert!(matches!(a.modal, Some(Modal::Agents(_))));
}

#[test]
fn remote_delivery_receipts_guard_uncertainty_and_preserve_edits() {
    use crate::app::sub::{RemoteDelivery, RemoteReceipt};
    let (mut a, _) = with_run();
    let (_snap_tx, snap_rx) = std::sync::mpsc::sync_channel(1);
    a.open_remote_receiver("session", snap_rx);
    for receipt in [RemoteReceipt::Rejected("stale".into()), RemoteReceipt::BeforeSend("offline".into())] {
        a.input.clear();
        a.input.set_text("independent edit");
        let (tx, rx) = std::sync::mpsc::sync_channel(1);
        a.sub_view.as_mut().unwrap().remote.as_mut().unwrap().delivery =
            RemoteDelivery::Sending { text: "message".into(), request_id: "request".into(), rx };
        tx.send(receipt).unwrap();
        a.sub_tick();
        assert_eq!(a.input.full_text(), "independent edit\n\nmessage");
    }
    a.input.clear();
    a.input.set_text("independent edit");
    let (tx, rx) = std::sync::mpsc::sync_channel(1);
    a.sub_view.as_mut().unwrap().remote.as_mut().unwrap().delivery =
        RemoteDelivery::Sending { text: "message".into(), request_id: "request".into(), rx };
    tx.send(RemoteReceipt::Unknown).unwrap();
    a.sub_tick();
    a.submit_sub();
    assert!(matches!(a.sub_view.as_ref().unwrap().remote.as_ref().unwrap().delivery, RemoteDelivery::Unknown { .. }));
    a.esc_sub();
    assert_eq!(a.input.full_text(), "");
    a.esc_sub();
    assert!(!a.in_sub());
    assert!(a.input.history().iter().any(|s| s == "message"));
    assert!(a.input.history().iter().any(|s| s == "independent edit"));
}

#[test]
fn remote_identity_change_stays_invalid_after_disconnect() {
    use crate::app::sub::RemoteUpdate;
    let (mut a, _) = with_run();
    let (tx, rx) = std::sync::mpsc::sync_channel(1);
    a.open_remote_receiver("session", rx);
    let (observer, ends) = nexo_core::agent::channels();
    ends.events.send(AgentEvent::SessionChanged { session_id: "session".into(), title: String::new() }).unwrap();
    let original = observer.observation.snapshot();
    tx.send(Ok(RemoteUpdate::Initial(original.clone()))).unwrap();
    a.sub_tick();
    tx.send(Err("offline".into())).unwrap();
    a.sub_tick();
    let mut changed = original.clone();
    changed.generation += 1;
    tx.send(Ok(RemoteUpdate::Resync(changed))).unwrap();
    a.sub_tick();
    assert!(format!("{:?}", a.blocks).contains("identity changed"));
    tx.send(Ok(RemoteUpdate::Resync(original))).unwrap();
    a.sub_tick();
    a.input.set_text("draft");
    a.submit_sub();
    assert_eq!(a.input.full_text(), "draft");
}

#[test]
fn a_message_on_its_way_finishes_after_its_view_closes() {
    use crate::app::sub::{RemoteDelivery, RemoteReceipt};
    let (mut a, _) = with_run();
    let (_tx, rx) = std::sync::mpsc::sync_channel(1);
    a.open_remote_receiver("session", rx);
    let (tx, rx) = std::sync::mpsc::sync_channel(1);
    a.sub_view.as_mut().unwrap().remote.as_mut().unwrap().delivery =
        RemoteDelivery::Sending { text: "message".into(), request_id: "request".into(), rx };
    a.handle_agent(AgentEvent::HistoryCleared);
    assert!(!a.in_sub());
    tx.send(RemoteReceipt::Accepted).unwrap();
    a.sub_tick();
    assert!(a.input.history().iter().any(|s| s == "message"));
}

#[test]
fn this_sessions_panel_row_goes_back_to_its_chat_from_a_run() {
    use nexo_supervise::SourceKind;
    let (mut a, mut rx) = with_run();
    a.session_id = Some("session".into());
    a.input.set_text("main draft");
    let rows = vec![panel_row("session.3", SourceKind::Nexo)];
    a.modal = Some(Modal::Agents(Box::new(crate::agents_view::AgentsView::with_rows(rows, 0, true))));
    drain(&mut rx);
    press(&mut a, KeyCode::Enter);
    assert!(a.in_sub());
    // the panel again, from inside the run: Enter on this session is the way home, not a read-only window
    let this = vec![panel_row("session", SourceKind::Nexo)];
    a.modal = Some(Modal::Agents(Box::new(crate::agents_view::AgentsView::with_rows(this, 0, true))));
    press(&mut a, KeyCode::Enter);
    assert!(!a.in_sub() && a.sub_view.is_none());
    assert!(a.modal.is_none(), "the chat is on show, no window over it");
    assert_eq!(a.input.text(), "main draft");
    // and from the chat itself it just closes the panel
    let this = vec![panel_row("session", SourceKind::Nexo)];
    a.modal = Some(Modal::Agents(Box::new(crate::agents_view::AgentsView::with_rows(this, 0, true))));
    press(&mut a, KeyCode::Enter);
    assert!(a.modal.is_none() && !a.in_sub());
}

#[test]
fn the_runs_rule_says_how_to_go_back_when_it_has_room() {
    let (mut a, _rx) = with_run();
    a.handle_agent(AgentEvent::SubState { info: info(RUN, "survey the parser", SubState::Background) });
    a.open_sub(RUN);
    answer(&mut a, RUN, vec![reply("x")], 0);
    let rule = |a: &mut App, w: u16| {
        let rows = frame(a, w, 8);
        rows.iter().find(|r| r.contains("sub ·")).cloned().unwrap_or_else(|| panic!("{}", rows.join("\n")))
    };
    let wide = rule(&mut a, 80);
    assert!(wide.trim_end().ends_with("esc back ─"), "{wide}");
    assert_eq!(wide.trim_end().chars().count(), 80, "{wide}");
    let narrow = rule(&mut a, 30);
    assert!(!narrow.contains("esc back") && narrow.starts_with("─ sub · "), "{narrow}");
}

#[test]
fn a_task_launch_has_one_face_and_badge_and_keeps_its_report() {
    let (mut a, _rx) = bare();
    a.push(Block::Tool {
        id: "launch".into(),
        name: "task".into(),
        summary: "task [explore]: survey the parser".into(),
        args: serde_json::Value::Null,
        status: crate::render::blocks::ToolStatus::Running,
        progress: vec![],
        output: None,
        started: None,
        elapsed_ms: None,
        folded: true,
    });
    let mut run = info("launch#7", "survey the parser", SubState::Attached);
    run.provider = Some("provider".into());
    run.model = Some("model".into());
    run.reasoning_effort = Some("high".into());
    a.handle_agent(AgentEvent::SubState { info: run.clone() });
    assert!(!a.hidden(0));
    assert!(a.hidden(1));
    let lines = a.lines(0, 120).to_vec();
    let text = lines.iter().map(crate::render::markdown::text_of).collect::<Vec<_>>().join("\n");
    assert!(
        text.contains("[o_o]") && text.contains("explore") && text.contains("provider/model") && text.contains("high"),
        "{text}"
    );
    assert!(!text.contains("agent [explore]"), "{text}");
    assert!(lines[0].spans.iter().any(|s| s.content == " explore " && s.style.bg == Some(a.theme.accent)));
    run.reasoning_effort = Some("max".into());
    a.handle_agent(AgentEvent::SubState { info: run.clone() });
    assert!(a.lines(0, 120).iter().map(crate::render::markdown::text_of).collect::<String>().contains("max"));
    run.state = SubState::Ok;
    a.handle_agent(AgentEvent::SubState { info: run });
    if let Block::Tool { status, output, folded, .. } = &mut a.blocks[0] {
        *status = crate::render::blocks::ToolStatus::Done;
        *output = Some(nexo_core::tool::ToolOutput::ok("unique report"));
        *folded = false;
    }
    a.invalidate(0);
    assert!(a.hidden(1));
    assert!(a.lines(0, 120).iter().map(crate::render::markdown::text_of).collect::<String>().contains("unique report"));
    // Same title is not a relationship; workflow and unrelated task runs keep their own card.
    let mut other = info("unrelated#8", "survey the parser", SubState::Background);
    other.provider = Some("provider".into());
    other.model = Some("model".into());
    a.handle_agent(AgentEvent::SubState { info: other });
    assert!(!a.hidden(2));
}

#[test]
fn indexed_task_rows_follow_group_insertion_view_switch_and_clear() {
    let (mut a, _rx) = bare();
    a.opts.group_tools = true;
    for id in ["launch", "sibling"] {
        a.push(Block::Tool {
            id: id.into(),
            name: "task".into(),
            summary: String::new(),
            args: serde_json::Value::Null,
            status: crate::render::blocks::ToolStatus::Done,
            progress: vec![],
            output: None,
            started: None,
            elapsed_ms: None,
            folded: true,
        });
    }
    let id = "launch#7";
    let mut run = info(id, "worker", SubState::Background);
    run.provider = Some("mock".into());
    run.model = Some("model".into());
    a.handle_agent(AgentEvent::SubState { info: run.clone() });
    assert_eq!(a.task_card_for_run(id), Some(1));
    assert!(!a.hidden(1) && a.hidden(2) && a.hidden(3));
    a.open_sub(id);
    answer(&mut a, id, vec![person("hello")], 0);
    assert_eq!(a.task_card_for_run(id), None);
    a.close_sub();
    assert_eq!(a.task_card_for_run(id), Some(1));
    run.state = SubState::Ok;
    a.handle_agent(AgentEvent::SubState { info: run });
    assert!(a.hidden(1) && !a.hidden(3));
    a.clear_transcript();
    assert_eq!(a.task_card_for_run(id), None);
}

#[test]
fn an_agent_row_can_arrive_before_its_card_and_the_group_that_moves_it() {
    let (mut a, _rx) = bare();
    a.opts.group_tools = true;
    let mut run = info("launch#7", "worker", SubState::Background);
    run.provider = Some("mock".into());
    run.model = Some("model".into());
    a.handle_agent(AgentEvent::SubState { info: run.clone() });
    assert!(!a.hidden(0));
    let mut launch = running("launch");
    if let Block::Tool { name, .. } = &mut launch {
        *name = "task".into();
    }
    a.push(launch);
    assert!(a.hidden(0));
    a.push(running("sibling"));
    assert!(a.hidden(0) && !a.hidden(2));
    run.state = SubState::Ok;
    a.handle_agent(AgentEvent::SubState { info: run });
    assert!(!a.hidden(0) && a.hidden(2));
}

#[test]
fn live_agent_tick_keeps_height_but_repaints_face_on_run_and_task_card() {
    for width in [20, 120] {
        let (mut a, _rx) = bare();
        a.opts.animations = true;
        a.push(Block::Tool {
            id: "launch".into(),
            name: "task".into(),
            summary: String::new(),
            args: serde_json::Value::Null,
            status: crate::render::blocks::ToolStatus::Done,
            progress: vec![],
            output: None,
            started: None,
            elapsed_ms: None,
            folded: true,
        });
        let mut run = info("launch#7", "a long enough task title to wrap", SubState::Background);
        run.provider = Some("mock".into());
        run.model = Some("a-long-model-name".into());
        a.handle_agent(AgentEvent::SubState { info: run });
        let card = a.task_card_for_run("launch#7").unwrap();
        let agent = a.blocks.iter().position(|b| matches!(b, Block::Agent(r) if r.id == "launch#7")).unwrap();
        a.spinner = 0;
        let before: Vec<_> = [card, agent].into_iter().map(|i| a.lines(i, width).to_vec()).collect();
        a.spinner = 21;
        a.tick_frame(true);
        for (i, old) in [card, agent].into_iter().zip(before) {
            let (_, height, lines, _) = a.cache[i].as_ref().unwrap();
            assert_eq!(*height, old.len());
            assert!(lines.is_none(), "live paint must be invalidated");
            let new = a.lines(i, width);
            assert_eq!(new.len(), old.len());
            assert_ne!(new, old, "the blinking face must be repainted");
        }
    }
}

#[test]
fn handoff_and_output_frames() {
    let (mut a, _rx) = bare();
    a.opts.animations = true;
    let start = Instant::now();
    a.fx.clock = Some(start);
    let mut launch = running("launch");
    if let Block::Tool { name, .. } = &mut launch {
        *name = "task".into();
    }
    a.push(launch);
    let mut run = info("launch#7", "survey parser", SubState::Attached);
    run.provider = Some("mock".into());
    run.model = Some("model".into());
    run.started_ms = nexo_core::mailbox::now_ms() as u64;
    a.handle_agent(AgentEvent::SubState { info: run.clone() });
    for (phase, offset, duration, key) in [
        ("spawn", 0, FADE_MS, "explore"),
        ("report", 500, crate::motion::RAIL_MS, "explore"),
        ("output", 1000, crate::fx_stream::INK_MS, "result123"),
    ] {
        a.fx.clock = Some(start + Duration::from_millis(offset));
        if phase == "report" {
            run.state = SubState::Ok;
            run.ended_ms = Some(run.started_ms + 500);
            a.handle_agent(AgentEvent::SubState { info: run.clone() });
        } else if phase == "output" {
            a.push(running("check"));
            a.tick_frame(false);
            a.handle_agent(AgentEvent::ToolDone {
                id: "check".into(),
                output: ToolOutput::ok("result123\nmore"),
                elapsed_ms: 20,
            });
            if let Some(Block::Tool { folded, .. }) = a.blocks.last_mut() {
                *folded = false;
            }
        }
        let mut last = None;
        for ms in [0, duration / 2, duration] {
            a.fx.clock = Some(start + Duration::from_millis(offset + ms));
            a.tick_frame(false);
            let buf = buf_of(&mut a, 96, 24);
            let rows = crate::ui::rows_of(&buf);
            let y = rows.iter().position(|r| r.contains(key)).unwrap_or_else(|| panic!("{rows:?}"));
            let row = &rows[y];
            let paint: Vec<_> = (0..60).map(|x| buf[(x, y as u16)].fg).collect();
            let changes: Vec<_> = paint.iter().enumerate().filter(|(i, c)| *i == 0 || paint[*i - 1] != **c).collect();
            println!("{phase} {ms}ms {} {changes:?}", row.trim_end());
            assert_ne!(last.as_ref(), Some(&paint));
            last = Some(paint);
        }
    }
}
