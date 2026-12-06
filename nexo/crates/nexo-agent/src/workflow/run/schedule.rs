//! Planning the units of a step and running them within the ceilings.

use super::*;

/// The units of one step, or why it cannot run: a step it needs ended without a report.
pub(super) fn plan_step(
    wf: &Workflow,
    step: &Step,
    si: usize,
    args: &str,
    before: &[StepOutcome],
    by_id: &HashMap<String, usize>,
) -> Result<Vec<Unit>, String> {
    let mut needs: Vec<&str> = Vec::new();
    if let Some(e) = &step.each {
        needs.push(e);
    }
    for piece in pieces(&step.prompt).unwrap_or_default() {
        if let Piece::Report(id) = piece {
            if !needs.contains(&id) {
                needs.push(id);
            }
        }
    }
    for id in needs {
        let Some(dep) = by_id.get(id).map(|i| &before[*i]) else { return Err(format!("step `{id}` did not run")) };
        match &dep.state {
            s if s.usable() => {}
            State::Failed(e) => return Err(format!("step `{id}` failed: {e}")),
            State::Skipped(_) => return Err(format!("step `{id}` was skipped")),
            State::NotRun(_) | State::Ok | State::Partial { .. } => return Err(format!("step `{id}` did not run")),
        }
    }
    let report = |id: &str| by_id.get(id).map(|i| before[*i].text()).unwrap_or_default();
    let label = |n: usize, many: bool| {
        let phase = wf.phases.iter().find(|p| p.steps.iter().any(|s| s.id == step.id)).map_or("", |p| p.title.as_str());
        let mut l = format!("{} · {} · {}", wf.name, phase, step.id);
        if many {
            l.push_str(&format!(" #{n}"));
        }
        l
    };
    let closing = |prompt: String| if step.list { format!("{prompt}\n\n{LIST_LINE}") } else { prompt };
    let items: Vec<Option<(usize, String)>> = match &step.each {
        None => vec![None],
        Some(e) => {
            let list = by_id.get(e.as_str()).map(|i| before[*i].items.clone()).unwrap_or_default();
            list.into_iter().enumerate().map(|(i, t)| Some((i + 1, t))).collect()
        }
    };
    let many = step.each.is_some() || step.votes > 1;
    let mut units = Vec::new();
    for item in items {
        let shown = item.as_ref().map(|(_, t)| cut(t, ITEM_CAP));
        let prompt = closing(expand(&step.prompt, args, shown.as_deref(), &report));
        for copy in 1..=step.votes {
            let number = units.len() + 1;
            units.push(Unit {
                step: si,
                number,
                item: item.clone(),
                copy: (step.votes > 1).then_some(copy),
                prompt: prompt.clone(),
                label: label(number, many),
            });
        }
    }
    Ok(units)
}

/// Starts the units of a phase, never more than `max_parallel` at work over the whole run (a phase starts
/// when the one before it has ended), and waits for them. `None` for a unit that never started. Everything the
/// person watching should see goes to `flow` as it happens.
#[allow(clippy::too_many_arguments)]
pub(super) async fn schedule(
    sub: &SubAgent,
    wf: &Workflow,
    ctx: &ToolContext,
    flow: &FlowRun,
    pi: usize,
    units: &[Unit],
    steps: &[&Step],
    counters: &mut Counters,
    stop: &mut Option<Stop>,
) -> (Vec<Option<Done>>, bool) {
    let mut res: Vec<Option<Done>> = (0..units.len()).map(|_| None).collect();
    let mut live: HashMap<usize, Live> = HashMap::new();
    let mut running = FuturesUnordered::new();
    let (mut next, mut cancelled) = (0, false);
    // the tokens spent so far go out at most once a second
    let mut tick = tokio::time::interval_at(tokio::time::Instant::now() + TICK, TICK);
    tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    loop {
        while next < units.len() && live.len() < wf.max_parallel && stop.is_none() && !cancelled && !flow.run_stopped()
        {
            if ctx.cancel.is_cancelled() {
                cancelled = true;
                break;
            }
            // a step the person stopped starts nothing more
            if flow.step_stopped(&steps[units[next].step].id) {
                res[next] = Some(refused_unit(STOPPED.into()));
                next += 1;
                step_done(flow, pi, units, steps, &res, *stop, units[next - 1].step);
                continue;
            }
            // the rule of the `task` tool: a kind that can change files runs alone, nothing else at work and
            // nothing started until it ends (unless `parallel_tasks` lets them run side by side)
            let writer = sub.kind_of(steps[units[next].step].agent.as_deref().unwrap_or(DEFAULT)) == ToolKind::Write;
            if !live.is_empty() && (writer || live.values().any(|l| l.writer)) {
                break;
            }
            if counters.started >= wf.max_agents {
                *stop = Some(Stop::Agents(wf.max_agents));
                break;
            }
            let working: u64 = live.values().map(|l| sum(&l.meter)).sum();
            if counters.tokens + working >= wf.max_tokens {
                *stop = Some(Stop::Tokens(wf.max_tokens));
                break;
            }
            let i = next;
            next += 1;
            let (u, step) = (&units[i], steps[units[i].step]);
            let launch = Launch {
                agent: step.agent.as_deref().unwrap_or(DEFAULT),
                prompt: &u.prompt,
                provider: None,
                model: step.model.as_deref(),
                effort: None,
                skill: None,
                skill_arguments: None,
                description: Some(&u.label),
                title: Some(&u.label),
                background: false,
                detachable: false,
                start_clean: false,
                bound_node: None,
            };
            match sub.launch(launch, ctx).await {
                Err(refused) => {
                    res[i] = Some(refused_unit(refused));
                    step_done(flow, pi, units, steps, &res, *stop, u.step);
                }
                Ok(s) => {
                    counters.started += 1;
                    flow.agent_started(&step.id, &s.run_id, s.id);
                    // the outcome is in the result of the run: the main agent is never told of this job on its own, not
                    // even in the moment between its end and the run settling it (a run the person started by name
                    // finds the main agent idle, and a note would start a turn)
                    ctx.jobs.tell(s.id);
                    // a stop that came while it was starting could not reach it yet
                    if flow.step_stopped(&step.id) || flow.run_stopped() {
                        ctx.jobs.kill(s.id);
                    }
                    live.insert(i, Live { writer, job: s.id, meter: s.meter.clone(), at: Instant::now() });
                    let rx = s.rx;
                    running.push(async move { (i, rx.await) });
                }
            }
        }
        if running.is_empty() {
            break;
        }
        if cancelled {
            // the interrupt reaches every sub-agent through its job, then they get a few seconds to end
            for l in live.values() {
                ctx.jobs.kill(l.job);
            }
            let drain = async {
                while let Some((i, ended)) = running.next().await {
                    settle(&mut res, &mut live, counters, ctx, flow, steps[units[i].step], i, ended);
                    step_done(flow, pi, units, steps, &res, *stop, units[i].step);
                }
            };
            let _ = tokio::time::timeout(CLEANUP, drain).await;
            break;
        }
        tokio::select! {
            biased;
            _ = ctx.cancel.cancelled() => cancelled = true,
            Some((i, ended)) = running.next() => {
                settle(&mut res, &mut live, counters, ctx, flow, steps[units[i].step], i, ended);
                step_done(flow, pi, units, steps, &res, *stop, units[i].step);
            }
            _ = tick.tick() => spent_so_far(flow, units, steps, &res, &live),
        }
    }
    (res, cancelled)
}

pub(super) fn sum(m: &SubMeter) -> u64 {
    let (i, o) = m.tokens();
    i + o
}

/// The tokens each step of the phase has spent so far, ended sub-agents and those still at work.
pub(super) fn spent_so_far(
    flow: &FlowRun,
    units: &[Unit],
    steps: &[&Step],
    res: &[Option<Done>],
    live: &HashMap<usize, Live>,
) {
    let mut per: Vec<u64> = vec![0; steps.len()];
    for (i, u) in units.iter().enumerate() {
        per[u.step] += match (&res[i], live.get(&i)) {
            (Some(d), _) => d.tokens,
            (None, Some(l)) => sum(&l.meter),
            (None, None) => 0,
        };
    }
    let spent: Vec<(&str, u64)> = steps.iter().zip(per).map(|(s, n)| (s.id.as_str(), n)).collect();
    flow.tokens(&spent);
}

/// The outcome of step `si` of phase `pi`, from what its units did; a step the person stopped is failed, with
/// that reason, whatever its units had done.
pub(super) fn step_outcome(
    step: &Step,
    pi: usize,
    si: usize,
    units: &[Unit],
    done: &[Option<Done>],
    stop: Option<Stop>,
    flow: &FlowRun,
) -> StepOutcome {
    let mine: Vec<(&Unit, &Option<Done>)> = units.iter().zip(done).filter(|(u, _)| u.step == si).collect();
    let mut o = finish_step(step, pi, &mine, stop);
    if flow.step_stopped(&step.id) {
        o.state = State::Failed(STOPPED.into());
    }
    o
}

/// When the last unit of step `si` has ended, the step has: say so now, not at the end of the phase.
pub(super) fn step_done(
    flow: &FlowRun,
    pi: usize,
    units: &[Unit],
    steps: &[&Step],
    res: &[Option<Done>],
    stop: Option<Stop>,
    si: usize,
) {
    if units.iter().zip(res).any(|(u, r)| u.step == si && r.is_none()) {
        return;
    }
    tell(flow, &step_outcome(steps[si], pi, si, units, res, stop, flow));
}

/// A step's end, as the view has it.
pub(super) fn tell(flow: &FlowRun, o: &StepOutcome) {
    let (state, why) = match &o.state {
        State::Ok => (StepState::Ok, None),
        State::Partial { missing } => (StepState::Partial, Some(format!("{missing} without a report"))),
        State::Failed(e) => (StepState::Failed, Some(e.clone())),
        State::Skipped(e) => (StepState::Skipped, Some(e.clone())),
        State::NotRun(e) => (StepState::NotRun, Some(e.clone())),
    };
    flow.step_ended(&o.id, state, why.as_deref(), o.tokens);
}

pub(super) fn refused_unit(why: String) -> Done {
    Done { ran: false, result: Err(why), items: Vec::new(), tokens: 0, started: None, ended: None }
}

/// A sub-agent ended: its report (and its list, for a step that returns one), or why there is none.
#[allow(clippy::too_many_arguments)]
pub(super) fn settle(
    res: &mut [Option<Done>],
    live: &mut HashMap<usize, Live>,
    counters: &mut Counters,
    ctx: &ToolContext,
    flow: &FlowRun,
    step: &Step,
    i: usize,
    ended: Result<Ended, tokio::sync::oneshot::error::RecvError>,
) {
    let Some(l) = live.remove(&i) else { return };
    flow.agent_ended(&step.id, l.job);
    let list = step.list;
    let tokens = sum(&l.meter);
    counters.tokens += tokens;
    // the outcome is in the result the main agent gets: no ended note for the job
    ctx.jobs.tell(l.job);
    let (result, items) = match ended {
        Ok(Ended::Report(r)) if list => match parse_list(&r) {
            Ok(items) => (Ok(r), items),
            Err(why) => (Err(why), Vec::new()),
        },
        Ok(Ended::Report(r)) => (Ok(r), Vec::new()),
        Ok(Ended::Failed(e, _)) => (Err(e), Vec::new()),
        Ok(Ended::Stopped(e, _)) if ctx.cancel.is_cancelled() => {
            (Err(format!("stopped by the person ({e})")), Vec::new())
        }
        Ok(Ended::Stopped(..)) if flow.step_stopped(&step.id) || flow.run_stopped() => {
            (Err(STOPPED.into()), Vec::new())
        }
        Ok(Ended::Stopped(e, _)) => (Err(format!("the sub-agent was stopped ({e})")), Vec::new()),
        Err(_) => (Err("the sub-agent ended without a report".into()), Vec::new()),
    };
    res[i] = Some(Done { ran: true, result, items, tokens, started: Some(l.at), ended: Some(Instant::now()) });
}
