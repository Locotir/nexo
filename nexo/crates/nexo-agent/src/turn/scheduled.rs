//! Recurring prompts of a session. They are saved in the session file whenever the list changes and come back when
//! the session is continued or resumed: a run missed while nexo was closed happens once, soon, never once per missed
//! interval. Never run concurrently with a turn.
use super::*;
use crate::session::LoopRecord;

const MAX_LOOPS: usize = 8;
const MAX_INTERVAL: u64 = 30 * 24 * 60 * 60;
/// The shortest interval a person can ask for.
const MIN_INTERVAL: u64 = 60;

/// Tests only (feature `test-knobs`): a shorter floor, so a test of the loop's timing does not wait a minute.
#[cfg(feature = "test-knobs")]
static TEST_MIN_INTERVAL: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(MIN_INTERVAL);

/// Tests only: lowers the shortest interval `/loop` accepts in this process. Never built into nexo itself.
#[cfg(feature = "test-knobs")]
#[doc(hidden)]
pub fn set_test_min_interval(seconds: u64) {
    TEST_MIN_INTERVAL.store(seconds, std::sync::atomic::Ordering::Relaxed);
}

fn min_interval() -> u64 {
    #[cfg(feature = "test-knobs")]
    return TEST_MIN_INTERVAL.load(std::sync::atomic::Ordering::Relaxed);
    #[cfg(not(feature = "test-knobs"))]
    MIN_INTERVAL
}
const USAGE: &str = "usage: /loop <interval> <prompt> (e.g. 60s, 5m, 2h, 1d), /loop list, /loop cancel <id>, /loop resume <id>; intervals: 60s–30d";

struct Task {
    id: u64,
    seconds: u64,
    prompt: String,
    due: Instant,
    person: bool,
    paused: bool,
}

#[derive(Default)]
pub(super) struct Loops {
    tasks: Vec<Task>,
    next_id: u64,
    running: Option<u64>,
    pending: Option<Pending>,
    /// What the session file holds now: (id, next run, paused) of each loop. The rest of a loop never changes.
    saved: Vec<(u64, Instant, bool)>,
}

struct Pending {
    id: u64,
    prompt: String,
    person: bool,
    config: nexo_core::config::Config,
    cwd: PathBuf,
    session: String,
    hook: Option<std::pin::Pin<Box<dyn std::future::Future<Output = crate::hooks::Outcome> + Send>>>,
    outcome: Option<crate::hooks::Outcome>,
    intervened: bool,
}

pub(super) fn preparing(loops: &Loops) -> bool {
    loops.pending.is_some()
}

pub(super) fn pending(loops: &Loops) -> bool {
    loops.pending.as_ref().is_some_and(|p| p.hook.is_some())
}

// A cancelled hook may already have performed effects. Require an explicit resume.
pub(super) fn abandon(rt: &mut Runtime) {
    if let Some(p) = take_pending(rt) {
        if let Some(task) = rt.loops.tasks.iter_mut().find(|t| t.id == p.id) {
            task.paused = true;
            notice(
                &rt.events,
                Level::Warn,
                format!(
                    "loop #{} paused: preparation interrupted; review possible hook effects before /loop resume {}",
                    p.id, p.id
                ),
            );
        }
    }
}

// A competing turn can change both history and external policy state even if it
// finishes before the hook does. Never reuse this preparation afterwards.
pub(super) fn invalidate_for_intervention(rt: &mut Runtime) {
    if let Some(p) = rt.loops.pending.as_mut() {
        p.intervened = true;
    }
}

pub(super) async fn wait_hook(loops: &mut Loops) -> crate::hooks::Outcome {
    loops.pending.as_mut().unwrap().hook.as_mut().unwrap().as_mut().await
}

pub(super) async fn hook_done(rt: &mut Runtime, outcome: crate::hooks::Outcome) {
    let Some(p) = rt.loops.pending.as_mut() else { return };
    // A denial is authoritative even if a human turn or inbox arrived meanwhile.
    if let Some(why) = outcome.blocked.clone() {
        let id = p.id;
        take_pending(rt);
        notice(&rt.events, Level::Warn, format!("your message was not sent: a hook stopped it ({why})"));
        if let Some(task) = rt.loops.tasks.iter_mut().find(|t| t.id == id) {
            task.paused = true;
        }
        notice(&rt.events, Level::Warn, format!("loop #{id} paused: prompt was blocked; /loop resume {id} to resume"));
        return;
    }
    if p.intervened {
        stale(rt);
        return;
    }
    p.hook = None;
    p.outcome = Some(outcome);
    // Admission is deferred to the tick, after queued commands have been considered.
    // Do not announce a hypothetical wait: admission or a concrete pause follows.
}

/// Drops the preparation under way, if any; the interface stops showing it (the caller's notice says why).
fn take_pending(rt: &mut Runtime) -> Option<Pending> {
    let p = rt.loops.pending.take()?;
    emit(&rt.events, AgentEvent::Loop { id: p.id, phase: LoopPhase::Dropped });
    Some(p)
}

fn stale(rt: &mut Runtime) {
    if let Some(p) = take_pending(rt) {
        if let Some(task) = rt.loops.tasks.iter_mut().find(|t| t.id == p.id) {
            task.paused = true;
            notice(&rt.events, Level::Warn, format!(
                "loop #{} paused: preparation invalidated by intervening activity; review possible hook effects before /loop resume {}",
                p.id, p.id
            ));
        }
    }
}

async fn admit(rt: &mut Runtime) {
    if !rt.loops.pending.as_ref().is_some_and(|p| p.outcome.is_some()) {
        return;
    }
    if rt.loops.pending.as_ref().is_some_and(|p| p.intervened) {
        stale(rt);
        return;
    }
    let st = rt.state.lock().await;
    if !ready(rt.turn.is_some(), st.quiet(), !st.inbox.is_empty()) {
        return;
    }
    let p = rt.loops.pending.as_ref().unwrap();
    let changed = p.config != st.config || p.cwd != st.cwd || p.session != st.session.id();
    drop(st);
    if changed {
        abandon(rt);
        return;
    }
    let p = rt.loops.pending.take().unwrap();
    let Some(task) = rt.loops.tasks.iter_mut().find(|t| t.id == p.id && !t.paused) else {
        emit(&rt.events, AgentEvent::Loop { id: p.id, phase: LoopPhase::Dropped });
        return;
    };
    // Measure from admission, not hook start: a long hook cannot cause an immediate rerun.
    task.due = Instant::now() + Duration::from_secs(task.seconds);
    // One mark per run: the History message that follows wears the loop's colour and number, so no notice
    // says it again; the preparation shown while the hooks ran ends here.
    emit(&rt.events, AgentEvent::Loop { id: p.id, phase: LoopPhase::Running });
    rt.turn = Some(
        begin_scheduled_turn(&rt.state, p.prompt, p.person, p.id, rt.cancel.child_token(), p.outcome.unwrap().context)
            .await,
    );
    rt.loops.running = Some(p.id);
}

impl Loops {
    fn key(&self) -> Vec<(u64, Instant, bool)> {
        self.tasks.iter().map(|t| (t.id, t.due, t.paused)).collect()
    }

    /// The list as the session file keeps it; the next run becomes wall-clock time.
    fn records(&self, now_ms: u64, now: Instant) -> Vec<LoopRecord> {
        self.tasks
            .iter()
            .map(|t| LoopRecord {
                id: t.id,
                seconds: t.seconds,
                prompt: t.prompt.clone(),
                due_ms: if t.due >= now {
                    now_ms.saturating_add((t.due - now).as_millis() as u64)
                } else {
                    now_ms.saturating_sub((now - t.due).as_millis() as u64)
                },
                person: t.person,
                paused: t.paused,
            })
            .collect()
    }

    /// The list read back from a session file. A loop whose time has passed is due now (it runs once, then keeps
    /// its interval); one still ahead keeps the time left.
    fn from_records(records: &[LoopRecord], now_ms: u64, now: Instant) -> Loops {
        let tasks: Vec<Task> = records
            .iter()
            .take(MAX_LOOPS)
            .map(|r| Task {
                id: r.id,
                seconds: r.seconds,
                prompt: r.prompt.clone(),
                due: now + Duration::from_millis(r.due_ms.saturating_sub(now_ms).min(r.seconds.saturating_mul(1000))),
                person: r.person,
                paused: r.paused,
            })
            .collect();
        let next_id = tasks.iter().map(|t| t.id).max().unwrap_or(0);
        let mut loops = Loops { tasks, next_id, ..Loops::default() };
        loops.saved = loops.key();
        loops
    }

    /// Whether the turn under way is a loop's.
    pub(super) fn own_turn(&self) -> bool {
        self.running.is_some()
    }

    fn finish(&mut self, reason: TurnEnd) -> Option<u64> {
        let id = self.running.take()?;
        if matches!(reason, TurnEnd::Error | TurnEnd::MaxTurns | TurnEnd::Interrupted) {
            if let Some(task) = self.tasks.iter_mut().find(|t| t.id == id) {
                task.paused = true;
                return Some(id);
            }
        }
        None
    }
}

fn interval(s: &str) -> Option<u64> {
    let (number, factor) = match s.as_bytes().last()? {
        b's' => (&s[..s.len() - 1], 1),
        b'm' => (&s[..s.len() - 1], 60),
        b'h' => (&s[..s.len() - 1], 3600),
        b'd' => (&s[..s.len() - 1], 86400),
        _ => return None,
    };
    if number.is_empty() || !number.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let n = number.parse::<u64>().ok()?.checked_mul(factor)?;
    (min_interval()..=MAX_INTERVAL).contains(&n).then_some(n)
}

fn wall_ms() -> u64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_millis() as u64)
}

/// The loops a session file holds, as a fresh list, with the notice that they came back.
pub(super) fn restored(records: &[LoopRecord], events: &EventTx) -> Loops {
    let loops = Loops::from_records(records, wall_ms(), Instant::now());
    notify_restored(&loops, events);
    loops
}

fn notify_restored(loops: &Loops, events: &EventTx) {
    let n = loops.tasks.len();
    if n > 0 {
        notice(events, Level::Info, format!("{n} {} restored · /loop list", if n == 1 { "loop" } else { "loops" }));
    }
}

/// Puts the loops of the session just switched to in place of the old ones.
pub(super) fn restore(rt: &mut Runtime, records: &[LoopRecord]) {
    rt.loops = restored(records, &rt.events);
}

/// Writes the list to the session file when it changed since the last write. A busy state is tried again at the
/// next call.
pub(super) fn persist(rt: &mut Runtime) {
    let key = rt.loops.key();
    if key == rt.loops.saved {
        return;
    }
    let Ok(mut st) = rt.state.try_lock() else { return };
    let records = rt.loops.records(wall_ms(), Instant::now());
    if let Err(e) = st.session.record_loops(records) {
        tracing::debug!("loops not saved: {e}");
    }
    drop(st);
    rt.loops.saved = key;
}

pub(super) fn command(rt: &mut Runtime, input: &str, person: bool) -> ToolOutput {
    let input = input.trim();
    let out = if input == "list" {
        let lines: Vec<_> = rt
            .loops
            .tasks
            .iter()
            .map(|t| {
                format!("loop #{} every {}s{}: {}", t.id, t.seconds, if t.paused { " [paused]" } else { "" }, t.prompt)
            })
            .collect();
        ToolOutput::ok(if lines.is_empty() { "loop: no active loops".into() } else { lines.join("\n") })
    } else if let Some(id) = input.strip_prefix("resume ") {
        if !person {
            ToolOutput::error("loop: only the person can resume a paused loop")
        } else if let Ok(id) = id.trim().parse::<u64>() {
            match rt.loops.tasks.iter_mut().find(|t| t.id == id) {
                Some(task) if task.paused => {
                    task.paused = false;
                    task.due = Instant::now() + Duration::from_secs(task.seconds);
                    ToolOutput::ok(format!("loop #{id} resumed; next run in {}s", task.seconds))
                }
                Some(_) => ToolOutput::error(format!("loop #{id} is not paused")),
                None => ToolOutput::error(format!("loop #{id} not found")),
            }
        } else {
            ToolOutput::error(USAGE)
        }
    } else if let Some(id) = input.strip_prefix("cancel ") {
        match id.trim().parse::<u64>() {
            Ok(id) => {
                let before = rt.loops.tasks.len();
                rt.loops.tasks.retain(|t| t.id != id);
                if before == rt.loops.tasks.len() {
                    ToolOutput::error(format!("loop #{id} not found"))
                } else {
                    if rt.loops.pending.as_ref().is_some_and(|p| p.id == id) {
                        take_pending(rt);
                        notice(
                            &rt.events,
                            Level::Warn,
                            format!("loop #{id}: preparation cancelled; hook effects may already have occurred"),
                        );
                    }
                    ToolOutput::ok(format!("loop #{id} cancelled; an already running turn continues"))
                }
            }
            Err(_) => ToolOutput::error(USAGE),
        }
    } else if let Some((duration, prompt)) = input.split_once(char::is_whitespace) {
        let prompt = prompt.trim();
        if let Some(seconds) = interval(duration) {
            if prompt.is_empty() || prompt.len() > 16_000 {
                ToolOutput::error("loop: prompt must be 1–16000 bytes")
            } else if rt.loops.tasks.len() >= MAX_LOOPS {
                ToolOutput::error("loop: limit of 8 active loops reached")
            } else if let Some(id) = rt.loops.next_id.checked_add(1) {
                rt.loops.next_id = id;
                rt.loops.tasks.push(Task {
                    id,
                    seconds,
                    prompt: prompt.to_string(),
                    due: Instant::now(),
                    person,
                    paused: false,
                });
                ToolOutput::ok(format!(
                    "loop #{id} scheduled: runs as soon as the session is idle, then every {seconds}s. Loops are saved with the session and come back when it is resumed; model calls and tools consume resources. /loop cancel {id} stops future runs."
                ))
            } else {
                ToolOutput::error("loop: ID limit reached")
            }
        } else {
            ToolOutput::error(USAGE)
        }
    } else {
        ToolOutput::error(USAGE)
    };
    notice(&rt.events, if out.is_error { Level::Warn } else { Level::Info }, out.content.clone());
    persist(rt);
    out
}

pub(super) fn clear(rt: &mut Runtime) {
    take_pending(rt);
    rt.loops.running = None;
    if !rt.loops.tasks.is_empty() {
        rt.loops.tasks.clear();
        notice(&rt.events, Level::Info, "session change: all loops stopped");
    }
}

fn ready(busy: bool, held: bool, queued: bool) -> bool {
    !busy && !held && !queued
}

pub(super) async fn tick(rt: &mut Runtime) {
    persist(rt);
    if rt.loops.pending.is_some() {
        admit(rt).await;
        return;
    }
    let st = rt.state.lock().await;
    if !ready(rt.turn.is_some(), st.quiet(), !st.inbox.is_empty()) {
        return;
    }
    let (config, cwd, session, events) =
        (st.config.clone(), st.cwd.clone(), st.session.id().to_string(), st.events.clone());
    drop(st);
    let now = Instant::now();
    let Some(task) = rt.loops.tasks.iter_mut().filter(|t| !t.paused && t.due <= now).min_by_key(|t| t.due) else {
        return;
    };
    let (id, prompt, person) = (task.id, task.prompt.clone(), task.person);
    // Hooks can take time (or block). Report preparation, not execution, and only when a submit hook is
    // configured: as a passing state of the interface, not a transcript line. Admission or a drop ends it; a
    // hook that blocks or a preparation that is dropped says so in its own notice.
    if crate::hooks::listens(&config.hooks, "user_prompt_submit") {
        emit(&rt.events, AgentEvent::Loop { id, phase: LoopPhase::Preparing });
    }
    let text = prompt.clone();
    let (hooks, hook_cwd, hook_session) = (config.hooks.clone(), cwd.clone(), session.clone());
    let hook = Box::pin(async move {
        fire_with(
            &hooks,
            &events,
            &hook_cwd,
            &hook_session,
            "user_prompt_submit",
            None,
            &serde_json::json!({"prompt": text}),
        )
        .await
    });
    rt.loops.pending =
        Some(Pending { id, prompt, person, config, cwd, session, hook: Some(hook), outcome: None, intervened: false });
}

pub(super) fn turn_end(rt: &mut Runtime, reason: TurnEnd) {
    let finished = rt.loops.finish(reason);
    persist(rt);
    if let Some(id) = finished {
        notice(
            &rt.events,
            Level::Warn,
            format!("loop #{id} paused after {reason:?}; review partial effects before /loop resume {id}"),
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    /// The goal set while a loop's turn ran waits out the failure of that turn, and then goes on with its own request.
    #[tokio::test]
    #[allow(clippy::await_holding_lock)]
    async fn a_goal_that_goes_on_after_a_loops_turn_failed_does_not_repeat_the_loops_request() {
        let _g = crate::DATA_DIR_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        for of_loop in [true, false] {
            let d = tempfile::tempdir().unwrap();
            let mut rt = context_record_tests::runtime_in(d.path()).await;
            rt.loops.running = of_loop.then_some(1);
            {
                let mut st = rt.state.lock().await;
                st.goal = Some("ship".into());
                st.history.push(Message::user("send the daily report"));
                st.turn_start = 0;
                st.failure = Some(Failure { kind: ErrorKind::Server, asked: None, renews: None, billed: false });
            }
            lifecycle::on_turn_end(&mut rt, Ok(super::super::start::TurnResult::Ended(TurnEnd::Error))).await;
            rt.state.lock().await.goal_sleep.as_mut().expect("the goal waits").until_ms = 0;
            wake_goal(&mut rt).await;
            rt.turn.take().expect("the goal goes on").await.unwrap();
            let st = rt.state.lock().await;
            let said: Vec<String> = st.history.iter().filter(|m| m.role == Role::User).map(Message::text).collect();
            assert_eq!(said.len(), 1 + usize::from(of_loop), "{said:?}");
        }
    }

    #[test]
    fn only_the_failed_loop_is_paused_and_attribution_is_cleared() {
        let make =
            |id| Task { id, seconds: 60, prompt: "test".into(), due: Instant::now(), person: true, paused: false };
        for reason in [TurnEnd::Error, TurnEnd::MaxTurns, TurnEnd::Interrupted] {
            let mut loops =
                Loops { tasks: vec![make(1), make(2)], next_id: 2, running: Some(1), pending: None, saved: Vec::new() };
            assert_eq!(loops.finish(reason), Some(1));
            assert!(loops.tasks[0].paused);
            assert!(!loops.tasks[1].paused);
            assert_eq!(loops.finish(reason), None); // unrelated subsequent turn
        }
        {
            let reason = TurnEnd::Done;
            let mut loops =
                Loops { tasks: vec![make(1)], next_id: 1, running: Some(1), pending: None, saved: Vec::new() };
            assert_eq!(loops.finish(reason), None);
            assert!(!loops.tasks[0].paused);
            assert_eq!(loops.finish(TurnEnd::Error), None);
        }
        let mut loops = Loops { tasks: vec![make(2)], next_id: 2, running: Some(1), pending: None, saved: Vec::new() };
        assert_eq!(loops.finish(TurnEnd::Error), None); // cancelled while running
        assert!(!loops.tasks[0].paused);
    }

    #[test]
    fn records_round_trip_keeping_ids_intervals_paused_and_person() {
        let (now, ms) = (Instant::now(), 1_000_000u64);
        let mut loops = Loops::default();
        loops.tasks.push(Task {
            id: 3,
            seconds: 300,
            prompt: "a".into(),
            due: now + Duration::from_secs(100),
            person: true,
            paused: false,
        });
        loops.tasks.push(Task { id: 5, seconds: 60, prompt: "b".into(), due: now, person: false, paused: true });
        loops.next_id = 5;
        let recs = loops.records(ms, now);
        assert_eq!(recs[0].due_ms, ms + 100_000);
        let back = Loops::from_records(&recs, ms, now);
        assert_eq!(back.tasks.len(), 2);
        assert_eq!(
            (back.tasks[0].id, back.tasks[0].seconds, back.tasks[0].person, back.tasks[0].paused),
            (3, 300, true, false)
        );
        assert_eq!(
            (back.tasks[1].id, back.tasks[1].seconds, back.tasks[1].person, back.tasks[1].paused),
            (5, 60, false, true)
        );
        assert_eq!(back.tasks[0].due, now + Duration::from_secs(100));
        assert!(back.next_id >= 5);
        assert_eq!(back.key(), back.saved);
    }

    #[test]
    fn an_overdue_loop_is_due_now_once_and_keeps_its_interval() {
        let (now, ms) = (Instant::now(), 10_000_000u64);
        let rec = LoopRecord { id: 1, seconds: 60, prompt: "x".into(), due_ms: 1_000, person: true, paused: false };
        let mut back = Loops::from_records(&[rec], ms, now);
        assert!(back.tasks[0].due <= now, "runs soon");
        assert_eq!(back.tasks[0].seconds, 60);
        assert_eq!(back.next_id, 1);
        // a run moves the next time one interval on: the missed runs are not replayed
        back.tasks[0].due = now + Duration::from_secs(back.tasks[0].seconds);
        assert_eq!(back.records(ms, now)[0].due_ms, ms + 60_000);
    }

    #[test]
    fn held_busy_and_human_queue_block_execution() {
        assert!(ready(false, false, false));
        assert!(!ready(true, false, false));
        assert!(!ready(false, true, false));
        assert!(!ready(false, false, true));
    }

    #[test]
    fn intervals_are_bounded_and_checked() {
        assert_eq!(min_interval(), MIN_INTERVAL);
        assert_eq!(interval("60s"), Some(60));
        assert_eq!(interval("1m"), Some(60));
        assert_eq!(interval("2h"), Some(7200));
        assert_eq!(interval("30d"), Some(MAX_INTERVAL));
        for s in ["", "1", "2s", "30s", "59s", "0m", "31d", "-1m", "1.5m", "18446744073709551615d", "é"] {
            assert_eq!(interval(s), None, "{s}");
        }
    }
}
