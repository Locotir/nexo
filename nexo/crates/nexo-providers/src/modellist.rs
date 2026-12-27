//! The models `/model` offers: for each provider that is ready, the ones in the configuration (the
//! default first), then the ones the vendor's own list holds, then the chat models of the models.dev
//! catalogue. Both lists come from files on disk, so opening the picker never waits for the network;
//! [`refresh`] fills the vendor file in the background (once a day) and a failure keeps what was there.

use std::collections::BTreeMap;
use std::future::Future;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::{Duration, Instant};

use nexo_core::{Config, ModelInfo, ProviderConfig};
use serde::{Deserialize, Serialize};

use crate::catalogue::{self, Catalogue};

/// A vendor list older than this is asked for again (plus deterministic per-provider jitter up to 15 min).
pub const TTL: Duration = Duration::from_secs(12 * 3600);
/// Maximum deterministic per-provider jitter added to [`TTL`] to avoid thundering herds.
const JITTER_MAX_SECS: u64 = 900;
/// After a failed or fruitless ask the same provider is left alone this long (this process only).
const RETRY: Duration = Duration::from_secs(10 * 60);

#[derive(Debug, Default, Clone, PartialEq, Serialize, Deserialize)]
struct Stored {
    /// Seconds since the epoch.
    at: u64,
    /// Where it was asked: a list from another address is not this provider's.
    base_url: String,
    /// Distinguish an API key endpoint from a subscription or a different protocol at the same address.
    /// No credentials or headers are part of the key. Old entries are stale but usable offline.
    #[serde(default)]
    route: Option<(String, Option<String>, String)>,
    /// Non-reversible SHA-256 fingerprint of non-secret auth/originator config identity (protocol, login,
    /// auth entry, key source selector, originator/org headers). Never includes secret values.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    route_fp: Option<String>,
    models: Vec<String>,
    #[serde(default)]
    details: Vec<ModelInfo>,
}

#[derive(Debug, Default, Clone, PartialEq, Serialize, Deserialize)]
struct Store {
    providers: BTreeMap<String, Stored>,
}

/// Where the vendor lists are kept.
pub fn cache_file() -> PathBuf {
    nexo_core::paths::cache_dir().join("vendor-models.json")
}

fn load(file: &Path) -> Store {
    std::fs::read_to_string(file).ok().and_then(|t| serde_json::from_str(&t).ok()).unwrap_or_default()
}

/// Short-lived cross-process lockfile around read-modify-write of `vendor-models.json`.
struct DiskLock(Option<PathBuf>);

impl DiskLock {
    fn acquire(file: &Path) -> DiskLock {
        let lock = file.with_extension("json.lock");
        if let Some(d) = lock.parent() {
            let _ = std::fs::create_dir_all(d);
        }
        let deadline = Instant::now() + Duration::from_millis(500);
        loop {
            match std::fs::OpenOptions::new().create_new(true).write(true).open(&lock) {
                Ok(mut f) => {
                    use std::io::Write;
                    let _ = write!(f, "{}", std::process::id());
                    return DiskLock(Some(lock));
                }
                Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {
                    // Break stale lockfiles left by crashed processes (> 30s old).
                    if std::fs::metadata(&lock)
                        .and_then(|m| m.modified())
                        .and_then(|t| t.elapsed().map_err(std::io::Error::other))
                        .is_ok_and(|age| age > Duration::from_secs(30))
                    {
                        let _ = std::fs::remove_file(&lock);
                        continue;
                    }
                    if Instant::now() >= deadline {
                        // Never block indefinitely; atomic temp+rename still protects file integrity.
                        return DiskLock(None);
                    }
                    std::thread::sleep(Duration::from_millis(10));
                }
                Err(_) => return DiskLock(None),
            }
        }
    }
}

impl Drop for DiskLock {
    fn drop(&mut self) {
        if let Some(path) = self.0.take() {
            let _ = std::fs::remove_file(path);
        }
    }
}

fn ttl_with_jitter(ttl: Duration, name: &str) -> u64 {
    if ttl.is_zero() {
        return 0;
    }
    let hex = nexo_core::hash::sha256_hex(name.as_bytes());
    let jitter = u64::from_str_radix(&hex[..8], 16).unwrap_or(0) % (JITTER_MAX_SECS + 1);
    ttl.as_secs().saturating_add(jitter)
}

fn save(file: &Path, store: &Store) {
    let Ok(text) = serde_json::to_string(store) else { return };
    if let Some(d) = file.parent() {
        let _ = std::fs::create_dir_all(d);
    }
    // one temporary file per process: two nexo sessions refreshing together never write the same one
    let tmp = file.with_extension(format!("json.{}.tmp", std::process::id()));
    if std::fs::write(&tmp, text).and_then(|_| std::fs::rename(&tmp, file)).is_err() {
        let _ = std::fs::remove_file(&tmp);
    }
}

/// The model ids the vendor listed last time for `provider` at `base_url`, from `file`.
#[cfg(test)]
fn listed(store: &Store, provider: &str, base_url: &str) -> Vec<String> {
    store.providers.get(provider).filter(|s| s.base_url == base_url).map(|s| s.models.clone()).unwrap_or_default()
}

/// One snapshot of the cached vendor model file, so callers looking up many models read it once.
#[derive(Debug, Default, Clone)]
pub struct Snapshot(Store);

fn route(name: &str, cfg: &ProviderConfig) -> (String, Option<String>, String) {
    (cfg.protocol.clone(), cfg.login.clone(), cfg.auth.clone().unwrap_or_else(|| name.into()))
}

fn route_fingerprint(name: &str, cfg: &ProviderConfig) -> String {
    let originator = cfg
        .headers
        .iter()
        .find(|(k, _)| k.eq_ignore_ascii_case("originator"))
        .map(|(_, v)| v.as_str())
        .or_else(|| cfg.extra.get("originator").and_then(|v| v.as_str()))
        .unwrap_or("");
    let org = cfg
        .headers
        .iter()
        .find(|(k, _)| k.eq_ignore_ascii_case("openai-organization"))
        .map(|(_, v)| v.as_str())
        .unwrap_or("");
    let cmd_bin = cfg.api_key_cmd.as_deref().and_then(|c| c.split_whitespace().next()).unwrap_or("");
    let key_file = cfg.api_key_file.as_ref().map(|p| p.to_string_lossy()).unwrap_or_default();
    let material = format!(
        "{}|{}|{}|{}|{}|{}|{}|{}",
        cfg.protocol,
        cfg.login.as_deref().unwrap_or(""),
        cfg.auth.as_deref().unwrap_or(name),
        cfg.api_key_env.as_deref().unwrap_or(""),
        key_file,
        cmd_bin,
        originator,
        org,
    );
    nexo_core::hash::sha256_hex(material.as_bytes())[..16].to_string()
}

impl Stored {
    fn matches(&self, name: &str, cfg: &ProviderConfig) -> bool {
        self.base_url == cfg.base_url
            && self.route.as_ref().is_none_or(|r| r == &route(name, cfg))
            && self.route_fp.as_ref().is_none_or(|fp| fp == &route_fingerprint(name, cfg))
    }
}

impl Snapshot {
    pub(crate) fn route_models(&self, provider: Option<&str>, cfg: &ProviderConfig) -> Option<Vec<ModelInfo>> {
        self.0
            .providers
            .iter()
            .find(|(name, stored)| provider.is_none_or(|p| p == name.as_str()) && stored.matches(name, cfg))
            .map(|(_, stored)| {
                stored
                    .models
                    .iter()
                    .map(|id| {
                        stored
                            .details
                            .iter()
                            .find(|m| &m.id == id)
                            .cloned()
                            .unwrap_or_else(|| ModelInfo { id: id.clone(), ..Default::default() })
                    })
                    .collect()
            })
    }

    pub fn load() -> Snapshot {
        Snapshot(load(&cache_file()))
    }

    pub fn has_list(&self, name: &str, cfg: &ProviderConfig) -> bool {
        self.0.providers.get(name).is_some_and(|s| s.matches(name, cfg))
    }

    pub fn ids(&self, name: &str, cfg: &ProviderConfig) -> &[String] {
        self.0.providers.get(name).filter(|s| s.matches(name, cfg)).map_or(&[], |s| s.models.as_slice())
    }

    pub fn models(&self, name: &str, cfg: &ProviderConfig) -> &[ModelInfo] {
        self.0.providers.get(name).filter(|s| s.matches(name, cfg)).map_or(&[], |s| s.details.as_slice())
    }

    /// Whether the cached vendor list for `(name, cfg)` is absent or older than [`TTL`].
    pub fn is_stale(&self, name: &str, cfg: &ProviderConfig) -> bool {
        !self.0.providers.get(name).is_some_and(|s| {
            s.matches(name, cfg)
                && s.route.is_some()
                && nexo_core::auth::now().checked_sub(s.at).is_some_and(|age| age < ttl_with_jitter(TTL, name))
        })
    }

    pub fn preset_default(cfg: &Config, name: &str, model: &str) -> bool {
        cfg.explicit_providers.as_ref().is_some_and(|explicit| {
            !(cfg.model.is_some() && cfg.provider.as_deref() == Some(name))
                && explicit.get(name).and_then(|p| p.default_model.as_deref()).is_none()
                && cfg.providers.get(name).and_then(|p| p.default_model.as_deref()) == Some(model)
        })
    }

    /// Replace only a preset default that the cached provider list no longer offers.
    pub fn pick_default(&self, cfg: &Config, name: &str, model: &str) -> Option<String> {
        if !Self::preset_default(cfg, name, model) {
            return None;
        }
        let ids = self.ids(name, cfg.providers.get(name)?);
        if ids.iter().any(|id| id == model) {
            return None;
        }
        ids.iter().find(|id| cfg.check_model(name, id).is_ok()).cloned()
    }

    pub fn detail(&self, name: &str, cfg: &ProviderConfig, model: &str) -> Option<ModelInfo> {
        self.models(name, cfg)
            .iter()
            .find(|m| m.id == model)
            .cloned()
            .or_else(|| {
                self.ids(name, cfg)
                    .iter()
                    .any(|id| id == model)
                    .then(|| ModelInfo { id: model.into(), ..Default::default() })
            })
            .or_else(|| {
                crate::codex::authoritative(cfg, self.has_list(name, cfg))
                    .then(|| ModelInfo { id: model.into(), ..Default::default() })
            })
    }
}

#[cfg(test)]
fn details_from(file: &Path, provider: &str, base_url: &str, model: &str) -> Option<ModelInfo> {
    load(file)
        .providers
        .get(provider)
        .filter(|s| s.base_url == base_url)?
        .details
        .iter()
        .find(|m| m.id == model)
        .cloned()
}

/// What `/model` offers, from the files on disk (the catalogue and the vendor lists as last cached).
pub fn choices(cfg: &Config) -> Vec<(String, String)> {
    choices_from(cfg, catalogue::cached().as_deref(), &cache_file())
}

/// [`choices`] with the catalogue and the vendor file given.
pub fn choices_from(cfg: &Config, catalogue: Option<&Catalogue>, vendor_file: &Path) -> Vec<(String, String)> {
    let snapshot = Snapshot(load(vendor_file));
    let mut out: Vec<(String, String)> = Vec::new();
    for (name, p) in &cfg.providers {
        if !p.ready(name) {
            continue;
        }
        let mut ids: Vec<String> = Vec::new();
        let add = |ids: &mut Vec<String>, m: &str| {
            // a name earlier versions made up for the fast option is no model
            let made_up = nexo_core::fast::option_base(p, m).is_some();
            if !m.is_empty() && !made_up && !ids.iter().any(|x| x == m) {
                ids.push(m.to_string());
            }
        };
        let live = snapshot.ids(name, p);
        // Codex's account list is authoritative, even when it is old.
        if crate::codex::authoritative(p, snapshot.has_list(name, p)) {
            out.extend(live.iter().cloned().map(|m| (name.clone(), m)));
            if live.is_empty() {
                if let Some(explicit) = cfg.explicit_providers.as_ref().and_then(|all| all.get(name)) {
                    for m in &explicit.models {
                        add(&mut ids, m);
                    }
                    if let Some(m) = &explicit.default_model {
                        add(&mut ids, m);
                    }
                }
                if cfg.provider.as_deref() == Some(name) {
                    if let Some(m) = &cfg.model {
                        add(&mut ids, m);
                    }
                }
                out.extend(ids.into_iter().map(|m| (name.clone(), m)));
            }
            continue;
        }
        for m in live {
            let chat = catalogue.map_or(!catalogue::looks_like_non_chat(m), |c| c.is_chat(name, m));
            if chat {
                add(&mut ids, m);
            }
        }
        // Built-in lists and models.dev are suggestions, not the account's entitlements. Keep
        // genuinely configured/custom IDs, but don't reintroduce a withdrawn preset after a refresh.
        let explicit = cfg.explicit_providers.as_ref().map(|all| all.get(name));
        let pinned = if live.is_empty() || explicit.is_none() {
            &p.models[..]
        } else {
            explicit.flatten().map_or(&[][..], |p| p.models.as_slice())
        };
        for m in pinned {
            add(&mut ids, m);
        }
        if let Some(d) = p.default_model.as_ref().filter(|d| {
            live.is_empty()
                || explicit.is_none()
                || live.contains(d)
                || explicit.flatten().and_then(|p| p.default_model.as_ref()) == Some(d)
        }) {
            add(&mut ids, d);
        }
        if let Some(c) = catalogue.filter(|_| live.is_empty()) {
            for m in c.chat_models_of(name) {
                add(&mut ids, &m);
            }
        }
        out.extend(ids.into_iter().map(|m| (name.clone(), m)));
    }
    out
}

static TRIED: Mutex<Vec<(String, Instant)>> = Mutex::new(Vec::new());

/// Asks each ready provider for its model list when the cached one is older than [`TTL`] (or none),
/// through `fetch`, and keeps the answers in `file`. A provider that does not answer in `timeout`, or
/// answers with an error, keeps its last list. Returns whether the file changed.
pub async fn refresh<F, Fut>(cfg: &Config, file: &Path, timeout: Duration, fetch: F) -> bool
where
    F: Fn(ProviderConfig) -> Fut,
    Fut: Future<Output = Result<Vec<String>, String>>,
{
    refresh_details(cfg, file, timeout, |p| {
        let answer = fetch(p);
        async move { answer.await.map(|ids| ids.into_iter().map(|id| ModelInfo { id, ..Default::default() }).collect()) }
    }).await
}

/// Like `refresh`, retaining capabilities and exact effort names rather than only model ids.
pub async fn refresh_details<F, Fut>(cfg: &Config, file: &Path, timeout: Duration, fetch: F) -> bool
where
    F: Fn(ProviderConfig) -> Fut,
    Fut: Future<Output = Result<Vec<ModelInfo>, String>>,
{
    refresh_details_report(cfg, file, timeout, fetch).await.changed
}

/// Refresh outcome. Failures never include server responses or credentials.
#[derive(Debug, Default)]
pub struct RefreshReport {
    pub changed: bool,
    pub failures: Vec<(String, RefreshFailure)>,
}

#[derive(Debug, PartialEq, Eq)]
pub enum RefreshFailure {
    Timeout,
    Error,
    Empty,
}

/// Refresh lists and report failed attempts without exposing untrusted error bodies.
pub async fn refresh_details_report<F, Fut>(cfg: &Config, file: &Path, timeout: Duration, fetch: F) -> RefreshReport
where
    F: Fn(ProviderConfig) -> Fut,
    Fut: Future<Output = Result<Vec<ModelInfo>, String>>,
{
    refresh_report_within(cfg, file, timeout, TTL, fetch).await
}

/// [`refresh_details_report`] asking again every provider whose cached list is older than `ttl` (zero: all of them,
/// which is what opening nexo does).
pub async fn refresh_report_within<F, Fut>(
    cfg: &Config,
    file: &Path,
    timeout: Duration,
    ttl: Duration,
    fetch: F,
) -> RefreshReport
where
    F: Fn(ProviderConfig) -> Fut,
    Fut: Future<Output = Result<Vec<ModelInfo>, String>>,
{
    let store = load(file);
    let mut due: Vec<(String, ProviderConfig)> = Vec::new();
    {
        let mut tried = TRIED.lock().unwrap_or_else(|e| e.into_inner());
        for (name, p) in &cfg.providers {
            // In the merged CLI config a no-key preset (e.g. localhost) is not evidence that
            // a server is configured. A real credential, explicit stanza or active target is.
            if cfg.explicit_providers.as_ref().is_some_and(|explicit| !explicit.contains_key(name))
                && !p.needs_key()
                && cfg.provider.as_ref() != Some(name)
            {
                continue;
            }
            if !p.ready(name) {
                continue;
            }
            let effective_ttl = ttl_with_jitter(ttl, name);
            let fresh = store.providers.get(name).is_some_and(|s| {
                s.matches(name, p)
                    && s.route.is_some()
                    && s.route_fp.is_some()
                    && nexo_core::auth::now().checked_sub(s.at).is_some_and(|age| age < effective_ttl)
            });
            // A failed endpoint must not delay discovery after the person changes
            // the provider address. Scope retries exactly like the on-disk metadata.
            let key = format!("{:?}", (file, name, &p.base_url, route(name, p), route_fingerprint(name, p)));
            let recent = tried.iter().any(|(k, t)| *k == key && t.elapsed() < RETRY);
            if fresh || recent {
                continue;
            }
            tried.retain(|(k, _)| *k != key);
            tried.push((key, Instant::now()));
            due.push((name.clone(), p.clone()));
        }
    }
    if due.is_empty() {
        return RefreshReport::default();
    }
    let answers = futures::future::join_all(due.into_iter().map(|(name, p)| {
        let ask = fetch(p.clone());
        async move {
            let r = match tokio::time::timeout(timeout, ask).await {
                Err(_) => Err(RefreshFailure::Timeout),
                Ok(Err(_)) => Err(RefreshFailure::Error),
                Ok(Ok(models)) => Ok(models),
            };
            (name, r)
        }
    }))
    .await;
    let _guard = WRITER.lock().unwrap_or_else(|e| e.into_inner());
    let _disk = DiskLock::acquire(file);
    let mut store = load(file);
    let before = store.clone();
    let mut failures = Vec::new();
    for (name, models) in answers {
        let models = match models {
            Ok(models) => models,
            Err(reason) => {
                failures.push((name, reason));
                continue;
            }
        };
        let cfg = &cfg.providers[&name];
        replace(&mut store, &name, cfg, models);
    }
    let changed = store != before;
    if changed {
        save(file, &store);
    }
    RefreshReport { changed, failures }
}

/// Non-destructive (Last-Known-Good) merge across refreshes on the same route:
/// degraded responses that omit context window, output limit, pricing, or collapse multi-level
/// efforts to a bare `["none"]` placeholder retain prior confirmed fields. Explicit empty effort
/// lists (`efforts_known && efforts.is_empty()`) still clear efforts. Disappeared IDs drop out.
fn replace(store: &mut Store, name: &str, cfg: &ProviderConfig, mut models: Vec<ModelInfo>) {
    if let Some(old) = store.providers.get(name).filter(|s| s.matches(name, cfg)) {
        for m in &mut models {
            let Some(previous) = old.details.iter().find(|p| p.id == m.id) else { continue };
            let degraded_id_only = m.context_window.is_none()
                && m.max_prompt_tokens.is_none()
                && m.max_output.is_none()
                && m.pricing.is_none();
            if m.context_window.is_none() {
                m.context_window = previous.context_window;
            }
            if m.max_prompt_tokens.is_none() {
                m.max_prompt_tokens = previous.max_prompt_tokens;
            }
            if m.max_output.is_none() {
                m.max_output = previous.max_output;
            }
            if m.pricing.is_none() {
                m.pricing = previous.pricing;
            }
            if degraded_id_only {
                m.vision |= previous.vision;
                m.tools |= previous.tools;
                m.reasoning |= previous.reasoning;
                if m.display.is_none() {
                    m.display.clone_from(&previous.display);
                }
            }
            if !m.tiers_known && !m.efforts_known && m.efforts.is_empty() {
                m.tiers_known = previous.tiers_known;
                m.fast_tier.clone_from(&previous.fast_tier);
            }
            let prev_has_efforts = previous.efforts_known || !previous.efforts.is_empty();
            let placeholder_none = m.efforts.len() == 1 && m.efforts[0] == "none" && previous.efforts.len() > 1;
            if prev_has_efforts && ((!m.efforts_known && m.efforts.is_empty()) || placeholder_none) {
                m.efforts_known = true;
                m.efforts.clone_from(&previous.efforts);
                m.default_effort.clone_from(&previous.default_effort);
                m.multi_agent_effort.clone_from(&previous.multi_agent_effort);
                m.reasoning |= previous.reasoning;
            }
        }
    }
    store.providers.insert(
        name.into(),
        Stored {
            at: nexo_core::auth::now(),
            base_url: cfg.base_url.clone(),
            route: Some(route(name, cfg)),
            route_fp: Some(route_fingerprint(name, cfg)),
            models: models.iter().map(|m| m.id.clone()).collect(),
            details: models,
        },
    );
}

/// Shared by the TTL task, an explicitly requested `nexo models` GET and the authenticated
/// setup wizard. Hold the lock only for the local read-modify-rename, never during network IO.
static WRITER: Mutex<()> = Mutex::new(());
pub fn remember(name: &str, cfg: &ProviderConfig, models: Vec<ModelInfo>) {
    let _guard = WRITER.lock().unwrap_or_else(|e| e.into_inner());
    let file = cache_file();
    let _disk = DiskLock::acquire(&file);
    let mut store = load(&file);
    replace(&mut store, name, cfg, models);
    save(&file, &store);
}

#[cfg(test)]
mod tests {
    use super::*;

    fn config(models: &[&str]) -> Config {
        // `ready()` reads the credential store: not the one of whoever runs the tests
        std::env::set_var("NEXO_AUTH_FILE", "/nonexistent/nexo-test-auth.json");
        let mut c = Config::default();
        let mut p = ProviderConfig::new("openai-chat", "http://127.0.0.1:1/v1", None);
        p.models = models.iter().map(|m| m.to_string()).collect();
        c.providers.insert("xai".into(), p);
        let mut off = ProviderConfig::new("openai-chat", "https://api.example.com/v1", Some("NEXO_TEST_NO_SUCH_KEY"));
        off.models = vec!["off-model".into()];
        c.providers.insert("zzz-no-key".into(), off);
        c
    }

    #[test]
    fn stale_list_wins_over_preset_default_and_offline_efforts() {
        let mut cfg = Config::default();
        let mut p = ProviderConfig::new("openai-responses", "https://chatgpt.com/backend-api/codex", None);
        p.login = Some("codex".into());
        p.default_model = Some("gpt-6-astra".into());
        p.models = vec!["gpt-6-astra".into()];
        cfg.providers.insert("codex".into(), p.clone());
        cfg.explicit_providers = Some(Default::default());
        let mut store = Store::default();
        replace(&mut store, "codex", &p, vec![ModelInfo { id: "new".into(), ..Default::default() }]);
        store.providers.get_mut("codex").unwrap().at = 1;
        let snap = Snapshot(store);
        assert_eq!(snap.pick_default(&cfg, "codex", "gpt-6-astra").as_deref(), Some("new"));
        let detail = snap.detail("codex", &p, "gpt-6-astra");
        assert_eq!(crate::efforts::resolve(&p, "gpt-6-astra", detail.as_ref()).levels, Some(vec![]));
        cfg.explicit_providers.as_mut().unwrap().insert("codex".into(), p.clone());
        assert_eq!(snap.pick_default(&cfg, "codex", "gpt-6-astra"), None);
        cfg.explicit_providers = Some(Default::default());
        cfg.provider = Some("codex".into());
        cfg.model = Some("gpt-6-astra".into());
        assert_eq!(snap.pick_default(&cfg, "codex", "gpt-6-astra"), None);
    }

    #[test]
    fn fast_tiers_survive_id_only_refresh_but_not_explicit_empty() {
        let mut store = Store::default();
        let p = ProviderConfig::new("openai-responses", "http://example", None);
        let rich =
            ModelInfo { id: "m".into(), tiers_known: true, fast_tier: Some("quick".into()), ..Default::default() };
        replace(&mut store, "p", &p, vec![rich]);
        replace(&mut store, "p", &p, vec![ModelInfo { id: "m".into(), ..Default::default() }]);
        assert_eq!(store.providers["p"].details[0].fast_tier.as_deref(), Some("quick"));
        replace(&mut store, "p", &p, vec![ModelInfo { id: "m".into(), tiers_known: true, ..Default::default() }]);
        assert_eq!(store.providers["p"].details[0].fast_tier, None);
    }

    fn catalogue() -> Catalogue {
        Catalogue::parse(
            r#"{"xai":{"models":{
              "grok-4.7":{"release_date":"2026-09-21","modalities":{"output":["text"]}},
              "grok-4.3":{"release_date":"2026-05-01","modalities":{"output":["text"]}},
              "grok-4":{"release_date":"2025-07-01","status":"deprecated","modalities":{"output":["text"]}},
              "grok-imagine-image":{"release_date":"2026-08-01","modalities":{"output":["image"]}},
              "grok-imagine-video":{"modalities":{"output":["video"]}},
              "grok-4.20-multi-agent-0309":{"modalities":{"output":["text"]}}}},
              "zzz-no-key":{"models":{"m":{"modalities":{"output":["text"]}}}}}"#,
        )
        .unwrap()
    }

    #[tokio::test]
    async fn refresh_reports_failures_without_discarding_cached_models() {
        let d = tempfile::tempdir().unwrap();
        let file = d.path().join("models.json");
        let c = config(&[]);
        assert!(
            refresh_details(&c, &file, Duration::from_secs(1), |_| async {
                Ok(vec![ModelInfo { id: "old".into(), ..Default::default() }])
            })
            .await
        );
        // Force a stale cache and an independent retry key.
        let mut store = load(&file);
        store.providers.get_mut("xai").unwrap().at = 0;
        let other = d.path().join("stale.json");
        save(&other, &store);
        let report = refresh_details_report(&c, &other, Duration::from_secs(1), |_| async {
            Err("secret server response".into())
        })
        .await;
        assert!(!report.changed);
        assert_eq!(report.failures, [("xai".into(), RefreshFailure::Error)]);
        assert_eq!(listed(&load(&other), "xai", &c.providers["xai"].base_url), ["old"]);
        assert!(!format!("{report:?}").contains("secret"));
    }

    #[test]
    fn a_ready_provider_offers_its_own_models_then_the_catalogue_chat_ones() {
        let d = tempfile::tempdir().unwrap();
        let got = choices_from(&config(&["grok-4"]), Some(&catalogue()), &d.path().join("v.json"));
        let xai: Vec<&str> = got.iter().filter(|(p, _)| p == "xai").map(|(_, m)| m.as_str()).collect();
        // newest first after the configured one; the retired and the image/video ones left out
        assert_eq!(xai, ["grok-4", "grok-4.7", "grok-4.3"]);
        // a provider that is not ready (a key that is not there) offers nothing
        assert!(!got.iter().any(|(p, _)| p == "zzz-no-key"));
    }

    #[tokio::test]
    async fn codex_empty_get_survives_restart() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("vendor-models.json");
        let mut config = Config::default();
        let mut cfg = crate::presets().remove("codex").unwrap();
        let key = dir.path().join("key");
        std::fs::write(&key, "synthetic").unwrap();
        cfg.api_key_file = Some(key);
        config.providers.insert("codex".into(), cfg.clone());
        assert!(!Snapshot(load(&file)).has_list("codex", &cfg));
        let report = refresh_details_report(&config, &file, Duration::from_secs(1), |_| async {
            crate::codex::catalog(&serde_json::json!({"models":[]})).ok_or_else(|| "invalid response".into())
        })
        .await;
        assert!(report.failures.is_empty(), "{report:?}");
        let snapshot = Snapshot(load(&file));
        assert_eq!(snapshot.route_models(Some("codex"), &cfg), Some(vec![]));
        assert!(choices_from(&config, None, &file).is_empty());
        assert!(snapshot.detail("codex", &cfg, &cfg.models[0]).is_some());
    }

    #[test]
    fn empty_list_is_fetched_and_missing_xai_has_no_detail() {
        let mut codex = ProviderConfig::new("openai-responses", "http://localhost", None);
        codex.login = Some("codex".into());
        let xai = ProviderConfig::new("openai-responses", "http://localhost", None);
        let mut store = Store::default();
        replace(&mut store, "codex", &codex, vec![]);
        replace(&mut store, "xai", &xai, vec![ModelInfo { id: "live".into(), ..Default::default() }]);
        let snap = Snapshot(store);
        assert!(snap.has_list("codex", &codex));
        assert!(snap.ids("codex", &codex).is_empty());
        assert!(snap.detail("xai", &xai, "missing").is_none());
    }

    #[test]
    fn codex_live_list_is_authoritative_and_other_live_names_come_first() {
        let d = tempfile::tempdir().unwrap();
        let f = d.path().join("v.json");
        let mut c = config(&["custom"]);
        let mut codex = ProviderConfig::new("openai-responses", "http://127.0.0.1:2", None);
        codex.login = Some("codex".into());
        let key = d.path().join("key");
        std::fs::write(&key, "k").unwrap();
        codex.api_key_file = Some(key);
        codex.models = vec!["configured".into()];
        c.providers.insert("codex".into(), codex);
        let mut store = Store::default();
        for (name, ids) in [("codex", vec!["second", "first"]), ("xai", vec!["live"])] {
            let cfg = &c.providers[name];
            store.providers.insert(
                name.into(),
                Stored {
                    at: 1,
                    base_url: cfg.base_url.clone(),
                    models: ids.into_iter().map(String::from).collect(),
                    ..Default::default()
                },
            );
        }
        save(&f, &store);
        let got = choices_from(&c, None, &f);
        let of = |n: &str| got.iter().filter(|(p, _)| p == n).map(|(_, m)| m.as_str()).collect::<Vec<_>>();
        assert_eq!(of("codex"), ["second", "first"]);
        assert_eq!(of("xai"), ["live", "custom"]);
    }

    #[test]
    fn empty_codex_list_only_offers_explicit_names() {
        let d = tempfile::tempdir().unwrap();
        let f = d.path().join("v.json");
        let key = d.path().join("key");
        std::fs::write(&key, "k").unwrap();
        let mut c = config(&[]);
        let mut p = ProviderConfig::new("openai-responses", "http://localhost", None);
        p.login = Some("codex".into());
        p.api_key_file = Some(key);
        p.models = vec!["builtin".into()];
        let mut explicit = p.clone();
        explicit.models = vec!["mine".into()];
        c.providers.insert("codex".into(), p.clone());
        c.explicit_providers = Some([(String::from("codex"), explicit)].into_iter().collect());
        let mut store = Store::default();
        replace(&mut store, "codex", &p, vec![]);
        save(&f, &store);
        let got = choices_from(&c, None, &f);
        assert_eq!(
            got.iter().filter(|(name, _)| name == "codex").map(|(_, m)| m.as_str()).collect::<Vec<_>>(),
            ["mine"]
        );
    }

    #[test]
    fn names_made_up_for_the_fast_option_are_not_offered() {
        let d = tempfile::tempdir().unwrap();
        let key = d.path().join("key");
        std::fs::write(&key, "k").unwrap();
        let mut c = config(&["m", "m-fast"]);
        let mut sub = ProviderConfig::new("openai-responses", "https://chatgpt.com/backend-api/codex", None);
        sub.models = vec!["gpt-x".into(), "gpt-x-fast".into()];
        sub.login = Some("codex".into());
        sub.api_key_file = Some(key);
        c.providers.insert("codex".into(), sub);
        let got = choices_from(&c, None, &d.path().join("v.json"));
        let of = |n: &str| got.iter().filter(|(p, _)| p == n).map(|(_, m)| m.as_str()).collect::<Vec<_>>();
        assert_eq!(of("codex"), ["gpt-x"]);
        assert_eq!(of("xai"), ["m", "m-fast"], "elsewhere it is a model of its own");
    }

    #[test]
    fn without_a_catalogue_the_configured_models_stay() {
        let d = tempfile::tempdir().unwrap();
        let mut c = config(&["a"]);
        c.providers.get_mut("xai").unwrap().default_model = Some("b".into());
        let got = choices_from(&c, None, &d.path().join("v.json"));
        assert_eq!(got, [("xai".to_string(), "a".to_string()), ("xai".to_string(), "b".to_string())]);
    }

    #[tokio::test]
    async fn a_model_the_vendor_adds_shows_up_after_a_refresh_and_non_chat_ones_do_not() {
        let d = tempfile::tempdir().unwrap();
        let f = d.path().join("v.json");
        let c = config(&["grok-4.7"]);
        let ask = |ids: &'static [&'static str]| {
            move |_p: ProviderConfig| async move { Ok::<_, String>(ids.iter().map(|s| s.to_string()).collect()) }
        };
        assert!(
            refresh(&c, &f, Duration::from_secs(5), ask(&["grok-4.7", "grok-5", "grok-imagine-image-2", "tts-1"]))
                .await
        );
        let got = choices_from(&c, Some(&catalogue()), &f);
        let xai: Vec<&str> = got.iter().filter(|(p, _)| p == "xai").map(|(_, m)| m.as_str()).collect();
        assert_eq!(xai, ["grok-4.7", "grok-5"]);
    }

    #[tokio::test]
    async fn a_list_older_than_a_day_is_asked_again_and_a_fresh_one_is_not() {
        let d = tempfile::tempdir().unwrap();
        let f = d.path().join("v.json");
        let c = config(&["a"]);
        let mut store = Store::default();
        let base = c.providers["xai"].base_url.clone();
        store.providers.insert(
            "xai".into(),
            Stored { at: 1, base_url: base.clone(), models: vec!["old".into()], ..Default::default() },
        );
        save(&f, &store);
        let new = |_p: ProviderConfig| async { Ok::<_, String>(vec!["new".to_string()]) };
        assert!(refresh(&c, &f, Duration::from_secs(5), new).await);
        assert_eq!(listed(&load(&f), "xai", &base), ["new"]);
        // asked a moment ago: left alone
        let asked = std::sync::atomic::AtomicUsize::new(0);
        let again = |_p: ProviderConfig| {
            asked.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            async { Ok::<_, String>(vec!["newer".to_string()]) }
        };
        assert!(!refresh(&c, &f, Duration::from_secs(5), again).await);
        assert_eq!(asked.load(std::sync::atomic::Ordering::SeqCst), 0);
    }

    #[tokio::test]
    async fn future_timestamp_is_revalidated_without_losing_cached_efforts_on_failure() {
        let d = tempfile::tempdir().unwrap();
        let f = d.path().join("v.json");
        let c = config(&["a"]);
        let base = &c.providers["xai"].base_url;
        let old = ModelInfo { id: "old".into(), efforts: vec!["high".into()], ..Default::default() };
        let mut store = Store::default();
        store.providers.insert(
            "xai".into(),
            Stored {
                at: u64::MAX,
                base_url: base.clone(),
                models: vec![old.id.clone()],
                details: vec![old.clone()],
                ..Default::default()
            },
        );
        save(&f, &store);
        let asked = std::sync::atomic::AtomicUsize::new(0);
        assert!(
            !refresh_details(&c, &f, Duration::from_secs(1), |_| {
                asked.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                async { Err("offline".into()) }
            })
            .await
        );
        assert_eq!(asked.load(std::sync::atomic::Ordering::SeqCst), 1);
        assert_eq!(details_from(&f, "xai", base, "old"), Some(old));
    }

    #[tokio::test]
    async fn metadata_survives_disk_refresh_failure_and_endpoint_changes() {
        let d = tempfile::tempdir().unwrap();
        let f = d.path().join("v.json");
        let c = config(&["a"]);
        let model = ModelInfo { id: "new".into(), efforts: vec!["low".into(), "ultra".into()], ..Default::default() };
        let expected = model.clone();
        assert!(
            refresh_details(&c, &f, Duration::from_secs(1), move |_| {
                let model = model.clone();
                async move { Ok(vec![model]) }
            })
            .await
        );
        assert_eq!(details_from(&f, "xai", &c.providers["xai"].base_url, "new"), Some(expected.clone()));
        assert_eq!(details_from(&f, "xai", "http://different/v1", "new"), None);
        assert!(!refresh_details(&c, &f, Duration::from_secs(1), |_| async { Err("offline".into()) }).await);
        assert_eq!(details_from(&f, "xai", &c.providers["xai"].base_url, "new"), Some(expected));
        // The original on-disk id-only format still loads.
        std::fs::write(&f, r#"{"providers":{"xai":{"at":1,"base_url":"old","models":["legacy"]}}}"#).unwrap();
        assert_eq!(listed(&load(&f), "xai", "old"), ["legacy"]);
    }

    /// What opening nexo does: every ready provider is asked whatever the age of its list, each with its own limit;
    /// one that does not answer in time or fails keeps its old list, and the file is replaced whole.
    #[tokio::test]
    async fn startup_refresh_asks_every_provider_and_failure_keeps_the_cache() {
        let d = tempfile::tempdir().unwrap();
        let f = d.path().join("v.json");
        let c = config(&["a"]);
        let base = c.providers["xai"].base_url.clone();
        let old = ModelInfo { id: "old".into(), efforts: vec!["low".into(), "high".into()], ..Default::default() };
        let mut store = Store::default();
        let fresh = nexo_core::auth::now();
        store.providers.insert(
            "xai".into(),
            Stored {
                at: fresh,
                base_url: base.clone(),
                models: vec!["old".into()],
                details: vec![old.clone()],
                ..Default::default()
            },
        );
        save(&f, &store);
        // a list from a minute ago is not asked again by the daily rule, but is by the startup one
        let asked = std::sync::atomic::AtomicUsize::new(0);
        let slow = |_: ProviderConfig| {
            asked.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            async {
                tokio::time::sleep(Duration::from_secs(30)).await;
                Ok::<_, String>(vec![ModelInfo { id: "never".into(), ..Default::default() }])
            }
        };
        let t = Instant::now();
        let r = refresh_report_within(&c, &f, Duration::from_millis(150), Duration::ZERO, slow).await;
        assert!(t.elapsed() < Duration::from_secs(5), "the limit bounds the wait");
        assert_eq!(asked.load(std::sync::atomic::Ordering::SeqCst), 1);
        assert!(!r.changed);
        assert_eq!(r.failures, vec![("xai".to_string(), RefreshFailure::Timeout)]);
        assert_eq!(details_from(&f, "xai", &base, "old"), Some(old.clone()), "the old list stays");
        // an answer replaces it, whole and atomically: no temporary file is left, the file parses
        let new = ModelInfo { id: "new".into(), efforts: vec!["low".into(), "xhigh".into()], ..Default::default() };
        let n = new.clone();
        let c2 = config(&["b"]);
        let r = refresh_report_within(&c2, &f, Duration::from_secs(1), Duration::ZERO, move |_| {
            let n = n.clone();
            async move { Ok(vec![n]) }
        })
        .await;
        // the same provider was asked a moment ago by this process: the back-off holds, nothing is asked twice
        assert!(!r.changed || details_from(&f, "xai", &base, "new") == Some(new));
        let leftovers: Vec<_> = std::fs::read_dir(d.path())
            .unwrap()
            .filter_map(|e| e.ok())
            .filter(|e| e.file_name().to_string_lossy().ends_with(".tmp"))
            .collect();
        assert!(leftovers.is_empty(), "{leftovers:?}");
        assert!(serde_json::from_str::<serde_json::Value>(&std::fs::read_to_string(&f).unwrap()).is_ok());
    }

    #[tokio::test]
    async fn endpoint_change_retries_discovery_and_keeps_efforts_scoped() {
        let d = tempfile::tempdir().unwrap();
        let f = d.path().join("v.json");
        let mut c = config(&["a"]);
        let old_base = c.providers["xai"].base_url.clone();
        let old = ModelInfo { id: "shared".into(), efforts: vec!["high".into()], ..Default::default() };
        let mut store = Store::default();
        store.providers.insert(
            "xai".into(),
            Stored {
                at: 1,
                base_url: old_base.clone(),
                models: vec![old.id.clone()],
                details: vec![old.clone()],
                ..Default::default()
            },
        );
        save(&f, &store);
        let asked = std::sync::atomic::AtomicUsize::new(0);
        let fail = |_: ProviderConfig| {
            asked.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            async { Err::<Vec<ModelInfo>, String>("offline".into()) }
        };
        assert!(!refresh_details(&c, &f, Duration::from_secs(1), fail).await);
        assert!(!refresh_details(&c, &f, Duration::from_secs(1), fail).await);
        assert_eq!(asked.load(std::sync::atomic::Ordering::SeqCst), 1, "same endpoint must back off");
        assert_eq!(details_from(&f, "xai", &old_base, "shared"), Some(old));

        let new_base = "http://127.0.0.1:2/v1";
        c.providers.get_mut("xai").unwrap().base_url = new_base.into();
        let new = ModelInfo {
            id: "shared".into(),
            reasoning: true,
            efforts: vec!["low".into(), "ultra".into()],
            ..Default::default()
        };
        let expected = new.clone();
        assert!(
            refresh_details(&c, &f, Duration::from_secs(1), move |p| {
                assert_eq!(p.base_url, new_base);
                let new = new.clone();
                async move { Ok(vec![new]) }
            })
            .await,
            "changing endpoint must not inherit the failed endpoint's retry delay"
        );
        assert_eq!(details_from(&f, "xai", new_base, "shared"), Some(expected));
        assert_eq!(details_from(&f, "xai", &old_base, "shared"), None);
        assert_eq!(listed(&load(&f), "xai", new_base), ["shared"]);
    }

    #[tokio::test]
    async fn offline_keeps_the_cached_list() {
        let d = tempfile::tempdir().unwrap();
        let f = d.path().join("v.json");
        let mut c = config(&["a"]);
        let mut store = Store::default();
        store.providers.insert(
            "xai".into(),
            Stored {
                at: 1,
                base_url: c.providers["xai"].base_url.clone(),
                models: vec!["old-one".into()],
                ..Default::default()
            },
        );
        save(&f, &store);
        let fail = |_p: ProviderConfig| async { Err::<Vec<String>, String>("offline".into()) };
        assert!(!refresh(&c, &f, Duration::from_secs(5), fail).await);
        let got = choices_from(&c, None, &f);
        assert!(got.contains(&("xai".to_string(), "old-one".to_string())), "{got:?}");
        // a list from another address is not this provider's
        c.providers.get_mut("xai").unwrap().base_url = "http://127.0.0.1:2/v1".into();
        assert!(!choices_from(&c, None, &f).contains(&("xai".to_string(), "old-one".to_string())));
    }

    #[test]
    fn replace_is_non_destructive_against_degraded_gateway_responses() {
        let cfg = ProviderConfig::new("openai-chat", "https://api.example.com/v1", None);
        let mut store = Store::default();
        let rich = ModelInfo {
            id: "m1".into(),
            context_window: Some(200_000),
            max_prompt_tokens: Some(128_000),
            max_output: Some(16_384),
            vision: true,
            tools: true,
            reasoning: true,
            efforts_known: true,
            efforts: vec!["low".into(), "medium".into(), "high".into()],
            default_effort: Some("medium".into()),
            ..Default::default()
        };
        replace(&mut store, "p", &cfg, vec![rich.clone()]);
        // Degraded proxy answer drops limits and collapses efforts to a bare `["none"]` placeholder.
        let degraded = ModelInfo { id: "m1".into(), efforts: vec!["none".into()], ..Default::default() };
        replace(&mut store, "p", &cfg, vec![degraded]);
        let got = &store.providers["p"].details[0];
        assert_eq!(got.context_window, Some(200_000));
        assert_eq!(got.max_prompt_tokens, Some(128_000));
        assert_eq!(got.max_output, Some(16_384));
        assert!(got.vision && got.tools && got.reasoning);
        assert_eq!(got.efforts, vec!["low", "medium", "high"]);
        // Explicit empty efforts list (`efforts_known: true`) still clears efforts.
        let explicit_none = ModelInfo {
            id: "m1".into(),
            context_window: Some(200_000),
            efforts_known: true,
            efforts: Vec::new(),
            ..Default::default()
        };
        replace(&mut store, "p", &cfg, vec![explicit_none]);
        assert!(store.providers["p"].details[0].efforts.is_empty());
        // Different originator header produces a distinct route fingerprint and misses the old entry.
        let mut other = cfg.clone();
        other.headers.insert("originator".into(), "other-client".into());
        assert!(!store.providers["p"].matches("p", &other));
    }
}
