use std::time::Duration;

use nexo_core::auth::{self, Credential};
use nexo_core::config::Billing;
use nexo_core::{ErrorKind, ProviderConfig, ProviderError};
use reqwest::header::HeaderMap;
use serde_json::Value;

use super::claude::claude_from_usage;
use super::codex::codex_from_usage;
use super::copilot::copilot_from_user;
use super::model::{PlanUsage, CLAUDE, CODEX, XAI};
use super::store::{account_seen, kind_of, record, snapshot, Account};
use super::xai::xai_from_billing;
use crate::login::{self, Endpoints};

/// The plan of provider `name` as its stored login sees it. `Ok(None)` when it has none to read: a
/// provider on a key, no login stored, or a subscription whose usage cannot be read.
pub async fn fetch(name: &str, cfg: &ProviderConfig) -> Result<Option<PlanUsage>, ProviderError> {
    fetch_in(&auth::file(), &Endpoints::default(), name, cfg).await
}

/// The longest wait `Retry-After` is read as: one at this length may stand for more.
const DAY: Duration = Duration::from_secs(86_400);

/// How long until the plan limit that refused a request with `e` ends, for a provider whose requests go with a stored
/// subscription login; None for a key (from any source, or `billing` other than `plan`). The wait the server asked
/// for, when it is over `soon`; else what the plan's own meters say, when one is spent.
pub async fn limit_ends_in(
    store: &std::path::Path,
    at: &Endpoints,
    name: &str,
    cfg: &ProviderConfig,
    model: &str,
    e: &ProviderError,
    soon: Duration,
) -> Option<Duration> {
    let kind = kind_of(cfg).filter(|_| cfg.billing() == Billing::Plan)?;
    if !by_login(store, name, cfg).await {
        return None;
    }
    if let Some(d) = e.retry_after.filter(|d| *d > soon && *d < DAY) {
        return Some(d);
    }
    let read = fetch_in(store, at, name, cfg).await.ok().flatten();
    let read = read.or_else(|| snapshot().family_for(name, kind).cloned());
    let now = auth::now() as i64;
    let left = read.and_then(|u| u.renews_at(model, now)).and_then(|at| u64::try_from(at - now).ok());
    left.map(Duration::from_secs).or(e.retry_after.filter(|d| *d > soon))
}

/// Whether the requests of `cfg` go with its stored subscription login. A key named directly goes before it (`xai` with
/// `XAI_API_KEY`), and a key can be stored in its place.
async fn by_login(store: &std::path::Path, name: &str, cfg: &ProviderConfig) -> bool {
    // the Claude login never sends a direct key (see `prepare_in`)
    if kind_of(cfg) != Some(CLAUDE) && login::direct_key(cfg).await.is_some() {
        return false;
    }
    let entry = cfg.auth.as_deref().unwrap_or(name);
    auth::read_checked(store).is_ok_and(|s| matches!(s.get(entry), Some(Credential::Oauth { .. })))
}

/// Whether a request of `cfg` is billed by itself. What the person set in `billing` stands: some plans are used with a
/// key.
pub async fn per_token_in(store: &std::path::Path, name: &str, cfg: &ProviderConfig) -> bool {
    match cfg.billing() {
        Billing::Api => true,
        Billing::Plan if cfg.billing.is_none() => !by_login(store, name, cfg).await,
        _ => false,
    }
}

/// Whether the plan behind the login of `cfg` has room for `model` now, read afresh; None when it cannot be read.
pub async fn plan_open_in(
    store: &std::path::Path,
    at: &Endpoints,
    name: &str,
    cfg: &ProviderConfig,
    model: &str,
) -> Option<bool> {
    let read = fetch_in(store, at, name, cfg).await.ok().flatten()?;
    (!read.meters.is_empty()).then(|| read.spent(model, auth::now() as i64).next().is_none())
}

pub async fn fetch_in(
    store: &std::path::Path,
    at: &Endpoints,
    name: &str,
    cfg: &ProviderConfig,
) -> Result<Option<PlanUsage>, ProviderError> {
    let Some(kind) = kind_of(cfg) else { return Ok(None) };
    // a key in the environment (or a command, or a file) is what the requests go with: no plan
    if login::direct_key(cfg).await.is_some() {
        // The dedicated Claude OAuth route never sends a direct API key (see prepare_in).
        account_seen(name, if kind == CLAUDE { Account::Missing } else { Account::Key });
        return Ok(None);
    }
    let entry = cfg.auth.clone().unwrap_or_else(|| name.to_string());
    // a store that cannot be parsed is an error naming it, not a provider without a plan
    let stored = auth::read_checked(store).map_err(|e| ProviderError::new(ErrorKind::Other, e.to_string()))?;
    match stored.get(&entry) {
        Some(Credential::Oauth { .. }) => account_seen(name, Account::Subscription(None)),
        other => {
            account_seen(name, if other.is_some() && kind != CLAUDE { Account::Key } else { Account::Missing });
            return Ok(None);
        }
    }
    let (cfg, key) = login::prepare_in(store, at, cfg).await?;
    let Some(key) = key else { return Ok(None) };
    let now = auth::now() as i64;
    let usage = match kind {
        CODEX => {
            let base = cfg.base_url.trim_end_matches('/');
            let root = base.strip_suffix("/codex").unwrap_or(base);
            let mut h = crate::http::headers(&cfg, &[("accept", "application/json".to_string())]);
            if let Ok(v) = format!("Bearer {key}").parse() {
                h.insert(reqwest::header::AUTHORIZATION, v);
            }
            let v = crate::http::get_json(&format!("{root}/wham/usage"), h).await?;
            codex_from_usage(&v, now)
        }
        CLAUDE => claude_from_usage(&claude_usage(at, &key).await?, now),
        XAI => xai_from_billing(&xai_billing(at, &key).await?, now),
        _ => {
            let v = copilot_user(at, &key).await?;
            copilot_from_user(&v, now)
        }
    };
    if let Some(u) = &usage {
        account_seen(name, Account::Subscription(Some(u.clone())));
        record(u.clone());
    }
    Ok(usage)
}

async fn copilot_user(at: &Endpoints, token: &str) -> Result<Value, ProviderError> {
    let resp = crate::http::client()?
        .get(format!("{}/copilot_internal/user", at.github_api))
        .bearer_auth(token)
        .header("accept", "application/json")
        .header("X-GitHub-Api-Version", "2025-04-01")
        .send()
        .await
        .map_err(crate::http::net_error)?;
    let status = resp.status().as_u16();
    if !(200..300).contains(&status) {
        return Err(ProviderError::from_http(status, "GitHub did not give the Copilot plan"));
    }
    resp.json::<Value>().await.map_err(crate::http::net_error)
}

/// `GET {chat proxy}/billing?format=credits`, the request the Grok CLI's `/usage` makes.
async fn xai_billing(at: &Endpoints, token: &str) -> Result<Value, ProviderError> {
    let mut h = HeaderMap::new();
    h.insert(reqwest::header::ACCEPT, reqwest::header::HeaderValue::from_static("application/json"));
    if let Ok(v) = format!("Bearer {token}").parse() {
        h.insert(reqwest::header::AUTHORIZATION, v);
    }
    crate::http::get_json(&format!("{}/billing?format=credits", at.xai_billing.trim_end_matches('/')), h).await
}

/// `GET {api}/api/oauth/usage` with the Claude login's access token (never logged).
async fn claude_usage(at: &Endpoints, token: &str) -> Result<Value, ProviderError> {
    let mut h = HeaderMap::new();
    h.insert(reqwest::header::ACCEPT, reqwest::header::HeaderValue::from_static("application/json"));
    h.insert("anthropic-beta", reqwest::header::HeaderValue::from_static("oauth-2025-04-20"));
    if let Ok(mut v) = format!("Bearer {token}").parse::<reqwest::header::HeaderValue>() {
        v.set_sensitive(true);
        h.insert(reqwest::header::AUTHORIZATION, v);
    }
    crate::http::get_json(&format!("{}/api/oauth/usage", at.anthropic_api.trim_end_matches('/')), h).await
}
