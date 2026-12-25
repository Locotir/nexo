//! What an active goal does when a turn fails: a failure that passes by itself is waited out and the same request is
//! asked again; any other pauses the goal. The goal stays active meanwhile (the session file says nothing new, so a
//! session closed during the wait opens paused, as any goal found at work). The loop's one-second tick wakes it by
//! the wall clock, so a suspend changes nothing; a clock set back does not make the wait longer than it was planned.

use super::*;

/// The wait after the `n`th failure in a row (from 1): 30 s, then twice the last, up to [`PASS_MAX`].
fn pass_wait(n: u32) -> Duration {
    Duration::from_secs(30 << (n.clamp(1, 6) - 1)).min(PASS_MAX)
}
/// The longest wait between two tries. A server that asks for more than this is not a failure that passes soon.
const PASS_MAX: Duration = Duration::from_secs(15 * 60);
/// Tries after failures in a row with no reply between them: with [`PASS_MAX`], under three hours of waits in all.
pub(in crate::turn) const PASS_TRIES: u32 = 12;
/// Added to the hour a plan renews at.
const LIMIT_MARGIN: Duration = Duration::from_secs(60);
/// Waits for a plan's renewal in a row with no reply between them.
pub(in crate::turn) const LIMIT_WAITS: u32 = 3;
/// A renewal further away than this is not waited for.
const LIMIT_MAX: Duration = Duration::from_secs(8 * 24 * 60 * 60);
/// The longest the read of the plan's renewal may hold the end of the turn.
const LIMIT_READ: Duration = Duration::from_secs(10);
/// How often the plan is read during a wait for it: it can be reset ahead of its hour.
const PLAN_LOOK: Duration = Duration::from_secs(10 * 60);

/// The provider's error that ended a turn, as far as the goal needs it.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(in crate::turn) struct Failure {
    pub(in crate::turn) kind: ErrorKind,
    /// The wait the server asked for.
    pub(in crate::turn) asked: Option<Duration>,
    /// The time left until the limit of the plan ends (`ModelClient::limit_ends`): subscription logins only.
    pub(in crate::turn) renews: Option<Duration>,
    /// The server may have taken the request, and bills this key per token: asking again may cost it once more.
    pub(in crate::turn) billed: bool,
}

/// The failures in a row with no reply of the model between them.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub(in crate::turn) struct GoalTries {
    pub(in crate::turn) passing: u32,
    pub(in crate::turn) limits: u32,
    /// What the last one was: the same again is not told again.
    last: Option<ErrorKind>,
}

/// An active goal waiting to ask again.
#[derive(Debug, Clone, Default, PartialEq)]
pub(in crate::turn) struct GoalSleep {
    /// When it goes on (unix ms, the wall clock).
    pub(in crate::turn) until_ms: i64,
    /// How long that was when the wait began.
    wait: Duration,
    /// The same kind of failure as the one before: the person and the hooks know of it.
    pub(in crate::turn) again: bool,
    pub(in crate::turn) why: &'static str,
    /// The provider whose plan it waits for: another one is never used in its place without the person.
    pub(in crate::turn) plan_of: Option<String>,
    /// The turn that failed was a loop's or a monitor's: its request is theirs, and is not asked again.
    pub(in crate::turn) not_ours: bool,
    /// When the plan is read next (unix ms), and whether a read of this wait found it spent.
    look_ms: i64,
    spent: bool,
}

/// What a failure leads to.
#[derive(Debug, PartialEq)]
enum Fate {
    /// It passes by itself: ask again after a growing wait.
    Passes,
    /// The plan of a subscription login is used up until then.
    Renews(Duration),
    /// Only the person can go on from it.
    Ends,
}

impl Failure {
    /// Whether the goal waits this one out, after `tries`.
    fn waited_out(&self, tries: &GoalTries) -> bool {
        match self.fate() {
            Fate::Ends => false,
            Fate::Passes => tries.passing < PASS_TRIES,
            Fate::Renews(_) => tries.limits < LIMIT_WAITS,
        }
    }

    fn fate(&self) -> Fate {
        if self.billed {
            return Fate::Ends;
        }
        let soon = self.asked.is_none_or(|d| d <= PASS_MAX);
        match (self.kind, self.renews) {
            (ErrorKind::RateLimit, Some(left)) if left <= LIMIT_MAX => Fate::Renews(left),
            (ErrorKind::RateLimit, Some(_)) => Fate::Ends,
            (
                ErrorKind::Network
                | ErrorKind::Overloaded
                | ErrorKind::Server
                | ErrorKind::Login
                | ErrorKind::RateLimit,
                _,
            ) if soon => Fate::Passes,
            _ => Fate::Ends,
        }
    }
}

/// The wall clock, unix ms. Under the tests' feature it moves with tokio's clock, which a test can pause.
pub(in crate::turn) fn wall_ms() -> i64 {
    let now = nexo_core::mailbox::now_ms();
    #[cfg(feature = "test-knobs")]
    let now = {
        let (shown, real) = (tokio::time::Instant::now().into_std(), Instant::now());
        now + shown.saturating_duration_since(real).as_millis() as i64
            - real.saturating_duration_since(shown).as_millis() as i64
    };
    now
}

/// Whether the goal of this session may go on by itself after a failure: not where no one can stop it or answer it
/// (`nexo -p`, a lane), not after a stop of the person.
fn may_wait(st: &State) -> bool {
    st.goal.is_some() && st.goal_state.is_active() && st.config.agent.goal_retry && !st.alone && !st.held
}

/// Tells the person the error that ends the turn, and keeps it for [`goal_failed`]. The same failure again while the
/// goal waits it out is not told again: the goal's line has the new hour. One that is waited out asks nothing of them.
pub(in crate::turn) async fn turn_failed(
    state: &Shared,
    events: &EventTx,
    client: &dyn ModelClient,
    e: &ProviderError,
    shown: bool,
    cancel: &CancellationToken,
) {
    let (may, tries, (provider, cfg, model)) = {
        let st = state.lock().await;
        (may_wait(&st), st.goal_tries, st.target.get())
    };
    let renews = if may && e.kind == ErrorKind::RateLimit {
        tokio::select! {
            r = tokio::time::timeout(LIMIT_READ, client.limit_ends(&provider, &cfg, &model, e, PASS_MAX)) => r.ok().flatten(),
            _ = cancel.cancelled() => None,
        }
    } else {
        None
    };
    // no answer, a reply cut off or an error inside one: the server had taken the request. One it refused with a status
    // is not billed, but a gateway that gave up waiting (408, 502, 504, 524) does not know what the server did
    let sent = !e.unsent() && e.status.is_none_or(|s| matches!(s, 408 | 502 | 504 | 524));
    let billed = sent && client.per_token(&provider, &cfg).await;
    let f = Failure { kind: e.kind, asked: e.retry_after, renews, billed };
    let told = may && tries.last == Some(e.kind) && f.fate() != Fate::Ends;
    if !told {
        let mut p = problem_of(state, e, shown).await;
        if may && f.waited_out(&tries) {
            p.steps = vec!["The goal asks again by itself. Esc stops it.".into()];
        }
        notice_problem(events, p);
    }
    state.lock().await.failure = Some(f);
}

/// The end of a failed turn, for an active goal: `None` when the goal waits to ask again, else why it pauses and the
/// line that says so.
pub(super) fn goal_failed(st: &mut State) -> Option<(String, String)> {
    let paused = |why: String| {
        let say = format!("goal paused: {why} · /goal resume tries again");
        Some((why, say))
    };
    let failed = || paused("the turn failed".to_string());
    let Some(f) = st.failure.take().filter(|_| may_wait(st)) else { return failed() };
    let why = f.kind.phrase();
    let again = st.goal_tries.last == Some(f.kind);
    let (wait, why, plan_of) = match f.fate() {
        Fate::Ends => return failed(),
        Fate::Passes if st.goal_tries.passing >= PASS_TRIES => {
            return paused(format!("{why}, still there after {PASS_TRIES} tries"));
        }
        Fate::Renews(_) if st.goal_tries.limits >= LIMIT_WAITS => {
            return paused(format!("the plan limit is still there after {LIMIT_WAITS} waits"));
        }
        Fate::Passes => {
            st.goal_tries.passing += 1;
            (pass_wait(st.goal_tries.passing).max(f.asked.unwrap_or_default()), why, None)
        }
        Fate::Renews(left) => {
            st.goal_tries.limits += 1;
            (left + LIMIT_MARGIN, "plan limit reached", Some(st.target.get().0))
        }
    };
    st.goal_tries.last = Some(f.kind);
    let now = wall_ms();
    let until_ms = now + wait.as_millis() as i64;
    // each wait for a plan has an hour of its own to tell
    let tell = !again || plan_of.is_some();
    st.goal_sleep = Some(GoalSleep { until_ms, wait, again, why, plan_of, ..Default::default() });
    // a message that waits runs now and ends the wait: there is no hour to tell
    if tell && st.inbox.is_empty() {
        let at = nexo_core::clock::local_when(until_ms, now);
        notice(&st.events, Level::Info, format!("goal waits: {why} · goes on at {at}"));
    }
    emit_goal(st);
    None
}

/// The person stopped or rewound the session while the goal waited: it pauses, as when a turn is interrupted.
pub(in crate::turn) fn stop_wait(st: &mut State) {
    if st.goal_sleep.is_some() {
        let say = "goal paused: interrupted · /goal resume goes on".to_string();
        goal_to(st, GoalState::Paused("interrupted".into()), say);
    }
}

/// A request starts: the wait is over.
pub(in crate::turn) fn end_wait(st: &mut State) {
    if st.goal_sleep.take().is_some() {
        emit_goal(st);
    }
}

/// Whether the plan the goal waits for was reset ahead of its hour. It is read now and then, off this loop. Only a plan
/// that a read of the same wait found spent can turn out to have room: a limit its meters do not show says nothing.
async fn plan_reset(rt: &mut Runtime) -> bool {
    let (of, read) = match rt.plan_look.take_if(|(_, l)| l.is_finished()) {
        Some((of, l)) => (of, l.await.ok().flatten()),
        None => (0, None),
    };
    let mut st = rt.state.lock().await;
    let Some(sleep) = st.goal_sleep.as_mut().filter(|s| s.plan_of.is_some()) else { return false };
    // a read that was still under way when the wait before this one ended says nothing of this one
    match read.filter(|_| of == sleep.until_ms) {
        Some(false) => sleep.spent = true,
        Some(true) if sleep.spent => return true,
        _ => {}
    }
    let now = wall_ms();
    if rt.plan_look.is_none() && now >= sleep.look_ms {
        sleep.look_ms = now + PLAN_LOOK.as_millis() as i64;
        let hour = sleep.until_ms;
        let (client, (provider, cfg, model)) = (st.client.clone(), st.target.get());
        let look = tokio::spawn(async move {
            let read = client.plan_open(&provider, &cfg, &model);
            tokio::time::timeout(LIMIT_READ, read).await.ok().flatten()
        });
        rt.plan_look = Some((hour, look));
    }
    false
}

/// Goes on with the goal when its hour has come: the request the failed turn left without a reply is asked again as it
/// stands, with no message added. After a reply cut half way, which the history keeps, a continuation follows, and so
/// it does after a failed turn of a loop or a monitor, whose request may have done half its work already.
pub(in crate::turn) async fn wake_goal(rt: &mut Runtime) {
    if rt.turn.is_some() {
        return;
    }
    let reset = plan_reset(rt).await;
    let again = {
        let mut st = rt.state.lock().await;
        let Some(sleep) = st.goal_sleep.clone() else { return };
        if sleep.plan_of.as_ref().is_some_and(|p| *p != st.target.get().0) {
            let why = "the provider changed during the wait".to_string();
            let say = format!("goal paused: {why} · /goal resume goes on");
            goal_to(&mut st, GoalState::Paused(why), say);
            return;
        }
        // more left than was planned: the clock was set back, and the hour is worth nothing
        let left = sleep.until_ms - wall_ms();
        if !reset && left > 0 && left <= (sleep.wait + LIMIT_MARGIN).as_millis() as i64 {
            return;
        }
        if reset {
            notice(&st.events, Level::Info, "the plan has room again ahead of its hour: the goal goes on");
        }
        let again = !sleep.not_ours
            && st.turn_start < st.history.len()
            && st.history.last().is_some_and(|m| m.role == Role::User);
        // a request of the goal's own follows: its reply does judge the goal
        st.goal_unread &= again;
        again
    };
    if again {
        rt.turn = Some(ask_again(&rt.state, rt.cancel.child_token()).await);
    } else {
        lifecycle::start_goal_request(rt).await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn failure(kind: ErrorKind, asked: Option<u64>, renews: Option<u64>) -> Failure {
        let secs = |s: Option<u64>| s.map(Duration::from_secs);
        Failure { kind, asked: secs(asked), renews: secs(renews), billed: false }
    }

    #[test]
    fn each_kind_of_error_has_one_fate() {
        use ErrorKind::*;
        for kind in [Network, Overloaded, Server, Login, RateLimit] {
            assert_eq!(failure(kind, None, None).fate(), Fate::Passes, "{kind:?}");
            assert_eq!(failure(kind, Some(900), None).fate(), Fate::Passes, "{kind:?}");
            assert_eq!(failure(kind, Some(901), None).fate(), Fate::Ends, "{kind:?}: the server asks for long");
        }
        for kind in [Auth, BadRequest, ContextLength, Parse, Cancelled, Other] {
            assert_eq!(failure(kind, None, Some(60)).fate(), Fate::Ends, "{kind:?}");
        }
        let two_hours = Fate::Renews(Duration::from_secs(7200));
        assert_eq!(failure(RateLimit, Some(7200), Some(7200)).fate(), two_hours);
        assert_eq!(failure(RateLimit, None, Some(30 * 24 * 3600)).fate(), Fate::Ends, "a month is not waited for");
    }

    #[test]
    fn the_waits_grow_to_a_quarter_of_an_hour_and_stay_under_three_hours() {
        let secs: Vec<u64> = (1..=PASS_TRIES).map(|n| pass_wait(n).as_secs()).collect();
        assert_eq!(secs[..7], [30, 60, 120, 240, 480, 900, 900]);
        assert!(secs.iter().sum::<u64>() < 3 * 3600);
    }

    /// A session with an active goal whose last request has no reply.
    async fn asked(d: &Path) -> Runtime {
        let rt = context_record_tests::runtime_in(d).await;
        {
            let mut st = rt.state.lock().await;
            st.goal = Some("ship".into());
            st.history.push(Message::user(GOAL_CONTINUE));
            st.turn_start = 0;
        }
        rt
    }

    #[tokio::test]
    #[allow(clippy::await_holding_lock)]
    async fn with_no_person_there_or_the_setting_off_a_failure_pauses_as_before() {
        let _g = crate::DATA_DIR_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        for case in ["on", "alone", "off", "held"] {
            let d = tempfile::tempdir().unwrap();
            let rt = asked(d.path()).await;
            {
                let mut st = rt.state.lock().await;
                st.alone = case == "alone";
                st.held = case == "held";
                st.config.agent.goal_retry = case != "off";
                st.failure = Some(failure(ErrorKind::Network, None, None));
            }
            goal_settle(&rt.state, TurnEnd::Error, false).await;
            let st = rt.state.lock().await;
            assert_eq!(st.goal_sleep.is_some(), case == "on", "{case}");
            let to = if case == "on" { GoalState::Active } else { GoalState::Paused("the turn failed".into()) };
            assert_eq!(st.goal_state, to, "{case}");
        }
    }

    #[tokio::test]
    #[allow(clippy::await_holding_lock)]
    async fn an_hour_that_passed_while_the_pc_slept_wakes_the_goal_and_one_to_come_does_not() {
        let _g = crate::DATA_DIR_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let d = tempfile::tempdir().unwrap();
        let mut rt = asked(d.path()).await;
        let sleep = |until_ms| {
            Some(GoalSleep {
                until_ms,
                wait: Duration::from_secs(60),
                again: false,
                why: "network error",
                ..Default::default()
            })
        };
        rt.state.lock().await.goal_sleep = sleep(wall_ms() + 60_000);
        wake_goal(&mut rt).await;
        assert!(rt.turn.is_none());
        // the hour is compared with the clock of now, not counted from when the wait began
        rt.state.lock().await.goal_sleep = sleep(wall_ms() - 8 * 3_600_000);
        wake_goal(&mut rt).await;
        rt.turn.take().expect("the goal goes on").await.unwrap();
        {
            let st = rt.state.lock().await;
            assert_eq!((st.history.len(), st.goal_sleep.is_some()), (1, false), "no message is added");
        }
        // the clock was set back a day: a wait of a minute does not become one of a day
        rt.state.lock().await.goal_sleep = sleep(wall_ms() + 24 * 3_600_000);
        wake_goal(&mut rt).await;
        rt.turn.take().expect("the goal goes on").await.unwrap();
    }

    #[tokio::test]
    #[allow(clippy::await_holding_lock)]
    async fn the_plan_waited_for_is_never_swapped_for_another_provider() {
        let _g = crate::DATA_DIR_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let d = tempfile::tempdir().unwrap();
        let mut rt = asked(d.path()).await;
        rt.state.lock().await.goal_sleep = Some(GoalSleep {
            until_ms: wall_ms() + 60_000,
            wait: Duration::from_secs(60),
            again: false,
            why: "plan limit reached",
            plan_of: Some("another".into()),
            ..Default::default()
        });
        wake_goal(&mut rt).await;
        assert!(rt.turn.is_none());
        let st = rt.state.lock().await;
        assert_eq!(st.goal_state, GoalState::Paused("the provider changed during the wait".into()));
        assert!(st.goal_sleep.is_none());
    }

    #[cfg(unix)]
    #[tokio::test]
    #[allow(clippy::await_holding_lock)]
    async fn the_hooks_hear_of_the_first_failure_of_a_kind_and_of_the_pause_not_of_each_try() {
        let _g = crate::DATA_DIR_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let d = tempfile::tempdir().unwrap();
        let mut rt = asked(d.path()).await;
        let heard = d.path().join("heard");
        rt.state.lock().await.config.hooks.push(nexo_core::config::HookConfig {
            event: "turn_end".into(),
            command: format!("echo end >> '{}'", heard.display()),
            ..Default::default()
        });
        let count = || std::fs::read_to_string(&heard).map_or(0, |t| t.lines().count());
        // (the failure, the tries before it when not those of this session, how often the hook has run after it)
        let steps = [
            (ErrorKind::Network, None, 1),
            (ErrorKind::Network, None, 1),
            (ErrorKind::Network, None, 1),
            (ErrorKind::Server, None, 2),
            (ErrorKind::Server, Some(PASS_TRIES), 3),
        ];
        for (kind, tries, runs) in steps {
            {
                let mut st = rt.state.lock().await;
                st.failure = Some(failure(kind, None, None));
                st.goal_tries.passing = tries.unwrap_or(st.goal_tries.passing);
            }
            lifecycle::on_turn_end(&mut rt, Ok(super::super::super::start::TurnResult::Ended(TurnEnd::Error))).await;
            for _ in 0..100 {
                if count() >= runs {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(50)).await;
            }
            assert_eq!(count(), runs, "{kind:?}");
        }
        assert!(matches!(rt.state.lock().await.goal_state, GoalState::Paused(_)));
        tokio::time::sleep(Duration::from_millis(300)).await;
        assert_eq!(count(), 3, "none came late");
    }
}
