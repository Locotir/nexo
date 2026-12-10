//! Part of the agent loop; see the parent module.

use super::*;

mod call;
mod digest;
mod step;
#[cfg(test)]
mod tests;

use call::*;
use digest::*;
use step::*;

pub(super) fn cancelled_results(calls: &[(String, String, Value)], reason: &str) -> Vec<Part> {
    calls
        .iter()
        .map(|(id, name, _)| Part::ToolResult {
            call_id: id.clone(),
            name: Some(name.clone()),
            content: vec![Part::text(format!("The call did not run: {reason}."))],
            is_error: true,
        })
        .collect()
}

pub(super) async fn push_results(state: &Shared, results: Vec<Part>) {
    if results.is_empty() {
        return;
    }
    let mut st = state.lock().await;
    // the outputs, and after them the text the loop adds (`ANSWER_NOW`)
    let m = Message { role: Role::User, content: results };
    st.history.push(m.clone());
    let _ = st.session.append(&m);
    saving(&mut st);
}

/// The result of a call that was skipped because the call before it in its message failed.
const NOT_RUN: &str =
    "not run: the call before it in this message failed. Read its result, then send this call again if it is still wanted.";

/// Conservative allowlist: unknown, network-mutating and execution tools are not planning tools.
pub(super) fn ultracode_planning_tool(name: &str) -> bool {
    nexo_core::tool::catalog::ULTRACODE_PLANNING.contains(&name)
}

/// Runs the calls of one assistant message; (results in order, interrupted).
pub(super) async fn run_tools(
    state: &Shared,
    events: &EventTx,
    calls: Vec<(String, String, Value)>,
    cancel: &CancellationToken,
) -> (Vec<Part>, bool) {
    let (tools, cwd, gate, session_id, jobs, planning) = {
        let st = state.lock().await;
        (
            st.tools.clone(),
            st.cwd.clone(),
            st.gate.clone(),
            st.session.id().to_string(),
            st.jobs.clone(),
            st.tools.get("ultracode_execute").is_some(),
        )
    };
    // PreToolUse hooks first: one may block a call, decide its permission or replace its input
    let mut calls = calls;
    let mut pre: Vec<(Option<String>, Option<crate::hooks::Decision>)> = Vec::with_capacity(calls.len());
    for (_, name, args) in calls.iter_mut() {
        if planning && !ultracode_planning_tool(name) {
            pre.push((Some("tool unavailable during ultracode planning".into()), None));
            continue;
        }
        let o = fire_cancellable(state, "pre_tool", Some(name), crate::hooks::tool_fields(name, args), cancel).await;
        if o.cancelled || cancel.is_cancelled() {
            return (cancelled_results(&calls, "interrupted by the person"), true);
        }
        if let Some(u) = o.updated_input {
            *args = u;
        }
        // what the question and a saved rule are about is the file as it is now; `run` refuses a changed one
        if name == "workflow" {
            crate::workflow::tool::pin(args, &cwd);
        }
        pre.push((o.blocked, o.decision));
    }
    for (id, name, args) in &calls {
        emit(
            events,
            AgentEvent::ToolCall {
                id: id.clone(),
                name: name.clone(),
                args: args.clone(),
                summary: live_summary_of(&tools, &jobs, name, args),
            },
        );
    }
    // permissions first, in order, so the asks come one at a time
    let mut verdicts: Vec<(Verdict, Why)> = Vec::with_capacity(calls.len());
    for ((id, name, args), (blocked, decision)) in calls.iter().zip(pre) {
        if cancel.is_cancelled() {
            verdicts.push((Verdict::Denied("interrupted by the person".into()), Why::denied("user")));
            continue;
        }
        if let Some(why) = blocked {
            verdicts.push((Verdict::Blocked(why), Why::denied("hook")));
            continue;
        }
        let Some(tool) = tools.get(name) else {
            verdicts.push((Verdict::Denied(format!("unknown tool `{name}`")), Why::denied("rule")));
            continue;
        };
        let v = permit_why(state, events, &gate, &cwd, id, name, tool.as_ref(), args, cancel, decision, None).await;
        verdicts.push(v);
    }
    // every verdict is in by now: reads, searches, page fetches and pure checks can overlap
    let overlaps: Vec<bool> = calls
        .iter()
        .map(|(_, n, a)| {
            tools
                .get(n)
                .map(|t| {
                    matches!(t.call_kind(a), ToolKind::Read | ToolKind::Search | ToolKind::Network)
                        || is_pure_check(n, a)
                })
                .unwrap_or(false)
        })
        .collect();
    let mut results: Vec<Option<Part>> = (0..calls.len()).map(|_| None).collect();
    let mut cancelled = false;
    // a call that ran alone and failed: the calls after it in this message are not run
    let mut stopped = false;
    let step = step_before(state, &tools, &cwd, &calls).await;
    // in the order asked: each run of calls that can overlap goes at once, any other call alone, so one
    // command among three sub-agents does not make the sub-agents wait for each other
    let mut i = 0;
    while i < calls.len() {
        let end = if overlaps[i] { i + overlaps[i..].iter().take_while(|o| **o).count() } else { i + 1 };
        if cancelled || cancel.is_cancelled() {
            cancelled = true;
            for (j, (id, name, args)) in calls.iter().enumerate().take(end).skip(i) {
                results[j] = Some(
                    cancelled_results(&[(id.clone(), name.clone(), args.clone())], "interrupted by the person")
                        .remove(0),
                );
                emit(
                    events,
                    AgentEvent::ToolDone { id: id.clone(), output: ToolOutput::error("interrupted"), elapsed_ms: 0 },
                );
            }
        } else if stopped {
            for (j, (id, name, args)) in calls.iter().enumerate().take(end).skip(i) {
                // `recall` only reads the history: a failed sibling does not cancel it
                if name == "recall" {
                    let (part, c) = run_one(
                        state,
                        events,
                        &tools,
                        &cwd,
                        &session_id,
                        id,
                        name,
                        args,
                        &verdicts[j].0,
                        verdicts[j].1,
                        cancel,
                    )
                    .await;
                    results[j] = Some(part);
                    cancelled |= c;
                    continue;
                }
                let out = ToolOutput::error(NOT_RUN).with_display(ToolDisplay::Skipped);
                results[j] = Some(Part::ToolResult {
                    call_id: id.clone(),
                    name: Some(name.clone()),
                    content: vec![Part::text(NOT_RUN)],
                    is_error: true,
                });
                // it wrote nothing: the step check must not count it as a call that ran
                verdicts[j] = (Verdict::Denied(NOT_RUN.into()), Why::denied("rule"));
                // Save the display with the result, not in the message the model reads.
                let mut st = state.lock().await;
                st.session.hold_output(id, &out);
                saving(&mut st);
                emit(events, AgentEvent::ToolDone { id: id.clone(), output: out, elapsed_ms: 0 });
            }
        } else {
            let futs = calls[i..end].iter().zip(verdicts[i..end].iter()).map(|((id, name, args), (v, why))| {
                run_one(state, events, &tools, &cwd, &session_id, id, name, args, v, *why, cancel)
            });
            for (k, (part, c)) in futures::future::join_all(futs).await.into_iter().enumerate() {
                results[i + k] = Some(part);
                cancelled |= c;
            }
            // only a call that ran alone stops the rest: reads, searches and pure checks are independent
            if !overlaps[i] && !cancelled {
                stopped = matches!(&results[i], Some(Part::ToolResult { is_error: true, .. }));
            }
        }
        i = end;
    }
    if let (Some(step), false) = (step, cancelled) {
        step_check(state, &tools, &cwd, &calls, &verdicts, &mut results, step, cancel).await;
    }
    (results.into_iter().flatten().collect(), cancelled)
}

/// A plain `bash` call that only looks or runs a build, test or lint (the classifier of `verify`): it changes
/// nothing a neighbour call depends on, so it may overlap with other calls of its kind.
pub(crate) fn is_pure_check(name: &str, args: &Value) -> bool {
    let flag = |k: &str| args.get(k).and_then(Value::as_bool).unwrap_or(false);
    name == "bash"
        && !flag("background")
        && !flag("detach")
        && args.get("command").and_then(Value::as_str).is_some_and(verify::is_check_command)
}
