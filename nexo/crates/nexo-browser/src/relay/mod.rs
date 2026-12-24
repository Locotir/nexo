//! Backend B: the person's own, logged-in Chrome, reached through the nexo extension and the native-messaging host
//! (see the `nexo-relay` and `nexo-browser-host` crates). The verbs are the ones of [`crate::Browser`], done with raw
//! protocol commands that travel the relay to `chrome.debugger`; the page-side scripts (`act.js`, the snapshot) are
//! the same.
//!
//! What is different from the headless browser, on purpose:
//! - nothing happens before the person clicks Allow in the browser ([`RelayBrowser::connect`] waits for it);
//! - only tabs nexo opened itself (or that those tabs opened) can be driven, never the person's other tabs;
//! - [`RelayBrowser::resize`] sizes the whole window (a viewport override would show on the person's screen);
//! - closing ends the session and detaches the debugger; the tabs stay open for the person to look at;
//! - a dialog (`alert`, `confirm`, `prompt`) is closed at once (cancelled, except `alert`) and noted in the console.
//! - [`RelayBrowser::drag`] sends the mouse events only (no HTML5 drag and drop), and [`RelayBrowser::network_detail`]
//!   has no headers or body: the extension does not pass them on.

mod act;
mod connect;
mod keys;
mod tabs;
#[cfg(test)]
mod tests;

pub use connect::{browsers, BrowserEntry};

use crate::events::Buffers;
use crate::export::{self, ExportOptions};
use crate::pointer::{self, Modifiers};
use crate::record::Frame;
use crate::{
    platform, upload, AnyTab, Closed, Error, FillReport, Filter, PageText, PageTree, ReadPageOptions, RecordOptions,
    RecordSummary, Result, Snapshot, TabInfo, Wait, ACT_JS, WAIT_CAP_MS,
};
use base64::Engine;
use nexo_relay::client::{Client, Error as WireError, Event};
use nexo_relay::BrowserInfo;
use serde::Deserialize;
use serde_json::{json, Value};
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};
use tokio::sync::mpsc::UnboundedReceiver;
use tokio::task::JoinHandle;

/// Longest the browser gets to answer one protocol command.
const CALL: Duration = Duration::from_secs(30);
/// Longest a navigation is waited for.
const NAV: Duration = Duration::from_secs(30);
/// After this long without a `load` event the page's `readyState` is looked at as well.
const NAV_POLL_AFTER: Duration = Duration::from_secs(2);
/// A page taller than this is cut in a full-page screenshot (Chrome cannot render more in one image).
const MAX_SHOT_HEIGHT: f64 = 16_000.0;

/// Where to click or hover, and what is there.
const LOCATE_JS: &str = r#"(act, target) => {
  const out = JSON.parse(act('mark', [[target, '']]));
  if (!out[0] || !out[0].ok) return JSON.stringify({ found: false });
  const el = document.querySelector('[data-nexo-click]');
  if (!el) return JSON.stringify({ found: false });
  el.removeAttribute('data-nexo-click');
  el.scrollIntoView({ block: 'center', inline: 'center', behavior: 'instant' });
  const rect = [...el.getClientRects()].find((r) => r.width > 0 && r.height > 0) || el.getBoundingClientRect();
  const x = Math.min(Math.max(rect.left + rect.width / 2, 1), window.innerWidth - 1);
  const y = Math.min(Math.max(rect.top + rect.height / 2, 1), window.innerHeight - 1);
  return JSON.stringify({ found: true, x, y, file: el.matches('input[type=file]') });
}"#;

/// The element itself (not its value), for commands that take an object: the upload.
const FIND_JS: &str = r#"(act, target) => {
  const out = JSON.parse(act('mark', [[target, '']]));
  if (!out[0] || !out[0].ok) return null;
  const el = document.querySelector('[data-nexo-click]');
  if (el) el.removeAttribute('data-nexo-click');
  return el;
}"#;

#[derive(Debug, Deserialize)]
struct Located {
    found: bool,
    #[serde(default)]
    x: f64,
    #[serde(default)]
    y: f64,
    #[serde(default)]
    file: bool,
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

fn str_of<'a>(v: &'a Value, key: &str) -> &'a str {
    v.get(key).and_then(Value::as_str).unwrap_or("")
}

/// What the page said when a script threw: the error's own description first.
fn exception_text(details: &Value) -> String {
    let described = details.get("exception").map(|e| str_of(e, "description")).filter(|t| !t.is_empty());
    described.map_or_else(|| str_of(details, "text").to_string(), str::to_string)
}

/// Screencast frames being collected.
struct Sink {
    tab: i64,
    cap: usize,
    began: Instant,
    frames: Vec<Frame>,
}

#[derive(Default)]
struct State {
    /// Tab ids in the order nexo learnt of them; the index of a tab for the verbs is its place here.
    tabs: Vec<i64>,
    current: Option<i64>,
    /// `load` events seen per tab, so a navigation can wait for the next one.
    loads: HashMap<i64, u64>,
    /// Tabs the person stopped nexo from controlling (the debugger bar was dismissed), with why.
    detached: HashMap<i64, String>,
    /// The person pressed Cancel on Chrome's debugging bar: this session is over (others and the extension are not).
    cancelled: bool,
    /// Tabs whose event domains are on. An adopted tab gets them (and the debugger) only when first used, so joining
    /// a browser with a full "nexo" group attaches nothing up front.
    enabled: HashSet<i64>,
    /// Tabs `tab_close` is closing: their "leave this site?" prompt is answered Leave.
    closing: HashSet<i64>,
    sink: Option<Sink>,
}

/// Leave permission lasts only for the close request, even if its future is cancelled.
struct Closing<'a> {
    state: &'a Mutex<State>,
    tab: i64,
}

fn begin_close(state: &Mutex<State>, tab: i64) -> Result<Closing<'_>> {
    if !lock(state).closing.insert(tab) {
        return Err(Error::Page(format!("tab {tab} is already closing")));
    }
    Ok(Closing { state, tab })
}

impl Drop for Closing<'_> {
    fn drop(&mut self) {
        lock(self.state).closing.remove(&self.tab);
    }
}

struct Inner {
    client: Client,
    buffers: Buffers,
    state: Mutex<State>,
}

/// The person's own browser, with the verbs of [`crate::Browser`]. Opened with [`RelayBrowser::connect`].
pub struct RelayBrowser {
    inner: Arc<Inner>,
    pump: JoinHandle<()>,
}

impl Drop for RelayBrowser {
    fn drop(&mut self) {
        self.pump.abort();
    }
}

impl Inner {
    async fn req(&self, method: &str, params: Value) -> Result<Value> {
        match self.client.request(method, params, CALL).await {
            Ok(v) => Ok(v),
            Err(WireError::Timeout(d)) => Err(Error::Page(format!(
                "the browser did not answer {method} within {d:?}; a dialog may be open or the tab stuck"
            ))),
            Err(e) => Err(e.into()),
        }
    }

    /// One protocol command on a tab.
    async fn cdp(&self, tab: i64, method: &str, params: Value) -> Result<Value> {
        if let Some(why) = lock(&self.state).detached.get(&tab) {
            return Err(Error::Page(format!(
                "nexo no longer controls this tab ({why}); the person stopped it. Connect again to continue"
            )));
        }
        if !lock(&self.state).enabled.contains(&tab) {
            // A tab that refuses the debugger says so in the answer to the command itself.
            let _ = self.enable(tab).await;
        }
        self.req("cdp", json!({"tab": tab, "method": method, "params": params})).await
    }

    /// Runs a script in the tab. `by_value` returns the result as JSON, else as a remote object (an id).
    async fn evaluate(&self, tab: i64, expression: &str, by_value: bool, repl: bool) -> Result<Value> {
        let params = json!({
            "expression": expression, "returnByValue": by_value, "awaitPromise": true,
            "userGesture": true, "replMode": repl,
        });
        let reply = self.cdp(tab, "Runtime.evaluate", params).await?;
        if let Some(details) = reply.get("exceptionDetails") {
            return Err(Error::Page(exception_text(details)));
        }
        Ok(reply.get("result").cloned().unwrap_or(Value::Null))
    }

    /// A script that answers with a string (the page-side helpers all do, so the reply crosses as one value).
    async fn eval_string(&self, tab: i64, js: &str) -> Result<String> {
        let result = self.evaluate(tab, js, true, false).await?;
        result
            .get("value")
            .and_then(Value::as_str)
            .map(str::to_string)
            .ok_or_else(|| Error::Page("the page script did not answer with text".into()))
    }

    fn loads(&self, tab: i64) -> u64 {
        lock(&self.state).loads.get(&tab).copied().unwrap_or(0)
    }

    /// Turns on the event domains nexo reads (console, log, network, page lifecycle) for a tab.
    /// Once per tab; a failure leaves it off, so the next use tries again.
    async fn enable(&self, tab: i64) -> Result<()> {
        if !lock(&self.state).enabled.insert(tab) {
            return Ok(());
        }
        for domain in ["Page.enable", "Runtime.enable", "Log.enable", "Network.enable"] {
            if let Err(e) = self.req("cdp", json!({"tab": tab, "method": domain, "params": {}})).await {
                lock(&self.state).enabled.remove(&tab);
                return Err(e);
            }
        }
        Ok(())
    }

    /// Waits for the load event after `before` (`readyState` is trusted too once it took a while).
    async fn settled(&self, tab: i64, before: u64) {
        let began = Instant::now();
        while began.elapsed() < NAV {
            if self.loads(tab) > before {
                return;
            }
            if began.elapsed() > NAV_POLL_AFTER {
                let ready = self.evaluate(tab, "document.readyState", true, false).await;
                if ready.is_ok_and(|r| str_of(&r, "value") == "complete") {
                    return;
                }
            }
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
    }
}

/// What the browser does with an event the extension forwards.
async fn handle(inner: &Arc<Inner>, ev: Event) {
    let tab = ev.tab;
    match ev.method.as_str() {
        "Page.loadEventFired" => *lock(&inner.state).loads.entry(tab).or_default() += 1,
        "Page.screencastFrame" => {
            // Chrome sends no further frame until this one is acknowledged.
            if let Some(id) = ev.params.get("sessionId").and_then(Value::as_i64) {
                let _ = inner.cdp(tab, "Page.screencastFrameAck", json!({"sessionId": id})).await;
            }
            let png = base64::engine::general_purpose::STANDARD.decode(str_of(&ev.params, "data")).ok();
            let mut st = lock(&inner.state);
            if let (Some(png), Some(sink)) = (png, st.sink.as_mut().filter(|s| s.tab == tab)) {
                let at = ev.params["metadata"]
                    .get("timestamp")
                    .and_then(Value::as_f64)
                    .unwrap_or_else(|| sink.began.elapsed().as_secs_f64());
                if sink.frames.len() < sink.cap {
                    sink.frames.push(Frame::new(png, at));
                }
            }
        }
        "Page.javascriptDialogOpening" => {
            inner.buffers.ingest(tab, &ev.method, &ev.params);
            let closing = lock(&inner.state).closing.contains(&tab);
            let accept = accepts(str_of(&ev.params, "type"), closing);
            let inner = Arc::clone(inner);
            tokio::spawn(async move {
                let _ = inner.cdp(tab, "Page.handleJavaScriptDialog", json!({"accept": accept})).await;
            });
        }
        "Nexo.tabOpened" => {
            let new = {
                let mut st = lock(&inner.state);
                let new = !st.tabs.contains(&tab);
                if new {
                    st.tabs.push(tab);
                }
                new
            };
            if new {
                let inner = Arc::clone(inner);
                tokio::spawn(async move {
                    let _ = inner.enable(tab).await;
                });
            }
        }
        "Nexo.tabClosed" => forget(&mut lock(&inner.state), tab),
        "Nexo.detached" => {
            let why = str_of(&ev.params, "reason");
            let mut st = lock(&inner.state);
            st.cancelled |= why == "canceled_by_user";
            st.detached.insert(tab, if why.is_empty() { "detached".to_string() } else { why.to_string() });
        }
        method => {
            inner.buffers.ingest(tab, method, &ev.params);
        }
    }
}

/// A dialog blocks the page until somebody answers; nobody is watching, so it is closed the safe way: an alert only
/// has OK, and anything else is cancelled, except the "leave this site?" prompt of a tab nexo was told to close.
fn accepts(kind: &str, closing: bool) -> bool {
    kind == "alert" || (kind == "beforeunload" && closing)
}

fn forget(st: &mut State, tab: i64) {
    st.tabs.retain(|t| *t != tab);
    st.loads.remove(&tab);
    st.detached.remove(&tab);
    st.enabled.remove(&tab);
    if st.current == Some(tab) {
        st.current = st.tabs.last().copied();
    }
    if st.sink.as_ref().is_some_and(|s| s.tab == tab) {
        st.sink = None;
    }
}

async fn pump(inner: Arc<Inner>, mut events: UnboundedReceiver<Event>) {
    while let Some(ev) = events.recv().await {
        handle(&inner, ev).await;
    }
}

/// An address without a scheme is a web address: `example.com` is `https://example.com`. Anything that already has
/// one (`https:`, `about:`, `chrome:`, `file:`, `data:`) is left alone.
fn normalize(url: &str) -> String {
    let url = url.trim();
    let scheme = url.split_once(':').map(|(s, _)| s).filter(|s| {
        s.len() > 1
            && s.starts_with(|c: char| c.is_ascii_alphabetic())
            && s.chars().all(|c| c.is_ascii_alphanumeric() || "+-.".contains(c))
    });
    // `localhost:3000` and `host:8080/path` look like a scheme but are a host and a port.
    let port = url.split_once(':').is_some_and(|(_, rest)| {
        rest.split('/').next().is_some_and(|p| !p.is_empty() && p.bytes().all(|b| b.is_ascii_digit()))
    });
    if scheme.is_some() && !port {
        url.to_string()
    } else {
        format!("https://{url}")
    }
}

fn no_tab() -> Error {
    Error::Unusable { target: "tab".into(), reason: "no tab is open; open one with tab_new".into() }
}

fn bad_index(index: usize) -> Error {
    Error::Unusable { target: index.to_string(), reason: "no tab with that index".to_string() }
}

impl RelayBrowser {
    /// Takes a session that already has the person's consent; tabs are opened lazily.
    pub(crate) async fn start(client: Client) -> Result<RelayBrowser> {
        let events = client.take_events().ok_or_else(|| Error::Page("the connection has no event stream".into()))?;
        let inner = Arc::new(Inner { client, buffers: Buffers::default(), state: Mutex::new(State::default()) });
        let pump = tokio::spawn(pump(Arc::clone(&inner), events));
        let browser = RelayBrowser { inner, pump };
        browser.adopt_existing().await?;
        Ok(browser)
    }

    /// Who the browser says it is (name, system, version).
    pub fn info(&self) -> &BrowserInfo {
        self.inner.client.info()
    }

    /// Other agents that were using this browser when the session began.
    pub fn others(&self) -> &[String] {
        self.inner.client.others()
    }

    /// False once the browser or the host went away, or the person pressed Cancel on Chrome's debugging bar. Only
    /// this session ends then: a new one can be asked for at once.
    pub fn is_alive(&self) -> bool {
        self.inner.client.is_alive() && !lock(&self.inner.state).cancelled
    }

    async fn adopt_existing(&self) -> Result<()> {
        self.refresh().await.map(drop)
    }

    /// Asks the browser for the session's tabs (the extension adopts the unowned tabs of the "nexo" group). An
    /// adopted tab is not attached here: the debugger and its events come with the first command sent to it, so a
    /// group of many tabs (some asleep) does not hold up joining the browser.
    async fn refresh(&self) -> Result<Vec<(i64, String, String, bool)>> {
        let listed = self.listed().await?;
        self.reconcile(&listed);
        Ok(listed)
    }

    /// The session's tabs as the extension lists them: id, title, url, whether it is the window's selected tab.
    async fn listed(&self) -> Result<Vec<(i64, String, String, bool)>> {
        let reply = self.inner.req("tabs.list", json!({})).await?;
        Ok(reply
            .get("tabs")
            .and_then(Value::as_array)
            .map(|list| {
                list.iter()
                    .filter_map(|t| {
                        let id = t.get("tab").and_then(Value::as_i64)?;
                        Some((
                            id,
                            str_of(t, "title").to_string(),
                            str_of(t, "url").to_string(),
                            t["untouched"].as_bool().unwrap_or(false),
                        ))
                    })
                    .collect()
            })
            .unwrap_or_default())
    }

    /// Brings the local tab order in line with the browser's list: new ones are appended, gone ones dropped.
    fn reconcile(&self, listed: &[(i64, String, String, bool)]) {
        let mut st = lock(&self.inner.state);
        let live: HashSet<i64> = listed.iter().map(|t| t.0).collect();
        let gone: Vec<i64> = st.tabs.iter().copied().filter(|t| !live.contains(t)).collect();
        for tab in gone {
            forget(&mut st, tab);
        }
        for (tab, _, _, _) in listed {
            if !st.tabs.contains(tab) {
                st.tabs.push(*tab);
            }
        }
        if st.current.is_none_or(|c| !st.tabs.contains(&c)) {
            st.current = st.tabs.first().copied();
        }
    }

    /// A new tab in nexo's tab group, made nexo's current one; returns its index. It opens in the background: the
    /// person's browser shows a tab only when the agent asks (`tab_switch`).
    async fn open_tab(&self, url: &str) -> Result<usize> {
        if url != "about:blank" {
            let listed = self.refresh().await?;
            if let Some((tab, _, _, _)) =
                listed.iter().find(|(_, _, url, untouched)| *untouched && url == "about:blank")
            {
                let tab = *tab;
                let index = {
                    let mut st = lock(&self.inner.state);
                    st.current = Some(tab);
                    st.tabs.iter().position(|t| *t == tab).unwrap_or(0)
                };
                self.go(tab, &normalize(url)).await?;
                return Ok(index);
            }
        }
        let reply = self.inner.req("tabs.create", json!({"url": "about:blank"})).await?;
        let tab = reply
            .get("tab")
            .and_then(Value::as_i64)
            .ok_or_else(|| Error::Page("the browser did not say which tab it opened".into()))?;
        let index = {
            let mut st = lock(&self.inner.state);
            if !st.tabs.contains(&tab) {
                st.tabs.push(tab);
            }
            st.current = Some(tab);
            st.tabs.iter().position(|t| *t == tab).unwrap_or(0)
        };
        self.inner.enable(tab).await?;
        if url != "about:blank" {
            self.go(tab, &normalize(url)).await?;
        }
        Ok(index)
    }

    /// The active tab.
    fn tab(&self) -> Result<i64> {
        lock(&self.inner.state).current.ok_or_else(no_tab)
    }

    async fn go(&self, tab: i64, url: &str) -> Result<()> {
        let before = self.inner.loads(tab);
        let reply = self.inner.cdp(tab, "Page.navigate", json!({"url": url})).await?;
        let failed = str_of(&reply, "errorText");
        if !failed.is_empty() {
            return Err(Error::Page(format!("could not open {url}: {failed}")));
        }
        // A same-document navigation (a #fragment) has no loader and fires no load event.
        if reply.get("loaderId").is_some() {
            self.inner.settled(tab, before).await;
        }
        Ok(())
    }

    pub async fn navigate(&self, url: &str) -> Result<()> {
        match self.tab() {
            Ok(tab) => self.go(tab, &normalize(url)).await,
            Err(_) => self.open_tab(url).await.map(|_| ()),
        }
    }

    /// PNG bytes of the viewport, or of the whole page (up to 16000 px tall).
    pub async fn screenshot(&self, full_page: bool) -> Result<Vec<u8>> {
        let tab = self.tab()?;
        let mut params = json!({"format": "png"});
        if full_page {
            let m = self.inner.cdp(tab, "Page.getLayoutMetrics", json!({})).await?;
            let size = m.get("cssContentSize").or_else(|| m.get("contentSize")).cloned().unwrap_or(Value::Null);
            let (w, h) = (size["width"].as_f64().unwrap_or(0.0), size["height"].as_f64().unwrap_or(0.0));
            if w >= 1.0 && h >= 1.0 {
                params["captureBeyondViewport"] = json!(true);
                params["clip"] =
                    json!({"x": 0, "y": 0, "width": w.ceil(), "height": h.min(MAX_SHOT_HEIGHT).ceil(), "scale": 1});
            }
        }
        let reply = self.inner.cdp(tab, "Page.captureScreenshot", params).await?;
        base64::engine::general_purpose::STANDARD
            .decode(str_of(&reply, "data"))
            .map_err(|e| Error::Page(format!("the screenshot was not valid image data: {e}")))
    }

    /// Visible text of the page, or of the first element matching the CSS selector.
    pub async fn read_text(&self, selector: Option<&str>) -> Result<String> {
        #[derive(Deserialize)]
        struct Reply {
            found: bool,
            text: String,
        }
        let selector = selector.unwrap_or("body");
        let sel = serde_json::to_string(selector)?;
        let js = format!(
            "(() => {{ const el = document.querySelector({sel}); \
             return JSON.stringify({{ found: !!el, text: el ? (el.innerText ?? el.textContent ?? '') : '' }}); }})()"
        );
        let reply: Reply = serde_json::from_str(&self.inner.eval_string(self.tab()?, &js).await?)?;
        if reply.found {
            Ok(reply.text)
        } else {
            Err(Error::NotFound(selector.to_string()))
        }
    }

    /// The actionable elements of the page, each carrying a ref the other verbs accept.
    pub async fn snapshot(&self) -> Result<Snapshot> {
        let opts = ReadPageOptions { filter: Filter::Interactive, depth: 1_000, ..Default::default() };
        let json = self.inner.eval_string(self.tab()?, &crate::snapshot::tree_call(&opts)).await?;
        let reply: crate::snapshot::TreeReply = serde_json::from_str(&json)?;
        Ok(Snapshot { elements: reply.elements() })
    }

    /// The page as an indented tree (see [`crate::Browser::read_page`]).
    pub async fn read_page(&self, opts: &ReadPageOptions) -> Result<PageTree> {
        let json = self.inner.eval_string(self.tab()?, &crate::snapshot::tree_call(opts)).await?;
        let reply: crate::snapshot::TreeReply = serde_json::from_str(&json)?;
        if !reply.found {
            return Err(Error::NotFound(opts.ref_id.clone().unwrap_or_default()));
        }
        Ok(crate::snapshot::render_tree(&reply, opts))
    }

    /// Plain text of the page or of the first element matching `selector` (see [`crate::Browser::page_text`]).
    pub async fn page_text(&self, selector: Option<&str>) -> Result<PageText> {
        #[derive(Deserialize)]
        struct Reply {
            found: bool,
            text: String,
            source: String,
        }
        let arg = serde_json::to_string(&selector)?;
        let js = format!("({})({arg})", crate::PAGE_TEXT_JS);
        let reply: Reply = serde_json::from_str(&self.inner.eval_string(self.tab()?, &js).await?)?;
        if reply.found {
            Ok(PageText { text: reply.text, source: reply.source })
        } else {
            Err(Error::NotFound(selector.unwrap_or("body").to_string()))
        }
    }
}
