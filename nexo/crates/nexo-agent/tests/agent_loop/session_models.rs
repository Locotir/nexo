use super::*;

async fn ready_id(r: &mut Running) -> String {
    match r.next().await {
        AgentEvent::Ready { session_id, .. } => session_id,
        e => panic!("{e:?}"),
    }
}

/// One short turn, so the session holds something and stays on disk.
async fn say(r: &mut Running) {
    r.send(AgentCommand::Submit { text: "hi".into(), attachments: vec![] });
    r.turn().await;
}

fn one_reply() -> Arc<Scripted> {
    Scripted::new(vec![Reply::Events(text("ok"))])
}

fn last_used(id: &str) -> (String, String) {
    let m = nexo_agent::Session::open(id).unwrap().meta().clone();
    (m.provider, m.model)
}

/// A session that ran on `m2` and was closed.
async fn session_on_m2(d: &std::path::Path) -> String {
    let mut r = start(one_reply(), config(PermissionMode::Ask), None, d).await;
    let id = ready_id(&mut r).await;
    r.send(AgentCommand::SetModel { provider: None, model: "m2".into() });
    r.until(|e| matches!(e, AgentEvent::ModelChanged { .. })).await;
    say(&mut r).await;
    r.stop().await;
    id
}

/// What the agent says while it starts up: everything before the answer to `/sent`.
async fn startup_events(r: &mut Running) -> Vec<AgentEvent> {
    r.send(AgentCommand::ShowSent);
    r.until(|e| matches!(e, AgentEvent::Notice { text, .. } if text.contains("no request prepared yet"))).await
}

#[tokio::test]
async fn a_session_records_its_model_at_the_start_and_at_each_change() {
    let d = test_tmpdir().unwrap();
    let mut r = start(one_reply(), config(PermissionMode::Ask), None, d.path()).await;
    let id = ready_id(&mut r).await;
    assert_eq!(last_used(&id), ("mock".into(), "m1".into()));
    r.send(AgentCommand::SetModel { provider: None, model: "m2".into() });
    r.until(|e| matches!(e, AgentEvent::ModelChanged { .. })).await;
    say(&mut r).await;
    assert_eq!(last_used(&id), ("mock".into(), "m2".into()));
    r.stop().await;
    assert_eq!(last_used(&id), ("mock".into(), "m2".into()), "the last one stays on disk");
}

#[tokio::test]
async fn a_resumed_session_goes_back_to_its_model() {
    let d = test_tmpdir().unwrap();
    let id = session_on_m2(d.path()).await;
    // the launch itself would start on m1
    let mut r = start(Scripted::new(vec![]), config(PermissionMode::Ask), Some(id.clone()), d.path()).await;
    ready_id(&mut r).await;
    let evs = startup_events(&mut r).await;
    assert!(
        evs.iter()
            .any(|e| matches!(e, AgentEvent::ModelChanged { provider, model } if provider == "mock" && model == "m2")),
        "{evs:?}"
    );
    assert!(evs.iter().any(|e| matches!(e, AgentEvent::ModelLimits { model, .. } if model == "m2")));
    assert!(!evs.iter().any(|e| matches!(e, AgentEvent::Notice { text, .. } if text.contains("not available"))));
    r.stop().await;
    // a new session still starts on the default
    let mut r = start(one_reply(), config(PermissionMode::Ask), None, d.path()).await;
    let fresh = ready_id(&mut r).await;
    assert_eq!(last_used(&fresh), ("mock".into(), "m1".into()));
    let evs = startup_events(&mut r).await;
    assert!(!evs.iter().any(|e| matches!(e, AgentEvent::ModelChanged { .. })), "a new session starts as before");
    r.stop().await;
}

#[tokio::test]
async fn a_model_gone_from_the_list_keeps_the_current_one_and_says_so() {
    let d = test_tmpdir().unwrap();
    let id = session_on_m2(d.path()).await;
    let mut cfg = config(PermissionMode::Ask);
    cfg.providers.get_mut("mock").unwrap().models = vec!["m1".into()];
    let mut r = start(Scripted::new(vec![]), cfg, Some(id.clone()), d.path()).await;
    ready_id(&mut r).await;
    let evs = startup_events(&mut r).await;
    assert!(!evs.iter().any(|e| matches!(e, AgentEvent::ModelChanged { .. })), "{evs:?}");
    let line = evs
        .iter()
        .find_map(|e| match e {
            AgentEvent::Notice { text, level, .. } if text.contains("not available") => Some((text.clone(), *level)),
            _ => None,
        })
        .expect("one plain line");
    assert_eq!(line.0, "this session last used mock/m2, which is not available now; staying on mock/m1");
    assert!(matches!(line.1, Level::Info), "no error");
    r.stop().await;
}

#[tokio::test]
async fn a_provider_that_is_no_longer_configured_falls_back_the_same_way() {
    let d = test_tmpdir().unwrap();
    let id = session_on_m2(d.path()).await;
    let mut cfg = config(PermissionMode::Ask);
    // the session's provider needs a key that is not there now
    cfg.providers.get_mut("mock").unwrap().api_key_env = Some("NEXO_TEST_NO_SUCH_KEY_6F1".into());
    let mut r = start(Scripted::new(vec![]), cfg, Some(id), d.path()).await;
    ready_id(&mut r).await;
    let evs = startup_events(&mut r).await;
    assert!(evs.iter().any(|e| matches!(e, AgentEvent::Notice { text, .. } if text.contains("not available now"))));
    assert!(!evs.iter().any(|e| matches!(e, AgentEvent::ModelChanged { .. })));
    r.stop().await;
}

#[tokio::test]
async fn a_model_named_for_the_launch_wins_over_the_session() {
    // a provider named with no model known for it runs on nothing yet: the session keeps its own to go back to
    for (model, recorded) in [("m1", "m1"), ("", "m2")] {
        let d = test_tmpdir().unwrap();
        let id = session_on_m2(d.path()).await;
        data_dir();
        let (handle, ends) = channels();
        let setup = AgentSetup {
            config: config(PermissionMode::Ask),
            cwd: d.path().to_path_buf(),
            provider: "mock".into(),
            model: model.into(),
            tools: tools(),
            client: Scripted::new(vec![]),
            resume: Some(id.clone()),
            gate: None,
            mail: None,
            mcp: None,
            model_pinned: true,
        };
        let task = tokio::spawn(nexo_agent::run(ends, setup));
        let mut r = Running { handle, task };
        ready_id(&mut r).await;
        let evs = startup_events(&mut r).await;
        assert!(!evs.iter().any(|e| matches!(e, AgentEvent::ModelChanged { .. })), "{evs:?}");
        assert!(!evs.iter().any(|e| matches!(e, AgentEvent::Notice { text, .. } if text.contains("not available"))));
        r.stop().await;
        assert_eq!(last_used(&id), ("mock".into(), recorded.into()), "the session now records what it ran on");
    }
}

#[tokio::test]
async fn a_session_file_without_the_record_opens_as_before() {
    let d = test_tmpdir().unwrap();
    let id = session_on_m2(d.path()).await;
    // an old file: the meta line and the messages, no `model` line (the model is the one it began with)
    let path = nexo_agent::session::dir().join(format!("{id}.jsonl"));
    let kept: Vec<String> = std::fs::read_to_string(&path)
        .unwrap()
        .lines()
        .filter(|l| !l.contains("\"type\":\"model\""))
        .map(String::from)
        .collect();
    assert!(kept[0].contains("\"m1\""), "{}", kept[0]);
    std::fs::write(&path, kept.join("\n") + "\n").unwrap();
    let mut r = start(Scripted::new(vec![]), config(PermissionMode::Ask), Some(id.clone()), d.path()).await;
    assert!(matches!(r.next().await, AgentEvent::Ready { session_id, model, .. } if session_id == id && model == "m1"));
    let evs = startup_events(&mut r).await;
    assert!(!evs
        .iter()
        .any(|e| matches!(e, AgentEvent::ModelChanged { .. } | AgentEvent::Notice { level: Level::Error, .. })));
    r.stop().await;
}

#[tokio::test]
async fn two_sessions_keep_their_own_models() {
    let d = test_tmpdir().unwrap();
    let a = session_on_m2(d.path()).await;
    let mut r = start(one_reply(), config(PermissionMode::Ask), None, d.path()).await;
    let b = ready_id(&mut r).await;
    say(&mut r).await;
    r.send(AgentCommand::Resume { id: a.clone() });
    let evs = r.until(|e| matches!(e, AgentEvent::ModelChanged { .. })).await;
    assert!(matches!(evs.last(), Some(AgentEvent::ModelChanged { model, .. }) if model == "m2"));
    // B was left on m1 and goes back to it, whatever A did in between
    r.send(AgentCommand::Resume { id: b.clone() });
    let evs = r.until(|e| matches!(e, AgentEvent::ModelChanged { .. })).await;
    assert!(matches!(evs.last(), Some(AgentEvent::ModelChanged { model, .. }) if model == "m1"), "{evs:?}");
    r.stop().await;
    assert_eq!(last_used(&a), ("mock".into(), "m2".into()));
    assert_eq!(last_used(&b), ("mock".into(), "m1".into()));
}

/// A subscription like the one of ChatGPT, where speed is an option of the request.
fn with_a_speed_option(d: &std::path::Path) -> Config {
    let key = d.join("key");
    std::fs::write(&key, "k").unwrap();
    let mut sub = ProviderConfig::new("mock", "http://sub", None);
    sub.models = vec!["c1".into(), "c1-fast".into()];
    sub.login = Some("codex".into());
    sub.api_key_file = Some(key);
    let mut cfg = config(PermissionMode::Ask);
    cfg.providers.insert("sub".into(), sub);
    cfg
}

#[tokio::test]
async fn a_saved_name_made_up_for_the_fast_option_opens_the_model_with_it() {
    let d = test_tmpdir().unwrap();
    let cfg = || with_a_speed_option(d.path());
    let asked_fast = |c: &Scripted| {
        let r = &c.requests()[0];
        assert_eq!((r.model.as_str(), r.extra.get("service_tier")), ("c1", Some(&json!("priority"))));
    };
    let mut r = start(one_reply(), cfg(), None, d.path()).await;
    let id = ready_id(&mut r).await;
    r.send(AgentCommand::SetModel { provider: Some("sub".into()), model: "c1".into() });
    r.until(|e| matches!(e, AgentEvent::ModelChanged { .. })).await;
    say(&mut r).await;
    r.stop().await;
    // the file as an earlier version left it
    let age = || {
        let path = nexo_agent::session::dir().join(format!("{id}.jsonl"));
        let old = std::fs::read_to_string(&path).unwrap().replace("\"model\":\"c1\"", "\"model\":\"c1-fast\"");
        std::fs::write(&path, old).unwrap();
        assert_eq!(last_used(&id), ("sub".into(), "c1-fast".into()));
    };

    // opened by the launch
    age();
    let client = one_reply();
    let mut r = start(client.clone(), cfg(), Some(id.clone()), d.path()).await;
    ready_id(&mut r).await;
    let evs = startup_events(&mut r).await;
    assert!(evs.iter().any(|e| matches!(e, AgentEvent::ModelChanged { model, .. } if model == "c1")), "{evs:?}");
    assert!(evs.iter().any(|e| matches!(e, AgentEvent::Fast { on: true })), "{evs:?}");
    assert!(!evs.iter().any(|e| matches!(e, AgentEvent::Notice { text, .. } if text.contains("not available"))));
    say(&mut r).await;
    r.stop().await;
    asked_fast(&client);
    assert_eq!(last_used(&id), ("sub".into(), "c1".into()), "the real name is on disk now");

    // opened from another session
    age();
    let mut r = start(one_reply(), cfg(), None, d.path()).await;
    ready_id(&mut r).await;
    r.send(AgentCommand::Resume { id: id.clone() });
    let evs = r.until(|e| matches!(e, AgentEvent::Fast { .. })).await;
    assert!(evs.iter().any(|e| matches!(e, AgentEvent::ModelChanged { model, .. } if model == "c1")), "{evs:?}");
    assert!(matches!(evs.last(), Some(AgentEvent::Fast { on: true })));
    r.stop().await;

    // named by the launch
    let client = one_reply();
    let (handle, ends) = channels();
    let setup = AgentSetup {
        config: cfg(),
        cwd: d.path().to_path_buf(),
        provider: "sub".into(),
        model: "c1-fast".into(),
        tools: tools(),
        client: client.clone(),
        resume: None,
        gate: None,
        mail: None,
        mcp: None,
        model_pinned: true,
    };
    let task = tokio::spawn(nexo_agent::run(ends, setup));
    let mut r = Running { handle, task };
    ready_id(&mut r).await;
    say(&mut r).await;
    r.stop().await;
    asked_fast(&client);
}

#[tokio::test]
async fn managed_policy_allows_fast_when_only_base_is_listed() {
    let d = test_tmpdir().unwrap();
    let mut cfg = config(PermissionMode::Ask);
    let mut policy = nexo_core::managed::ManagedPolicy::default();
    policy.models.allow = Some(vec!["c1".into()]);
    cfg.managed = Some(Arc::new(policy));
    let mut codex = ProviderConfig::new("mock", "http://codex", None);
    codex.login = Some("codex".into());
    cfg.providers.insert("codex".into(), codex);
    data_dir();
    let client = one_reply();
    let (handle, ends) = channels();
    let setup = AgentSetup {
        config: cfg,
        cwd: d.path().to_path_buf(),
        provider: "codex".into(),
        model: "c1-fast".into(),
        tools: tools(),
        client: client.clone(),
        resume: None,
        gate: None,
        mail: None,
        mcp: None,
        model_pinned: true,
    };
    let task = tokio::spawn(nexo_agent::run(ends, setup));
    let mut r = Running { handle, task };
    ready_id(&mut r).await;
    say(&mut r).await;
    r.stop().await;
    let requests = client.requests();
    let request = &requests[0];
    assert_eq!((request.model.as_str(), request.extra.get("service_tier")), ("c1", Some(&json!("priority"))));
}

#[tokio::test]
async fn managed_policy_denies_fast_alias_and_keeps_resume_fallback() {
    let d = test_tmpdir().unwrap();
    let id = session_on_m2(d.path()).await;
    let mut cfg = config(PermissionMode::Ask);
    let mut policy = nexo_core::managed::ManagedPolicy::default();
    policy.models.deny = vec!["gpt-x".into(), "m2".into()];
    cfg.managed = Some(Arc::new(policy));
    let mut codex = ProviderConfig::new("mock", "http://codex", None);
    codex.login = Some("codex".into());
    cfg.providers.insert("codex".into(), codex);
    data_dir();
    let (_handle, ends) = channels();
    let setup = AgentSetup {
        config: cfg.clone(),
        cwd: d.path().to_path_buf(),
        provider: "codex".into(),
        model: "gpt-x-fast".into(),
        tools: tools(),
        client: Scripted::new(vec![]),
        resume: None,
        gate: None,
        mail: None,
        mcp: None,
        model_pinned: true,
    };
    assert!(nexo_agent::run(ends, setup).await.is_err());
    let mut resumed = start(Scripted::new(vec![]), cfg, Some(id), d.path()).await;
    ready_id(&mut resumed).await;
    let evs = startup_events(&mut resumed).await;
    assert!(evs.iter().any(|e| matches!(e, AgentEvent::Notice { text, .. } if text.contains("not available now"))));
    assert!(!evs.iter().any(|e| matches!(e, AgentEvent::ModelChanged { model, .. } if model == "m2")));
    resumed.stop().await;
}

#[derive(Clone, Copy, PartialEq, Debug)]
enum Startup {
    Immediate,
    Cancel,
    CachedEmpty,
    Managed,
    Denied,
    Default,
    Configured,
    Pinned,
    Resumed,
    Sent,
}

async fn check_startup_list(case: Startup) {
    data_dir();
    let d = test_tmpdir().unwrap();
    let mut cfg = config(PermissionMode::Ask);
    // Each case has a fresh route in the shared cache.
    let provider = format!("startup-{case:?}");
    let mut p = nexo_providers::presets().remove("codex").unwrap();
    p.api_key_env = Some("NEXO_MACHINE_MAP".into()); // config() sets this to "0"
    let model = p.default_model.clone().unwrap();
    cfg.providers.clear();
    if case == Startup::CachedEmpty {
        nexo_providers::modellist::remember(&provider, &p, vec![]);
    }
    cfg.providers.insert(provider.clone(), p);
    cfg.provider = Some(provider.clone());
    cfg.explicit_providers = Some(Default::default());
    if case == Startup::Immediate {
        let mut slow = cfg.providers[&provider].clone();
        slow.base_url = "http://slow-list".into();
        cfg.providers.insert("slow-list".into(), slow);
    }
    if matches!(case, Startup::Managed | Startup::Denied) {
        let mut policy = nexo_core::managed::ManagedPolicy::default();
        policy.models.deny.push("new-model".into());
        if case == Startup::Denied {
            policy.models.deny.push("other".into());
        }
        cfg.managed = Some(Arc::new(policy));
    }
    if case == Startup::Configured {
        cfg.model = Some(model.clone());
    }
    let resume = (case == Startup::Resumed).then(|| {
        let mut saved = nexo_agent::Session::create(d.path(), &provider, &model).unwrap();
        saved.append(&Message::user("hi")).unwrap();
        saved.append(&Message::assistant("ok")).unwrap();
        saved.id().to_string()
    });
    let client = Scripted::new(vec![Reply::Events(text("ok")), Reply::Events(text("done"))]);
    let list = Arc::new(tokio::sync::Semaphore::new(0));
    *client.list_waits.lock().unwrap() = Some(list.clone());
    *client.listed.lock().unwrap() = vec!["new-model".into(), "other".into()];
    let (handle, ends) = channels();
    let setup = AgentSetup {
        config: cfg,
        cwd: d.path().to_path_buf(),
        provider,
        model: model.clone(),
        tools: tools(),
        client: client.clone(),
        resume,
        gate: None,
        mail: None,
        mcp: None,
        model_pinned: case == Startup::Pinned,
    };
    let mut r = Running { handle, task: tokio::spawn(nexo_agent::run(ends, setup)) };
    let id = ready_id(&mut r).await;
    assert_eq!(last_used(&id).1, model);
    if case == Startup::Sent {
        say(&mut r).await;
        assert_eq!(client.requests()[0].model, model);
    }
    if case == Startup::CachedEmpty {
        tokio::time::timeout(Duration::from_secs(2), say(&mut r)).await.expect("cached list should not wait");
        assert_eq!(client.requests()[0].model, model);
        r.stop().await;
        return;
    }
    if matches!(case, Startup::Immediate | Startup::Cancel) {
        r.send(AgentCommand::Submit { text: "hi".into(), attachments: vec![] });
        assert!(tokio::time::timeout(Duration::from_millis(250), r.turn()).await.is_err(), "sent before GET");
        if case == Startup::Cancel {
            r.send(AgentCommand::Interrupt);
            tokio::time::timeout(Duration::from_secs(2), r.turn()).await.expect("interrupt during GET");
            assert!(client.requests().is_empty());
            r.stop().await;
            return;
        }
        list.add_permits(1);
        r.turn().await;
        assert_eq!(client.requests()[0].model, "new-model");
        r.stop().await;
        return;
    }
    list.add_permits(1);
    let events = r
        .until(|e| matches!(e, AgentEvent::ModelsListed { models } if models.iter().any(|(_, m)| m == "new-model")))
        .await;
    if case == Startup::Denied {
        assert_eq!(
            events
                .iter()
                .filter(|e| matches!(e, AgentEvent::Notice { text, .. } if text.contains("managed policy")))
                .count(),
            1
        );
    }
    let expected = if case == Startup::Managed {
        "other"
    } else if case == Startup::Default {
        "new-model"
    } else {
        &model
    };
    assert_eq!(last_used(&id).1, expected);
    say(&mut r).await;
    r.stop().await;
    let requests = client.requests();
    assert_eq!(requests.len(), if case == Startup::Sent { 2 } else { 1 });
    assert_eq!(requests.last().unwrap().model, expected);
}

#[tokio::test]
async fn startup_list_replaces_default_before_first_request() {
    check_startup_list(Startup::Default).await;
}

#[tokio::test]
async fn startup_list_keeps_configured_model() {
    check_startup_list(Startup::Configured).await;
}

#[tokio::test]
async fn startup_list_keeps_launch_model() {
    check_startup_list(Startup::Pinned).await;
}

#[tokio::test]
async fn startup_list_keeps_resumed_model() {
    check_startup_list(Startup::Resumed).await;
}

#[tokio::test]
async fn startup_list_keeps_model_after_request() {
    check_startup_list(Startup::Sent).await;
}

#[tokio::test]
async fn startup_list_waits() {
    check_startup_list(Startup::Immediate).await;
}

#[tokio::test]
async fn startup_list_policy() {
    check_startup_list(Startup::Managed).await;
}

#[tokio::test]
async fn startup_list_denied() {
    check_startup_list(Startup::Denied).await;
}

#[tokio::test]
async fn startup_list_wait_can_be_cancelled() {
    check_startup_list(Startup::Cancel).await;
}

#[tokio::test]
async fn startup_list_cached_empty_does_not_wait() {
    check_startup_list(Startup::CachedEmpty).await;
}
