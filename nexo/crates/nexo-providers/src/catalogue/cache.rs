//! The cache on disk and the loaded catalogue, read lazily on first use.

use super::*;

/// Where the dataset is cached.
pub fn cache_file() -> PathBuf {
    nexo_core::paths::cache_dir().join("models.json")
}

/// Sidecar holding the HTTP `ETag` of [`cache_file`] for `If-None-Match` conditional refreshes.
pub fn etag_file() -> PathBuf {
    cache_file().with_extension("json.etag")
}

/// Directory for per-provider models.dev v2.0 shard caches and their `.etag` sidecars.
fn v2_cache_dir() -> PathBuf {
    nexo_core::paths::cache_dir().join("models-v2")
}

fn read_etag(path: &std::path::Path) -> Option<String> {
    std::fs::read_to_string(path).ok().map(|s| s.trim().to_string()).filter(|s| !s.is_empty())
}

fn write_atomic(file: &std::path::Path, bytes: &[u8]) {
    if let Some(d) = file.parent() {
        let _ = std::fs::create_dir_all(d);
    }
    let tmp = file.with_extension(format!("tmp.{}", std::process::id()));
    if std::fs::write(&tmp, bytes).and_then(|_| std::fs::rename(&tmp, file)).is_err() {
        let _ = std::fs::remove_file(&tmp);
    }
}

fn touch_mtime(file: &std::path::Path) {
    if let Ok(f) = std::fs::OpenOptions::new().write(true).open(file) {
        let _ = f.set_modified(std::time::SystemTime::now());
    }
}

/// Age of the cached file, None when there is none.
pub fn cache_age() -> Option<Duration> {
    std::fs::metadata(cache_file()).ok()?.modified().ok()?.elapsed().ok()
}

/// Whether a refresh is due (no cache, or older than [`MAX_AGE`]).
pub fn stale() -> bool {
    cache_age().map(|a| a > MAX_AGE).unwrap_or(true)
}

static LOADED: OnceLock<Mutex<Option<Arc<Catalogue>>>> = OnceLock::new();
static REFRESHING: AtomicBool = AtomicBool::new(false);

fn slot() -> &'static Mutex<Option<Arc<Catalogue>>> {
    LOADED.get_or_init(|| Mutex::new(None))
}

/// The catalogue as cached on disk (read once per process; `refresh`
/// replaces it). None when there is no usable cache.
pub fn cached() -> Option<Arc<Catalogue>> {
    let mut g = slot().lock().unwrap_or_else(|e| e.into_inner());
    if g.is_none() {
        let text = std::fs::read_to_string(cache_file()).ok()?;
        *g = Catalogue::parse(&text).ok().map(Arc::new);
    }
    g.clone()
}

/// Replaces the in-memory catalogue (tests, and `refresh`).
pub fn install(c: Catalogue) -> Arc<Catalogue> {
    let c = Arc::new(c);
    *slot().lock().unwrap_or_else(|e| e.into_inner()) = Some(c.clone());
    c
}

/// Fetches the v1 dataset from `url` using `If-None-Match` when a cached file and ETag exist.
pub(crate) async fn refresh_from(
    url: &str,
    file: &std::path::Path,
    etag_path: &std::path::Path,
) -> Result<Arc<Catalogue>, ProviderError> {
    let mut rb = crate::http::client()?.get(url).timeout(Duration::from_secs(60));
    if file.is_file() {
        if let Some(tag) = read_etag(etag_path) {
            rb = rb.header(reqwest::header::IF_NONE_MATCH, tag);
        }
    }
    let resp =
        rb.send().await.map_err(|e| ProviderError::new(ErrorKind::Network, format!("cannot reach models.dev: {e}")))?;
    let status = resp.status().as_u16();
    if status == 304 {
        touch_mtime(file);
        if let Ok(text) = std::fs::read_to_string(file) {
            if let Ok(c) = Catalogue::parse(&text) {
                return Ok(install(c));
            }
        }
        // Cached body disappeared or could not parse: retry unconditionally without If-None-Match.
        let _ = std::fs::remove_file(etag_path);
        let resp = crate::http::client()?
            .get(url)
            .timeout(Duration::from_secs(60))
            .send()
            .await
            .map_err(|e| ProviderError::new(ErrorKind::Network, format!("cannot reach models.dev: {e}")))?;
        let status = resp.status().as_u16();
        let etag = resp.headers().get(reqwest::header::ETAG).and_then(|v| v.to_str().ok()).map(str::to_string);
        let text = resp
            .text()
            .await
            .map_err(|e| ProviderError::new(ErrorKind::Network, format!("models.dev cut off: {e}")))?;
        if !(200..300).contains(&status) {
            return Err(ProviderError::from_http(status, "models.dev did not answer with the catalogue"));
        }
        let c = Catalogue::parse(&text).map_err(|e| ProviderError::new(ErrorKind::Parse, e))?;
        write_atomic(file, text.as_bytes());
        if let Some(tag) = etag {
            write_atomic(etag_path, tag.as_bytes());
        }
        return Ok(install(c));
    }
    let etag = resp.headers().get(reqwest::header::ETAG).and_then(|v| v.to_str().ok()).map(str::to_string);
    let text =
        resp.text().await.map_err(|e| ProviderError::new(ErrorKind::Network, format!("models.dev cut off: {e}")))?;
    if !(200..300).contains(&status) {
        return Err(ProviderError::from_http(status, "models.dev did not answer with the catalogue"));
    }
    let c = Catalogue::parse(&text).map_err(|e| ProviderError::new(ErrorKind::Parse, e))?;
    write_atomic(file, text.as_bytes());
    if let Some(tag) = etag {
        write_atomic(etag_path, tag.as_bytes());
    }
    Ok(install(c))
}

/// Fetches the dataset now (with HTTP ETag / 304 support), writes the cache and installs it.
/// Goes through the shared client, so the system proxy settings apply.
pub async fn refresh() -> Result<Arc<Catalogue>, ProviderError> {
    ensure_fetch_enabled()?;
    refresh_from(URL, &cache_file(), &etag_file()).await
}

fn ensure_fetch_enabled() -> Result<(), ProviderError> {
    if nexo_core::env::env_flag("NEXO_NO_CATALOGUE_FETCH") {
        return Err(ProviderError::new(ErrorKind::Other, "catalogue fetching is off (NEXO_NO_CATALOGUE_FETCH)"));
    }
    Ok(())
}

/// Fetches one experimental v2.0 provider shard with ETag/304 caching.
async fn fetch_v2_shard(prefix: &str, dir: &std::path::Path, id: &str) -> Option<(String, BTreeMap<String, Entry>)> {
    let safe_id: String = id.chars().filter(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_')).collect();
    if safe_id.is_empty() || safe_id != id {
        return None;
    }
    let shard_file = dir.join(format!("{safe_id}.json"));
    let shard_etag = dir.join(format!("{safe_id}.etag"));
    let url = format!("{}{safe_id}.json", prefix);
    let mut rb = crate::http::client().ok()?.get(&url).timeout(Duration::from_secs(15));
    if shard_file.is_file() {
        if let Some(tag) = read_etag(&shard_etag) {
            rb = rb.header(reqwest::header::IF_NONE_MATCH, tag);
        }
    }
    let resp = rb.send().await.ok()?;
    let status = resp.status().as_u16();
    if status == 304 {
        touch_mtime(&shard_file);
        let text = std::fs::read_to_string(&shard_file).ok()?;
        let models = Catalogue::parse_provider_shard(&safe_id, &text).ok()?;
        return Some((safe_id, models));
    }
    if !(200..300).contains(&status) {
        return None;
    }
    let etag = resp.headers().get(reqwest::header::ETAG).and_then(|v| v.to_str().ok()).map(str::to_string);
    let text = resp.text().await.ok()?;
    let models = Catalogue::parse_provider_shard(&safe_id, &text).ok()?;
    write_atomic(&shard_file, text.as_bytes());
    if let Some(tag) = etag {
        write_atomic(&shard_etag, tag.as_bytes());
    }
    Some((safe_id, models))
}

/// Refreshes only the configured providers via models.dev v2.0 shards (with ETag / 304 caching),
/// falling back to the full v1 `api.json` (also ETag-cached) when no shard succeeds or no providers are given.
pub async fn refresh_for(providers: &[String]) -> Result<Arc<Catalogue>, ProviderError> {
    ensure_fetch_enabled()?;
    if providers.is_empty() {
        return refresh().await;
    }
    let mut ids: Vec<String> = Vec::new();
    for p in providers {
        for cid in catalogue_ids(p) {
            if !ids.contains(&cid) {
                ids.push(cid);
            }
        }
    }
    // Bound shard fan-out for installations with dozens of configured entries.
    ids.truncate(16);
    let dir = v2_cache_dir();
    let fetched = futures::future::join_all(ids.iter().map(|id| fetch_v2_shard(V2_PROVIDER_PREFIX, &dir, id))).await;
    let updated: Vec<(String, BTreeMap<String, Entry>)> = fetched.into_iter().flatten().collect();
    if updated.is_empty() {
        return refresh().await;
    }
    let mut merged = cached().map(|c| (*c).clone()).unwrap_or_default();
    for (id, models) in updated {
        merged.providers.insert(id, models);
    }
    // Keep the v1 cache mtime fresh when we already have a base file so `stale()` respects the v2 refresh.
    if cache_file().is_file() {
        touch_mtime(&cache_file());
    }
    Ok(install(merged))
}

/// What `refresh_if_stale` calls when the refresh ends.
pub type Done = Box<dyn FnOnce(Result<(), String>) + Send>;

/// Starts a refresh in the background when the cache is stale and none is
/// running; returns at once. `done` is called with the result, if given.
pub fn refresh_if_stale(done: Option<Done>) {
    refresh_if_stale_for(Vec::new(), done);
}

/// Like [`refresh_if_stale`], preferring v2.0 provider shards for `providers` (with v1 ETag fallback).
pub fn refresh_if_stale_for(providers: Vec<String>, done: Option<Done>) {
    if nexo_core::env::env_flag("NEXO_NO_CATALOGUE_FETCH") || !stale() || REFRESHING.swap(true, Ordering::SeqCst) {
        return;
    }
    tokio::spawn(async move {
        let r = refresh_for(&providers).await.map(|_| ()).map_err(|e| e.message);
        REFRESHING.store(false, Ordering::SeqCst);
        if let Some(f) = done {
            f(r);
        }
    });
}

/// `(pricing, context window, largest reply)` of a model, from the cached
/// catalogue; None when the catalogue has no such model (or no cache).
pub fn lookup(preset: &str, model: &str) -> Option<(Option<Pricing>, Option<u32>, Option<u32>)> {
    let c = cached()?;
    let e = c.lookup(preset, model)?;
    Some((e.pricing, e.context, e.output))
}
