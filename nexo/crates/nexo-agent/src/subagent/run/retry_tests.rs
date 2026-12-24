use super::*;
use nexo_core::model_client::ModelClient;
use nexo_core::provider::EventStream;
use std::sync::Mutex;

struct Failing {
    delay: Duration,
    ceiling: Duration,
    in_stream: bool,
    attempts: Mutex<Vec<tokio::time::Instant>>,
}

#[async_trait]
impl ModelClient for Failing {
    async fn stream(&self, _: &ProviderConfig, _: &ModelRequest, retries: u32) -> Result<EventStream, ProviderError> {
        assert_eq!(retries, 0, "only the round may retry");
        self.attempts.lock().unwrap().push(tokio::time::Instant::now());
        let mut e = ProviderError::new(ErrorKind::RateLimit, "busy");
        e.retry_after = Some(self.delay);
        if self.in_stream {
            Ok(Box::pin(futures::stream::iter(vec![StreamEvent::TextDelta("partial".into()), StreamEvent::Error(e)])))
        } else {
            Err(e)
        }
    }
    fn worth_retrying(&self, e: &ProviderError) -> bool {
        e.is_retryable() && e.retry_after.is_none_or(|delay| delay <= self.ceiling)
    }
}

fn worker(client: Arc<Failing>) -> SubAgent {
    SubAgent::new(
        client,
        Target::new("p", ProviderConfig::default(), "m"),
        &ToolSet::new(),
        Vec::new(),
        Default::default(),
    )
}

#[tokio::test]
async fn retry_budget_and_server_delay_apply_before_and_during_stream() {
    for in_stream in [false, true] {
        let delay = Duration::from_millis(30);
        let client =
            Arc::new(Failing { delay, ceiling: Duration::from_secs(120), in_stream, attempts: Mutex::new(vec![]) });
        let ctx = ToolContext::new(std::env::temp_dir());
        let out = worker(client.clone()).run(json!({"prompt":"test", "agent":"explore"}), &ctx).await;
        assert!(out.is_error);
        let attempts = client.attempts.lock().unwrap();
        assert_eq!(attempts.len(), 4);
        for pair in attempts.windows(2) {
            assert!(pair[1].duration_since(pair[0]) >= delay);
        }
    }
}

#[test]
fn server_wait_is_never_shortened() {
    let mut e = ProviderError::new(ErrorKind::RateLimit, "busy");
    for seconds in [60, 120, 600] {
        e.retry_after = Some(Duration::from_secs(seconds));
        assert_eq!(retry_wait(&e, 1), Duration::from_secs(seconds));
    }
    e.retry_after = None;
    assert_eq!(retry_wait(&e, 1), Duration::from_secs(4));
}

#[tokio::test]
async fn long_retry_after_obeys_ceiling_and_cancellation() {
    for seconds in [60, 120, 600] {
        let client = Arc::new(Failing {
            delay: Duration::from_secs(seconds),
            ceiling: Duration::from_secs(120),
            in_stream: false,
            attempts: Mutex::new(vec![]),
        });
        let ctx = ToolContext::new(std::env::temp_dir());
        let cancel = ctx.cancel.clone();
        let cancel_task = tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(40)).await;
            cancel.cancel();
        });
        let out = worker(client.clone()).run(json!({"prompt":"test", "agent":"explore"}), &ctx).await;
        cancel_task.abort();
        assert!(out.is_error);
        assert_eq!(client.attempts.lock().unwrap().len(), 1, "retry after {seconds}s");
        if seconds <= 120 {
            assert!(ctx.cancel.is_cancelled());
        } else {
            assert!(!ctx.cancel.is_cancelled());
        }
    }
}

/// Fails as a login that was not renewed `fails` times, then writes its report.
struct NotRenewed {
    fails: usize,
    asked: Mutex<usize>,
}

#[async_trait]
impl ModelClient for NotRenewed {
    async fn stream(&self, _: &ProviderConfig, _: &ModelRequest, _: u32) -> Result<EventStream, ProviderError> {
        let mut asked = self.asked.lock().unwrap();
        *asked += 1;
        if *asked <= self.fails {
            let mut e = ProviderError::new(ErrorKind::Login, "the sign-in server failed");
            e.retry_after = Some(Duration::ZERO);
            return Err(e);
        }
        let report = vec![StreamEvent::TextDelta("three callers found".into()), StreamEvent::Done];
        Ok(Box::pin(futures::stream::iter(report)))
    }
}

#[tokio::test]
async fn a_login_that_was_not_renewed_is_waited_for_on_every_backend() {
    let mut codex = ProviderConfig::default();
    codex.extra.insert("omit_max_tokens".into(), toml::Value::Boolean(true));
    assert!(uncapped(&codex));
    for cfg in [ProviderConfig::default(), codex] {
        for (fails, works) in [(2, true), (9, false)] {
            let client = Arc::new(NotRenewed { fails, asked: Mutex::new(0) });
            let target = Target::new("p", cfg.clone(), "m");
            let sub = SubAgent::new(client.clone(), target, &ToolSet::new(), Vec::new(), Default::default());
            let ctx = ToolContext::new(std::env::temp_dir());
            let out = sub.run(json!({"prompt":"test", "agent":"explore"}), &ctx).await;
            assert_eq!(!out.is_error, works, "{out:?}");
            assert_eq!(out.content.contains("three callers found"), works, "{out:?}");
            assert_eq!(*client.asked.lock().unwrap(), if works { 3 } else { 2 + ROUND_RETRIES as usize });
        }
    }
}

/// Fails with the error until `back` after its first try, as on a PC that has just woken from sleep; then reports.
struct Waking {
    back: Duration,
    error: ProviderError,
    tries: Mutex<Vec<tokio::time::Instant>>,
}

#[async_trait]
impl ModelClient for Waking {
    async fn stream(&self, _: &ProviderConfig, _: &ModelRequest, _: u32) -> Result<EventStream, ProviderError> {
        let mut tries = self.tries.lock().unwrap();
        tries.push(tokio::time::Instant::now());
        if tries[0].elapsed() < self.back {
            return Err(self.error.clone());
        }
        let report = vec![StreamEvent::TextDelta("three callers found".into()), StreamEvent::Done];
        Ok(Box::pin(futures::stream::iter(report)))
    }
}

/// Whether a sub-agent on `cfg` reports, and the seconds from its first try to each of the others.
async fn after_waking(cfg: &ProviderConfig, error: &ProviderError, back: u64) -> (bool, Vec<u64>) {
    let client = Arc::new(Waking { back: Duration::from_secs(back), error: error.clone(), tries: Mutex::new(vec![]) });
    let target = Target::new("p", cfg.clone(), "m");
    let sub = SubAgent::new(client.clone(), target, &ToolSet::new(), Vec::new(), Default::default());
    let ctx = ToolContext::new(std::env::temp_dir());
    let out = sub.run(json!({"prompt":"test", "agent":"explore"}), &ctx).await;
    let tries = client.tries.lock().unwrap();
    let at = tries[1..].iter().map(|t| t.duration_since(tries[0]).as_secs()).collect();
    (!out.is_error && out.content.contains("three callers found"), at)
}

#[tokio::test(start_paused = true)]
async fn a_network_that_needs_half_a_minute_after_a_sleep_does_not_end_a_sub_agent() {
    let mut chatgpt = ProviderConfig::default();
    chatgpt.extra.insert("omit_max_tokens".into(), toml::Value::Boolean(true));
    assert!(uncapped(&chatgpt));
    let login = ProviderError::new(ErrorKind::Login, "the sign-in server could not be reached");
    let mut unreached = ProviderError::new(ErrorKind::Network, "no such host");
    unreached.no_connection = true;
    for cfg in [&ProviderConfig::default(), &chatgpt] {
        for error in [&login, &unreached] {
            for back in [3, 20, 25, 30] {
                let (works, at) = after_waking(cfg, error, back).await;
                assert!(works, "{error:?} {back} s: {at:?}");
            }
            // one that does not come back ends it, a minute later
            assert_eq!(after_waking(cfg, error, 3600).await, (false, vec![4, 12, 28, 60]));
        }
    }
    // a server of this machine that is switched off: as before
    let ollama = ProviderConfig::new("openai-chat", "http://localhost:11434/v1", None);
    assert_eq!(after_waking(&ollama, &unreached, 3600).await, (false, vec![4, 12, 28]));
    // a request the server may have got: as before, and never again to a backend that may still be writing
    let cut = ProviderError::new(ErrorKind::Network, "connection reset");
    assert_eq!(after_waking(&ProviderConfig::default(), &cut, 3600).await, (false, vec![4, 12, 28]));
    assert_eq!(after_waking(&chatgpt, &cut, 3600).await, (false, vec![]));
}
