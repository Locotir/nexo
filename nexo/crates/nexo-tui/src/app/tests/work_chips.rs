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

#[test]
fn quiet_ends_distinguish_silent_success_output_report_and_failure() {
    for (kind, ok, ms, n, expected) in [
        (JobKind::Shell, true, 999, 0, ""),
        (JobKind::Shell, true, 1000, 0, "done"),
        (JobKind::Shell, true, 100, 1, "done"),
        (JobKind::Shell, false, 1, 0, "failed"),
        (JobKind::Agent, true, 1, 0, "report"),
    ] {
        let (mut a, _rx) = bare();
        a.opts.detail = nexo_core::config::Detail::Quiet;
        let mut j = job(2, kind, "python3 /project/tools/quality/check.py");
        a.on_jobs(vec![j.clone()]);
        let how = if kind == JobKind::Agent {
            "reported"
        } else if ok {
            "exit 0"
        } else {
            "exit 1"
        };
        j.status = JobStatus::Done { ok, how: how.into() };
        j.lines = n;
        j.elapsed_ms = ms;
        a.on_jobs(vec![j.clone()]);
        assert_eq!(a.jobs, [j]);
        assert!(a.fx.job_flash.is_empty());
        if expected.is_empty() {
            assert!(a.toasts.is_empty());
        } else {
            assert_eq!(a.toasts.len(), 1);
            let line = &a.toasts.iter().next().unwrap().text;
            assert!(line.contains(expected), "{line}");
            if kind == JobKind::Shell {
                assert!(line.ends_with("check.py"), "{line}");
            }
        }
    }
}

#[test]
fn a_quiet_receipt_names_the_right_launch_and_keeps_the_command_on_open() {
    let (mut a, _rx) = bare();
    a.opts.detail = nexo_core::config::Detail::Quiet;
    let cmd = format!("python3 /project/tools/quality/check.py {}", "--all ".repeat(12));
    let mut j = job(7, JobKind::Shell, cmd.trim_end());
    let launch = |a: &mut App, id: &str, description: &str| {
        a.handle_agent(AgentEvent::ToolCall {
            name: "bash".into(),
            id: id.into(),
            summary: cmd.clone(),
            args: serde_json::json!({"background":true, "command":cmd, "description":description}),
        });
        let output = nexo_core::tool::ToolOutput::ok(format!("Started background job 7: `{cmd}`."));
        a.handle_agent(AgentEvent::ToolDone { id: id.into(), output, elapsed_ms: 2 });
    };
    launch(&mut a, "first", "Check translations\nignored");
    a.on_jobs(vec![j.clone()]);
    assert_eq!(a.job_title(&j), "Check translations");
    assert_eq!(a.job_title(&job(7, JobKind::Shell, "make test")), "make test");
    j.status = JobStatus::Done { ok: false, how: "exit 2".into() };
    a.on_jobs(vec![j.clone()]);
    assert!(a.toasts.texts().contains(&"job 7 failed · Check translations"));
    let text = nexo_core::jobs::ended_note(&[j]);
    let receipt = a.blocks.len();
    a.handle_agent(AgentEvent::History { index: 3, message: nexo_core::message::Message::user(&text) });
    // Reusing the number must not rewrite the old row on resize.
    launch(&mut a, "second", "Other check");
    let lines = a.lines(receipt, 40);
    assert_eq!(lines.len(), 1);
    let line = crate::render::markdown::text_of(&lines[0]);
    assert!(line.contains("#7 exit 2") && line.contains("Check translations"), "{line}");
    assert_eq!(a.blocks[receipt].copy_text().as_deref(), Some(text.as_str()));
    a.toggle_block(receipt);
    assert!(a.lines(receipt, 80).iter().any(|l| crate::render::markdown::text_of(l).contains("check.py")));
}

#[test]
fn a_visible_job_row_takes_over_only_its_own_toast_in_either_event_order() {
    for first in [true, false] {
        let (mut a, _rx) = bare();
        a.opts.detail = nexo_core::config::Detail::Quiet;
        a.opts.animations = false;
        let mut j = job(8, JobKind::Agent, "Review the parser");
        let mut k = job(18, JobKind::Shell, "make test");
        a.on_jobs(vec![j.clone(), k.clone()]);
        j.status = JobStatus::Done { ok: true, how: "reported".into() };
        k.status = JobStatus::Done { ok: false, how: "exit 2".into() };
        let note = nexo_core::message::Message::user(nexo_core::jobs::ended_note(std::slice::from_ref(&j)));
        if first {
            a.history(0, note.clone());
        }
        a.on_jobs(vec![j, k]);
        if !first {
            a.history(0, note);
        }
        assert_eq!(a.toasts.len(), 2);
        let rows = screen(&mut a, 120).join("\n");
        assert_eq!(rows.matches("Review the parser").count(), 1, "{rows}");
        assert!(rows.contains("#8 report") && rows.contains("job 18 failed"), "{rows}");
        assert_eq!(a.toasts.len(), 1);
    }
}

#[test]
fn a_saved_receipt_never_cancels_a_live_failure_with_the_same_number() {
    let (mut a, _rx) = bare();
    a.opts.detail = nexo_core::config::Detail::Quiet;
    a.opts.animations = false;
    let mut j = job(7, JobKind::Shell, "make test");
    j.status = JobStatus::Done { ok: true, how: "exit 0".into() };
    a.replay_remaining = 1;
    let note = nexo_core::jobs::ended_note(std::slice::from_ref(&j));
    a.handle_agent(AgentEvent::History { index: 0, message: Message::user(note) });
    j.status = JobStatus::Running;
    a.on_jobs(vec![j.clone()]);
    j.status = JobStatus::Done { ok: false, how: "exit 2".into() };
    a.on_jobs(vec![j.clone()]);
    super::screen(&mut a, 40, 15);
    assert!(a.toasts.texts().contains(&"job 7 failed · make test"));
    a.history(1, Message::user(nexo_core::jobs::ended_note(&[j])));
    a.open_jobs();
    super::screen(&mut a, 40, 15);
    assert_eq!(a.toasts.len(), 1, "the receipt is behind the jobs window");
    a.modal = None;
    let rows = super::screen(&mut a, 40, 15).join("\n");
    assert!(rows.contains("#7 exit 2") && a.toasts.is_empty(), "{rows}");
}

#[test]
fn a_narrow_batch_retires_only_the_jobs_that_fit() {
    let (mut a, _rx) = bare();
    a.opts.detail = nexo_core::config::Detail::Quiet;
    a.opts.animations = false;
    let mut jobs: Vec<_> = (1..=24).map(|id| job(id, JobKind::Shell, "make test")).collect();
    a.on_jobs(vec![jobs[0].clone(), jobs[23].clone()]);
    for j in &mut jobs {
        j.status = JobStatus::Done { ok: false, how: "exit 2".into() };
    }
    a.on_jobs(jobs.clone());
    a.history(0, Message::user(nexo_core::jobs::ended_note(&jobs)));
    let rows = super::screen(&mut a, 40, 15).join("\n");
    assert!(rows.contains("#24 exit 2") && !rows.contains("#1 exit 2"), "{rows}");
    assert_eq!(a.toasts.texts(), ["job 1 failed · make test"]);
}

#[test]
fn a_held_shell_is_not_said_to_be_done_with_full_detail_either() {
    let (mut a, _rx) = bare();
    a.opts.detail = nexo_core::config::Detail::Full;
    let mut j = job(7, JobKind::Shell, "serve &");
    j.held = true;
    a.on_jobs(vec![j.clone()]);
    j.status = JobStatus::Done { ok: true, how: nexo_core::jobs::END_UNKNOWN.into() };
    a.on_jobs(vec![j]);
    assert_eq!(a.toasts.texts(), ["job 7 exit unknown · serve &"]);
}

#[test]
fn a_held_shell_has_no_exit_code_and_its_command_is_not_an_agent() {
    let (mut a, _rx) = bare();
    a.opts.detail = nexo_core::config::Detail::Quiet;
    a.opts.animations = false;
    let mut j = job(7, JobKind::Shell, "sub-agent build");
    j.held = true;
    a.on_jobs(vec![j.clone()]);
    j.status = JobStatus::Done {
        ok: true,
        how: "its output closed; the exit status of what the command left running is not known".into(),
    };
    a.on_jobs(vec![j.clone()]);
    assert!(a.toasts.texts()[0].contains("exit unknown"));
    a.history(0, Message::user(nexo_core::jobs::ended_note(&[j])));
    assert!(head(&mut a, 0).contains("#7 exit unknown"));
    a.toggle_block(0);
    let opened = a.lines(0, 40).iter().map(crate::render::markdown::text_of).collect::<String>();
    assert!(opened.contains("shell  sub-agent build") && !opened.contains("failed"), "{opened}");
}

/// What `/jobs` shows on a screen of 100 columns, without the transcript behind it.
fn window(a: &mut App) -> String {
    a.open_jobs();
    let rows = screen(a, 100);
    a.modal = None;
    rows.into_iter().filter(|r| r.starts_with("  │") && r.ends_with("│  ")).collect::<Vec<_>>().join("\n")
}

fn bash(a: &mut App, call: &str, args: serde_json::Value, result: &str) {
    a.handle_agent(AgentEvent::ToolCall { name: "bash".into(), id: call.into(), summary: String::new(), args });
    let output = nexo_core::tool::ToolOutput::ok(result);
    a.handle_agent(AgentEvent::ToolDone { id: call.into(), output, elapsed_ms: 2 });
}

#[test]
fn a_job_keeps_its_name_after_a_rewind_and_a_saved_launch_gives_none() {
    use nexo_core::message::{Message, Part, Role};
    let (mut a, _rx) = bare();
    let args = |what: &str| serde_json::json!({"background": true, "command": "make test", "description": what});
    let receipt = "Started background job 7: `make test`.";
    // a resumed session: its job 7 ended with the nexo that started it
    let saved = [
        Message::new(Role::Assistant, vec![Part::tool_call("old", "bash", args("Saved launch"))]),
        Message::tool_results(vec![Part::tool_result("old", receipt, false)]),
    ];
    let replay = |a: &mut App| {
        a.handle_agent(AgentEvent::HistoryReplay { total: saved.len(), history_tokens: None });
        for (index, message) in saved.iter().cloned().enumerate() {
            a.handle_agent(AgentEvent::History { index, message });
        }
    };
    replay(&mut a);
    let j = job(7, JobKind::Shell, "make test");
    a.on_jobs(vec![j.clone()]);
    assert_eq!(a.job_title(&j), "make test");
    let text = window(&mut a);
    assert!(text.contains("◐ 7  make test") && !text.contains("Saved launch"), "{text}");
    // started before the window opens
    bash(&mut a, "new", args("Run the tests"), receipt);
    assert!(window(&mut a).contains("◐ 7  Run the tests"));
    // a rewind draws the transcript again; the job goes on under its name
    a.handle_agent(AgentEvent::HistoryCleared);
    replay(&mut a);
    a.on_jobs(vec![j.clone()]);
    let text = window(&mut a);
    assert!(text.contains("◐ 7  Run the tests") && !text.contains("Saved launch"), "{text}");
}

#[test]
fn a_command_left_running_and_the_jobs_of_a_sub_agent_have_names_too() {
    use nexo_core::subs::SubItem;
    let (mut a, _rx) = bare();
    let held =
        "ok\n\n[a process the command started (process group 9) still holds its output; it now runs as background \
                job 4: jobs {\"action\": \"output\", \"id\": 4} reads its output]";
    let serve = serde_json::json!({"command": "./serve.sh &", "description": "Serve the preview"});
    bash(&mut a, "c1", serve, held);
    let args = serde_json::json!({"background": true, "command": "make lint", "description": "Check the style"});
    let item = |item| AgentEvent::Sub { id: "call_1#3".into(), item };
    a.handle_agent(item(SubItem::Call {
        id: "s1".into(),
        name: "bash".into(),
        summary: "bash".into(),
        args: args.to_string(),
    }));
    let output = "Started background job 5: `make lint`.".to_string();
    a.handle_agent(item(SubItem::Result { id: "s1".into(), ok: true, bytes: output.len(), output }));
    a.on_jobs(vec![job(4, JobKind::Shell, "./serve.sh &"), job(5, JobKind::Shell, "make lint")]);
    let text = window(&mut a);
    assert!(text.contains("◐ 4  Serve the preview") && text.contains("◐ 5  Check the style"), "{text}");
    // words a later command prints never take the name of a job
    let log = serde_json::json!({"command": "cat log", "description": "Read the log"});
    bash(&mut a, "c2", log, held);
    assert!(window(&mut a).contains("◐ 4  Serve the preview"));
}
