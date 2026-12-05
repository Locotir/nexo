//! Keep synchronous history-sized work from pinning event consumers to a busy worker.

/// Hand the worker (including its locally queued tasks) back to Tokio while running
/// CPU work. Borrowed state stays in this task, and no future is driven or awaited
/// inside the closure: cancellation resumes at the same await boundaries as before.
/// Current-thread runtimes cannot hand off a worker, so retain their inline behavior.
pub(crate) fn run<T>(work: impl FnOnce() -> T) -> T {
    match tokio::runtime::Handle::try_current() {
        Ok(handle) if handle.runtime_flavor() == tokio::runtime::RuntimeFlavor::MultiThread => {
            tokio::task::block_in_place(work)
        }
        _ => work(),
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn outside_runtime() {
        assert_eq!(super::run(|| 42), 42);
    }

    #[tokio::test]
    async fn current_thread() {
        let mut value = 0;
        super::run(|| value += 1);
        assert_eq!(value, 1);
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 1)]
    async fn queued_consumer_runs_during_cpu_work() {
        // Run on a worker, not Runtime::block_on's external thread. Waking a
        // channel consumer immediately before CPU work reproduces the local queue.
        tokio::spawn(async {
            let (send, receive) = tokio::sync::oneshot::channel();
            let (done, completed) = std::sync::mpsc::channel();
            let consumer = tokio::spawn(async move {
                receive.await.unwrap();
                done.send(()).unwrap();
            });
            tokio::task::yield_now().await;
            send.send(()).unwrap();
            super::run(|| completed.recv_timeout(std::time::Duration::from_secs(5)).unwrap());
            consumer.await.unwrap();
        })
        .await
        .unwrap();
    }
}
