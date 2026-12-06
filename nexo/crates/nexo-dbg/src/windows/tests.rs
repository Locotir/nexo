use super::*;

#[test]
fn both_timeout_errors_mean_still_running() {
    assert!(is_timeout(121), "ERROR_SEM_TIMEOUT is what Windows gives a timed-out WaitForDebugEvent");
    assert!(is_timeout(258), "WAIT_TIMEOUT is what wine gives");
    assert!(!is_timeout(6) && !is_timeout(5) && !is_timeout(0));
}
