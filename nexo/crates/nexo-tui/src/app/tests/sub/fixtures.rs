use super::*;

pub(super) const RUN: &str = "call_1#3";

pub(super) fn info(id: &str, title: &str, state: SubState) -> SubInfo {
    SubInfo {
        id: id.into(),
        profile: "explore".into(),
        provider: None,
        model: None,
        reasoning_effort: None,
        title: title.into(),
        state,
        started_ms: 1,
        ended_ms: (!state.running()).then_some(2),
        tokens_in: 0,
        tokens_out: 0,
        cost_usd: 0.0,
    }
}

pub(super) fn job(id: u32, kind: JobKind) -> JobInfo {
    JobInfo { id, kind, label: "work".into(), status: JobStatus::Running, elapsed_ms: 0, lines: 0, held: false }
}

pub(super) fn item(a: &mut App, id: &str, it: SubItem) {
    a.handle_agent(AgentEvent::Sub { id: id.into(), item: it });
}

pub(super) fn person(text: &str) -> SubItem {
    SubItem::Person { text: text.into() }
}

pub(super) fn reply(text: &str) -> SubItem {
    SubItem::Text { text: text.into() }
}

pub(super) fn answer(a: &mut App, id: &str, items: Vec<SubItem>, dropped: usize) {
    let request = a.sub_view.as_ref().and_then(|v| v.asking).unwrap_or(0);
    a.handle_agent(AgentEvent::SubTranscript {
        id: id.into(),
        request,
        transcript: Some(SubTranscript { items, dropped, partial: String::new() }),
    });
}

/// An app with one running sub-agent run (job 3) and one shell job (job 4), the draft empty.
pub(super) fn with_run() -> (App, mpsc::UnboundedReceiver<AgentCommand>) {
    let (mut a, rx) = bare();
    a.handle_agent(AgentEvent::SubState { info: info(RUN, "survey the parser", SubState::Background) });
    a.handle_agent(AgentEvent::Jobs { jobs: vec![job(3, JobKind::Agent), job(4, JobKind::Shell)] });
    (a, rx)
}

/// The view open and answered with `items`.
pub(super) fn opened(items: Vec<SubItem>) -> (App, mpsc::UnboundedReceiver<AgentCommand>) {
    let (mut a, mut rx) = with_run();
    // the run did this while the view was shut
    for it in items.clone() {
        item(&mut a, RUN, it);
    }
    a.open_sub(RUN);
    let asked = drain(&mut rx);
    assert!(matches!(asked.as_slice(), [AgentCommand::SubTranscript { id, .. }] if id == RUN), "{asked:?}");
    answer(&mut a, RUN, items, 0);
    (a, rx)
}

pub(super) fn flush_refresh(a: &mut App) {
    if let Some(v) = a.sub_view.as_mut() {
        v.last_ask = None;
    }
    a.sub_tick();
}

pub(super) fn texts(a: &App, wanted: &str) -> usize {
    a.blocks
        .iter()
        .filter(|b| match b {
            Block::User { text, .. } | Block::Assistant { text, .. } => text == wanted,
            // the main agent's task is a notice: its head, then the task as it was given
            Block::Notice { text, .. } => text.strip_prefix(&format!("{TASK_HEAD}\n")).is_some_and(|t| t == wanted),
            _ => false,
        })
        .count()
}

pub(super) fn on_screen(rows: &[String], what: &str) -> bool {
    rows.iter().any(|r| r.contains(what))
}

pub(super) fn send_text(a: &mut App, t: &str) {
    a.input.set_text(t);
    a.submit();
}

pub(super) fn pending_text(a: &mut App, w: u16) -> Vec<String> {
    frame(a, w, 30)
}

pub(super) fn panel_row(key: &str, source: nexo_supervise::SourceKind) -> nexo_supervise::AgentRow {
    use nexo_supervise::{AgentRow, State};
    AgentRow {
        key: key.into(),
        name: "same title".into(),
        source,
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
