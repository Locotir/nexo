use super::*;
use nexo_core::jobs::{JobInfo, JobKind, JobStatus, JobTail};

#[test]
fn tails_before_monitor_ids_survive_later_job_snapshots() {
    let (mut a, _) = bare();
    a.handle_agent(AgentEvent::JobTails {
        tails: vec![JobTail { id: 4, text: "retained".into(), ended_ago_ms: None }],
    });
    a.handle_agent(AgentEvent::Jobs {
        jobs: vec![JobInfo {
            id: 4,
            kind: JobKind::Shell,
            label: "work".into(),
            status: JobStatus::Running,
            elapsed_ms: 0,
            lines: 1,
            held: false,
        }],
    });
    a.handle_agent(AgentEvent::Monitors { ids: vec![4], states: vec![] });
    assert_eq!(a.monitors.len(), 1);
    let view = crate::jobs_view::JobsView::monitors(a.monitors.clone(), a.monitor_tails.clone());
    let text = view.lines(100, &crate::theme::Theme::dark()).0.iter().map(|l| l.to_string()).collect::<String>();
    assert!(text.contains("retained"), "{text}");
}

#[test]
fn monitor_state_updates_open_list_and_detail_independently_of_job() {
    use nexo_core::agent::MonitorStatus::*;
    let (mut a, _) = bare();
    a.handle_agent(AgentEvent::Jobs {
        jobs: vec![JobInfo {
            id: 4,
            kind: JobKind::Shell,
            label: "work".into(),
            status: JobStatus::Running,
            elapsed_ms: 0,
            lines: 0,
            held: false,
        }],
    });
    a.handle_agent(AgentEvent::Monitors { ids: vec![4], states: vec![(4, Listening)] });
    let mut view = crate::jobs_view::JobsView::monitors(a.monitors.clone(), vec![]);
    view.set_monitor_states(a.monitor_states.clone());
    a.modal = Some(crate::modal::Modal::Jobs(Box::new(view)));
    for state in [Listening, Paused, Closing] {
        a.handle_agent(AgentEvent::Monitors { ids: vec![4], states: vec![(4, state)] });
        let Some(crate::modal::Modal::Jobs(view)) = &mut a.modal else { panic!("monitor view") };
        let word = match state {
            Listening => "listening",
            Paused => "paused",
            Closing => "closing",
        };
        let text = view.lines(100, &crate::theme::Theme::dark()).0.iter().map(|l| l.to_string()).collect::<String>();
        assert!(text.contains(word), "{text}");
        view.detail = true;
        let text = view.lines(100, &crate::theme::Theme::dark()).0.iter().map(|l| l.to_string()).collect::<String>();
        assert!(text.contains(&format!("monitor: {word}")) && text.contains("job: running"), "{text}");
        view.detail = false;
    }
}

/// The window keeps the height it opened with: what comes later takes its place inside.
#[test]
fn the_jobs_window_keeps_its_newest_output_and_its_chosen_job_in_sight_as_both_grow() {
    use crate::modal::Modal;
    let job = |id| JobInfo {
        id,
        kind: JobKind::Shell,
        label: format!("work-{id}x"),
        status: JobStatus::Running,
        elapsed_ms: 0,
        lines: 1,
        held: false,
    };
    let tail = |n: usize| {
        let text = (1..=n).map(|i| format!("row-{i}.\n")).collect();
        vec![JobTail { id: 1, ended_ago_ms: None, text }]
    };
    let (mut a, _rx) = bare();
    a.opts.animations = false;
    let mut view = crate::jobs_view::JobsView::new(vec![job(1)]);
    view.set_tails(tail(2));
    a.modal = Some(Modal::Jobs(Box::new(view)));
    let mut t = ratatui::Terminal::new(ratatui::backend::TestBackend::new(100, 50)).unwrap();
    let mut shown = |a: &mut App| {
        crate::draw_frame(&mut t, a).unwrap();
        crate::ui::rows_of(t.backend().buffer()).join("\n")
    };
    assert!(shown(&mut a).contains("row-2."));
    let Some(Modal::Jobs(v)) = &mut a.modal else { panic!("jobs window") };
    v.set_tails(tail(40));
    let s = shown(&mut a);
    assert!(s.contains("row-40."), "{s}");
    let Some(Modal::Jobs(v)) = &mut a.modal else { panic!("jobs window") };
    v.set_jobs((1..=40).map(job).collect());
    v.key(KeyEvent::from(KeyCode::End));
    let chosen = format!("work-{}x", v.current().unwrap().id);
    let s = shown(&mut a);
    assert!(s.contains(&chosen), "{chosen}: {s}");
}

/// A window opened over one short, ended job has room for the output of the next one.
#[test]
fn the_jobs_window_opens_with_room_for_a_job_that_starts_later() {
    use crate::modal::Modal;
    let job = |id, status| JobInfo {
        id,
        kind: JobKind::Shell,
        label: format!("work-{id}x"),
        status,
        elapsed_ms: 0,
        lines: 1,
        held: false,
    };
    let ended = || job(1, JobStatus::Done { ok: true, how: "exit 0".into() });
    let old = || JobTail { id: 1, ended_ago_ms: Some(1000), text: "old-1.\n".into() };
    let (mut a, _rx) = bare();
    a.opts.animations = false;
    let mut view = crate::jobs_view::JobsView::new(vec![ended()]);
    view.set_tails(vec![old()]);
    a.modal = Some(Modal::Jobs(Box::new(view)));
    let mut t = ratatui::Terminal::new(ratatui::backend::TestBackend::new(100, 50)).unwrap();
    let mut shown = |a: &mut App| {
        crate::draw_frame(&mut t, a).unwrap();
        crate::ui::rows_of(t.backend().buffer()).join("\n")
    };
    assert!(shown(&mut a).contains("old-1."));
    let Some(Modal::Jobs(v)) = &mut a.modal else { panic!("jobs window") };
    v.set_jobs(vec![ended(), job(2, JobStatus::Running)]);
    v.set_tails(vec![old(), JobTail { id: 2, ended_ago_ms: None, text: "row-1.\nrow-2.\nrow-3.\n".into() }]);
    v.selected = 0;
    if v.current().unwrap().id != 2 {
        v.selected = 1;
    }
    let s = shown(&mut a);
    for row in ["work-1x", "work-2x", "row-1.", "row-2.", "row-3."] {
        assert!(s.contains(row), "{row}: {s}");
    }
}
