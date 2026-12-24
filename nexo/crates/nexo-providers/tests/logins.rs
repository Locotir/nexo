//! Stored logins renewed against a sign-in server that spends each refresh token once, as the vendors do: several
//! tasks and several processes at a time, a server that stumbles, and a login that is over.
//! A binary of its own: it points the credential store at a temp file through the environment.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;

use futures::StreamExt;
use httpmock::prelude::*;
use nexo_core::auth::{self, Credential};
use nexo_core::model_client::Retry;
use nexo_core::{Collector, ErrorKind, Message, ModelRequest, ProviderConfig, ProviderError};
use nexo_providers::login::{prepare_in, unsaved_warning, Endpoints};
use nexo_providers::{registry, Client};
use tokio::io::{AsyncReadExt, AsyncWriteExt};

const SSE: &str = "data: {\"id\":\"x\",\"model\":\"m\",\"choices\":[{\"index\":0,\"delta\":{\"content\":\"hello\"}}]}\n\ndata: {\"id\":\"x\",\"choices\":[{\"index\":0,\"delta\":{},\"finish_reason\":\"stop\"}]}\n\ndata: [DONE]\n\n";

/// What the sign-in server knows and did. The refresh token it takes is `r<current>`; every other is refused.
#[derive(Default)]
struct Server {
    current: u32,
    renewed: u32,
    refused: u32,
    /// Answers of 400 that do not say why, before it works.
    stumbles: u32,
}

/// Starts the server; its address and its state.
async fn sign_in_server(state: Server) -> (String, Arc<Mutex<Server>>) {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    let state = Arc::new(Mutex::new(state));
    let shared = state.clone();
    tokio::spawn(async move {
        while let Ok((mut socket, _)) = listener.accept().await {
            let state = shared.clone();
            tokio::spawn(async move {
                let (mut got, mut buf) = (String::new(), [0u8; 4096]);
                // the body is one short form: it is whole once its last field is in
                while !got.contains("client_id=") {
                    match socket.read(&mut buf).await {
                        Ok(n) if n > 0 => got.push_str(&String::from_utf8_lossy(&buf[..n])),
                        _ => return,
                    }
                }
                let sent = got.split("refresh_token=").nth(1).unwrap_or("").split('&').next().unwrap_or("").to_string();
                let (status, body) = {
                    let mut s = state.lock().unwrap();
                    if s.stumbles > 0 {
                        s.stumbles -= 1;
                        ("400 Bad Request", "{}".to_string())
                    } else if sent == format!("r{}", s.current) {
                        s.current += 1;
                        s.renewed += 1;
                        let n = s.current;
                        let body = format!(r#"{{"access_token":"a{n}","refresh_token":"r{n}","expires_in":3600}}"#);
                        ("200 OK", body)
                    } else {
                        s.refused += 1;
                        ("400 Bad Request", r#"{"error":"invalid_grant"}"#.to_string())
                    }
                };
                // long enough for everyone else to have asked too
                tokio::time::sleep(Duration::from_millis(400)).await;
                let head = "content-type: application/json\r\nconnection: close";
                let answer = format!("HTTP/1.1 {status}\r\n{head}\r\ncontent-length: {}\r\n\r\n{body}", body.len());
                let _ = socket.write_all(answer.as_bytes()).await;
            });
        }
    });
    (url, state)
}

/// The store of this process, where `auth::file()` finds it.
fn store() -> PathBuf {
    static FILE: OnceLock<PathBuf> = OnceLock::new();
    let file = FILE.get_or_init(|| {
        let file = Path::new(env!("CARGO_TARGET_TMPDIR")).join("logins").join("auth.json");
        std::env::set_var("NEXO_AUTH_FILE", &file);
        file
    });
    file.clone()
}

/// A login of `flow` with the tokens `a<n>` and `r<n>`.
fn login(flow: &str, n: u32, lasts: u64) -> Credential {
    let metadata = BTreeMap::from([("flow".to_string(), flow.to_string())]);
    Credential::Oauth { access: format!("a{n}"), refresh: format!("r{n}"), expires: auth::now() + lasts, metadata }
}

/// Stores an xAI login called `name` that is about to expire, and gives the provider that uses it.
fn expiring(store: &Path, name: &str) -> ProviderConfig {
    auth::set_in(store, name, login("xai", 1, 5)).unwrap();
    provider(name)
}

/// The same with a Claude login, which only goes to its own API.
fn expiring_claude(store: &Path) -> ProviderConfig {
    auth::set_in(store, "anthropic-oauth", login("claude", 1, 5)).unwrap();
    let mut cfg = ProviderConfig::new("anthropic", "https://api.anthropic.com", None);
    cfg.auth = Some("anthropic-oauth".into());
    cfg.login = Some("claude".into());
    cfg
}

fn provider(name: &str) -> ProviderConfig {
    let mut cfg = ProviderConfig::new("openai-chat", "http://127.0.0.1:9", None);
    cfg.auth = Some(name.into());
    cfg.login = Some("xai".into());
    cfg
}

fn endpoints(url: &str) -> Endpoints {
    Endpoints { xai_issuer: url.into(), claude_token: format!("{url}/token"), ..Endpoints::default() }
}

/// The refresh token the store holds for `name`.
fn kept(store: &Path, name: &str) -> String {
    match auth::read_from(store).remove(name) {
        Some(Credential::Oauth { refresh, .. }) => refresh,
        other => panic!("{other:?}"),
    }
}

/// A request through the client, with what it told of its retries.
async fn ask(url: &str, cfg: &ProviderConfig) -> (Result<String, ProviderError>, Vec<Retry>) {
    ask_and(url, cfg, || {}).await
}

/// The same, with `during` run at each wait.
async fn ask_and(
    url: &str,
    cfg: &ProviderConfig,
    during: impl Fn() + Send + Sync + 'static,
) -> (Result<String, ProviderError>, Vec<Retry>) {
    let mut client = Client::new(registry());
    client.logins = endpoints(url);
    client.max_backoff = Duration::ZERO;
    let told: Arc<Mutex<Vec<Retry>>> = Default::default();
    let sink = told.clone();
    let req = ModelRequest::new("m", "", vec![Message::user("hi")]);
    let on_retry = Arc::new(move |r: Retry| {
        if !r.resumed {
            during();
        }
        sink.lock().unwrap().push(r)
    });
    let got = match client.stream_with(cfg, &req, 4, Some(on_retry)).await {
        Ok(mut s) => {
            let mut c = Collector::new();
            while let Some(ev) = s.next().await {
                c.push(ev);
            }
            Ok(c.message().text())
        }
        Err(e) => Err(e),
    };
    let told = told.lock().unwrap().clone();
    (got, told)
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn tasks_that_renew_the_same_login_at_once_spend_its_refresh_token_once() {
    for claude in [true, false] {
        let (url, server) = sign_in_server(Server { current: 1, ..Default::default() }).await;
        let dir = tempfile::tempdir().unwrap();
        let store = dir.path().join("auth.json");
        let cfg = if claude { expiring_claude(&store) } else { expiring(&store, "xai") };
        let at = endpoints(&url);
        let all = futures::future::join_all((0..6).map(|_| prepare_in(&store, &at, &cfg))).await;
        for got in all {
            assert_eq!(got.unwrap().1.as_deref(), Some("a2"));
        }
        let s = server.lock().unwrap();
        assert_eq!((s.renewed, s.refused), (1, 0));
        assert_eq!(kept(&store, cfg.auth.as_deref().unwrap()), "r2");
    }
}

const CHILD: &str = "NEXO_TEST_LOGIN_CHILD";

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn processes_that_renew_the_same_login_at_once_spend_its_refresh_token_once() {
    // one of the processes this test starts: it renews the login and says which token it got
    if let Ok(url) = std::env::var(CHILD) {
        let store = PathBuf::from(std::env::var_os("NEXO_AUTH_FILE").unwrap());
        let got = prepare_in(&store, &endpoints(&url), &provider("xai")).await;
        println!("got={}.", got.map(|(_, key)| key.unwrap_or_default()).unwrap_or_else(|e| e.message));
        return;
    }
    let (url, server) = sign_in_server(Server { current: 1, ..Default::default() }).await;
    let dir = tempfile::tempdir().unwrap();
    let store = dir.path().join("auth.json");
    expiring(&store, "xai");
    let started: Vec<_> = (0..3)
        .map(|_| {
            Command::new(std::env::current_exe().unwrap())
                .args(["--exact", "processes_that_renew_the_same_login_at_once_spend_its_refresh_token_once"])
                .arg("--nocapture")
                .env(CHILD, &url)
                .env("NEXO_AUTH_FILE", &store)
                .stdout(Stdio::piped())
                .stderr(Stdio::piped())
                .spawn()
                .unwrap()
        })
        .collect();
    for child in started {
        let out = tokio::task::spawn_blocking(move || child.wait_with_output()).await.unwrap().unwrap();
        let said = String::from_utf8_lossy(&out.stdout).into_owned();
        assert!(said.contains("got=a2."), "{said}\n{}", String::from_utf8_lossy(&out.stderr));
    }
    let s = server.lock().unwrap();
    assert_eq!((s.renewed, s.refused), (1, 0));
    assert_eq!(kept(&store, "xai"), "r2");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(std::fs::metadata(&store).unwrap().permissions().mode() & 0o777, 0o600);
    }
}

#[tokio::test]
async fn a_sign_in_server_that_stumbles_once_does_not_end_the_request() {
    let (url, server) = sign_in_server(Server { current: 1, stumbles: 1, ..Default::default() }).await;
    let backend = MockServer::start_async().await;
    let answered = backend
        .mock_async(|when, then| {
            when.method(POST).path("/v1/chat/completions").header("authorization", "Bearer a2");
            then.status(200).header("content-type", "text/event-stream").body(SSE);
        })
        .await;
    let mut cfg = expiring(&store(), "stumbles");
    cfg.base_url = backend.url("/v1");
    let (got, told) = ask(&url, &cfg).await;
    assert_eq!(got.unwrap(), "hello");
    answered.assert_calls_async(1).await;
    assert_eq!(server.lock().unwrap().renewed, 1);
    // the person sees the wait and its reason, then that the request was taken
    let told: Vec<_> = told.iter().map(|r| (r.attempt, r.resumed, r.reason.as_str())).collect();
    assert_eq!(told, [(1, false, "login not renewed yet"), (1, true, "login not renewed yet")]);
}

#[tokio::test]
async fn a_sign_in_server_that_keeps_failing_is_given_up_after_the_retries() {
    let (url, server) = sign_in_server(Server { current: 1, stumbles: 50, ..Default::default() }).await;
    let cfg = expiring(&store(), "fails");
    let (got, told) = ask(&url, &cfg).await;
    let e = got.unwrap_err();
    assert_eq!(e.kind, ErrorKind::Login);
    assert!(e.message.contains("HTTP 400") && e.message.contains("`nexo auth login fails`"), "{e:?}");
    assert_eq!(told.len(), 5);
    assert_eq!(server.lock().unwrap().stumbles, 44, "the request, its four retries and one more, as nothing was sent");
}

#[tokio::test]
async fn a_token_that_ends_during_a_wait_is_renewed_before_the_next_try() {
    // the provider fails before it answers, or its reply breaks before the first word
    let begun =
        "data: {\"id\":\"x\",\"model\":\"m\",\"choices\":[{\"index\":0,\"delta\":{\"role\":\"assistant\"}}]}\n\n";
    for (name, status, body) in [("ends-early", 503, ""), ("ends-late", 200, begun)] {
        let (url, server) = sign_in_server(Server { current: 1, ..Default::default() }).await;
        let backend = MockServer::start_async().await;
        let old = backend
            .mock_async(|when, then| {
                when.method(POST).path("/v1/chat/completions").header("authorization", "Bearer a1");
                then.status(status).header("content-type", "text/event-stream").body(body);
            })
            .await;
        let new = backend
            .mock_async(|when, then| {
                when.method(POST).path("/v1/chat/completions").header("authorization", "Bearer a2");
                then.status(200).header("content-type", "text/event-stream").body(SSE);
            })
            .await;
        auth::set_in(&store(), name, login("xai", 1, 3600)).unwrap();
        let mut cfg = provider(name);
        cfg.base_url = backend.url("/v1");
        // the hour of the token passes, as when the PC sleeps
        let (got, _) = ask_and(&url, &cfg, move || auth::set_in(&store(), name, login("xai", 1, 5)).unwrap()).await;
        assert_eq!(got.unwrap(), "hello", "{name}");
        old.assert_calls_async(1).await;
        new.assert_calls_async(1).await;
        assert_eq!(server.lock().unwrap().renewed, 1);
    }
}

#[tokio::test]
async fn a_renewed_login_that_cannot_be_saved_is_kept_until_it_can() {
    let (url, server) = sign_in_server(Server { current: 1, ..Default::default() }).await;
    let dir = tempfile::tempdir().unwrap();
    let store = dir.path().join("auth.json");
    let cfg = expiring(&store, "full-disk");
    // a folder where the store writes its new file: it fails as on a full disk
    let blocked = store.with_extension(format!("json.{}.tmp", std::process::id()));
    std::fs::create_dir(&blocked).unwrap();
    for _ in 0..3 {
        // read again from the store, the old token would be refused: "the login has ended"
        assert_eq!(prepare_in(&store, &endpoints(&url), &cfg).await.unwrap().1.as_deref(), Some("a2"));
        assert_eq!(kept(&store, "full-disk"), "r1");
    }
    let said = unsaved_warning().unwrap();
    assert!(said.contains("could not be saved") && said.contains("`nexo auth login full-disk`"), "{said}");
    assert_eq!(unsaved_warning(), None, "it is said once");
    std::fs::remove_dir(&blocked).unwrap();
    assert_eq!(prepare_in(&store, &endpoints(&url), &cfg).await.unwrap().1.as_deref(), Some("a2"));
    assert_eq!(kept(&store, "full-disk"), "r2");
    // a new sign-in wins over one that was kept
    auth::set_in(&store, "full-disk", login("xai", 9, 3600)).unwrap();
    assert_eq!(prepare_in(&store, &endpoints(&url), &cfg).await.unwrap().1.as_deref(), Some("a9"));
    let s = server.lock().unwrap();
    assert_eq!((s.renewed, s.refused), (1, 0));
}

#[tokio::test]
async fn a_login_that_has_ended_fails_at_once_with_the_command_to_type() {
    // the server has gone past the stored refresh token: it is refused every time
    let (url, server) = sign_in_server(Server { current: 7, ..Default::default() }).await;
    let cfg = expiring(&store(), "second-account");
    let (got, told) = ask(&url, &cfg).await;
    let e = got.unwrap_err();
    assert_eq!(e.kind, ErrorKind::Auth);
    assert!(e.message.contains("has ended") && e.message.contains("`nexo auth login second-account`"), "{e:?}");
    assert!(told.is_empty(), "{told:?}");
    assert_eq!(server.lock().unwrap().refused, 1, "it is asked once");
    assert_eq!(kept(&store(), "second-account"), "r1", "the stored login stays until the person signs in");
}
