use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Mutex;
use std::time::Duration;

use nexo_core::auth;
use nexo_core::auth::Credential;
use nexo_core::{ErrorKind, ProviderConfig, ProviderError};

use super::form;
use super::oauth::{fail, later, not_renewed, post, text, tokens, Body};
use super::xai::XAI_CLIENT;
use super::{Endpoints, CODEX_CLIENT};

/// A login is renewed this many seconds before its access token expires. Until then a renewal that fails for now
/// stops no request: the token still works.
pub(crate) const MARGIN: u64 = 300;

/// The least a token has to last (seconds) for a request to go out with it when it could not be renewed.
const ENOUGH: u64 = 10;

/// How long before a login ends the person is told (seconds).
const WARN_BEFORE: u64 = 3 * 86_400;

/// A fresh access token for `cred`, when its flow has one to give.
pub async fn refresh(cred: &Credential) -> Result<Credential, ProviderError> {
    refresh_at(&Endpoints::default(), cred).await
}

pub async fn refresh_at(at: &Endpoints, cred: &Credential) -> Result<Credential, ProviderError> {
    if cred.metadata("flow") == Some("claude") {
        return super::claude::refresh_at(&at.claude_token, cred).await;
    }
    // a login that lives in the Codex CLI's file is renewed together with that file
    if cred.metadata("flow") == Some("codex") {
        if let Some(f) = cred.metadata("source_file") {
            return crate::codex::renew_shared(at, cred, std::path::Path::new(f)).await;
        }
    }
    refresh_plain(at, cred).await
}

/// The renewal request itself.
pub(crate) async fn refresh_plain(at: &Endpoints, cred: &Credential) -> Result<Credential, ProviderError> {
    let Credential::Oauth { refresh, .. } = cred else { return Ok(cred.clone()) };
    let flow = cred.metadata("flow").unwrap_or_default().to_string();
    let (url, client) = match flow.as_str() {
        "codex" => (format!("{}/oauth/token", at.openai_issuer), CODEX_CLIENT),
        "xai" => (format!("{}/token", at.xai_issuer), XAI_CLIENT),
        _ => return Ok(cred.clone()),
    };
    if refresh.is_empty() {
        return Err(fail(format!("the {flow} login has expired; run `nexo auth login`")));
    }
    let (st, v) = post(
        &url,
        Body::Form(form(&[("grant_type", "refresh_token"), ("refresh_token", refresh), ("client_id", client)])),
    )
    .await
    .map_err(|e| later(format!("the {flow} sign-in server could not be reached: {}", e.message)))?;
    if !(200..300).contains(&st) {
        return Err(not_renewed(&flow, st, &v));
    }
    if text(&v, "access_token").is_none() {
        return Err(later(format!("the {flow} sign-in server answered without a token (HTTP {st})")));
    }
    tokens(&flow, st, &v, Some(cred))
}

/// The key `cfg` names directly (variable, file or command), not the credential store. A key command may
/// wait for the person, so it runs on a blocking thread: the request waits for it, a worker does not.
pub async fn direct_key(cfg: &ProviderConfig) -> Option<String> {
    let direct = ProviderConfig { auth: None, ..cfg.clone() };
    if direct.api_key_cmd.is_none() {
        return direct.resolve_key();
    }
    tokio::task::spawn_blocking(move || direct.resolve_key()).await.ok().flatten()
}

/// The configuration and key a request to `cfg` goes out with. A key from
/// the environment, a file or a command wins; else the store's entry (under
/// `auth`) is used, renewed first when it is about to expire, and what its
/// login learned is applied.
pub async fn prepare(cfg: &ProviderConfig) -> Result<(ProviderConfig, Option<String>), ProviderError> {
    prepare_in(&auth::file(), &Endpoints::default(), cfg).await
}

pub async fn prepare_in(
    store: &std::path::Path,
    at: &Endpoints,
    cfg: &ProviderConfig,
) -> Result<(ProviderConfig, Option<String>), ProviderError> {
    let claude_only = cfg.auth.as_deref() == Some("anthropic-oauth") || cfg.login.as_deref() == Some("claude");
    if !claude_only {
        if let Some(k) = direct_key(cfg).await {
            return Ok((cfg.clone(), Some(k)));
        }
    }
    let Some(name) = cfg.auth.as_deref() else { return Ok((cfg.clone(), None)) };
    // a store that cannot be parsed is said so: reading it as empty would send the person to log in again,
    // and that login would then fail to write over the file. Not an `Auth` error: those are shown with the
    // advice to log in again, which is the wrong one here.
    let unreadable = |e: std::io::Error| ProviderError::new(ErrorKind::Other, e.to_string());
    let Some(stored) = auth::read_checked(store).map_err(unreadable)?.remove(name) else {
        return Ok((cfg.clone(), None));
    };
    let unsaved = unsaved(store, name, &stored);
    // one the store could not take is offered to it again
    let save = unsaved.is_some();
    let mut cred = unsaved.unwrap_or(stored);
    if claude_only && cred.metadata("flow") != Some("claude") {
        return Err(fail("anthropic-oauth requires a Claude OAuth login; run `nexo auth login anthropic-oauth`"));
    }
    validate_claude_destination(cfg, &cred)?;
    if save || cred.expiring(auth::now(), MARGIN) {
        // while the token still works, a sign-in server that hangs holds a request up for a moment only; the renewal
        // goes on by itself and is saved
        let wait = if cred.expiring(auth::now(), ENOUGH) { Duration::MAX } else { MOMENT };
        let renewed = tokio::time::timeout(wait, renew_locked(store, at, name, cfg));
        let slow = |_| Err(later(format!("the renewal of {name} takes longer than {MOMENT:?}")));
        match renewed.await.unwrap_or_else(slow) {
            Ok(renewed) => cred = renewed.unwrap_or(cred),
            Err(e) if !cred.expiring(auth::now(), ENOUGH) => {
                tracing::warn!("{e}; the token of {name} still works and is used meanwhile");
            }
            Err(e) => return Err(e),
        }
    }
    if claude_only && cred.metadata("flow") != Some("claude") {
        return Err(fail("anthropic-oauth requires a Claude OAuth login"));
    }
    validate_claude_destination(cfg, &cred)?;
    Ok((apply(cfg, &cred), Some(cred.secret().to_string())))
}

// Keep this deliberately strict: no userinfo, alternate ports, queries or proxy paths.
// This check runs before refresh as well as before returning the access token.
fn validate_claude_destination(cfg: &ProviderConfig, cred: &Credential) -> Result<(), ProviderError> {
    if cred.metadata("flow") == Some("claude")
        && (cfg.protocol != "anthropic"
            || !matches!(
                cfg.base_url.as_str(),
                "https://api.anthropic.com"
                    | "https://api.anthropic.com/"
                    | "https://api.anthropic.com/v1"
                    | "https://api.anthropic.com/v1/"
            ))
    {
        return Err(fail("Claude OAuth requires the official Anthropic API endpoint and protocol"));
    }
    Ok(())
}

/// How long a request waits for a renewal its token can do without.
const MOMENT: Duration = if cfg!(test) { Duration::from_millis(200) } else { Duration::from_secs(5) };

/// The whole renewal request, inside the task that holds the store's lock: whatever the server does, the
/// lock is let go within it, well before the others give up waiting for it (`Lock::WAIT`, 60s).
/// Under test it still leaves Windows the two seconds it takes to give up on a closed port.
pub(super) const RENEWAL_LIMIT: Duration = if cfg!(test) { Duration::from_secs(4) } else { Duration::from_secs(40) };

/// How many renewals run. One goes on when the request that asked for it stopped waiting, and the server may
/// have spent the old refresh token by then.
static RENEWING: AtomicUsize = AtomicUsize::new(0);

struct Running;

impl Running {
    fn start() -> Running {
        RENEWING.fetch_add(1, Ordering::SeqCst);
        Running
    }
}

impl Drop for Running {
    fn drop(&mut self) {
        RENEWING.fetch_sub(1, Ordering::SeqCst);
    }
}

/// Waits until no renewal runs: the program ends after it, or the new login would be lost with it.
pub async fn renewals_over() {
    let over = async {
        while RENEWING.load(Ordering::SeqCst) > 0 {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    };
    let _ = tokio::time::timeout(RENEWAL_LIMIT, over).await;
}

/// Renews the entry `name` holding the store's lock from the read to the write, so two sessions never
/// spend the same refresh token: after the lock is taken the entry is read again, and one another
/// process renewed meanwhile is used as it is. None when the entry is gone.
pub(super) async fn renew_locked(
    store: &std::path::Path,
    at: &Endpoints,
    name: &str,
    cfg: &ProviderConfig,
) -> Result<Option<Credential>, ProviderError> {
    let f = store.to_path_buf();
    let lock = tokio::task::spawn_blocking(move || auth::lock_in(&f))
        .await
        .map_err(|e| fail(format!("the credential store could not be locked: {e}")))?
        .map_err(|e| {
            let why = format!("the credential store could not be locked: {e}");
            if e.kind() == std::io::ErrorKind::TimedOut {
                later(why)
            } else {
                fail(why)
            }
        })?;
    let Some(stored) = lock.get(name) else { return Ok(None) };
    let unsaved = unsaved(store, name, &stored);
    let save = unsaved.is_some();
    let cred = unsaved.unwrap_or_else(|| stored.clone());
    validate_claude_destination(cfg, &cred)?;
    if !cred.expiring(auth::now(), MARGIN) {
        if save {
            keep(&lock, store, name, stored, &cred);
        }
        return Ok(Some(cred));
    }
    let command = sign_in_command(name, &cred);
    // the server may spend the old refresh token before it answers: the renewal and its save go on
    // in a task of their own, holding the lock, even when this request stops waiting or is dropped
    let (at, file, owned) = (at.clone(), store.to_path_buf(), name.to_string());
    let running = Running::start();
    let task = tokio::spawn(async move {
        let _running = running;
        let ask = async {
            match refresh_at(&at, &cred).await {
                // nobody else writes the store meanwhile, but the Codex CLI writes its own file
                Err(e) if e.kind == ErrorKind::Auth => match cred.metadata("source_file") {
                    Some(f) => renewed_by_cli(&cred, Path::new(f)).await.ok_or(e),
                    None => Err(e),
                },
                r => r,
            }
        };
        let renewed = tokio::time::timeout(RENEWAL_LIMIT, ask).await.map_err(|_| {
            later(format!("the server did not answer the renewal of {owned} in {}s", RENEWAL_LIMIT.as_secs()))
        })??;
        keep(&lock, &file, &owned, stored, &renewed);
        Ok::<_, ProviderError>(renewed)
    });
    // bounded: on timeout only this request fails; the next one reads what the task saved
    let renewed = tokio::time::timeout(Duration::from_secs(30), task)
        .await
        .map_err(|_| later(format!("renewing the login for {name} took over 30s")))?
        .map_err(|e| fail(format!("renewing the login for {name} failed: {e}")))?;
    // the command as it has to be typed for this login: a second account goes by a name of its own
    renewed.map(Some).map_err(|e| ProviderError { message: e.message.replace("`nexo auth login`", &command), ..e })
}

/// The command that signs in again to the login `name`, as it has to be typed: every Claude login is made under one
/// name, also one kept from before under another.
fn sign_in_command(name: &str, cred: &Credential) -> String {
    let login = if cred.metadata("flow") == Some("claude") { "anthropic-oauth" } else { name };
    format!("`nexo auth login {login}`")
}

/// A renewed login the store could not take, as on a full disk.
struct Unsaved {
    store: PathBuf,
    name: String,
    /// What the store still holds. Its refresh token is spent: the server would answer that the login has ended.
    spent: Credential,
    renewed: Credential,
    /// What the person has to know; None once told.
    warning: Option<String>,
}

/// Those of this process, which goes on with them until they are saved.
static UNSAVED: Mutex<Vec<Unsaved>> = Mutex::new(Vec::new());

/// The renewed login that takes the place of `stored`, which the store could not be rid of.
fn unsaved(store: &Path, name: &str, stored: &Credential) -> Option<Credential> {
    let all = UNSAVED.lock().unwrap_or_else(|e| e.into_inner());
    all.iter().find(|u| u.store == store && u.name == name && u.spent == *stored).map(|u| u.renewed.clone())
}

/// Writes the renewed login over `spent` in the locked store, or keeps it for this process when that fails.
fn keep(lock: &auth::Locked, store: &Path, name: &str, spent: Credential, renewed: &Credential) {
    let wrote = lock.set(name, renewed.clone());
    let mut all = UNSAVED.lock().unwrap_or_else(|e| e.into_inner());
    let before = all.iter().position(|u| u.store == store && u.name == name).map(|i| all.remove(i));
    let Err(e) = wrote else { return };
    tracing::warn!("could not save the renewed login for {name}: {e}");
    let warning = match before {
        Some(u) => u.warning,
        None => Some(format!(
            "the renewed login of {name} could not be saved ({e}): nexo tries again at each request, and if it closes \
             before that works, run {}",
            sign_in_command(name, renewed)
        )),
    };
    all.push(Unsaved { store: store.to_path_buf(), name: name.to_string(), spent, renewed: renewed.clone(), warning });
}

/// What to tell the person of a renewed login that could not be saved: once.
pub fn unsaved_warning() -> Option<String> {
    UNSAVED.lock().unwrap_or_else(|e| e.into_inner()).iter_mut().find_map(|u| u.warning.take())
}

/// The login the Codex CLI, which does not take nexo's lock, renewed at the same moment as `refused`, once it is in
/// its `file`: the server answered the CLI first, so its write is moments away.
async fn renewed_by_cli(refused: &Credential, file: &Path) -> Option<Credential> {
    for wait in [0, 200, 400] {
        tokio::time::sleep(Duration::from_millis(wait)).await;
        let new = crate::codex::from_cli(file)
            .ok()
            .filter(|c| c.secret() != refused.secret() && !c.expiring(auth::now(), MARGIN));
        if new.is_some() {
            return new;
        }
    }
    None
}

/// What to tell the person when the stored login `cfg` uses ends in the next days: no renewal extends it, so a long
/// run would stop there.
pub fn ends_soon(cfg: &ProviderConfig) -> Option<String> {
    ends_soon_in(&auth::file(), cfg)
}

pub fn ends_soon_in(store: &std::path::Path, cfg: &ProviderConfig) -> Option<String> {
    let name = cfg.auth.as_deref()?;
    let cred = auth::read_from(store).remove(name)?;
    let left = cred.login_ends()?.saturating_sub(auth::now());
    if left > WARN_BEFORE {
        return None;
    }
    let when = match left / 3600 {
        0 => "any moment now".to_string(),
        h if h < 48 => format!("in about {h} h"),
        h => format!("in about {} days", h / 24),
    };
    let command = sign_in_command(name, &cred);
    Some(format!("the login of {name} ends {when} and work then stops: run {command} before a long run"))
}

/// What a login adds to the provider's configuration.
pub fn apply(cfg: &ProviderConfig, cred: &Credential) -> ProviderConfig {
    let mut c = cfg.clone();
    match cred.metadata("flow") {
        Some("claude") if matches!(cred, Credential::Oauth { .. }) => {
            c.extra.insert("bearer".into(), toml::Value::Boolean(true));
            let key = c
                .headers
                .keys()
                .find(|k| k.eq_ignore_ascii_case("anthropic-beta"))
                .cloned()
                .unwrap_or_else(|| "anthropic-beta".into());
            let beta = c.headers.entry(key).or_default();
            if !beta.split(',').any(|v| v.trim() == "oauth-2025-04-20") {
                if !beta.trim().is_empty() {
                    beta.push(',');
                }
                beta.push_str("oauth-2025-04-20");
            }
        }
        Some("copilot") => {
            if let Some(base) = cred.metadata("base_url") {
                if c.base_url == crate::copilot::BASE_URL {
                    c.base_url = base.to_string();
                }
            }
        }
        Some("codex") => {
            c.login = Some("codex".into());
            let mut set = |k: &str, v: &str| {
                c.headers.entry(k.to_string()).or_insert_with(|| v.to_string());
            };
            set("originator", "nexo");
            set("x-codex-beta-features", "remote_compaction_v2");
            if let Some(id) = cred.metadata("account_id") {
                set("chatgpt-account-id", id);
            }
            c.extra.entry("omit_max_tokens".into()).or_insert(toml::Value::Boolean(true));
        }
        _ => {}
    }
    c
}
