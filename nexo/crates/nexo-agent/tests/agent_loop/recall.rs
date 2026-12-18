use super::*;

#[tokio::test]
async fn recall_brings_back_a_message_exactly_and_only_the_curator_offers_it() {
    let d = test_tmpdir().unwrap();
    let client = Scripted::new(vec![
        Reply::Events(call("c1", "read", json!({"path": "a.rs"}))),
        Reply::Events(call("c2", "recall", json!({"message": "m00003"}))),
        Reply::Events(text("done")),
    ]);
    let mut cfg = config(PermissionMode::Ask);
    cfg.context.policy = "curator".into();
    // the tool goes with the directives (an instruction the model gets only with the curator)
    cfg.context.curator_spec = "directives=1".into();
    let set = tools().with(Arc::new(nexo_tools::recall::Recall));
    let mut r = start_with(client.clone(), cfg, None, d.path(), set).await;
    r.next().await;
    r.send(AgentCommand::Submit { text: "read a".into(), attachments: vec![] });
    let evs = r.turn().await;
    assert_eq!(end_of(&evs), TurnEnd::Done);
    let reqs = client.requests();
    assert!(reqs[0].tools.iter().any(|t| t.name == "recall"), "the curator with directives offers recall");
    let last = reqs[2].messages.last().unwrap();
    match &last.content[0] {
        Part::ToolResult { call_id, content, is_error, .. } => {
            assert_eq!(call_id, "c2");
            let got = nexo_core::message::result_text(content);
            assert_eq!(got, "m00003 (the output of read, call_id=c1), as it was:\nread:a.rs", "{got}");
            assert!(!is_error);
        }
        _ => panic!(),
    }
    r.stop().await;
}

#[tokio::test]
async fn the_curator_offers_recall_and_recall_0_offers_the_tools_of_the_other_policies() {
    for (spec, offered) in [("", true), ("recall=0", false)] {
        let d = test_tmpdir().unwrap();
        let client = Scripted::new(vec![Reply::Events(text("done"))]);
        let mut cfg = config(PermissionMode::Ask);
        cfg.context.policy = "curator".into();
        cfg.context.curator_spec = spec.into();
        let set = tools().with(Arc::new(nexo_tools::recall::Recall));
        let mut r = start_with(client.clone(), cfg, None, d.path(), set).await;
        r.next().await;
        r.send(AgentCommand::Submit { text: "hi".into(), attachments: vec![] });
        let evs = r.turn().await;
        assert_eq!(end_of(&evs), TurnEnd::Done);
        let reqs = client.requests();
        assert_eq!(reqs[0].tools.iter().any(|t| t.name == "recall"), offered, "spec {spec:?}");
        r.stop().await;
    }
}

#[tokio::test]
async fn a_sub_agent_recalls_the_conversation_that_sent_it_and_the_agent_recalls_from_its_lane() {
    let d = test_tmpdir().unwrap();
    let client = Scripted::new(vec![
        Reply::Events(call("t1", "task", json!({"agent": "explore", "prompt": "where is parsing done?"}))),
        // the sub-agent reads what the person asked of the agent that sent it, then reports
        Reply::Events(call("s1", "recall", json!({"message": "p:m00001"}))),
        Reply::Events(text("parsing is in src/parse.rs:12")),
        // the report names the lane: the agent reads from it what the sub-agent was answered
        Reply::Events(call("c2", "recall", json!({"message": "a1:m00003"}))),
        Reply::Events(text("done")),
    ]);
    let mut cfg = config(PermissionMode::Ask);
    cfg.context.policy = "curator".into();
    let set = tools().with(Arc::new(nexo_tools::recall::Recall));
    let mut r = start_with(client.clone(), cfg, None, d.path(), set).await;
    r.next().await;
    r.send(AgentCommand::Submit { text: "where do we parse?".into(), attachments: vec![] });
    let evs = r.turn().await;
    assert_eq!(end_of(&evs), TurnEnd::Done);
    let reqs = client.requests();
    assert_eq!(reqs.len(), 5);
    let output = |m: &Message| match m.content.first() {
        Some(Part::ToolResult { content, .. }) => nexo_core::message::result_text(content),
        other => panic!("{other:?}"),
    };
    // the sub-agent is told how far the conversation reads: the person's request and the call that started it
    let task = reqs[1].messages[0].text();
    assert!(
        task.contains("where is parsing done?") && task.contains("`recall p:m00002` is its last message"),
        "{task}"
    );
    let read = output(reqs[2].messages.last().unwrap());
    assert!(read.starts_with("p:m00001, as it was:\n") && read.ends_with("where do we parse?"), "{read}");
    // only the report enters the conversation, and it names the lane
    let report = evs.iter().find_map(|e| match e {
        AgentEvent::ToolDone { id, output, .. } if id == "t1" => Some(output.content.clone()),
        _ => None,
    });
    let report = report.unwrap();
    assert!(report.starts_with("parsing is in src/parse.rs:12"), "{report}");
    assert!(report.ends_with("[lane a1: 4 messages kept, recall a1:m00001 to a1:m00004]"), "{report}");
    assert_eq!(output(reqs[3].messages.last().unwrap()), report);
    // what the agent asks of the lane comes from the file the sub-agent wrote
    let back = output(reqs[4].messages.last().unwrap());
    assert_eq!(back, format!("a1:m00003 (the output of recall, call_id=s1), as it was:\n{read}"));
    r.stop().await;
}
