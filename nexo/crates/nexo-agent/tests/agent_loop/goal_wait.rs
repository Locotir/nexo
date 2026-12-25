//! An active goal and a turn that fails: what is waited out, for how long, and what ends the wait. The clock is
//! tokio's, paused: hours pass at once.

use super::*;
use nexo_core::agent::GoalLog;
use nexo_core::jobs::{JobHandle, JobKind};
use tokio::time::Instant;

const DAY: Duration = Duration::from_secs(86_400);
const HOUR: Duration = Duration::from_secs(3_600);

/// No network: the request never left.
fn cut() -> Reply {
    let mut e = ProviderError::new(ErrorKind::Network, "no such host");
    e.no_connection = true;
    Reply::Err(e)
}

/// The server had the request and may have billed it.
fn silent() -> Reply {
    Reply::Err(ProviderError::new(ErrorKind::Network, "no answer for 300 s"))
}

fn limited(secs: u64) -> Reply {
    let mut e = ProviderError::new(ErrorKind::RateLimit, "limit reached").with_status(429);
    e.retry_after = Some(Duration::from_secs(secs));
    Reply::Err(e)
}

fn done() -> Reply {
    Reply::Events(text("all set\nGOAL DONE"))
}

/// A session with the goal set.
async fn goal(client: &Arc<Scripted>, dir: &std::path::Path, set: ToolSet) -> Running {
    let mut r = start_with(client.clone(), config(PermissionMode::Auto), None, dir, set).await;
    r.until_within(|e| matches!(e, AgentEvent::ModelLimits { .. }), DAY).await;
    r.send(AgentCommand::SetGoal { text: Some("tidy up".into()), attachments: vec![] });
    r
}

fn sleeping(e: &AgentEvent) -> bool {
    matches!(e, AgentEvent::GoalLog(GoalLog { until_ms, .. }) if *until_ms > 0)
}

async fn until_state(r: &mut Running, to: GoalState) -> Vec<AgentEvent> {
    r.until_within(|e| matches!(e, AgentEvent::Goal { state, .. } if *state == to), DAY).await
}

fn paused(why: &str) -> GoalState {
    GoalState::Paused(why.into())
}

fn waits_told(evs: &[AgentEvent]) -> Vec<String> {
    notices(evs).into_iter().filter(|n| n.starts_with("goal waits: ")).collect()
}

fn problems(evs: &[AgentEvent]) -> usize {
    evs.iter().filter(|e| matches!(e, AgentEvent::Notice { problem: Some(_), .. })).count()
}

fn requests_shown(evs: &[AgentEvent]) -> usize {
    evs.iter()
        .filter(|e| {
            matches!(e, AgentEvent::History { message, .. } if message.role == Role::User
            && !message.content.iter().any(|p| matches!(p, Part::ToolResult { .. })))
        })
        .count()
}

/// Hours later the model was asked nothing more.
async fn asked_no_more(client: &Scripted, n: usize) {
    tokio::time::sleep(6 * HOUR).await;
    assert_eq!(client.requests().len(), n);
}

#[tokio::test(start_paused = true)]
async fn a_cut_of_three_tries_is_waited_out_and_nothing_is_done_twice() {
    let d = test_tmpdir().unwrap();
    let write = Reply::Events(call("w1", "write", json!({"path": "a.rs"})));
    let client = Scripted::new(vec![write, cut(), cut(), cut(), done()]);
    let from = Instant::now();
    let mut r = goal(&client, d.path(), tools()).await;
    let evs = until_state(&mut r, GoalState::Done).await;
    let took = from.elapsed().as_secs();
    assert!((210..230).contains(&took), "30 + 60 + 120 s, not {took}");
    let reqs = client.requests();
    assert_eq!(reqs.len(), 5);
    for again in &reqs[2..] {
        assert_eq!(again.messages, reqs[1].messages, "the request that failed is asked again as it was");
    }
    assert_eq!(evs.iter().filter(|e| matches!(e, AgentEvent::ToolDone { .. })).count(), 1, "the write ran once");
    assert_eq!(requests_shown(&evs), 1, "only the goal's own request");
    // the person is told once, not once a try
    let told = waits_told(&evs);
    assert_eq!((told.len(), problems(&evs)), (1, 1), "{told:?}");
    assert!(told[0].starts_with("goal waits: network error · goes on at "), "{told:?}");
    let card =
        evs.iter().find_map(|e| if let AgentEvent::Notice { problem: Some(p), .. } = e { Some(p) } else { None });
    assert_eq!(card.unwrap().steps, ["The goal asks again by itself. Esc stops it."], "it asks nothing of the person");
    assert!(!evs.iter().any(|e| matches!(e, AgentEvent::Goal { state: GoalState::Paused(_), .. })));
    r.stop().await;
}

#[tokio::test(start_paused = true)]
async fn a_cut_that_never_ends_pauses_the_goal_after_its_tries() {
    let d = test_tmpdir().unwrap();
    let client = Scripted::new((0..20).map(|_| cut()).collect());
    let from = Instant::now();
    let mut r = goal(&client, d.path(), tools()).await;
    let evs = until_state(&mut r, paused("network error, still there after 12 tries")).await;
    assert!(from.elapsed() < 3 * HOUR);
    assert_eq!((waits_told(&evs).len(), problems(&evs), requests_shown(&evs)), (1, 1, 1));
    asked_no_more(&client, 13).await;
    r.stop().await;
}

#[tokio::test(start_paused = true)]
async fn a_plan_limit_is_slept_through_until_it_renews() {
    let d = test_tmpdir().unwrap();
    let client = Scripted::new(vec![limited(7200), done()]);
    client.renews.lock().unwrap().push_back(2 * HOUR);
    let from = Instant::now();
    let mut r = goal(&client, d.path(), tools()).await;
    let evs = r.until_within(sleeping, DAY).await;
    let Some(AgentEvent::GoalLog(log)) = evs.last() else { unreachable!() };
    assert_eq!(log.wait.as_deref(), Some("plan limit reached"));
    assert!(waits_told(&evs)[0].starts_with("goal waits: plan limit reached · goes on at "), "{:?}", notices(&evs));
    assert_eq!(client.requests().len(), 1);
    until_state(&mut r, GoalState::Done).await;
    let took = from.elapsed().as_secs();
    assert!((7260..7275).contains(&took), "two hours and a minute, not {took}");
    assert_eq!(client.requests().len(), 2);
    r.stop().await;
}

#[tokio::test(start_paused = true)]
async fn a_plan_that_is_reset_ahead_of_its_hour_ends_the_wait() {
    // (what the reads of the plan say, the seconds until the goal goes on)
    let cases = [
        (vec![Some(false), None, Some(false), Some(true)], 1800..1815),
        // the limit is one the meters do not show: they say nothing about it
        (vec![Some(true); 12], 7260..7275),
    ];
    for (reads, wants) in cases {
        let d = test_tmpdir().unwrap();
        let client = Scripted::new(vec![limited(7200), done()]);
        client.renews.lock().unwrap().push_back(2 * HOUR);
        client.opens.lock().unwrap().extend(reads.clone());
        let from = Instant::now();
        let mut r = goal(&client, d.path(), tools()).await;
        until_state(&mut r, GoalState::Done).await;
        let took = from.elapsed().as_secs();
        assert!(wants.contains(&took), "{reads:?}: {wants:?}, not {took}");
        assert_eq!(client.requests().len(), 2);
        r.stop().await;
    }
}

#[tokio::test(start_paused = true)]
async fn a_request_that_may_be_billed_again_is_not_repeated_by_the_goal() {
    use nexo_core::config::Billing;
    // an error inside a reply: the provider had taken the request
    let inside = || Reply::Events(vec![StreamEvent::Error(ProviderError::new(ErrorKind::Overloaded, "overloaded"))]);
    let refused = || Reply::Err(ProviderError::new(ErrorKind::Overloaded, "overloaded").with_status(529));
    // a gateway gave up waiting: the server behind it may have answered
    let gateway = || Reply::Err(ProviderError::new(ErrorKind::Server, "gateway timeout").with_status(504));
    // how the request fails, how it is billed, how often it is asked
    type Case = (fn() -> Reply, Billing, usize);
    let cases: [Case; 8] = [
        (silent, Billing::Api, 1),
        (silent, Billing::Plan, 2),
        (silent, Billing::Local, 2),
        (inside, Billing::Api, 1),
        (inside, Billing::Plan, 2),
        (refused, Billing::Api, 2),
        (gateway, Billing::Api, 1),
        (gateway, Billing::Plan, 2),
    ];
    for (failure, billing, asked) in cases {
        let d = test_tmpdir().unwrap();
        let client = Scripted::new(vec![failure(), done()]);
        let mut cfg = config(PermissionMode::Auto);
        cfg.providers.get_mut("mock").unwrap().billing = Some(billing);
        let mut r = start_with(client.clone(), cfg, None, d.path(), tools()).await;
        r.until_within(|e| matches!(e, AgentEvent::ModelLimits { .. }), DAY).await;
        r.send(AgentCommand::SetGoal { text: Some("tidy up".into()), attachments: vec![] });
        until_state(&mut r, if asked == 1 { paused("the turn failed") } else { GoalState::Done }).await;
        asked_no_more(&client, asked).await;
        r.stop().await;
    }
}

#[tokio::test(start_paused = true)]
async fn a_limit_still_there_is_read_again_and_not_for_ever() {
    let d = test_tmpdir().unwrap();
    let client = Scripted::new((0..9).map(|_| limited(7200)).collect());
    client.renews.lock().unwrap().extend([2 * HOUR, HOUR, HOUR, HOUR]);
    let from = Instant::now();
    let mut r = goal(&client, d.path(), tools()).await;
    let evs = until_state(&mut r, paused("the plan limit is still there after 3 waits")).await;
    let took = from.elapsed().as_secs();
    assert!((14_580..14_620).contains(&took), "2 h, 1 h and 1 h with their minutes, not {took}");
    assert_eq!((waits_told(&evs).len(), problems(&evs)), (3, 1), "each wait has its own hour");
    asked_no_more(&client, 4).await;
    r.stop().await;
}

#[tokio::test(start_paused = true)]
async fn a_wait_of_minutes_on_a_plan_login_is_a_busy_server_not_a_spent_plan() {
    use nexo_core::auth::{set_in, Credential};
    let d = test_tmpdir().unwrap();
    let store = d.path().join("auth.json");
    let metadata = [("flow".to_string(), "claude".to_string())].into();
    let cred = Credential::Oauth { access: "tok".into(), refresh: "r".into(), expires: u64::MAX / 4, metadata };
    set_in(&store, "plan-login", cred).unwrap();
    let mut cfg = ProviderConfig::new("anthropic", "https://api.anthropic.com", None);
    (cfg.login, cfg.auth) = (Some("claude".into()), Some("plan-login".into()));
    let client = Scripted::new(vec![limited(300), limited(300), limited(300), limited(300), done()]);
    *client.login.lock().unwrap() = Some((store, cfg));
    let mut r = goal(&client, d.path(), tools()).await;
    let evs = until_state(&mut r, GoalState::Done).await;
    assert!(!evs.iter().any(|e| matches!(e, AgentEvent::Goal { state: GoalState::Paused(_), .. })));
    let told = waits_told(&evs);
    assert_eq!(told.len(), 1, "{told:?}");
    assert!(told[0].starts_with("goal waits: rate limited · goes on at "), "{told:?}");
    assert_eq!(client.requests().len(), 5);
    r.stop().await;
}

#[tokio::test(start_paused = true)]
async fn a_key_that_is_billed_and_a_login_that_ended_pause_at_once() {
    let ended = Reply::Err(ProviderError::new(ErrorKind::Auth, "the login has ended").with_status(401));
    for reply in [limited(7200), ended] {
        let d = test_tmpdir().unwrap();
        let client = Scripted::new(vec![reply, done()]);
        let mut r = goal(&client, d.path(), tools()).await;
        let evs = until_state(&mut r, paused("the turn failed")).await;
        assert!(waits_told(&evs).is_empty());
        asked_no_more(&client, 1).await;
        r.stop().await;
    }
}

#[tokio::test(start_paused = true)]
async fn esc_and_goal_pause_end_the_wait() {
    for (stop, why) in [(AgentCommand::Interrupt, "interrupted"), (AgentCommand::PauseGoal, "paused by you")] {
        let d = test_tmpdir().unwrap();
        let client = Scripted::new(vec![cut(), done()]);
        let mut r = goal(&client, d.path(), tools()).await;
        r.until_within(sleeping, DAY).await;
        r.send(stop);
        let evs = until_state(&mut r, paused(why)).await;
        let Some(log) = evs.iter().rev().find_map(|e| if let AgentEvent::GoalLog(l) = e { Some(l) } else { None })
        else {
            panic!("the log is sent")
        };
        assert_eq!((log.until_ms, log.wait.as_deref()), (0, None), "{why}");
        asked_no_more(&client, 1).await;
        r.stop().await;
    }
}

#[tokio::test(start_paused = true)]
async fn a_message_of_the_person_or_goal_resume_ends_the_wait_and_asks_at_once() {
    let words = || AgentCommand::Submit { text: "use the other port".into(), attachments: vec![] };
    for (go, shown) in [(words(), 1), (AgentCommand::ResumeGoal, 0)] {
        let d = test_tmpdir().unwrap();
        let client = Scripted::new(vec![limited(7200), done()]);
        client.renews.lock().unwrap().push_back(2 * HOUR);
        let mut r = goal(&client, d.path(), tools()).await;
        r.until_within(sleeping, DAY).await;
        let from = Instant::now();
        r.send(go);
        let evs = until_state(&mut r, GoalState::Done).await;
        assert!(from.elapsed() < Duration::from_secs(5));
        assert_eq!(requests_shown(&evs), shown);
        let reqs = client.requests();
        assert_eq!(reqs[1].messages.iter().any(|m| m.text().contains("use the other port")), shown == 1);
        // the hour of the wait that ended brings no second request
        asked_no_more(&client, 2).await;
        r.stop().await;
    }
}

/// Starts two jobs that the test ends.
struct TwoJobs(Arc<Mutex<Vec<JobHandle>>>);

#[async_trait]
impl Tool for TwoJobs {
    fn name(&self) -> &str {
        "two_jobs"
    }
    fn spec(&self) -> ToolSpec {
        ToolSpec { name: "two_jobs".into(), description: "fake".into(), parameters: json!({"type": "object"}) }
    }
    fn kind(&self) -> ToolKind {
        ToolKind::Read
    }
    fn summary(&self, _: &Value) -> String {
        "two jobs".into()
    }
    async fn run(&self, _: Value, ctx: &ToolContext) -> ToolOutput {
        let two = ["build one", "build two"].map(|l| ctx.jobs.start(JobKind::Shell, l));
        self.0.lock().unwrap().extend(two);
        ToolOutput::ok("started")
    }
}

#[tokio::test(start_paused = true)]
async fn two_jobs_that_end_during_the_wait_go_with_the_one_request_after_it() {
    let d = test_tmpdir().unwrap();
    let jobs = Arc::new(Mutex::new(Vec::new()));
    let client = Scripted::new(vec![Reply::Events(call("j", "two_jobs", json!({}))), cut(), done()]);
    let mut r = goal(&client, d.path(), tools().with(Arc::new(TwoJobs(jobs.clone())))).await;
    r.until_within(sleeping, DAY).await;
    let from = Instant::now();
    let two = std::mem::take(&mut *jobs.lock().unwrap());
    assert_eq!(two.len(), 2);
    for j in two {
        j.finish(true, "exit 0");
        tokio::time::sleep(Duration::from_secs(5)).await;
    }
    assert_eq!(client.requests().len(), 2, "a job that ends starts nothing while the goal waits");
    until_state(&mut r, GoalState::Done).await;
    assert!((28..35).contains(&from.elapsed().as_secs()));
    let reqs = client.requests();
    let notes: Vec<String> =
        reqs[2].messages.iter().map(Message::text).filter(|t| t.contains("[background jobs ended]")).collect();
    assert_eq!(notes.len(), 1);
    assert!(notes[0].contains("build one") && notes[0].contains("build two"), "{}", notes[0]);
    asked_no_more(&client, 3).await;
    r.stop().await;
}

#[tokio::test(start_paused = true)]
async fn a_reply_cut_half_way_is_kept_and_the_goal_goes_on_after_it() {
    let d = test_tmpdir().unwrap();
    let half = vec![
        StreamEvent::TextDelta("half a reply".into()),
        StreamEvent::Error(ProviderError::new(ErrorKind::Overloaded, "overloaded")),
    ];
    let client = Scripted::new(vec![Reply::Events(half), done()]);
    let mut cfg = config(PermissionMode::Auto);
    cfg.providers.get_mut("mock").unwrap().billing = Some(nexo_core::config::Billing::Plan);
    let mut r = start_with(client.clone(), cfg, None, d.path(), tools()).await;
    r.until_within(|e| matches!(e, AgentEvent::ModelLimits { .. }), DAY).await;
    r.send(AgentCommand::SetGoal { text: Some("tidy up".into()), attachments: vec![] });
    until_state(&mut r, GoalState::Done).await;
    let reqs = client.requests();
    assert_eq!(reqs.len(), 2);
    let said = |t: &str| reqs[1].messages.iter().filter(|m| m.text().contains(t)).count();
    assert_eq!((said("half a reply"), said("[goal: continue]")), (1, 1));
    r.stop().await;
}

#[tokio::test(start_paused = true)]
async fn the_spend_limit_of_the_person_wins_over_the_wait() {
    let d = test_tmpdir().unwrap();
    let client = Scripted::new(vec![Reply::Events(call("r1", "read", json!({"path": "a.rs"}))), cut(), done()]);
    let mut r = goal(&client, d.path(), tools()).await;
    r.until_within(sleeping, DAY).await;
    r.send(AgentCommand::SetBudget { limit: Some(0.000_001) });
    until_state(&mut r, paused("the turn failed")).await;
    asked_no_more(&client, 2).await;
    r.stop().await;
}

#[tokio::test(start_paused = true)]
async fn a_session_closed_during_the_wait_opens_paused() {
    let d = test_tmpdir().unwrap();
    let client = Scripted::new(vec![limited(7200)]);
    client.renews.lock().unwrap().push_back(2 * HOUR);
    let mut r = goal(&client, d.path(), tools()).await;
    r.until_within(sleeping, DAY).await;
    let id = nexo_agent::session::list().into_iter().find(|m| m.cwd == d.path()).expect("the session is saved").id;
    r.stop().await;
    let client = Scripted::new(vec![]);
    let mut r = start(client.clone(), config(PermissionMode::Auto), Some(id), d.path()).await;
    until_state(&mut r, paused("session reopened")).await;
    asked_no_more(&client, 0).await;
    r.stop().await;
}
