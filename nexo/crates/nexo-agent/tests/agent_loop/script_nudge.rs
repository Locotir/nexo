#[cfg(unix)]
use super::*;

/// Runs `n` calls of `echo -n <i>` (one shape, different outputs) and gives what the model was sent last.
#[cfg(unix)]
async fn sent_after(n: usize, cmd: &str, on: bool) -> String {
    let d = test_tmpdir().unwrap();
    let mut replies: Vec<Reply> = (0..n)
        .map(|i| Reply::Events(call(&format!("c{i}"), "bash", json!({"command": format!("{cmd} {i}")}))))
        .collect();
    replies.push(Reply::Events(text("ok")));
    let client = Scripted::new(replies);
    let mut cfg = config(PermissionMode::Auto);
    cfg.agent.script_nudge = on;
    let set = tools().with(Arc::new(nexo_tools::bash::Bash));
    let mut r = start_with(client.clone(), cfg, None, d.path(), set).await;
    r.next().await;
    r.send(AgentCommand::Submit { text: "go".into(), attachments: vec![] });
    r.turn().await;
    let s = format!("{:?}", client.requests().last().expect("a request").messages);
    r.stop().await;
    s
}

#[cfg(unix)]
#[tokio::test]
async fn the_third_repeat_gets_one_note_naming_the_shape() {
    let s = sent_after(5, "echo -n", true).await;
    assert_eq!(s.matches("3rd time this turn: echo.").count(), 1, "{s}");
}

#[cfg(unix)]
#[tokio::test]
async fn two_repeats_say_nothing() {
    let s = sent_after(2, "echo -n", true).await;
    assert!(!s.contains("time this turn"), "{s}");
}

#[cfg(unix)]
#[tokio::test]
async fn with_script_nudge_off_nothing_is_added() {
    let s = sent_after(5, "echo -n", false).await;
    assert!(!s.contains("time this turn"), "{s}");
}

#[cfg(unix)]
#[tokio::test]
async fn sleeps_never_get_the_note() {
    let s = sent_after(4, "sleep 0.0", true).await;
    assert!(!s.contains("time this turn"), "{s}");
}

#[test]
fn script_nudge_is_on_by_default() {
    assert!(nexo_core::config::AgentConfig::default().script_nudge);
}
