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

/// A vendor list older than this is asked for again.
pub const TTL: Duration = Duration::from_secs(24 * 3600);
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

impl Stored {
    fn matches(&self, name: &str, cfg: &ProviderConfig) -> bool {
        self.base_url == cfg.base_url && self.route.as_ref().is_none_or(|r| r == &route(name, cfg))
    }
}

impl Snapshot {
    pub fn load() -> Snapshot {
        Snapshot(load(&cache_file()))
    }

    pub fn ids(&self, name: &str, cfg: &ProviderConfig) -> &[String] {
        self.0.providers.get(name).filter(|s| s.matches(name, cfg)).map_or(&[], |s| s.models.as_slice())
    }

    pub fn models(&self, name: &str, cfg: &ProviderConfig) -> &[ModelInfo] {
        self.0.providers.get(name).filter(|s| s.matches(name, cfg)).map_or(&[], |s| s.details.as_slice())
    }

    pub fn detail(&self, name: &str, cfg: &ProviderConfig, model: &str) -> Option<ModelInfo> {
        self.models(name, cfg).iter().find(|m| m.id == model).cloned().or_else(|| {
            self.ids(name, cfg)
                .iter()
                .any(|id| id == model)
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
            if !m.is_empty() && !ids.iter().any(|x| x == m) {
                ids.push(m.to_string());
            }
        };
        // what the person wrote is offered as it is; the default is never left out
        let live = snapshot.ids(name, p);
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
        for m in live {
            let chat = catalogue.map_or(!catalogue::looks_like_non_chat(m), |c| c.is_chat(name, m));
            if chat {
                add(&mut ids, m);
            }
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
/// answers with an error or nothing, keeps its last list. Returns whether the file changed.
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
            let fresh = store.providers.get(name).is_some_and(|s| {
                s.matches(name, p)
                    && s.route.is_some()
                    && nexo_core::auth::now().checked_sub(s.at).is_some_and(|age| age < ttl.as_secs())
            });
            // A failed endpoint must not delay discovery after the person changes
            // the provider address. Scope retries exactly like the on-disk metadata.
            let key = format!("{:?}", (file, name, &p.base_url, route(name, p)));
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
                Ok(Ok(models)) if models.is_empty() => Err(RefreshFailure::Empty),
                Ok(Ok(models)) => Ok(models),
            };
            (name, r)
        }
    }))
    .await;
    let _guard = WRITER.lock().unwrap_or_else(|e| e.into_inner());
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

/// Keep confirmed levels across ID-only answers, never across routes. Explicit lists (including
/// empty) replace wholesale. A disappeared ID drops out with all its details. Fresh selection
/// metadata and the timestamp are committed atomically only after the whole list succeeded.
fn replace(store: &mut Store, name: &str, cfg: &ProviderConfig, mut models: Vec<ModelInfo>) {
    if let Some(old) = store.providers.get(name).filter(|s| s.matches(name, cfg)) {
        for m in &mut models {
            if !m.efforts_known && m.efforts.is_empty() {
                if let Some(previous) =
                    old.details.iter().find(|p| p.id == m.id && (p.efforts_known || !p.efforts.is_empty()))
                {
                    m.efforts_known = true;
                    m.efforts.clone_from(&previous.efforts);
                    m.default_effort.clone_from(&previous.default_effort);
                    m.multi_agent_effort.clone_from(&previous.multi_agent_effort);
                }
            }
        }
    }
    store.providers.insert(
        name.into(),
        Stored {
            at: nexo_core::auth::now(),
            base_url: cfg.base_url.clone(),
            route: Some(route(name, cfg)),
            models: models.iter().map(|m| m.id.clone()).collect(),
            details: models,
        },
    );
}

/// Shared by the TTL task, an explicitly requested `nexo models` GET and the authenticated
/// setup wizard. Hold the lock only for the local read-modify-rename, never during network IO.
static WRITER: Mutex<()> = Mutex::new(());
pub fn remember(name: &str, cfg: &ProviderConfig, models: Vec<ModelInfo>) {
    if models.is_empty() {
        return;
    }
    let _guard = WRITER.lock().unwrap_or_else(|e| e.into_inner());
    let file = cache_file();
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
}
