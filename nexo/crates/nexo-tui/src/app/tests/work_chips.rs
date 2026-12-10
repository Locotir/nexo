//! The jobs that run beside the agent show as chips on the work line.

use super::*;
use nexo_core::jobs::{JobInfo, JobKind, JobStatus};
use std::time::Duration;

fn job(id: u32, kind: JobKind, label: &str) -> JobInfo {
    JobInfo { id, kind, label: label.into(), status: JobStatus::Running, elapsed_ms: 65_000, lines: 0, held: false }
}

fn screen(a: &mut App, w: u16) -> Vec<String> {
    let mut t = ratatui::Terminal::new(ratatui::backend::TestBackend::new(w, 24)).unwrap();
    crate::draw_frame(&mut t, a).unwrap();
    let b = t.backend().buffer();
    (0..b.area.height).map(|y| (0..b.area.width).map(|x| b[(x, y)].symbol().to_string()).collect::<String>()).collect()
}

/// The work line: the rule row that holds the chips, or the one with the interrupt hint.
fn work_line(rows: &[String]) -> String {
    rows.iter()
        .find(|r| {
            r.contains("──")
                && (r.contains('$')
                    || r.contains('◐')
                    || r.contains('◓')
                    || r.contains("idle")
                    || r.contains('●')
                    || r.contains('✗')
                    || r.contains("esc"))
        })
        .cloned()
        .unwrap_or_default()
}

fn with_jobs(n: usize, busy: bool) -> App {
    let (mut a, _rx) = bare();
    a.busy = busy;
    if busy {
        a.turn_started = Some(a.now());
    }
    a.jobs = (1..=n as u32)
        .map(|i| {
            if i % 2 == 0 {
                job(i, JobKind::Shell, &format!("cd x && cargo build -p crate{i}"))
            } else {
                job(i, JobKind::Agent, &format!("review the parser number {i} thoroughly"))
            }
        })
        .collect();
    a
}

#[test]
fn chips_fit_every_width_and_collapse_to_a_count() {
    for w in [40u16, 80, 160] {
        for n in [0usize, 1, 3, 8] {
            for busy in [false, true] {
                let mut a = with_jobs(n, busy);
                let rows = screen(&mut a, w);
                for r in &rows {
                    assert!(r.chars().count() <= w as usize);
                }
                let all = rows.join("\n");
                if n == 0 {
                    assert!(!all.contains("idle ·"), "w{w}");
                    assert!(!a.fx.chips_shown);
                } else if a.fx.chips_shown && !busy {
                    assert!(all.contains("idle ·"), "w{w} n{n}\n{all}");
                }
                if n >= 3 && busy && std::env::var("NEXO_SHOW").is_ok() {
                    println!("{w} n{n}: {}", work_line(&rows));
                }
                if w == 160 && n == 3 {
                    assert!(a.fx.chips_shown);
                    if std::env::var("NEXO_SHOW").is_ok() {
                        println!("{w} busy={busy}: {}", work_line(&rows));
                    }
                }
            }
        }
    }
}

#[test]
fn a_narrow_bar_is_one_row_of_counts_and_a_wide_bar_keeps_names() {
    let mut narrow = with_jobs(8, false);
    let rows = screen(&mut narrow, 40);
    for r in &rows {
        assert!(r.chars().count() <= 40, "{r}");
    }
    assert!(narrow.fx.chips_shown, "the row stays the click that opens /jobs");
    let line = work_line(&rows);
    assert!(line.contains("working") && line.contains("/jobs"), "{line}");
    assert!(!line.contains("review") && !line.contains("cargo"), "{line}");

    let mut wide = with_jobs(2, false);
    let rows = screen(&mut wide, 160);
    assert!(wide.fx.chips_shown);
    let line = work_line(&rows);
    assert!(line.contains("cargo build") && line.contains("review"), "{line}");
    assert!(!line.contains("working"), "{line}");
}

#[test]
fn names_are_capped_and_no_interrupt_hint_is_shown() {
    let (mut a, _rx) = bare();
    a.busy = true;
    a.turn_started = Some(a.now());
    a.jobs = vec![job(1, JobKind::Agent, "an extremely long description of what the sub-agent does all day")];
    let rows = screen(&mut a, 120);
    let all = rows.join("\n");
    // cut after a whole word, the time before the name
    assert!(all.contains(" 1m an extremely…"), "{all}");
    assert!(!all.contains("an extremely l"));
    assert!(!all.contains("Esc interrupt"), "the interrupt hint is never shown\n{all}");
    if std::env::var("NEXO_SHOW").is_ok() {
        println!("120: {}", work_line(&rows));
    }
}

#[test]
fn an_ended_job_flashes_then_goes() {
    let (mut a, _rx) = bare();
    a.jobs = vec![];
    a.fx.job_flash.push(("cargo build".into(), true, a.now()));
    a.fx.job_flash.push(("cargo test".into(), false, a.now()));
    let all = screen(&mut a, 120).join("\n");
    assert!(all.contains("✓ cargo build") && all.contains("✗ cargo test"), "{all}");
    assert!(crate::ui::jobs_chips_live(&a));
    a.fx.job_flash = vec![("cargo build".into(), true, a.now() - Duration::from_millis(3000))];
    let all = screen(&mut a, 120).join("\n");
    assert!(!all.contains("cargo build"), "{all}");
    assert!(!crate::ui::jobs_chips_live(&a));
}

#[test]
fn the_bar_does_not_count_again_what_the_chips_show() {
    let mut a = with_jobs(3, true);
    let all = screen(&mut a, 160).join("\n");
    assert!(a.fx.chips_shown);
    assert!(!all.contains("jobs") && !all.contains("3 subs") && !all.contains("2 subs"), "{all}");
}

#[test]
fn a_chip_names_a_shell_job_by_its_program() {
    assert_eq!(crate::ui::job_name(&job(1, JobKind::Shell, "cd /a && cargo build -p x")), "cargo build");
    assert_eq!(crate::ui::job_name(&job(1, JobKind::Shell, "ls -la")), "ls");
}
