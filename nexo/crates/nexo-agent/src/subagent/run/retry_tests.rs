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
