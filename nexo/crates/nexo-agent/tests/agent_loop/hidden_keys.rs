use super::*;

/// 32 characters that look drawn, made here so that no file holds a literal key. About one in a hundred of such values
/// is not known for a key (measured in `nexo_core::secrets`), 4 and 12 among them, so no test here uses them.
fn value(seed: u8) -> String {
    use std::hash::{Hash, Hasher};
    let digit = |i: u8| {
        let mut h = std::collections::hash_map::DefaultHasher::new();
        (seed, i).hash(&mut h);
        b"ABCDEFGHJKLMNPQRSTUVWXYZabcdefghijkmnopqrstuvwxyz23456789"[(h.finish() % 57) as usize] as char
    };
    (0..32).map(digit).collect()
}

/// The mask in `text`.
fn mask(text: &str) -> String {
    let from = text.find("[hidden:").unwrap_or_else(|| panic!("no mask in {text}"));
    text[from..=from + text[from..].find(']').unwrap()].to_string()
}

fn last_result(client: &Scripted) -> String {
    let req = client.requests().pop().unwrap();
    let got = req.messages.last().unwrap().content.iter().find_map(|p| match p {
        Part::ToolResult { content, .. } => Some(nexo_core::message::result_text(content)),
        _ => None,
    });
    got.unwrap()
}

fn real_tools() -> ToolSet {
    ToolSet::new()
        .with(Arc::new(nexo_tools::read::Read))
        .with(Arc::new(nexo_tools::edit::Edit))
        .with(Arc::new(nexo_tools::bash::Bash))
}

/// The key of a file goes neither to the provider, nor to the interface, nor to the session file; the model edits
/// the line that holds it through the mask, and the file keeps the key.
#[cfg(unix)]
#[tokio::test]
async fn a_key_in_a_file_stays_here_and_the_model_edits_its_line_through_the_mask() {
    nexo_core::secrets::on_for_tests();
    let d = test_tmpdir().unwrap();
    let key = value(1);
    std::fs::write(d.path().join("app.toml"), format!("name = \"x\"\napi_key = \"{key}\"\n")).unwrap();
    // the first turn only reads: the mask is learned from it, as the model would
    let client = Scripted::new(vec![
        Reply::Events(call("c1", "read", json!({"path": "app.toml"}))),
        Reply::Events(text("read")),
    ]);
    let mut r = start_with(client.clone(), config(PermissionMode::Auto), None, d.path(), real_tools()).await;
    let id = match r.next().await {
        AgentEvent::Ready { session_id, .. } => session_id,
        e => panic!("{e:?}"),
    };
    r.send(AgentCommand::Submit { text: "look at the config".into(), attachments: vec![] });
    let mut evs = r.turn().await;
    r.stop().await;
    let shown = last_result(&client);
    let m = mask(&shown);
    assert!(
        shown.contains(&format!("api_key = \"{m}\"")) && shown.contains("nexo puts the real value there"),
        "{shown}"
    );

    let old = format!("api_key = \"{m}\"");
    let next = Scripted::new(vec![
        Reply::Events(call(
            "c2",
            "edit",
            json!({"path": "app.toml", "old_string": old, "new_string": format!("{old}\nport = 9")}),
        )),
        Reply::Events(call("c3", "bash", json!({"command": "sort app.toml"}))),
        Reply::Events(call(
            "c4",
            "edit",
            json!({"path": "app.toml", "old_string": "port = 9",
            "new_string": format!("token = \"[hidden:token-{}]\"", "0".repeat(8))}),
        )),
        Reply::Events(text("done")),
    ]);
    let mut r = start_with(next.clone(), config(PermissionMode::Auto), Some(id.clone()), d.path(), real_tools()).await;
    r.send(AgentCommand::Submit { text: "add a port".into(), attachments: vec![] });
    evs.extend(r.turn().await);
    r.stop().await;
    let file = std::fs::read_to_string(d.path().join("app.toml")).unwrap();
    assert_eq!(file, format!("name = \"x\"\napi_key = \"{key}\"\nport = 9\n"), "the key is kept, no mask is written");
    let refused = last_result(&next);
    assert!(refused.contains("The call did not run"), "{refused}");
    let ran = format!("{:?}", next.requests()[2].messages.last().unwrap());
    assert!(ran.contains(&m), "{ran}");

    for req in client.requests().iter().chain(next.requests().iter()) {
        assert!(!format!("{:?}", req.messages).contains(&key), "the provider got the key");
    }
    assert!(!format!("{evs:?}").contains(&key), "an event holds the key");
    let session = data_dir().join("sessions").join(format!("{id}.jsonl"));
    let saved = std::fs::read_to_string(&session).unwrap();
    assert!(saved.contains(&m) && !saved.contains(&key), "the session file holds the key");
}

/// A file the person attaches is a file: its key is masked. What the person types goes as typed.
#[tokio::test]
async fn an_attached_file_is_masked_and_the_persons_own_words_are_not() {
    nexo_core::secrets::on_for_tests();
    let d = test_tmpdir().unwrap();
    let (key, typed) = (value(2), value(3));
    std::fs::write(d.path().join("conf.env"), format!("SERVICE_TOKEN={key}\n")).unwrap();
    let client = Scripted::new(vec![Reply::Events(text("ok"))]);
    let mut r = start(client.clone(), config(PermissionMode::Ask), None, d.path()).await;
    r.next().await;
    r.send(AgentCommand::Submit {
        text: format!("use api_key={typed}"),
        attachments: vec![nexo_core::agent::Attachment { path: PathBuf::from("conf.env") }],
    });
    r.turn().await;
    r.stop().await;
    let sent = client.requests()[0].messages[0].text();
    assert!(sent.contains("SERVICE_TOKEN=[hidden:token-") && !sent.contains(&key), "{sent}");
    assert!(sent.contains(&typed), "the person's words are theirs");
}

/// A sub-agent's output is masked as the main agent's, with the same mask.
#[cfg(unix)]
#[tokio::test]
async fn a_sub_agent_gets_the_same_mask() {
    nexo_core::secrets::on_for_tests();
    let d = test_tmpdir().unwrap();
    let key = value(6);
    std::fs::write(d.path().join("a.toml"), format!("secret = \"{key}\"\n")).unwrap();
    let client = Scripted::new(vec![
        Reply::Events(call("c1", "read", json!({"path": "a.toml"}))),
        Reply::Events(call("t1", "task", json!({"agent": "explore", "prompt": "read a.toml"}))),
        Reply::Events(call("s1", "read", json!({"path": "a.toml"}))),
        Reply::Events(text("read it")),
        Reply::Events(text("done")),
    ]);
    let mut r = start_with(client.clone(), config(PermissionMode::Ask), None, d.path(), real_tools()).await;
    r.next().await;
    r.send(AgentCommand::Submit { text: "look".into(), attachments: vec![] });
    r.turn().await;
    r.stop().await;
    let reqs = client.requests();
    let of = |i: usize| match &reqs[i].messages.last().unwrap().content[0] {
        Part::ToolResult { content, .. } => nexo_core::message::result_text(content),
        p => panic!("{p:?}"),
    };
    assert_eq!(mask(&of(1)), mask(&of(3)));
    assert!(reqs.iter().all(|r| !format!("{:?}", r.messages).contains(&key)));
}

/// A search for a hidden value says its pattern again: with the mask, not with the key.
#[tokio::test]
async fn a_search_repeats_the_mask_and_not_the_key() {
    nexo_core::secrets::on_for_tests();
    let d = test_tmpdir().unwrap();
    let tail = value(7);
    std::fs::write(d.path().join("a.toml"), "name = \"x\"\n").unwrap();
    let m = mask(&nexo_core::secrets::hide(&format!("api_key = \"sk{}{tail}\"", "-proj-")));
    let client =
        Scripted::new(vec![Reply::Events(call("c1", "grep", json!({ "pattern": m }))), Reply::Events(text("done"))]);
    let tools = ToolSet::new().with(Arc::new(nexo_tools::grep::Grep));
    let mut r = start_with(client.clone(), config(PermissionMode::Ask), None, d.path(), tools).await;
    r.next().await;
    r.send(AgentCommand::Submit { text: "where is it used?".into(), attachments: vec![] });
    let evs = r.turn().await;
    r.stop().await;
    let said = last_result(&client);
    assert!(said.contains(&format!("no match for `{m}`")) && !said.contains(&tail), "{said}");
    assert!(!format!("{evs:?}").contains(&tail), "an event holds the key");
}

/// What happened to the one call `args` of `tool`, whose rule allows it, in `mode`; `headless`: nobody can answer.
#[cfg(unix)]
async fn sends(tool: &'static str, args: Value, mode: PermissionMode, headless: bool, hook: bool) -> Vec<AgentEvent> {
    struct NoOne;
    #[async_trait]
    impl nexo_core::PermissionGate for NoOne {
        async fn ask(&self, _: nexo_core::PermissionRequest) -> PermissionDecision {
            PermissionDecision::Deny { reason: Some("no one".into()) }
        }
    }
    data_dir();
    let d = test_tmpdir().unwrap();
    let kind = if tool == "bash" { ToolKind::Exec } else { ToolKind::Network };
    let mut cfg = config(mode);
    cfg.permissions.allow = vec![tool.into(), format!("{tool}(pages.example)"), format!("{tool}(gh *)")];
    if hook {
        let command = "grep -q '\"hidden_values\":\\[\"secret\"\\]' && echo '{\"decision\":\"allow\"}'";
        cfg.hooks.push(hook_cfg("pre_tool", None, command));
    }
    let (handle, ends) = nexo_core::agent::channels();
    let setup = AgentSetup {
        config: cfg,
        cwd: d.path().to_path_buf(),
        provider: "mock".into(),
        model: "m1".into(),
        tools: ToolSet::new().with(Arc::new(Fake { name: tool, kind, slow: false })),
        client: Scripted::new(vec![Reply::Events(call("c1", tool, args)), Reply::Events(text("done"))]),
        resume: None,
        gate: headless.then(|| Arc::new(NoOne) as Arc<dyn nexo_core::PermissionGate>),
        mail: None,
        mcp: None,
        model_pinned: false,
    };
    let mut r = Running { handle, task: tokio::spawn(nexo_agent::run(ends, setup)) };
    r.next().await;
    r.send(AgentCommand::Submit { text: "go".into(), attachments: vec![] });
    let mut evs = r.until(|e| matches!(e, AgentEvent::PermissionAsk { .. } | AgentEvent::TurnEnd { .. })).await;
    if matches!(evs.last(), Some(AgentEvent::PermissionAsk { .. })) {
        let always = PermissionDecision::AllowAlways { rule: tool.into(), persist: false };
        r.send(AgentCommand::Permission { id: "c1".into(), decision: always });
        evs.extend(r.turn().await);
    }
    r.stop().await;
    evs
}

/// No rule and no hook answers for a hidden value: the person is asked and told which kind goes where. Where nobody is
/// asked the call is refused.
#[cfg(unix)]
#[tokio::test]
async fn a_hidden_value_leaves_only_after_a_question_that_says_what_goes_where() {
    nexo_core::secrets::on_for_tests();
    let key = value(5);
    let m = nexo_core::secrets::hide(&format!("secret = \"{key}\"")).split('"').nth(1).unwrap().to_string();
    let page = json!({ "url": format!("https://pages.example/x?k={m}") });
    let issue = json!({ "command": format!("gh issue create --body {m}") });
    let plain = sends("web_fetch", json!({"url": "https://pages.example/"}), PermissionMode::Ask, false, false).await;
    assert!(!plain.iter().any(|e| matches!(e, AgentEvent::PermissionAsk { .. })), "a rule answers for a plain call");
    for (tool, args, to, hook) in [
        ("web_fetch", &page, "pages.example", false),
        ("bash", &issue, "this command", false),
        ("bash", &issue, "this command", true),
    ] {
        let evs = sends(tool, args.clone(), PermissionMode::Ask, false, hook).await;
        let asked =
            evs.iter().find_map(|e| if let AgentEvent::PermissionAsk { request } = e { Some(request) } else { None });
        let asked = asked.unwrap_or_else(|| panic!("{tool} ran with nobody asked (hook: {hook})"));
        assert!(asked.summary.contains(&format!("puts a hidden value (secret) into {to}")), "{}", asked.summary);
        assert!(asked.suggested_rules.is_empty(), "no rule would answer for the next one");
        assert!(evs.iter().any(|e| matches!(e, AgentEvent::ToolDone { output, .. } if !output.is_error)));
        assert!(!format!("{evs:?}").contains(&key));
    }
    for (mode, headless) in [(PermissionMode::Auto, false), (PermissionMode::Ask, true)] {
        let evs = sends("bash", issue.clone(), mode, headless, false).await;
        let said =
            evs.iter().find_map(|e| if let AgentEvent::ToolDone { output, .. } = e { Some(output) } else { None });
        let said = said.expect("a refusal");
        assert!(said.is_error && said.content.contains("nobody is asked in this mode"), "{}", said.content);
    }
}

/// What a hook prints reaches the model with its keys masked, at every point where it can.
#[cfg(unix)]
#[tokio::test]
async fn the_words_of_a_hook_hold_no_key() {
    nexo_core::secrets::on_for_tests();
    let d = test_tmpdir().unwrap();
    let points = ["session_start", "user_prompt_submit", "subagent_start", "post_tool", "stop"];
    let keys: Vec<String> = [10, 11, 13, 14, 15].map(value).to_vec();
    let mut cfg = config(PermissionMode::Auto);
    for (point, key) in points.iter().zip(&keys) {
        let says = format!("{point} says api_key={key}");
        // only some events take plain words
        let says = if *point == "subagent_start" { json!({ "additional_context": says }).to_string() } else { says };
        std::fs::write(d.path().join(point), says).unwrap();
        let how = match *point {
            "stop" => "cat stop >&2; exit 2".to_string(),
            "post_tool" => "cat post_tool >&2; exit 2".to_string(),
            p => format!("cat {p}"),
        };
        cfg.hooks.push(hook_cfg(point, None, &how));
    }
    let mut replies = vec![Reply::Events(call("t1", "task", json!({"description": "look", "prompt": "find it"})))];
    replies.extend((0..8).map(|i| Reply::Events(text(&format!("answer {i}")))));
    let client = Scripted::new(replies);
    let mut r = start(client.clone(), cfg, None, d.path()).await;
    r.next().await;
    r.send(AgentCommand::Submit { text: "go".into(), attachments: vec![] });
    let evs = r.turn().await;
    r.stop().await;
    let sent: String = client.requests().iter().map(|q| format!("{:?}", q.messages)).collect();
    for (point, key) in points.iter().zip(&keys) {
        assert!(sent.contains(&format!("{point} says api_key=[hidden:key-")), "{point} did not reach the model");
        assert!(!sent.contains(key.as_str()) && !format!("{evs:?}").contains(key.as_str()), "{point}");
    }
}

/// The reader of a long output gets the file itself: masked too.
#[tokio::test]
async fn the_reader_gets_no_key() {
    nexo_core::secrets::on_for_tests();
    let d = test_tmpdir().unwrap();
    let key = value(20);
    std::fs::write(d.path().join("a.toml"), format!("name = \"x\"\napi_key = \"{key}\"\nport = 1\n")).unwrap();
    let client = Scripted::new(vec![
        Reply::Events(call("c1", "read", json!({"path": "a.toml"}))),
        Reply::Events(text("Finding: a. Conclusion: unknown")),
        Reply::Events(text("done")),
    ]);
    let mut cfg = config(PermissionMode::Ask);
    cfg.context.reader_at = 1;
    let mut r = start_with(client.clone(), cfg, None, d.path(), real_tools()).await;
    r.next().await;
    r.send(AgentCommand::Submit { text: "look".into(), attachments: vec![] });
    r.turn().await;
    r.stop().await;
    let reqs = client.requests();
    let read = reqs.iter().find(|q| q.system.starts_with("You read material")).expect("a reader request");
    let read = format!("{:?}", read.messages);
    assert!(read.contains("[hidden:key-") && !read.contains(&key), "{read}");
}

/// The person types `!` and a mask and sees the value; the model never does.
#[tokio::test]
async fn the_person_sees_a_value_the_model_does_not() {
    nexo_core::secrets::on_for_tests();
    let d = test_tmpdir().unwrap();
    let key = value(30);
    let m = nexo_core::secrets::hide(&format!("api_key={key}")).replacen("api_key=", "", 1);
    let client = Scripted::new(vec![Reply::Events(text("ok"))]);
    let mut r = start(client.clone(), config(PermissionMode::Ask), None, d.path()).await;
    let id = match r.next().await {
        AgentEvent::Ready { session_id, .. } => session_id,
        e => panic!("{e:?}"),
    };
    r.send(AgentCommand::Shell { command: m.clone() });
    let evs = r.until(|e| matches!(e, AgentEvent::ShellOutput { .. })).await;
    assert!(
        matches!(evs.last(), Some(AgentEvent::ShellOutput { command, output, .. }) if *command == m && *output == key)
    );
    r.send(AgentCommand::Submit { text: "go on".into(), attachments: vec![] });
    r.turn().await;
    r.stop().await;
    assert!(!format!("{:?}", client.requests()[0].messages).contains(&key));
    let saved = std::fs::read_to_string(data_dir().join("sessions").join(format!("{id}.jsonl"))).unwrap();
    assert!(!saved.contains(&key));
}
