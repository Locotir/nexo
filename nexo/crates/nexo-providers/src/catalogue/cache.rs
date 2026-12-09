//! The cache on disk and the loaded catalogue, read lazily on first use.

use super::*;

/// Where the dataset is cached.
pub fn cache_file() -> PathBuf {
    nexo_core::paths::cache_dir().join("models.json")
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

/// Fetches the dataset now, writes the cache and installs it. Goes through
/// the shared client, so the system proxy settings apply.
pub async fn refresh() -> Result<Arc<Catalogue>, ProviderError> {
    let resp = crate::http::client()?
        .get(URL)
        .timeout(Duration::from_secs(60))
        .send()
        .await
        .map_err(|e| ProviderError::new(ErrorKind::Network, format!("cannot reach models.dev: {e}")))?;
    let status = resp.status().as_u16();
    let text =
        resp.text().await.map_err(|e| ProviderError::new(ErrorKind::Network, format!("models.dev cut off: {e}")))?;
    if !(200..300).contains(&status) {
        return Err(ProviderError::from_http(status, "models.dev did not answer with the catalogue"));
    }
    let c = Catalogue::parse(&text).map_err(|e| ProviderError::new(ErrorKind::Parse, e))?;
    let file = cache_file();
    if let Some(d) = file.parent() {
        let _ = std::fs::create_dir_all(d);
    }
    let tmp = file.with_extension(format!("json.{}.tmp", std::process::id()));
    if std::fs::write(&tmp, &text).and_then(|_| std::fs::rename(&tmp, &file)).is_err() {
        let _ = std::fs::remove_file(&tmp);
    }
    Ok(install(c))
}

/// What `refresh_if_stale` calls when the refresh ends.
pub type Done = Box<dyn FnOnce(Result<(), String>) + Send>;

/// Starts a refresh in the background when the cache is stale and none is
/// running; returns at once. `done` is called with the result, if given.
pub fn refresh_if_stale(done: Option<Done>) {
    if !stale() || REFRESHING.swap(true, Ordering::SeqCst) {
        return;
    }
    tokio::spawn(async move {
        let r = refresh().await.map(|_| ()).map_err(|e| e.message);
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
