//! `/work`: the commands it sends and the chip a resumable run brings.

use super::*;
use crate::app::work_state::WorkRun;
use std::time::Instant;

fn run(slug: &str) -> WorkRun {
    WorkRun { slug: slug.into(), title: format!("title {slug}"), done: 2, total: 5, seq: 1 }
}

#[test]
fn work_with_an_objective_starts_a_run() {
    let (mut a, mut rx) = app();
    a.run_command(Command::Work(Some("ship the parser".into())));
    match rx.try_recv() {
        Ok(AgentCommand::WorkStart { objective }) => assert_eq!(objective, "ship the parser"),
        other => panic!("{other:?}"),
    }
}

#[test]
fn control_words_use_the_slug_given_or_the_only_run() {
    let (mut a, mut rx) = app();
    a.run_command(Command::Work(Some("pause".into())));
    assert!(rx.try_recv().is_err(), "no run known: a notice, nothing sent");
    a.run_command(Command::Work(Some("stop other".into())));
    assert!(
        matches!(rx.try_recv(), Ok(AgentCommand::WorkControl { slug, action }) if slug == "other" && action == "stop")
    );
    a.note_work_run(run("one"));
    a.run_command(Command::Work(Some("resume".into())));
    assert!(
        matches!(rx.try_recv(), Ok(AgentCommand::WorkControl { slug, action }) if slug == "one" && action == "resume")
    );
    a.note_work_run(run("two"));
    a.run_command(Command::Work(Some("pause".into())));
    assert!(rx.try_recv().is_err(), "two runs: asks which");
}

#[test]
fn a_resumable_event_shows_the_chip() {
    let (mut a, _rx) = app();
    a.handle_agent(AgentEvent::WorkResumable { slug: "p".into(), title: "Parser".into(), done: 2, total: 5 });
    assert_eq!(a.work_runs.len(), 1);
    let mut t = ratatui::Terminal::new(ratatui::backend::TestBackend::new(100, 24)).unwrap();
    let start = Instant::now();
    crate::draw_frame(&mut t, &mut a).unwrap();
    eprintln!("WORK chip draw: {} us", start.elapsed().as_micros());
    let b = t.backend().buffer();
    let text: String = (0..b.area.height)
        .map(|y| (0..b.area.width).map(|x| b[(x, y)].symbol().to_string()).collect::<String>())
        .collect::<Vec<_>>()
        .join("\n");
    assert!(text.contains("work Parser 2/5"), "{text}");
    // a narrow line cuts the chip instead of overflowing
    let mut t = ratatui::Terminal::new(ratatui::backend::TestBackend::new(30, 24)).unwrap();
    crate::draw_frame(&mut t, &mut a).unwrap();
}
