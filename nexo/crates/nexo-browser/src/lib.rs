//! Native browser control for nexo: launches the installed Chrome, Chromium or Edge, drives it over the
//! DevTools Protocol and shows the page as a snapshot of actionable elements with stable refs.

mod any;
mod error;
mod events;
mod export;
mod input;
mod overlay;
mod platform;
mod pointer;
mod profile;
#[cfg(test)]
mod profile_tests;
#[cfg(test)]
mod readpage_tests;
mod record;
mod recording;
mod redact;
mod relay;
mod snapshot;
mod tabs;
#[cfg(test)]
mod tests;
mod verbs;

pub use any::AnyBrowser;
pub use error::{Error, Result};
pub use events::{
    export_har, export_har_with, CaptureStats, CapturedRequest, ConsoleEntry, NetEntry, SseEvent, WsCapture, WsFrame,
    CAPTURE_BODY_CAP, CAPTURE_TOTAL_CAP,
};
pub use export::ExportOptions;
pub use platform::{find_browser, installed_browsers, InstalledBrowser, OVERRIDE_VAR};
pub use pointer::Modifiers;
pub use profile::{has_display, preflight};
pub use record::{ActionEvent, ActionKind, RecordInfo, RecordOptions, RecordSummary};
pub use redact::{body_marked, header_value_marked, marker, REDACTED};
pub use relay::{browsers, BrowserEntry, RelayBrowser};
pub use snapshot::{Element, Filter, PageTree, ReadPageOptions, Snapshot, DEFAULT_DEPTH, DEFAULT_MAX_CHARS};
pub use tabs::{AnyTab, Closed, TabInfo};

use chromiumoxide::browser::{Browser as Chrome, BrowserConfig};
use chromiumoxide::cdp::browser_protocol::page::{GetNavigationHistoryParams, NavigateToHistoryEntryParams};
use chromiumoxide::page::Page;
use futures::StreamExt;
use serde::de::DeserializeOwned;
use serde::Deserialize;
use std::path::PathBuf;
use std::sync::{Mutex, MutexGuard};
use std::time::{Duration, Instant};
use tabs::Tabs;
use tokio::task::JoinHandle;

/// The window of a browser launched without a size of its own, in pixels.
pub const DEFAULT_WINDOW: (u32, u32) = (1280, 800);

/// Longest a [`Wait`] may last, in milliseconds.
pub const WAIT_CAP_MS: u64 = 5_000;

/// Where the browser keeps cookies, logins and local storage.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub enum Profile {
    /// A throwaway profile, deleted on [`Browser::close`].
    #[default]
    Ephemeral,
    /// This `--user-data-dir`, created if missing and kept on close, so a site logged into once stays
    /// logged in on later launches. Only one browser can use a directory at a time.
    Persistent(PathBuf),
}

#[derive(Debug, Clone)]
pub struct LaunchOptions {
    /// Explicit browser binary; `None` searches `PATH`.
    pub executable: Option<PathBuf>,
    pub headless: bool,
    pub profile: Profile,
    /// Window size in pixels; `None`: [`DEFAULT_WINDOW`].
    pub window: Option<(u32, u32)>,
}

impl Default for LaunchOptions {
    fn default() -> Self {
        Self { executable: None, headless: true, profile: Profile::Ephemeral, window: None }
    }
}

/// What [`Browser::wait`] waits for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Wait<'a> {
    /// A ref, CSS selector or visible text to appear, giving up after this many milliseconds.
    Selector(&'a str, u64),
    /// A fixed pause in milliseconds.
    Millis(u64),
}

/// Which targets of a [`Browser::fill_batch`] took their value.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct FillReport {
    pub filled: Vec<String>,
    /// Targets that matched nothing on the page.
    pub missing: Vec<String>,
    /// Targets that matched but could not take the value, with the reason.
    pub failed: Vec<(String, String)>,
}

impl FillReport {
    /// True when every target took its value.
    pub fn complete(&self) -> bool {
        self.missing.is_empty() && self.failed.is_empty()
    }
}

/// Plain text read from a page, and where on the page it came from.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PageText {
    pub text: String,
    /// `selector` for a CSS selector, else `article`, `main`, `densest block <tag#id.class>` or `body`.
    pub source: String,
}

/// A running browser. The verbs act on the active tab ([`Browser::tabs`]). An ephemeral profile is deleted on
/// [`Browser::close`]; a persistent one stays.
pub struct Browser {
    chrome: Chrome,
    tabs: Mutex<Tabs>,
    buffers: events::Buffers,
    handler: JoinHandle<()>,
    recorder: Mutex<Option<record::Recorder>>,
    guard: Option<platform::ProcessGuard>,
    profile: Option<platform::TempProfile>,
    dir: PathBuf,
    headless: bool,
}

#[cfg(target_os = "linux")]
static LAUNCHER: std::sync::OnceLock<()> = std::sync::OnceLock::new();

/// Call before starting the CLI runtime. chromiumoxide owns the spawn, so use the
/// same executable as a trampoline to arm the death signal before Chrome starts.
#[cfg(target_os = "linux")]
pub fn init_launcher() {
    use std::os::unix::process::CommandExt;
    LAUNCHER.get_or_init(|| ());
    let Ok(parent) = std::env::var("NEXO_CHROME_PARENT") else { return };
    let Some(exe) = std::env::var_os("NEXO_CHROME_EXEC") else { return };
    // SAFETY: integer-only prctl operation. Check the parent after arming to
    // cover death between spawn and prctl, including during browser startup.
    let armed = unsafe {
        libc::prctl(libc::PR_SET_PDEATHSIG, libc::SIGKILL, 0, 0, 0) == 0 && Some(libc::getppid()) == parent.parse().ok()
    };
    if armed {
        let _ = std::process::Command::new(exe)
            .env_remove("NEXO_CHROME_PARENT")
            .env_remove("NEXO_CHROME_EXEC")
            .args(std::env::args_os().skip(1))
            .exec();
    }
    std::process::exit(1);
}

impl Browser {
    pub async fn launch(opts: LaunchOptions) -> Result<Browser> {
        let exe = profile::resolve_executable(opts.executable)?;
        if !opts.headless {
            profile::require_display()?;
        }
        let (profile, dir) = profile::open(opts.profile)?;
        let (width, height) = opts.window.unwrap_or(DEFAULT_WINDOW);
        // No viewport emulation: the page fills the window, so a visible window and a headless one look alike.
        let build_cfg = |no_sandbox: bool| -> Result<BrowserConfig> {
            let mut cfg = BrowserConfig::builder()
                .chrome_executable(&exe)
                .user_data_dir(&dir)
                .window_size(width, height)
                .viewport(None)
                .launch_timeout(platform::LAUNCH_TIMEOUT);
            #[cfg(target_os = "linux")]
            if LAUNCHER.get().is_some() {
                cfg = cfg
                    .chrome_executable("/proc/self/exe")
                    .env("NEXO_CHROME_PARENT", std::process::id().to_string())
                    .env("NEXO_CHROME_EXEC", exe.to_str().ok_or_else(|| Error::BadExecutable(exe.clone()))?);
            }
            if no_sandbox {
                cfg = cfg.no_sandbox();
            }
            cfg = if opts.headless { cfg.new_headless_mode() } else { cfg.with_head() };
            cfg.build().map_err(Error::Config)
        };
        let force_no_sandbox = std::env::var_os("NEXO_BROWSER_NO_SANDBOX")
            .and_then(|v| v.into_string().ok())
            .is_some_and(|v| matches!(v.trim().to_ascii_lowercase().as_str(), "1" | "true" | "yes"));
        let launched = Chrome::launch(build_cfg(force_no_sandbox)?).await;
        let (mut chrome, mut events) = match launched {
            Ok(pair) => pair,
            Err(_) if !force_no_sandbox && cfg!(target_os = "linux") => {
                // Restricted userns containers / AppArmor profiles can block Chromium's own sandbox;
                // retry once with --no-sandbox only when sandboxed launch fails.
                Chrome::launch(build_cfg(true)?).await?
            }
            Err(e) => return Err(e.into()),
        };
        let guard = platform::ProcessGuard::adopt(chrome.get_mut_child().and_then(|c| c.as_mut_inner().id()));
        // The event stream must be polled before the first command or every command hangs.
        let handler = tokio::spawn(async move { while events.next().await.is_some() {} });
        let buffers = events::Buffers::default();
        // Console and network events reach the buffers through per-page listeners, not through this handler.
        let first = async {
            let page = chrome.new_page("about:blank").await?;
            let tasks = buffers.watch(&page).await?;
            Ok::<_, Error>((page, tasks))
        };
        match first.await {
            Ok((page, tasks)) => {
                // Chrome starts with a blank tab of its own; only the one nexo opened is kept.
                for other in chrome.pages().await.unwrap_or_default() {
                    if other.target_id() != page.target_id() {
                        let _ = other.close().await;
                    }
                }
                Ok(Browser {
                    chrome,
                    tabs: Mutex::new(Tabs::new(page, tasks)),
                    buffers,
                    handler,
                    recorder: Mutex::new(None),
                    guard: Some(guard),
                    profile,
                    dir,
                    headless: opts.headless,
                })
            }
            Err(e) => {
                handler.abort();
                Err(e)
            }
        }
    }

    /// Closes the browser. An ephemeral profile is deleted; a persistent one is kept.
    pub async fn close(mut self) -> Result<()> {
        // A browser that hangs must not hang its caller: ask it to quit, and kill it when it does not.
        let closed = match tokio::time::timeout(platform::CLOSE_GRACE, self.chrome.close()).await {
            Ok(r) => r.map(drop).map_err(Error::from),
            Err(_) => {
                Err(Error::Io(std::io::Error::new(std::io::ErrorKind::TimedOut, "the browser did not quit when asked")))
            }
        };
        if tokio::time::timeout(platform::CLOSE_GRACE, self.chrome.wait()).await.is_err() {
            let _ = self.chrome.kill().await;
            let _ = tokio::time::timeout(platform::CLOSE_GRACE, self.chrome.wait()).await;
        }
        lock(&self.tabs).tasks.iter().for_each(JoinHandle::abort);
        drop(lock(&self.recorder).take());
        self.handler.abort();
        // Helper processes can outlive the main one and keep profile files open; end them, then delete the
        // profile, waiting out any lock that is still held.
        if let Some(mut g) = self.guard.take() {
            g.disarm();
        }
        // A kept profile is reused by the next launch, and a Chrome started while the last one's helpers still hold
        // the folder can die at once (seen on macOS); wait until no process of this browser is left on it.
        let dir = self.dir.clone();
        let _ =
            tokio::task::spawn_blocking(move || platform::wait_profile_released(&dir, platform::RELEASE_BOUND)).await;
        if let Some(profile) = self.profile.take() {
            let _ = tokio::task::spawn_blocking(move || profile.remove()).await;
        }
        closed
    }
}

impl Drop for Browser {
    fn drop(&mut self) {
        lock(&self.tabs).tasks.iter().for_each(JoinHandle::abort);
        drop(lock(&self.recorder).take());
        self.handler.abort();
    }
}

impl Browser {
    /// Moves `delta` entries along the history of the active tab and waits until that page has loaded.
    async fn step_history(&self, what: &str, delta: i64) -> Result<()> {
        let page = self.page();
        let history = page.execute(GetNavigationHistoryParams::default()).await?.result;
        let wanted = history.current_index + delta;
        let entry = usize::try_from(wanted).ok().and_then(|i| history.entries.get(i)).ok_or_else(|| {
            Error::Unusable { target: what.to_string(), reason: "no such page in the history".to_string() }
        })?;
        page.execute(NavigateToHistoryEntryParams::new(entry.id)).await?;
        let deadline = Instant::now() + Duration::from_millis(WAIT_CAP_MS);
        while Instant::now() < deadline {
            // The page is briefly detached while a navigation commits; keep polling through that.
            let at = page.execute(GetNavigationHistoryParams::default()).await.ok().map(|h| h.result.current_index);
            let ready =
                page.evaluate_expression("document.readyState").await.ok().and_then(|r| r.into_value::<String>().ok());
            if at == Some(wanted) && ready.as_deref() == Some("complete") {
                break;
            }
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
        Ok(())
    }

    /// Reconciles the tab list with the browser: tabs the page opened are added, tabs that went away dropped.
    async fn sync_tabs(&self) -> Result<()> {
        let live = self.chrome.pages().await?;
        let fresh: Vec<Page> = {
            let t = lock(&self.tabs);
            let known = |p: &Page| t.pages.iter().any(|k| k.target_id() == p.target_id());
            live.iter().filter(|p| !known(p) && !t.closed.contains(p.target_id())).cloned().collect()
        };
        let mut tasks = Vec::new();
        let mut added = Vec::new();
        for page in fresh {
            if let Ok(t) = self.buffers.watch(&page).await {
                tasks.extend(t);
                added.push(page);
            }
        }
        let mut t = lock(&self.tabs);
        let active = t.active().target_id().clone();
        t.pages.extend(added);
        t.tasks.extend(tasks);
        let gone = |p: &Page| !live.iter().any(|l| l.target_id() == p.target_id());
        if t.pages.iter().any(|p| !gone(p)) {
            t.pages.retain(|p| !gone(p));
        }
        t.current = t.pages.iter().position(|p| p.target_id() == &active).unwrap_or(0);
        Ok(())
    }

    /// Lets events the browser already sent reach the buffers before they are read.
    async fn flush_events(&self) {
        let _ = self.page().evaluate_expression("0").await;
        for _ in 0..4 {
            tokio::task::yield_now().await;
        }
    }

    /// Runs one verb of `act.js` over `(target, value)` pairs in a single page call.
    async fn act(&self, op: &str, items: &[(&str, &str)]) -> Result<Vec<Outcome>> {
        let js = format!("({ACT_JS})({}, {})", serde_json::to_string(op)?, serde_json::to_string(items)?);
        Ok(serde_json::from_str(&self.eval_as::<String>(&js).await?)?)
    }

    async fn act_one(&self, op: &str, target: &str, value: &str) -> Result<()> {
        let out = self.act(op, &[(target, value)]).await?.into_iter().next();
        match out {
            Some(Outcome { ok: true, .. }) => Ok(()),
            Some(Outcome { error: Some(reason), .. }) => Err(Error::Unusable { target: target.to_string(), reason }),
            _ => Err(Error::NotFound(target.to_string())),
        }
    }

    async fn eval_as<T: DeserializeOwned>(&self, js: &str) -> Result<T> {
        Ok(self.page().evaluate(js).await?.into_value()?)
    }

    /// The active tab.
    fn page(&self) -> Page {
        lock(&self.tabs).active()
    }
}

/// Most characters of a response body that `network_detail` returns.
pub const BODY_CAP: usize = 8_000;

/// One request in full: what `network_detail` returns.
#[derive(Debug, Clone, PartialEq)]
pub struct NetDetail {
    /// The request with its headers, response headers, status, timing and failure.
    pub entry: NetEntry,
    /// The response body as text, cut at [`BODY_CAP`] characters; `None` when there is none to show.
    pub body: Option<String>,
    /// Why the body is missing or cut: binary, too long, no longer kept by the browser.
    pub body_note: Option<String>,
}

/// The body cut at [`BODY_CAP`] characters, with a note when it was cut.
fn cap_body(text: String) -> (Option<String>, Option<String>) {
    let total = text.chars().count();
    if total <= BODY_CAP {
        return (Some(text), None);
    }
    let cut: String = text.chars().take(BODY_CAP).collect();
    (Some(cut), Some(format!("cut: {BODY_CAP} of {total} characters")))
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

fn no_tab(index: usize) -> Error {
    Error::Unusable { target: index.to_string(), reason: "no tab with that index".to_string() }
}

fn is_ref(s: &str) -> bool {
    s.strip_prefix('e').is_some_and(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()))
}

/// The page-side half of [`Browser::page_text`]: a function of an optional CSS selector.
const PAGE_TEXT_JS: &str = include_str!("page_text.js");

/// The page-side half of the interaction verbs: one function taking a verb and `[target, value]` pairs.
const ACT_JS: &str = include_str!("act.js");

#[derive(Debug, Deserialize)]
struct Outcome {
    ok: bool,
    #[serde(default)]
    error: Option<String>,
}

const MARKED_SELECTOR: &str = "[data-nexo-click]";

/// Marks the best match for a text with `data-nexo-click` and says whether there was one.
const MARK_BY_TEXT_JS: &str = r#"(text) => {
  const norm = (s) => (s || '').replace(/\s+/g, ' ').trim();
  const want = norm(text);
  const sel = 'a, button, input, select, textarea, [role], [onclick], [contenteditable], label, summary';
  const label = (el) => norm(el.innerText || el.value || el.getAttribute('aria-label') || el.title);
  const shown = [...document.querySelectorAll(sel)].filter((el) => el.getClientRects().length > 0);
  const hit = shown.find((el) => label(el) === want) || shown.find((el) => label(el).includes(want));
  if (!hit) return false;
  hit.setAttribute('data-nexo-click', '1');
  return true;
}"#;

const MARKED_IS_FILE_JS: &str = "(() => { const el = document.querySelector('[data-nexo-click]'); return !!el && el.matches('input[type=file]'); })()";

const UNMARK_JS: &str = "(() => { document.querySelectorAll('[data-nexo-click]').forEach((e) => e.removeAttribute('data-nexo-click')); return true; })()";
