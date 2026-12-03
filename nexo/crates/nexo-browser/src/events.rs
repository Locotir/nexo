//! Page events kept for later reading: console messages and network requests.

use crate::{redact, Error, Result};
use base64::Engine;
use chromiumoxide::cdp::browser_protocol::log::{EnableParams as LogEnable, EventEntryAdded};
use chromiumoxide::cdp::browser_protocol::network::{
    EnableParams as NetworkEnable, EventEventSourceMessageReceived, EventLoadingFailed, EventLoadingFinished,
    EventRequestWillBeSent, EventRequestWillBeSentExtraInfo, EventResponseReceived, EventResponseReceivedExtraInfo,
    EventWebSocketClosed, EventWebSocketCreated, EventWebSocketFrameError, EventWebSocketFrameReceived,
    EventWebSocketFrameSent, EventWebSocketHandshakeResponseReceived, EventWebSocketWillSendHandshakeRequest,
    GetRequestPostDataParams, GetResponseBodyParams, PostDataEntry,
};
use chromiumoxide::cdp::js_protocol::runtime::{
    EnableParams as RuntimeEnable, EventConsoleApiCalled, EventExceptionThrown, RemoteObject,
};
use chromiumoxide::cdp::IntoEventKind;
use chromiumoxide::page::Page;
use futures::StreamExt;
use regex::Regex;
use serde::Serialize;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use tokio::task::JoinHandle;

mod capture;
mod relay;

pub use capture::{
    export_har, export_har_with, CaptureStats, CapturedRequest, SseEvent, WsCapture, WsFrame, CAPTURE_BODY_CAP,
    CAPTURE_TOTAL_CAP,
};

/// Entries kept per buffer; the oldest are dropped first.
const BUFFER_CAP: usize = 1_000;

/// One console message of the page: a `console.*` call, an uncaught exception or a browser log line.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct ConsoleEntry {
    /// `log`, `info`, `warning`, `error`, `debug`, ...
    pub level: String,
    pub text: String,
    /// Milliseconds since the Unix epoch.
    pub ts: f64,
}

/// One network request of the page. The status is `None` until a response arrives. Credentials never reach it:
/// secret headers and URL parameters are recorded as [`crate::REDACTED`].
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct NetEntry {
    /// Number of the request since launch (1, 2, ...), the handle for `network_detail`.
    pub seq: u64,
    pub method: String,
    pub url: String,
    pub status: Option<u16>,
    /// Milliseconds since the Unix epoch.
    pub ts: f64,
    pub status_text: String,
    pub mime: String,
    pub request_headers: Vec<(String, String)>,
    pub response_headers: Vec<(String, String)>,
    /// Milliseconds until the first byte of the response, when the browser measured it.
    pub first_byte_ms: Option<f64>,
    /// Milliseconds from the request to the end of the response (or to its failure).
    pub duration_ms: Option<f64>,
    /// Why the request failed (blocked, refused, ...); `None` when it did not.
    pub error: Option<String>,
    #[serde(skip)]
    pub(crate) id: String,
    /// The tab it came from: the target id of a headless tab, the tab id of the person's own browser.
    #[serde(skip)]
    pub(crate) source: String,
    /// The browser's monotonic clock at the request, in seconds; `None` when it was not sent.
    #[serde(skip)]
    started: Option<f64>,
}

impl NetEntry {
    /// A new request with nothing answered yet; the URL is redacted here.
    pub(crate) fn new(seq: u64, method: String, url: &str, ts: f64, source: String, id: String) -> NetEntry {
        NetEntry {
            seq,
            method,
            url: redact::url(url),
            status: None,
            ts,
            status_text: String::new(),
            mime: String::new(),
            request_headers: Vec::new(),
            response_headers: Vec::new(),
            first_byte_ms: None,
            duration_ms: None,
            error: None,
            id,
            source,
            started: None,
        }
    }

    /// A finished `POST https://a.b/api` with headers and timing, for the tests of the tool that shows it.
    #[doc(hidden)]
    pub fn sample(seq: u64) -> NetEntry {
        NetEntry {
            status: Some(201),
            status_text: "Created".into(),
            mime: "application/json".into(),
            request_headers: vec![("Accept".into(), "*/*".into())],
            response_headers: vec![("Content-Type".into(), "application/json".into())],
            first_byte_ms: Some(80.2),
            duration_ms: Some(120.4),
            ..NetEntry::new(seq, "POST".into(), "https://a.b/api", 0.0, "sample".into(), "sample".into())
        }
    }

    /// Milliseconds since the request, at this monotonic time (seconds).
    fn since(&self, now: Option<f64>) -> Option<f64> {
        Some((now? - self.started?) * 1_000.0)
    }
}

/// The console and network buffers, shared by the watchers of every tab.
#[derive(Clone, Default)]
pub(crate) struct Buffers {
    console: Arc<Mutex<Vec<ConsoleEntry>>>,
    net: Arc<Mutex<Vec<NetEntry>>>,
    seq: Arc<AtomicU64>,
    /// API capture mode (off until `capture_start`); see `capture.rs`.
    capture: Arc<Mutex<capture::Capture>>,
    /// Bodies being read from the browser for the capture.
    pending: Arc<AtomicU64>,
    /// Answers and ends that arrived before their request; see [`Buffers::requested`].
    early: Arc<Mutex<Vec<(String, Early)>>>,
}

/// What the browser said about a request before the request itself reached the buffer. Each kind of event has its
/// own channel and task, so a fast local reply can be handled before the request that caused it.
#[derive(Default)]
struct Early {
    answer: Option<Answer>,
    first_byte_ms: Option<f64>,
    end: Option<(Option<f64>, Option<String>)>,
}

struct Answer {
    status: Option<u16>,
    text: String,
    mime: String,
    headers: Vec<(String, String)>,
}

impl NetEntry {
    fn answer(&mut self, a: Answer) {
        self.status = a.status;
        self.status_text = a.text;
        self.mime = a.mime;
        self.response_headers = a.headers;
    }

    fn end(&mut self, now: Option<f64>, error: Option<String>) {
        self.duration_ms = self.since(now);
        if error.is_some() {
            self.error = error;
        }
    }
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

fn push<T>(buf: &Mutex<Vec<T>>, item: T) {
    let mut buf = lock(buf);
    if buf.len() >= BUFFER_CAP {
        buf.remove(0);
    }
    buf.push(item);
}

fn level_of(debug: &impl std::fmt::Debug) -> String {
    format!("{debug:?}").to_lowercase()
}

fn show(arg: &RemoteObject) -> String {
    match &arg.value {
        Some(serde_json::Value::String(s)) => s.clone(),
        Some(v) => v.to_string(),
        None => arg.description.clone().unwrap_or_default(),
    }
}

/// The request body the event itself carries: its entries, decoded. `None` when there is none or any entry is
/// missing (the browser leaves out big ones; then it is asked for it).
fn inline_post(entries: Option<&[PostDataEntry]>) -> Option<String> {
    let entries = entries.filter(|e| !e.is_empty())?;
    let mut out = Vec::new();
    for e in entries {
        let b64 = String::from(e.bytes.clone()?);
        out.extend(base64::engine::general_purpose::STANDARD.decode(b64.as_bytes()).ok()?);
    }
    Some(String::from_utf8_lossy(&out).into_owned())
}

fn filter_regex(filter: Option<&str>) -> Result<Option<Regex>> {
    filter
        .map(|f| Regex::new(f).map_err(|e| Error::Unusable { target: f.to_string(), reason: e.to_string() }))
        .transpose()
}

async fn listen<T, F>(page: &Page, mut on: F) -> Result<JoinHandle<()>>
where
    T: IntoEventKind + Unpin + Send + Sync + 'static,
    F: FnMut(&T) + Send + 'static,
{
    let mut stream = page.event_listener::<T>().await?;
    Ok(tokio::spawn(async move {
        while let Some(event) = stream.next().await {
            on(&event);
        }
    }))
}

/// Listens to one WebSocket or EventSource event of the Network domain and hands its CDP JSON to the capture
/// (see `capture/live.rs`). Nothing is serialized while capture is off.
async fn listen_live<T>(page: &Page, buffers: &Buffers, method: &'static str) -> Result<JoinHandle<()>>
where
    T: IntoEventKind + Unpin + Send + Sync + Serialize + 'static,
{
    let buffers = buffers.clone();
    listen::<T, _>(page, move |e| {
        if buffers.capturing() {
            if let Ok(params) = serde_json::to_value(e) {
                buffers.cap_live_event(method, &params);
            }
        }
    })
    .await
}

impl Buffers {
    /// Enables the Runtime, Log and Network domains of the page and starts filling the buffers from it.
    pub(crate) async fn watch(&self, page: &Page) -> Result<Vec<JoinHandle<()>>> {
        let mut tasks = Vec::new();
        let console = Arc::clone(&self.console);
        tasks.push(
            listen::<EventConsoleApiCalled, _>(page, move |e| {
                let text = e.args.iter().map(show).collect::<Vec<_>>().join(" ");
                push(&console, ConsoleEntry { level: level_of(&e.r#type), text, ts: *e.timestamp.inner() });
            })
            .await?,
        );
        let console = Arc::clone(&self.console);
        tasks.push(
            listen::<EventExceptionThrown, _>(page, move |e| {
                let d = &e.exception_details;
                let text = d.exception.as_ref().and_then(|x| x.description.clone()).unwrap_or_else(|| d.text.clone());
                push(&console, ConsoleEntry { level: "error".into(), text, ts: *e.timestamp.inner() });
            })
            .await?,
        );
        let console = Arc::clone(&self.console);
        tasks.push(
            listen::<EventEntryAdded, _>(page, move |e| {
                let entry = ConsoleEntry {
                    level: level_of(&e.entry.level),
                    text: e.entry.text.clone(),
                    ts: *e.entry.timestamp.inner(),
                };
                push(&console, entry);
            })
            .await?,
        );
        let (buffers, source, tab) = (self.clone(), page.target_id().inner().clone(), page.clone());
        tasks.push(
            listen::<EventRequestWillBeSent, _>(page, move |e| {
                let id = e.request_id.inner().clone();
                let now = Some(*e.timestamp.inner());
                if let Some(r) = &e.redirect_response {
                    buffers.answered(
                        &id,
                        u16::try_from(r.status).ok(),
                        &r.status_text,
                        &r.mime_type,
                        r.headers.inner(),
                    );
                    buffers.ended(&id, now, None);
                    buffers.cap_answered(
                        &id,
                        u16::try_from(r.status).ok(),
                        &r.status_text,
                        &r.mime_type,
                        r.headers.inner(),
                    );
                    buffers.cap_ended(&id, now, None);
                }
                if buffers.capturing() {
                    let has_post = e.request.has_post_data.unwrap_or(false);
                    let raw = capture::RawRequest {
                        id: &id,
                        wall_ms: *e.wall_time.inner() * 1_000.0,
                        now,
                        method: &e.request.method,
                        url: &e.request.url,
                        headers: e.request.headers.inner(),
                        rtype: e
                            .r#type
                            .as_ref()
                            .and_then(|t| serde_json::to_value(t).ok())
                            .and_then(|v| v.as_str().map(str::to_string)),
                        post: inline_post(e.request.post_data_entries.as_deref()),
                        has_post,
                    };
                    if buffers.cap_request(&raw) {
                        buffers.pending.fetch_add(1, Ordering::Relaxed);
                        let (b, p, rid) = (buffers.clone(), tab.clone(), id.clone());
                        tokio::spawn(async move {
                            let body = p
                                .execute(GetRequestPostDataParams::new(rid.clone()))
                                .await
                                .ok()
                                .map(|r| r.result.post_data);
                            b.cap_set_request_body(&rid, body);
                            b.pending.fetch_sub(1, Ordering::Relaxed);
                        });
                    }
                }
                let mut entry = NetEntry::new(
                    buffers.next_seq(),
                    e.request.method.clone(),
                    &e.request.url,
                    *e.wall_time.inner() * 1_000.0,
                    source.clone(),
                    id,
                );
                entry.request_headers = redact::header_list(e.request.headers.inner());
                entry.started = now;
                buffers.requested(entry);
            })
            .await?,
        );
        let buffers = self.clone();
        tasks.push(
            listen::<EventRequestWillBeSentExtraInfo, _>(page, move |e| {
                buffers.cap_extra_request_headers(e.request_id.inner(), e.headers.inner());
            })
            .await?,
        );
        let buffers = self.clone();
        tasks.push(
            listen::<EventResponseReceivedExtraInfo, _>(page, move |e| {
                buffers.cap_extra_response_headers(e.request_id.inner(), e.headers.inner());
            })
            .await?,
        );
        let buffers = self.clone();
        tasks.push(
            listen::<EventResponseReceived, _>(page, move |e| {
                let r = &e.response;
                let id = e.request_id.inner();
                buffers.answered(id, u16::try_from(r.status).ok(), &r.status_text, &r.mime_type, r.headers.inner());
                buffers.cap_answered(id, u16::try_from(r.status).ok(), &r.status_text, &r.mime_type, r.headers.inner());
                if let Some(t) = &r.timing {
                    buffers.first_byte(id, t.receive_headers_end);
                }
            })
            .await?,
        );
        let (buffers, tab) = (self.clone(), page.clone());
        tasks.push(
            listen::<EventLoadingFinished, _>(page, move |e| {
                let id = e.request_id.inner();
                buffers.ended(id, Some(*e.timestamp.inner()), None);
                buffers.cap_ended(id, Some(*e.timestamp.inner()), None);
                if buffers.cap_wants_body(id) {
                    buffers.pending.fetch_add(1, Ordering::Relaxed);
                    let (b, p, rid) = (buffers.clone(), tab.clone(), id.clone());
                    tokio::spawn(async move {
                        let body = p
                            .execute(GetResponseBodyParams::new(rid.clone()))
                            .await
                            .ok()
                            .map(|r| (r.result.body, r.result.base64_encoded));
                        b.cap_set_response_body(&rid, body);
                        b.pending.fetch_sub(1, Ordering::Relaxed);
                    });
                }
            })
            .await?,
        );
        let buffers = self.clone();
        tasks.push(
            listen::<EventLoadingFailed, _>(page, move |e| {
                buffers.ended(e.request_id.inner(), Some(*e.timestamp.inner()), Some(e.error_text.clone()));
                buffers.cap_ended(e.request_id.inner(), Some(*e.timestamp.inner()), Some(e.error_text.clone()));
            })
            .await?,
        );
        tasks.push(listen_live::<EventWebSocketCreated>(page, self, "Network.webSocketCreated").await?);
        tasks.push(
            listen_live::<EventWebSocketWillSendHandshakeRequest>(
                page,
                self,
                "Network.webSocketWillSendHandshakeRequest",
            )
            .await?,
        );
        tasks.push(
            listen_live::<EventWebSocketHandshakeResponseReceived>(
                page,
                self,
                "Network.webSocketHandshakeResponseReceived",
            )
            .await?,
        );
        tasks.push(listen_live::<EventWebSocketFrameSent>(page, self, "Network.webSocketFrameSent").await?);
        tasks.push(listen_live::<EventWebSocketFrameReceived>(page, self, "Network.webSocketFrameReceived").await?);
        tasks.push(listen_live::<EventWebSocketFrameError>(page, self, "Network.webSocketFrameError").await?);
        tasks.push(listen_live::<EventWebSocketClosed>(page, self, "Network.webSocketClosed").await?);
        tasks.push(
            listen_live::<EventEventSourceMessageReceived>(page, self, "Network.eventSourceMessageReceived").await?,
        );
        page.execute(RuntimeEnable::default()).await?;
        page.execute(LogEnable::default()).await?;
        page.execute(NetworkEnable::default()).await?;
        Ok(tasks)
    }

    /// The console messages so far whose text or level matches the regex; all of them without a filter.
    pub(crate) fn console(&self, filter: Option<&str>) -> Result<Vec<ConsoleEntry>> {
        let re = filter_regex(filter)?;
        let all = lock(&self.console).clone();
        Ok(all
            .into_iter()
            .filter(|c| re.as_ref().is_none_or(|r| r.is_match(&c.text) || r.is_match(&c.level)))
            .collect())
    }

    /// The requests so far whose URL or method matches the regex; all of them without a filter.
    pub(crate) fn network(&self, filter: Option<&str>) -> Result<Vec<NetEntry>> {
        let re = filter_regex(filter)?;
        let all = lock(&self.net).clone();
        Ok(all
            .into_iter()
            .filter(|n| re.as_ref().is_none_or(|r| r.is_match(&n.url) || r.is_match(&n.method)))
            .collect())
    }

    /// The request with this number (see [`NetEntry::seq`]), if it is still among the last ones kept.
    pub(crate) fn request(&self, seq: u64) -> Option<NetEntry> {
        lock(&self.net).iter().find(|n| n.seq == seq).cloned()
    }

    pub(crate) fn next_seq(&self) -> u64 {
        self.seq.fetch_add(1, Ordering::Relaxed) + 1
    }

    /// A new request; an answer or end that arrived before it is applied to it here.
    pub(crate) fn requested(&self, mut entry: NetEntry) {
        let early = {
            let mut early = lock(&self.early);
            early.iter().position(|(id, _)| *id == entry.id).map(|i| early.remove(i).1)
        };
        if let Some(early) = early {
            if let Some(a) = early.answer {
                entry.answer(a);
            }
            if early.first_byte_ms.is_some() {
                entry.first_byte_ms = early.first_byte_ms;
            }
            if let Some((now, error)) = early.end {
                entry.end(now, error);
            }
        }
        push(&self.net, entry);
    }

    /// Runs `apply` on the latest request with this id that `open` accepts. A request not seen yet keeps the event
    /// for later through `keep`; one already answered or ended ignores it.
    fn update(
        &self,
        id: &str,
        open: impl Fn(&NetEntry) -> bool,
        apply: impl FnOnce(&mut NetEntry),
        keep: impl FnOnce(&mut Early),
    ) {
        let mut net = lock(&self.net);
        if let Some(hit) = net.iter_mut().rev().find(|n| n.id == id && open(n)) {
            apply(hit);
            return;
        }
        if net.iter().any(|n| n.id == id) {
            return;
        }
        // Still under the net lock, so `requested` cannot push this request between the check and the stash.
        let mut early = lock(&self.early);
        let i = match early.iter().position(|(e, _)| e == id) {
            Some(i) => i,
            None => {
                if early.len() >= BUFFER_CAP {
                    early.remove(0);
                }
                early.push((id.to_string(), Early::default()));
                early.len() - 1
            }
        };
        keep(&mut early[i].1);
    }

    /// The response of the latest unanswered request with this id; its headers are redacted here.
    pub(crate) fn answered(&self, id: &str, status: Option<u16>, text: &str, mime: &str, headers: &serde_json::Value) {
        let a =
            Answer { status, text: text.to_string(), mime: mime.to_string(), headers: redact::header_list(headers) };
        let a = std::cell::Cell::new(Some(a));
        self.update(id, |n| n.status.is_none(), |n| n.answer(a.take().expect("one answer")), |e| e.answer = a.take());
    }

    /// When the first byte of the latest response with this id came, as the browser measured it.
    pub(crate) fn first_byte(&self, id: &str, ms: f64) {
        self.update(id, |_| true, |n| n.first_byte_ms = Some(ms), |e| e.first_byte_ms = Some(ms));
    }

    /// The end of the latest request with this id: its duration (from the monotonic `now`) and why it failed.
    pub(crate) fn ended(&self, id: &str, now: Option<f64>, error: Option<String>) {
        let error = std::cell::Cell::new(error);
        self.update(
            id,
            |n| n.duration_ms.is_none(),
            |n| n.end(now, error.take()),
            |e| e.end = Some((now, error.take())),
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn request(b: &Buffers, id: &str, started: f64) {
        let mut entry = NetEntry::new(b.next_seq(), "POST".into(), "http://h/api", 0.0, "tab".into(), id.into());
        entry.started = Some(started);
        b.requested(entry);
    }

    /// Each kind of event comes through its own channel, so the answer and the end of a fast request can be
    /// handled before the request itself; they must not be lost.
    #[test]
    fn an_answer_and_end_that_beat_their_request_are_kept_for_it() {
        let b = Buffers::default();
        b.answered("7", Some(200), "OK", "application/json", &serde_json::json!({"X-Reply": "here"}));
        b.first_byte("7", 3.5);
        b.ended("7", Some(10.25), None);
        assert!(b.network(None).unwrap().is_empty());
        request(&b, "7", 10.0);
        let all = b.network(None).unwrap();
        assert_eq!(all.len(), 1);
        let e = &all[0];
        assert_eq!((e.status, e.status_text.as_str(), e.mime.as_str()), (Some(200), "OK", "application/json"));
        assert_eq!(e.response_headers, vec![("X-Reply".to_string(), "here".to_string())]);
        assert_eq!((e.first_byte_ms, e.duration_ms), (Some(3.5), Some(250.0)));
        assert!(lock(&b.early).is_empty());
    }

    #[test]
    fn events_in_order_still_update_the_request_and_a_failure_keeps_its_reason() {
        let b = Buffers::default();
        request(&b, "1", 1.0);
        b.answered("1", Some(404), "Not Found", "text/html", &serde_json::json!({}));
        b.ended("1", Some(1.5), Some("net::ERR_ABORTED".into()));
        // A second answer or end for a request already done changes nothing and is not kept.
        b.answered("1", Some(500), "x", "x", &serde_json::json!({}));
        b.ended("1", Some(9.0), None);
        let e = &b.network(None).unwrap()[0];
        assert_eq!((e.status, e.duration_ms, e.error.as_deref()), (Some(404), Some(500.0), Some("net::ERR_ABORTED")));
        assert!(lock(&b.early).is_empty());
        // The early events of a request that never comes are bounded.
        for i in 0..BUFFER_CAP + 5 {
            b.ended(&format!("gone{i}"), None, None);
        }
        assert_eq!(lock(&b.early).len(), BUFFER_CAP);
    }
}
