use super::oauth::{oauth_poll_error, Poll};
use super::*;
use base64::Engine;
use httpmock::prelude::*;
use nexo_core::auth::{self, Credential};
use nexo_core::{ErrorKind, ProviderConfig};
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::sync::Mutex;
use std::time::Duration;

fn at(s: &MockServer) -> Endpoints {
    Endpoints {
        github: s.base_url(),
        github_api: s.base_url(),
        openai_issuer: s.base_url(),
        xai_issuer: s.base_url(),
        claude_token: s.url("/claude/token"),
        xai_billing: s.base_url(),
        anthropic_api: s.base_url(),
        codex_auth: Some(std::path::PathBuf::from("/nonexistent/nexo-test/auth.json")),
        callback_ports: vec![0],
        pad: Duration::ZERO,
    }
}

fn jwt(claims: Value) -> String {
    let b = base64::engine::general_purpose::URL_SAFE_NO_PAD;
    format!("{}.{}.sig", b.encode(b"{}"), b.encode(claims.to_string()))
}

#[test]
fn forms_are_url_encoded() {
    assert_eq!(form(&[("a", "x y"), ("scope", "openid api:access")]), "a=x%20y&scope=openid%20api%3Aaccess");
}

#[test]
fn the_chatgpt_account_is_read_from_the_token() {
    assert_eq!(account_id(&jwt(json!({"chatgpt_account_id": "acc1"}))).as_deref(), Some("acc1"));
    assert_eq!(
        account_id(&jwt(json!({"https://api.openai.com/auth": {"chatgpt_account_id": "acc2"}}))).as_deref(),
        Some("acc2")
    );
    assert_eq!(account_id(&jwt(json!({"organizations": [{"id": "org3"}]}))).as_deref(), Some("org3"));
    assert_eq!(account_id("nope"), None);
}

#[tokio::test]
async fn copilot_login_checks_the_subscription_and_finds_its_endpoint() {
    let s = MockServer::start();
    s.mock(|w, t| {
        w.method(POST).path("/login/device/code").json_body_includes(r#"{"scope":"read:user"}"#);
        t.status(200).json_body(json!({"device_code": "dc", "user_code": "ABCD-1234", "verification_uri": "https://github.com/login/device", "interval": 0}));
    });
    s.mock(|w, t| {
        w.method(POST).path("/login/oauth/access_token").json_body_includes(r#"{"device_code":"dc"}"#);
        t.status(200).json_body(json!({"access_token": "gho_x"}));
    });
    s.mock(|w, t| {
        w.method(GET).path("/copilot_internal/user").header("authorization", "Bearer gho_x");
        t.status(200)
            .json_body(json!({"chat_enabled": true, "endpoints": {"api": "https://api.business.githubcopilot.com/"}}));
    });
    let seen = Mutex::new(None);
    let cred = login_at(&at(&s), "copilot", &|d| *seen.lock().unwrap() = Some(d.clone())).await.unwrap();
    assert_eq!(seen.lock().unwrap().as_ref().unwrap().code, "ABCD-1234");
    assert_eq!(cred.secret(), "gho_x");
    assert_eq!(cred.metadata("base_url"), Some("https://api.business.githubcopilot.com"));
    let cfg = ProviderConfig::new("copilot", crate::copilot::BASE_URL, None);
    assert_eq!(apply(&cfg, &cred).base_url, "https://api.business.githubcopilot.com");
}

#[tokio::test]
async fn an_account_without_copilot_is_told_so() {
    let s = MockServer::start();
    s.mock(|w, t| {
        w.method(POST).path("/login/device/code");
        t.status(200).json_body(json!({"device_code": "dc", "user_code": "C", "verification_uri": "u", "interval": 0}));
    });
    s.mock(|w, t| {
        w.method(POST).path("/login/oauth/access_token");
        t.status(200).json_body(json!({"access_token": "gho_y"}));
    });
    s.mock(|w, t| {
        w.method(GET).path("/copilot_internal/user");
        t.status(200).json_body(json!({"chat_enabled": false, "can_signup_for_limited": true}));
    });
    let e = login_at(&at(&s), "copilot", &|_| {}).await.unwrap_err();
    assert!(e.message.contains("Copilot Free"), "{}", e.message);
}

#[tokio::test]
async fn chatgpt_login_trades_the_code_for_tokens_and_finds_the_account() {
    let s = MockServer::start();
    s.mock(|w, t| {
        w.method(POST).path("/api/accounts/deviceauth/usercode");
        t.status(200).json_body(json!({"device_auth_id": "da", "user_code": "QW-ER", "interval": "0"}));
    });
    s.mock(|w, t| {
        w.method(POST).path("/api/accounts/deviceauth/token").json_body_includes(r#"{"device_auth_id":"da"}"#);
        t.status(200).json_body(json!({"authorization_code": "ac", "code_verifier": "cv"}));
    });
    s.mock(|w, t| {
        w.method(POST)
            .path("/oauth/token")
            .header("content-type", "application/x-www-form-urlencoded")
            .body_includes("grant_type=authorization_code")
            .body_includes("code_verifier=cv");
        t.status(200).json_body(json!({
            "id_token": jwt(json!({"https://api.openai.com/auth": {"chatgpt_account_id": "acct"}})),
            "access_token": "at1", "refresh_token": "rt1", "expires_in": 3600
        }));
    });
    let seen = Mutex::new(None);
    let cred = login_at(&at(&s), "codex-device", &|d| *seen.lock().unwrap() = Some(d.clone())).await.unwrap();
    assert_eq!(seen.lock().unwrap().as_ref().unwrap().url, format!("{}/codex/device", s.base_url()));
    let Credential::Oauth { access, refresh, expires, .. } = &cred else { panic!() };
    assert_eq!((access.as_str(), refresh.as_str()), ("at1", "rt1"));
    assert!(*expires > auth::now());
    assert_eq!(cred.metadata("account_id"), Some("acct"));
    let cfg = apply(&ProviderConfig::new("openai-responses", CODEX_BASE_URL, None), &cred);
    assert_eq!(cfg.headers["chatgpt-account-id"], "acct");
    assert_eq!(cfg.headers["originator"], "nexo");
    assert_eq!(cfg.extra["omit_max_tokens"], toml::Value::Boolean(true));

    // renewing keeps the account and swaps the tokens
    s.mock(|w, t| {
        w.method(POST)
            .path("/oauth/token")
            .body_includes("grant_type=refresh_token")
            .body_includes("refresh_token=rt1");
        t.status(200).json_body(json!({"access_token": "at2", "refresh_token": "rt2", "expires_in": 3600}));
    });
    let renewed = refresh_at(&at(&s), &cred).await.unwrap();
    assert_eq!(renewed.secret(), "at2");
    assert_eq!(renewed.metadata("account_id"), Some("acct"));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn two_sessions_renewing_the_same_login_at_once_renew_it_once() {
    let s = MockServer::start();
    let renew = s.mock(|w, t| {
        w.method(POST).path("/oauth/token").body_includes("refresh_token=rt1");
        t.status(200)
            .delay(Duration::from_millis(300))
            .json_body(json!({"access_token": "at2", "refresh_token": "rt2", "expires_in": 3600}));
    });
    let dir = std::env::temp_dir().join(format!("nexo-login-test-{}", std::process::id()));
    let store = dir.join("auth.json");
    let mut md = BTreeMap::new();
    md.insert("flow".to_string(), "codex".to_string());
    let old = Credential::Oauth { access: "at1".into(), refresh: "rt1".into(), expires: auth::now() + 5, metadata: md };
    auth::set_in(&store, "codex", old).unwrap();
    let mut cfg = ProviderConfig::new("openai-responses", CODEX_BASE_URL, None);
    cfg.auth = Some("codex".into());
    let e = at(&s);
    let (a, b) = tokio::join!(prepare_in(&store, &e, &cfg), prepare_in(&store, &e, &cfg));
    let (a, b) = (a.unwrap().1.unwrap(), b.unwrap().1.unwrap());
    let saved = auth::read_from(&store);
    let _ = std::fs::remove_dir_all(&dir);
    renew.assert_calls(1);
    assert!(a == "at2" && b == "at2", "both sessions use the renewed token");
    assert_eq!(saved["codex"].secret(), "at2");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_renewal_given_up_by_its_request_still_saves_the_new_tokens() {
    let s = MockServer::start();
    s.mock(|w, t| {
        w.method(POST).path("/oauth/token").body_includes("refresh_token=rt1");
        t.status(200)
            .delay(Duration::from_millis(400))
            .json_body(json!({"access_token": "at2", "refresh_token": "rt2", "expires_in": 3600}));
    });
    let dir = std::env::temp_dir().join(format!("nexo-login-cancel-test-{}", std::process::id()));
    let store = dir.join("auth.json");
    let mut md = BTreeMap::new();
    md.insert("flow".to_string(), "codex".to_string());
    let old = Credential::Oauth { access: "at1".into(), refresh: "rt1".into(), expires: auth::now() + 5, metadata: md };
    auth::set_in(&store, "codex", old).unwrap();
    let mut cfg = ProviderConfig::new("openai-responses", CODEX_BASE_URL, None);
    cfg.auth = Some("codex".into());
    // the turn is interrupted while the server, which has spent rt1 already, still answers
    let e = at(&s);
    assert!(tokio::time::timeout(Duration::from_millis(100), prepare_in(&store, &e, &cfg)).await.is_err());
    let mut saved = auth::read_from(&store);
    for _ in 0..50 {
        if saved["codex"].secret() == "at2" {
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
        saved = auth::read_from(&store);
    }
    let _ = std::fs::remove_dir_all(&dir);
    assert_eq!(saved["codex"].secret(), "at2", "the rotated tokens are kept");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_stalled_renewal_lets_the_store_lock_go() {
    let s = MockServer::start();
    s.mock(|w, t| {
        w.method(POST).path("/oauth/token");
        t.status(200)
            .delay(Duration::from_secs(6))
            .json_body(json!({"access_token": "at2", "refresh_token": "rt2", "expires_in": 3600}));
    });
    let dir = std::env::temp_dir().join(format!("nexo-login-stall-test-{}", std::process::id()));
    let store = dir.join("auth.json");
    let mut md = BTreeMap::new();
    md.insert("flow".to_string(), "codex".to_string());
    let old = Credential::Oauth { access: "at1".into(), refresh: "rt1".into(), expires: auth::now() + 5, metadata: md };
    auth::set_in(&store, "codex", old).unwrap();
    let mut cfg = ProviderConfig::new("openai-responses", CODEX_BASE_URL, None);
    cfg.auth = Some("codex".into());
    let e = at(&s);
    let _ = tokio::time::timeout(Duration::from_millis(100), prepare_in(&store, &e, &cfg)).await;
    // another writer is not kept waiting for the stalled request
    let st = store.clone();
    let started = std::time::Instant::now();
    let wrote = tokio::task::spawn_blocking(move || auth::remove_in(&st, "other")).await.unwrap();
    let _ = std::fs::remove_dir_all(&dir);
    assert!(wrote.is_ok(), "{wrote:?}");
    assert!(started.elapsed() < Duration::from_secs(4), "the lock was held {:?}", started.elapsed());
}

#[tokio::test]
async fn xai_login_polls_with_the_device_grant_and_slows_down_when_asked() {
    let s = MockServer::start();
    s.mock(|w, t| {
        w.method(POST).path("/device/code").body_includes("scope=openid").body_includes("referrer=nexo");
        t.status(200).json_body(json!({"device_code": "xd", "user_code": "XY", "verification_uri": "https://accounts.x.ai/device", "interval": 0}));
    });
    s.mock(|w, t| {
        w.method(POST).path("/token").body_includes("device_code=xd");
        t.status(200).json_body(json!({"access_token": "xat", "refresh_token": "xrt", "expires_in": 600}));
    });
    let cred = login_at(&at(&s), "xai", &|_| {}).await.unwrap();
    assert_eq!(cred.secret(), "xat");
    assert_eq!(cred.metadata("flow"), Some("xai"));
    assert!(
        matches!(oauth_poll_error::<()>(&json!({"error": "slow_down", "interval": 9})), Ok(Poll::SlowDown(Some(d))) if d == Duration::from_secs(9))
    );
    assert!(oauth_poll_error::<()>(&json!({"error": "access_denied"})).is_err());
    assert!(login_at(&at(&s), "nope", &|_| {}).await.is_err());
}

#[tokio::test]
async fn a_credential_store_that_does_not_parse_is_said_not_read_as_signed_out() {
    let dir = std::env::temp_dir().join(format!("nexo-login-corrupt-test-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let store = dir.join("auth.json");
    std::fs::write(&store, "not json").unwrap();
    let mut cfg = ProviderConfig::new("openai-responses", CODEX_BASE_URL, None);
    cfg.auth = Some("codex".into());
    let e = Endpoints::default();
    let bad = prepare_in(&store, &e, &cfg).await;
    // an absent store is still just no login yet
    let none = prepare_in(&dir.join("absent.json"), &e, &cfg).await;
    let _ = std::fs::remove_dir_all(&dir);
    let msg = bad.expect_err("a corrupt store is an error").to_string();
    assert!(msg.contains("cannot be read"), "{msg}");
    assert!(msg.contains("auth.json"), "{msg}");
    assert!(none.unwrap().1.is_none());
}

#[tokio::test]
async fn an_unreadable_store_is_not_shown_with_the_advice_to_log_in_again() {
    let dir = std::env::temp_dir().join(format!("nexo-login-corrupt-hint-test-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let store = dir.join("auth.json");
    std::fs::write(&store, "not json").unwrap();
    let mut cfg = ProviderConfig::new("openai-responses", CODEX_BASE_URL, None);
    cfg.auth = Some("codex".into());
    cfg.login = Some("codex".into());
    let e = prepare_in(&store, &Endpoints::default(), &cfg).await.expect_err("a corrupt store is an error");
    let _ = std::fs::remove_dir_all(&dir);
    // an `Auth` error is shown as "run `nexo auth login`", and a login cannot be written over this file
    assert_ne!(e.kind, nexo_core::ErrorKind::Auth);
    assert!(!e.to_string().contains("nexo auth login"), "{e}");
    assert!(!e.human().contains("nexo auth login"), "{}", e.human());
}

#[cfg(unix)]
#[tokio::test(flavor = "current_thread")]
async fn a_key_command_is_run_off_the_worker_and_gives_its_key() {
    let mut cfg = ProviderConfig::new("openai-chat", "https://api.example", None);
    cfg.api_key_cmd = Some("echo sk-from-cmd".into());
    assert_eq!(direct_key(&cfg).await.as_deref(), Some("sk-from-cmd"));
    // a heartbeat on the same single thread keeps ticking while a slow command runs
    cfg.api_key_cmd = Some("sleep 1; echo sk-slow".into());
    let ticks = std::sync::Arc::new(std::sync::atomic::AtomicU32::new(0));
    let beat = ticks.clone();
    let h = tokio::spawn(async move {
        loop {
            tokio::time::sleep(Duration::from_millis(50)).await;
            beat.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        }
    });
    assert_eq!(direct_key(&cfg).await.as_deref(), Some("sk-slow"));
    h.abort();
    assert!(ticks.load(std::sync::atomic::Ordering::SeqCst) >= 5, "the runtime was held while the command ran");
}

/// An expiring or expired login of `flow`, as the store would hold it.
fn oauth_of(flow: &str, refresh: &str) -> Credential {
    let mut md = BTreeMap::new();
    md.insert("flow".to_string(), flow.to_string());
    Credential::Oauth { access: "at1".into(), refresh: refresh.into(), expires: auth::now() + 5, metadata: md }
}

#[tokio::test]
async fn a_revoked_refresh_token_tells_the_user_to_log_in_again() {
    let s = MockServer::start();
    let token = s.mock(|w, t| {
        w.method(POST).path("/oauth/token");
        t.status(400).json_body(json!({"error": "invalid_grant", "error_description": "token revoked"}));
    });
    let e = refresh_at(&at(&s), &oauth_of("codex", "rt1")).await.unwrap_err();
    token.assert_calls(1);
    assert_eq!(e.kind, ErrorKind::Auth);
    for fact in ["codex", "400: invalid_grant", "nexo auth login"] {
        assert!(e.message.contains(fact), "{fact:?} missing from {:?}", e.message);
    }
    // the server's own words may repeat a token
    for (flow, path) in [("codex", "/oauth/token"), ("xai", "/token")] {
        for status in [200, 400, 500] {
            let s = MockServer::start();
            s.mock(|w, t| {
                w.method(POST).path(path);
                t.status(status).body("rt1 is not good");
            });
            let e = refresh_at(&at(&s), &oauth_of(flow, "rt1")).await.unwrap_err();
            assert!(e.kind == ErrorKind::Login && !e.message.contains("rt1"), "{e:?}");
        }
    }
}

#[tokio::test]
async fn a_renewal_the_server_fails_without_a_body_can_be_asked_again_and_names_the_flow_and_status() {
    let s = MockServer::start();
    s.mock(|w, t| {
        w.method(POST).path("/token");
        t.status(500);
    });
    let e = refresh_at(&at(&s), &oauth_of("xai", "rt1")).await.unwrap_err();
    assert_eq!(e.kind, ErrorKind::Login);
    assert!(e.is_retryable());
    // the login is fine: nobody is sent to sign in again
    assert!(!e.human().contains("nexo auth login"), "{}", e.human());
    for fact in ["xai", "500"] {
        assert!(e.message.contains(fact), "{fact:?} missing from {:?}", e.message);
    }
}

#[tokio::test]
async fn a_login_without_a_refresh_token_asks_for_a_new_login_without_calling_the_server() {
    let s = MockServer::start();
    let token = s.mock(|w, t| {
        w.method(POST).path("/oauth/token");
        t.status(200).json_body(json!({"access_token": "at2", "refresh_token": "rt2", "expires_in": 3600}));
    });
    let e = refresh_at(&at(&s), &oauth_of("codex", "")).await.unwrap_err();
    token.assert_calls(0);
    assert_eq!(e.kind, ErrorKind::Auth);
    for fact in ["codex", "nexo auth login"] {
        assert!(e.message.contains(fact), "{fact:?} missing from {:?}", e.message);
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_renewal_the_server_never_answers_fails_naming_the_login() {
    let s = MockServer::start();
    s.mock(|w, t| {
        w.method(POST).path("/oauth/token");
        // longer than RENEWAL_LIMIT, which is one second under test
        t.status(200)
            .delay(Duration::from_millis(2500))
            .json_body(json!({"access_token": "at2", "refresh_token": "rt2", "expires_in": 3600}));
    });
    let dir = std::env::temp_dir().join(format!("nexo-login-timeout-test-{}", std::process::id()));
    let store = dir.join("auth.json");
    auth::set_in(&store, "codex", oauth_of("codex", "rt1")).unwrap();
    let mut cfg = ProviderConfig::new("openai-responses", CODEX_BASE_URL, None);
    cfg.auth = Some("codex".into());
    let e = prepare_in(&store, &at(&s), &cfg).await.unwrap_err();
    let _ = std::fs::remove_dir_all(&dir);
    assert_eq!(e.kind, ErrorKind::Login);
    for fact in ["codex", "did not answer", "1s"] {
        assert!(e.message.contains(fact), "{fact:?} missing from {:?}", e.message);
    }
}

/// A login the way the store holds it, and the configuration of the provider that uses it.
fn stored(store: &std::path::Path, name: &str, flow: &str, lasts: u64) -> ProviderConfig {
    let Credential::Oauth { access, refresh, metadata, .. } = oauth_of(flow, "rt1") else { unreachable!() };
    auth::set_in(store, name, Credential::Oauth { access, refresh, expires: auth::now() + lasts, metadata }).unwrap();
    let (protocol, base) = match flow {
        "claude" => ("anthropic", "https://api.anthropic.com"),
        _ => ("openai-responses", "https://api.example"),
    };
    let mut cfg = ProviderConfig::new(protocol, base, None);
    cfg.auth = Some(name.into());
    cfg.login = Some(flow.into());
    cfg
}

#[tokio::test]
async fn a_token_that_still_works_is_used_while_the_sign_in_server_fails() {
    let s = MockServer::start();
    let down = s.mock(|w, t| {
        w.method(POST).path("/token");
        t.status(503);
    });
    let dir = tempfile::tempdir().unwrap();
    let store = dir.path().join("auth.json");
    let cfg = stored(&store, "xai", "xai", 30);
    let (_, key) = prepare_in(&store, &at(&s), &cfg).await.unwrap();
    assert_eq!(key.as_deref(), Some("at1"));
    down.assert_calls(1);
    // one about to expire is not sent: the caller waits and asks again
    let cfg = stored(&store, "xai", "xai", 5);
    let e = prepare_in(&store, &at(&s), &cfg).await.unwrap_err();
    assert!(e.kind == ErrorKind::Login && e.is_retryable(), "{e:?}");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_slow_sign_in_server_does_not_hold_up_a_token_that_still_works() {
    let s = MockServer::start();
    s.mock(|w, t| {
        w.method(POST).path("/token");
        let new = json!({"access_token": "at2", "refresh_token": "rt2", "expires_in": 3600});
        t.status(200).delay(Duration::from_millis(700)).json_body(new);
    });
    let dir = tempfile::tempdir().unwrap();
    let store = dir.path().join("auth.json");
    let cfg = stored(&store, "xai", "xai", 60);
    let (_, key) = prepare_in(&store, &at(&s), &cfg).await.unwrap();
    assert_eq!(key.as_deref(), Some("at1"), "the request goes with the token it has");
    // the renewal went on by itself
    let kept = || auth::read_from(&store).get("xai").map(|c| c.secret().to_string());
    let t = std::time::Instant::now();
    while kept().as_deref() != Some("at2") && t.elapsed() < Duration::from_secs(5) {
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert_eq!(kept().as_deref(), Some("at2"));
}

#[tokio::test]
async fn a_claude_renewal_tells_a_login_that_ended_from_a_server_that_failed() {
    let dir = tempfile::tempdir().unwrap();
    let store = dir.path().join("auth.json");
    for (status, body, kind) in [
        (400, r#"{"error":"invalid_grant","error_description":"private words"}"#, ErrorKind::Auth),
        (401, "", ErrorKind::Auth),
        (400, "private words", ErrorKind::Login),
        (400, r#"{"type":"error","error":{"type":"private words"}}"#, ErrorKind::Login),
        (429, "", ErrorKind::Login),
        (503, "private words", ErrorKind::Login),
    ] {
        let s = MockServer::start();
        let asked = s.mock(|w, t| {
            w.method(POST).path("/claude/token").body_includes("refresh_token=rt1");
            t.status(status).body(body);
        });
        let cfg = stored(&store, "anthropic-oauth", "claude", 5);
        let e = prepare_in(&store, &at(&s), &cfg).await.unwrap_err();
        asked.assert_calls(1);
        assert_eq!(e.kind, kind, "{status} {body}: {e:?}");
        assert!(e.message.contains(&status.to_string()), "{e:?}");
        assert!(!e.message.contains("private"), "{e:?}");
        assert_eq!(e.message.contains("run `nexo auth login anthropic-oauth`"), status < 429, "{e:?}");
        assert_eq!(auth::read_from(&store)["anthropic-oauth"].secret(), "at1", "the stored login stays");
    }
}

#[tokio::test]
async fn a_claude_renewal_with_no_network_can_be_asked_again() {
    let dir = tempfile::tempdir().unwrap();
    let store = dir.path().join("auth.json");
    let cfg = stored(&store, "anthropic-oauth", "claude", 5);
    // nothing listens there, as when the PC woke a moment ago
    let nowhere = Endpoints { claude_token: "http://127.0.0.1:9/token".into(), ..Endpoints::default() };
    let e = prepare_in(&store, &nowhere, &cfg).await.unwrap_err();
    assert!(e.kind == ErrorKind::Login && e.is_retryable() && e.unsent(), "{e:?}");
    assert!(e.message.contains("could not be reached"), "{e:?}");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_renewal_the_codex_cli_did_first_is_taken_from_its_file() {
    let s = MockServer::start();
    // the CLI spent the refresh token a moment before nexo sent it, and has not written its new tokens yet
    s.mock(|w, t| {
        w.method(POST).path("/oauth/token");
        t.status(400).delay(Duration::from_millis(100)).json_body(json!({"error": "invalid_grant"}));
    });
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("cli.json");
    let write = |file: &std::path::Path, access: &str, refresh: &str| {
        let v = json!({"auth_mode": "chatgpt", "tokens": {"access_token": access, "refresh_token": refresh}});
        std::fs::write(file, v.to_string()).unwrap();
    };
    write(&file, &jwt(json!({"exp": auth::now() - 10})), "rt1");
    let store = dir.path().join("auth.json");
    auth::set_in(&store, "codex", crate::codex::from_cli(&file).unwrap()).unwrap();
    let fresh = jwt(json!({"exp": auth::now() + 3600}));
    let (late, new) = (file.clone(), fresh.clone());
    let cli = tokio::spawn(async move {
        tokio::time::sleep(Duration::from_millis(200)).await;
        write(&late, &new, "rt2");
    });
    let mut cfg = ProviderConfig::new("openai-responses", CODEX_BASE_URL, None);
    cfg.auth = Some("codex".into());
    let got = prepare_in(&store, &at(&s), &cfg).await;
    cli.await.unwrap();
    assert_eq!(got.unwrap().1, Some(fresh.clone()));
    assert_eq!(auth::read_from(&store)["codex"].secret(), fresh);
}

#[test]
fn a_login_that_ends_in_the_next_days_is_said_and_no_other() {
    let dir = tempfile::tempdir().unwrap();
    let store = dir.path().join("auth.json");
    let mut cfg = ProviderConfig::new("anthropic", "https://api.anthropic.com", None);
    cfg.auth = Some("anthropic-oauth".into());
    let said = |left: Option<u64>| {
        let mut md = BTreeMap::from([("flow".to_string(), "claude".to_string())]);
        md.extend(left.map(|n| (auth::LOGIN_ENDS.to_string(), (auth::now() + n).to_string())));
        let cred = Credential::Oauth { access: "at1".into(), refresh: "rt1".into(), expires: 0, metadata: md };
        auth::set_in(&store, "anthropic-oauth", cred).unwrap();
        ends_soon_in(&store, &cfg)
    };
    assert_eq!(said(None), None);
    assert_eq!(said(Some(4 * 86_400)), None);
    let soon = said(Some(5 * 3600 + 60)).unwrap();
    assert!(soon.contains("in about 5 h") && soon.contains("`nexo auth login anthropic-oauth`"), "{soon}");
    assert!(said(Some(60 * 3600)).unwrap().contains("in about 2 days"));
    assert!(said(Some(0)).unwrap().contains("any moment now"));
    // one kept from before under the name of the API provider is signed in again under its own
    let old = auth::read_from(&store).remove("anthropic-oauth").unwrap();
    auth::set_in(&store, "anthropic", old).unwrap();
    cfg.auth = Some("anthropic".into());
    assert!(ends_soon_in(&store, &cfg).unwrap().contains("`nexo auth login anthropic-oauth`"));
    cfg.auth = None;
    assert_eq!(ends_soon_in(&store, &cfg), None);
}

#[tokio::test]
async fn claude_oauth_headers_are_selected_only_for_oauth() {
    let mut cfg = ProviderConfig::new("anthropic", "https://api.anthropic.com", None);
    cfg.headers.insert("Anthropic-Beta".into(), "other-beta".into());
    let cred = Credential::Oauth {
        access: "oauth-token".into(),
        refresh: "refresh".into(),
        expires: auth::now() + 3600,
        metadata: BTreeMap::from([("flow".into(), "claude".into())]),
    };
    let oauth = apply(&cfg, &cred);
    let h = crate::anthropic::Anthropic::headers(&oauth, Some(cred.secret()));
    assert_eq!(h["authorization"], "Bearer oauth-token");
    assert!(h.get("x-api-key").is_none());
    assert_eq!(h["anthropic-beta"], "other-beta,oauth-2025-04-20");
    let again = apply(&oauth, &cred);
    assert_eq!(again.headers["Anthropic-Beta"], "other-beta,oauth-2025-04-20");
    let h = crate::anthropic::Anthropic::headers(&cfg, Some("api-key"));
    assert_eq!(h["x-api-key"], "api-key");
    assert!(h.get("authorization").is_none());
    assert_eq!(h["anthropic-beta"], "other-beta");
    assert!(is_flow("claude"));
    assert!(login("claude", &|_| {}).await.is_err());
}

#[tokio::test]
async fn claude_destination_checked_before_use_and_refresh() {
    let dir = tempfile::tempdir().unwrap();
    let store = dir.path().join("auth.json");
    for expires in [auth::now() + 3600, 0] {
        let cred = Credential::Oauth {
            access: "secret-access".into(),
            refresh: "secret-refresh".into(),
            expires,
            metadata: BTreeMap::from([("flow".into(), "claude".into())]),
        };
        auth::set_in(&store, "anthropic", cred).unwrap();
        for url in [
            "http://api.anthropic.com",
            "https://api.anthropic.com.evil.test",
            "https://api.anthropic.com@evil.test",
            "https://api.anthropic.com:444",
            "https://api.anthropic.com/?x=1",
            "https://evil.test",
        ] {
            let mut cfg = ProviderConfig::new("anthropic", url, None);
            cfg.auth = Some("anthropic".into());
            let error = prepare_in(&store, &Endpoints::default(), &cfg).await.unwrap_err();
            assert!(error.message.contains("official Anthropic"), "{url}: {error:?}");
            assert!(!error.message.contains("secret"));
        }
        let mut cfg = ProviderConfig::new("openai-chat", "https://api.anthropic.com", None);
        cfg.auth = Some("anthropic".into());
        assert!(prepare_in(&store, &Endpoints::default(), &cfg).await.is_err());
    }
    let cred = Credential::Oauth {
        access: "token".into(),
        refresh: "refresh".into(),
        expires: auth::now() + 3600,
        metadata: BTreeMap::from([("flow".into(), "claude".into())]),
    };
    auth::set_in(&store, "anthropic", cred).unwrap();
    for url in ["https://api.anthropic.com", "https://api.anthropic.com/v1"] {
        let mut cfg = ProviderConfig::new("anthropic", url, None);
        cfg.auth = Some("anthropic".into());
        let (applied, key) = prepare_in(&store, &Endpoints::default(), &cfg).await.unwrap();
        assert_eq!(key.as_deref(), Some("token"));
        assert_eq!(applied.extra.get("bearer").and_then(|v| v.as_bool()), Some(true));
    }
}

#[tokio::test]
async fn anthropic_oauth_identity_ignores_direct_key_and_keeps_separate_credentials() {
    let dir = tempfile::tempdir().unwrap();
    let store = dir.path().join("auth.json");
    let oauth = Credential::Oauth {
        access: "oauth-test".into(),
        refresh: String::new(),
        expires: 0,
        metadata: [("flow".into(), "claude".into())].into_iter().collect(),
    };
    auth::set_in(&store, "anthropic", Credential::Api { key: "api-test".into() }).unwrap();
    auth::set_in(&store, "anthropic-oauth", oauth).unwrap();
    let mut cfg = crate::presets::presets()["anthropic-oauth"].clone();
    let keyfile = dir.path().join("key");
    std::fs::write(&keyfile, "direct-api-test").unwrap();
    cfg.api_key_file = Some(keyfile);
    let (prepared, key) = super::prepare_in(&store, &Endpoints::default(), &cfg).await.unwrap();
    assert_eq!(key.as_deref(), Some("oauth-test"));
    let headers = crate::anthropic::Anthropic::headers(&prepared, key.as_deref());
    assert_eq!(headers.get("authorization").and_then(|v| v.to_str().ok()), Some("Bearer oauth-test"));
    assert!(!headers.contains_key("x-api-key"));
    let mut api = crate::presets::presets()["anthropic"].clone();
    api.api_key_env = None;
    api.auth = Some("anthropic".into());
    let (prepared, key) = super::prepare_in(&store, &Endpoints::default(), &api).await.unwrap();
    assert_eq!(key.as_deref(), Some("api-test"));
    let headers = crate::anthropic::Anthropic::headers(&prepared, key.as_deref());
    assert_eq!(headers.get("x-api-key").and_then(|v| v.to_str().ok()), Some("api-test"));
    auth::set_in(&store, "anthropic-oauth", Credential::Api { key: "wrong".into() }).unwrap();
    assert!(super::prepare_in(&store, &Endpoints::default(), &cfg).await.is_err());
}
