//! The HTTP plumbing the adapters share: one client, a streaming POST that
//! classifies failures, URL joining, and the stream type the parsers take.

use std::sync::Mutex;
use std::time::Duration;

use futures::{Stream, StreamExt, TryStreamExt};
use nexo_core::{ErrorKind, ProviderConfig, ProviderError};
use reqwest::header::{HeaderMap, HeaderName, HeaderValue, RETRY_AFTER};
use serde_json::Value;

use crate::sse::{ByteResult, SseStream};

pub const USER_AGENT: &str = concat!("nexo/", env!("CARGO_PKG_VERSION"));

/// Read timeout of every request but a streamed reply: a server that says nothing for this long has gone.
/// A streamed reply is held to the provider's own limit instead (`ProviderConfig::idle_timeout`).
const IDLE: Duration = Duration::from_secs(300);

/// The client of the running tokio runtime, or why TLS could not be set up (see [`crate::tls`]).
///
/// A pooled connection is driven by a task of the runtime that opened it, so once that runtime ends
/// the connection is dead and a request handed to it fails with "error sending request" and no
/// answer. Each runtime gets a client of its own; a process with one runtime has one client.
pub fn client() -> Result<reqwest::Client, ProviderError> {
    client_of(&CLIENTS, Some(IDLE))
}

/// The client a streamed reply is asked with: the same as [`client`] but with no read timeout of its own, so
/// the limit the provider set (longer or shorter than the default) is the only one; see [`post_stream`].
fn stream_client() -> Result<reqwest::Client, ProviderError> {
    client_of(&STREAM_CLIENTS, None)
}

fn client_of(kept: &Mutex<Kept>, read: Option<Duration>) -> Result<reqwest::Client, ProviderError> {
    let id = tokio::runtime::Handle::try_current().ok().map(|h| h.id());
    let mut all = kept.lock().unwrap_or_else(|p| p.into_inner());
    let built = kept_or_new(&mut all, id, || {
        crate::tls::build_client(|| {
            let b = reqwest::Client::builder().user_agent(USER_AGENT).connect_timeout(Duration::from_secs(30));
            match read {
                Some(d) => b.read_timeout(d),
                None => b,
            }
        })
    });
    built.map_err(|e| ProviderError::new(ErrorKind::Other, e))
}

type Built = Result<reqwest::Client, String>;
type Kept = Vec<(Option<tokio::runtime::Id>, Built)>;
static CLIENTS: Mutex<Kept> = Mutex::new(Vec::new());
static STREAM_CLIENTS: Mutex<Kept> = Mutex::new(Vec::new());

/// The client kept for this runtime, or a new one; runtimes that ended are not told apart from live
/// ones, so the oldest goes when the list is full.
fn kept_or_new(all: &mut Kept, id: Option<tokio::runtime::Id>, build: impl FnOnce() -> Built) -> Built {
    if let Some((_, b)) = all.iter().find(|(k, _)| *k == id) {
        return b.clone();
    }
    let b = build();
    if all.len() >= RUNTIMES_KEPT {
        let _ = all.remove(0);
    }
    all.push((id, b.clone()));
    b
}

/// How many runtimes keep a client; the oldest goes first.
const RUNTIMES_KEPT: usize = 8;

/// `base_url/version/path`, unless the base already ends with a version
/// segment (`/v1`, `/v1beta`): then `base_url/path`. For protocols whose
/// vendors document a base that may carry a sub-path (`…/anthropic`).
pub fn join_versioned(base_url: &str, version: &str, path: &str) -> String {
    let base = base_url.trim_end_matches('/');
    let path = path.trim_start_matches('/');
    let tail = base.rsplit('/').next().unwrap_or("");
    if tail == version || (tail.starts_with('v') && tail[1..].starts_with(|c: char| c.is_ascii_digit())) {
        format!("{base}/{path}")
    } else {
        format!("{base}/{version}/{path}")
    }
}

/// `base_url/path` when the base has any path (`…/v1`, `…/openai/v1`,
/// `…/v1beta/openai`), else `base_url/v1/path`: the OpenAI convention.
pub fn join_openai(base_url: &str, path: &str) -> String {
    let base = base_url.trim_end_matches('/');
    let path = path.trim_start_matches('/');
    let pathless = reqwest::Url::parse(base).map(|u| u.path().trim_matches('/').is_empty()).unwrap_or(false);
    if pathless {
        format!("{base}/v1/{path}")
    } else {
        format!("{base}/{path}")
    }
}

/// An OpenAI-style endpoint of `cfg`: [`join_openai`], or `base_url/path`
/// as is when the provider serves no version segment (`extra.versionless`).
pub fn openai_url(cfg: &ProviderConfig, path: &str) -> String {
    if cfg.extra.get("versionless").and_then(|v| v.as_bool()).unwrap_or(false) {
        format!("{}/{}", cfg.base_url.trim_end_matches('/'), path.trim_start_matches('/'))
    } else {
        join_openai(&cfg.base_url, path)
    }
}

/// Rejects an auth key or auth header containing control characters / newlines instead of silently
/// dropping the header and letting the request fail with a cryptic 401.
pub fn check_auth_headers(cfg: &ProviderConfig, key: Option<&str>) -> Result<(), ProviderError> {
    if let Some(k) = key {
        if HeaderValue::from_str(k).is_err() {
            return Err(ProviderError::new(
                ErrorKind::Auth,
                "API key or auth token contains invalid HTTP header characters (such as newlines or control bytes)",
            ));
        }
    }
    for (k, v) in &cfg.headers {
        let lower = k.to_ascii_lowercase();
        if matches!(lower.as_str(), "authorization" | "x-api-key" | "x-goog-api-key")
            && HeaderValue::from_str(v).is_err()
        {
            return Err(ProviderError::new(
                ErrorKind::Auth,
                format!("configured `{k}` header contains invalid HTTP header characters"),
            ));
        }
    }
    Ok(())
}

/// Headers from the config's extra table plus the protocol's own.
pub fn headers(cfg: &ProviderConfig, own: &[(&str, String)]) -> HeaderMap {
    let mut h = HeaderMap::new();
    for (k, v) in own
        .iter()
        .map(|(k, v)| (k.to_string(), v.clone()))
        .chain(cfg.headers.iter().map(|(k, v)| (k.clone(), v.clone())))
    {
        match (HeaderName::from_bytes(k.as_bytes()), HeaderValue::from_str(&v)) {
            (Ok(name), Ok(value)) => {
                h.insert(name, value);
            }
            (Err(e), _) => {
                tracing::warn!("ignoring invalid HTTP header name `{k}`: {e}");
            }
            (_, Err(e)) => {
                // never log `v`: it may hold an API key or bearer token
                tracing::warn!("ignoring invalid HTTP header value for `{k}`: {e}");
            }
        }
    }
    h
}

/// A byte stream of a response body, errors as text.
pub type BodyStream = std::pin::Pin<Box<dyn Stream<Item = ByteResult> + Send>>;

/// POSTs `body` and returns the response's byte stream, or the classified error. The answer to the request,
/// and each chunk after it, must come within `idle` (none: no limit); a server that goes quiet ends in a
/// network error, which the client retries like a dropped connection.
pub async fn post_stream(
    url: &str,
    headers: HeaderMap,
    body: &Value,
    idle: Option<Duration>,
) -> Result<BodyStream, ProviderError> {
    post_stream_with_headers(url, headers, body, idle).await.map(|(body, _)| body)
}

/// Like [`post_stream`], also returning the HTTP response headers (for sticky session/turn routing headers).
pub async fn post_stream_with_headers(
    url: &str,
    headers: HeaderMap,
    body: &Value,
    idle: Option<Duration>,
) -> Result<(BodyStream, HeaderMap), ProviderError> {
    let mut wire = crate::wire::begin(url, &headers, body);
    let sending = stream_client()?.post(url).headers(headers).json(body).send();
    let resp = match idle {
        Some(limit) => tokio::time::timeout(limit, sending)
            .await
            .map_err(|_| quiet(limit, "no answer"))
            .and_then(|r| r.map_err(net_error)),
        None => sending.await.map_err(net_error),
    };
    let resp = match resp {
        Ok(r) => r,
        Err(e) => {
            if let Some(w) = wire.take() {
                w.fail(&e.to_string());
            }
            return Err(e);
        }
    };
    if let Some(w) = wire.as_mut() {
        w.status(resp.status().as_u16());
    }
    let resp_headers = resp.headers().clone();
    // the plan figures ride on every response, an error one (the limit reached) included
    crate::usage::record_headers(url, &resp_headers);
    let status = resp.status().as_u16();
    if !(200..300).contains(&status) {
        let header_retry = retry_after_headers(&resp_headers);
        // a gateway that sends the status and then stalls the body is still told by its status, and the
        // call ends at the provider's limit like any other quiet one
        let text = match idle {
            Some(limit) => tokio::time::timeout(limit, resp.text()).await.ok().and_then(Result::ok),
            None => resp.text().await.ok(),
        }
        .unwrap_or_default();
        if let Some(w) = wire.take() {
            w.fail(&text);
        }
        let mut e = ProviderError::from_http(status, &pretty_error(&text));
        e.retry_after = header_retry.or_else(|| parse_body_retry_delay(&text));
        return Err(e);
    }
    let body: BodyStream = Box::pin(resp.bytes_stream().map_err(|e| e.to_string()));
    let body = match wire {
        Some(w) => w.tee(body),
        None => body,
    };
    let stream = match idle {
        Some(limit) => within(body, limit),
        None => body,
    };
    Ok((stream, resp_headers))
}

fn quiet(limit: Duration, what: &str) -> ProviderError {
    ProviderError::new(ErrorKind::Network, format!("{what} for {} s", limit.as_secs()))
}

/// `body`, but a chunk that takes longer than `idle` to come ends it with an error instead of waiting on.
fn within(body: BodyStream, idle: Duration) -> BodyStream {
    Box::pin(futures::stream::unfold(Some(body), move |state| async move {
        let mut body = state?;
        match tokio::time::timeout(idle, body.next()).await {
            Ok(Some(chunk)) => Some((chunk, Some(body))),
            Ok(None) => None,
            Err(_) => Some((Err(format!("no data for {} s", idle.as_secs())), None)),
        }
    }))
}

/// GETs `url` and parses the JSON.
pub async fn get_json(url: &str, headers: HeaderMap) -> Result<Value, ProviderError> {
    let resp = client()?.get(url).headers(headers).send().await.map_err(net_error)?;
    let status = resp.status().as_u16();
    let header_retry = (!(200..300).contains(&status)).then(|| retry_after_headers(resp.headers())).flatten();
    let text = resp.text().await.map_err(net_error)?;
    if !(200..300).contains(&status) {
        let mut e = ProviderError::from_http(status, &pretty_error(&text));
        e.retry_after = header_retry.or_else(|| parse_body_retry_delay(&text));
        return Err(e);
    }
    serde_json::from_str(&text).map_err(|e| ProviderError::new(ErrorKind::Parse, format!("not JSON: {e}")))
}

/// How long a small JSON call ([`post_json`]) may take in all.
const JSON_CALL: Duration = Duration::from_secs(10);

/// POSTs `body` to `url` and parses the JSON answer, within ten seconds in all (a network error past them).
pub async fn post_json(url: &str, headers: HeaderMap, body: &Value) -> Result<Value, ProviderError> {
    let call = async {
        let resp = client()?.post(url).headers(headers).json(body).send().await.map_err(net_error)?;
        let status = resp.status().as_u16();
        let header_retry = (!(200..300).contains(&status)).then(|| retry_after_headers(resp.headers())).flatten();
        let text = resp.text().await.map_err(net_error)?;
        if !(200..300).contains(&status) {
            let mut e = ProviderError::from_http(status, &pretty_error(&text));
            e.retry_after = header_retry.or_else(|| parse_body_retry_delay(&text));
            return Err(e);
        }
        serde_json::from_str(&text).map_err(|e| ProviderError::new(ErrorKind::Parse, format!("not JSON: {e}")))
    };
    tokio::time::timeout(JSON_CALL, call).await.unwrap_or_else(|_| Err(quiet(JSON_CALL, "no answer")))
}

/// The count an input-count endpoint answered with, under `field`.
pub fn counted(v: &Value, field: &str) -> Result<Option<u64>, ProviderError> {
    match v[field].as_u64() {
        Some(n) => Ok(Some(n)),
        None => Err(ProviderError::new(ErrorKind::Parse, format!("no `{field}` in the count"))),
    }
}

/// `body` with only its `fields`: what an endpoint that takes part of a request is sent.
pub fn only(body: &Value, fields: &[&str]) -> Value {
    Value::Object(fields.iter().filter_map(|k| body.get(*k).map(|v| (k.to_string(), v.clone()))).collect())
}

pub fn sse(body: BodyStream) -> SseStream<BodyStream> {
    SseStream::new(body)
}

pub fn net_error(e: reqwest::Error) -> ProviderError {
    let kind = if e.is_timeout() || e.is_connect() || e.is_request() || e.is_body() {
        ErrorKind::Network
    } else {
        ErrorKind::Other
    };
    ProviderError { no_connection: e.is_connect(), ..ProviderError::new(kind, with_causes(&e)) }
}

/// An error with the causes under it (`a: b: c`). reqwest says only "error sending request" and keeps
/// the reason (no such host, connection refused, a certificate) in its source chain.
fn with_causes(e: &dyn std::error::Error) -> String {
    let mut out = e.to_string();
    let mut next = e.source();
    while let Some(cause) = next {
        let said = cause.to_string();
        if !out.contains(&said) {
            out.push_str(": ");
            out.push_str(&said);
        }
        next = cause.source();
    }
    out
}

fn retry_after_headers(h: &HeaderMap) -> Option<Duration> {
    if let Some(ms) = h.get("retry-after-ms").and_then(|v| v.to_str().ok()).and_then(parse_retry_after_ms) {
        return Some(ms);
    }
    parse_retry_after(h.get(RETRY_AFTER)?.to_str().ok()?, time::OffsetDateTime::now_utc())
}

/// `retry-after-ms` header: milliseconds (integer or float), capped at one day.
pub fn parse_retry_after_ms(v: &str) -> Option<Duration> {
    let ms = v.trim().parse::<f64>().ok()?;
    (ms.is_finite() && ms >= 0.0).then(|| Duration::from_secs_f64(ms.min(86_400_000.0) / 1000.0))
}

/// Protobuf-style duration strings such as `"12.5s"`, `"38s"`, or `"500ms"` used by Gemini `RetryInfo.retryDelay`.
fn parse_retry_delay_str(v: &str) -> Option<Duration> {
    let v = v.trim();
    if let Some(ms) = v.strip_suffix("ms") {
        return parse_retry_after_ms(ms);
    }
    let secs = v.strip_suffix('s')?.trim().parse::<f64>().ok()?;
    (secs.is_finite() && secs >= 0.0).then(|| Duration::from_secs_f64(secs.min(86_400.0)))
}

/// Extracts `retryDelay` from a JSON error body (e.g. Google Gemini `error.details[].retryDelay`).
pub fn parse_body_retry_delay(body: &str) -> Option<Duration> {
    let v: Value = serde_json::from_str(body).ok()?;
    let root = match &v {
        Value::Array(items) => items.first()?,
        other => other,
    };
    let details = root["error"]["details"].as_array().or_else(|| root["details"].as_array());
    if let Some(details) = details {
        for item in details {
            if let Some(d) = item["retryDelay"].as_str().and_then(parse_retry_delay_str) {
                return Some(d);
            }
        }
    }
    root["error"]["retryDelay"].as_str().or_else(|| root["retryDelay"].as_str()).and_then(parse_retry_delay_str)
}

/// `Retry-After` as seconds, or as an HTTP date (`Wed, 21 Oct 2015 07:28:00 GMT`)
/// taken relative to `now`; a date in the past is no wait at all.
pub fn parse_retry_after(v: &str, now: time::OffsetDateTime) -> Option<Duration> {
    let v = v.trim();
    if let Ok(secs) = v.parse::<u64>() {
        return Some(Duration::from_secs(secs.min(86_400)));
    }
    if let Ok(f) = v.parse::<f64>() {
        return (f >= 0.0).then(|| Duration::from_secs_f64(f.min(86_400.0)));
    }
    let parts: Vec<&str> = v.split_whitespace().collect();
    // RFC 7231: "Sun, 06 Nov 1994 08:49:37 GMT"
    let (day, mon, year, hms) = match parts.as_slice() {
        [_, d, m, y, t, ..] => (*d, *m, *y, *t),
        _ => return None,
    };
    let month = match &mon.to_ascii_lowercase()[..] {
        "jan" => 1,
        "feb" => 2,
        "mar" => 3,
        "apr" => 4,
        "may" => 5,
        "jun" => 6,
        "jul" => 7,
        "aug" => 8,
        "sep" => 9,
        "oct" => 10,
        "nov" => 11,
        "dec" => 12,
        _ => return None,
    };
    let mut t = hms.split(':').map(|x| x.parse::<u8>().ok());
    let (h, mi, s) = (t.next()??, t.next()??, t.next()??);
    let date =
        time::Date::from_calendar_date(year.parse().ok()?, time::Month::try_from(month).ok()?, day.parse().ok()?)
            .ok()?;
    let when = time::PrimitiveDateTime::new(date, time::Time::from_hms(h, mi, s).ok()?).assume_utc();
    let wait = when - now;
    Some(if wait.is_positive() { Duration::from_secs(wait.whole_seconds().min(86_400) as u64) } else { Duration::ZERO })
}

fn looks_like_html(t: &str) -> bool {
    let t = t.trim_start();
    let end = (0..=200.min(t.len())).rev().find(|&i| t.is_char_boundary(i)).unwrap_or(0);
    let h = t[..end].to_ascii_lowercase();
    h.starts_with("<!doctype html") || h.starts_with("<html") || h.contains("<html") || h.contains("<head>")
}

/// The message inside `{"error": {"message": ...}}` when the body is that shape.
pub fn pretty_error(text: &str) -> String {
    if let Ok(v) = serde_json::from_str::<Value>(text) {
        let e = &v["error"];
        if let Some(m) = e["message"].as_str().or_else(|| e.as_str()).or_else(|| v["message"].as_str()) {
            let t = e["type"].as_str().or_else(|| e["code"].as_str()).unwrap_or("");
            return if t.is_empty() { m.to_string() } else { format!("{t}: {m}") };
        }
    }
    if looks_like_html(text) {
        return "the server answered with a web page, not an API reply (check the base URL, and that the server is up and serves this API)".into();
    }
    text.to_string()
}

/// A body stream made of the given chunks (tests, fixtures).
pub fn body_from(chunks: Vec<ByteResult>) -> BodyStream {
    Box::pin(futures::stream::iter(chunks))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[derive(Debug)]
    struct Layer(&'static str, Option<Box<Layer>>);
    impl std::fmt::Display for Layer {
        fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            f.write_str(self.0)
        }
    }
    impl std::error::Error for Layer {
        fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
            self.1.as_deref().map(|l| l as &(dyn std::error::Error + 'static))
        }
    }

    #[test]
    fn an_html_page_is_seen_even_when_a_multibyte_char_spans_byte_200() {
        let page = format!("<html><body>{}\u{e9}", "x".repeat(187));
        assert!(!page.is_char_boundary(200));
        assert!(looks_like_html(&page));
    }

    #[test]
    fn the_causes_of_an_error_are_kept_once_each() {
        let e = Layer(
            "error sending request",
            Some(Box::new(Layer("connect error", Some(Box::new(Layer("Connection refused (os error 111)", None)))))),
        );
        assert_eq!(with_causes(&e), "error sending request: connect error: Connection refused (os error 111)");
        let e = Layer("outer: inner", Some(Box::new(Layer("inner", None))));
        assert_eq!(with_causes(&e), "outer: inner", "a cause the message already carries is not said twice");
    }

    #[tokio::test]
    async fn a_refused_connection_says_why_in_the_message() {
        // a port that was just free: on a busy machine another program can take it before the request, so
        // an answer means "try another port", not a fault here
        let mut refused = None;
        for _ in 0..8 {
            let port = {
                let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
                l.local_addr().unwrap().port()
            };
            if let Err(e) = reqwest::Client::new().get(format!("http://127.0.0.1:{port}/")).send().await {
                refused = Some(e);
                break;
            }
        }
        let p = net_error(refused.expect("eight freed ports in a row were all taken by other programs"));
        assert_eq!(p.kind, ErrorKind::Network);
        assert!(p.unsent(), "nothing listened, so nothing was sent: {p:?}");
        let m = p.message.to_ascii_lowercase();
        assert!(m.contains("refused") || m.contains("os error 111") || m.contains("10061"), "{m}");
    }

    #[tokio::test]
    async fn localhost_is_reached_where_no_resolver_knows_the_name() {
        struct NoNames;
        impl reqwest::dns::Resolve for NoNames {
            fn resolve(&self, _: reqwest::dns::Name) -> reqwest::dns::Resolving {
                Box::pin(async { Err("no such host".into()) })
            }
        }
        let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = l.local_addr().unwrap().port();
        std::thread::spawn(move || {
            use std::io::{Read, Write};
            let (mut s, _) = l.accept().unwrap();
            let _ = s.read(&mut [0u8; 4096]);
            let _ = s.write_all(b"HTTP/1.1 204 No Content\r\nconnection: close\r\n\r\n");
        });
        let make = || reqwest::Client::builder().no_proxy().dns_resolver(std::sync::Arc::new(NoNames));
        let c = crate::tls::build_client(make).unwrap();
        assert_eq!(c.get(format!("http://localhost:{port}/")).send().await.unwrap().status(), 204);
        assert!(c.get("http://elsewhere.test/").send().await.is_err(), "other names still go to the resolver");
    }

    #[test]
    fn joins_with_or_without_the_version() {
        assert_eq!(
            join_openai("https://api.openai.com/v1", "chat/completions"),
            "https://api.openai.com/v1/chat/completions"
        );
        assert_eq!(
            join_openai("https://api.deepseek.com", "chat/completions"),
            "https://api.deepseek.com/v1/chat/completions"
        );
        assert_eq!(
            join_openai("https://api.deepseek.com/", "/chat/completions"),
            "https://api.deepseek.com/v1/chat/completions"
        );
        assert_eq!(join_openai("https://api.groq.com/openai/v1", "models"), "https://api.groq.com/openai/v1/models");
        assert_eq!(
            join_openai("https://generativelanguage.googleapis.com/v1beta/openai", "chat/completions"),
            "https://generativelanguage.googleapis.com/v1beta/openai/chat/completions"
        );
        assert_eq!(join_openai("http://localhost:11434", "models"), "http://localhost:11434/v1/models");
        assert_eq!(
            join_versioned("https://api.anthropic.com", "v1", "messages"),
            "https://api.anthropic.com/v1/messages"
        );
        assert_eq!(
            join_versioned("https://api.anthropic.com/v1", "v1", "messages"),
            "https://api.anthropic.com/v1/messages"
        );
        assert_eq!(
            join_versioned("https://api.deepseek.com/anthropic", "v1", "messages"),
            "https://api.deepseek.com/anthropic/v1/messages"
        );
        assert_eq!(
            join_versioned("https://generativelanguage.googleapis.com", "v1beta", "models"),
            "https://generativelanguage.googleapis.com/v1beta/models"
        );
        assert_eq!(
            join_versioned("https://generativelanguage.googleapis.com/v1beta", "v1beta", "models"),
            "https://generativelanguage.googleapis.com/v1beta/models"
        );
    }

    #[test]
    fn reads_retry_after_as_seconds_or_as_a_date() {
        let now = time::macros::datetime!(2026-10-27 12:00:00 UTC);
        assert_eq!(parse_retry_after("7", now), Some(Duration::from_secs(7)));
        assert_eq!(parse_retry_after("0.5", now), Some(Duration::from_millis(500)));
        assert_eq!(parse_retry_after("Tue, 27 Oct 2026 12:00:30 GMT", now), Some(Duration::from_secs(30)));
        assert_eq!(parse_retry_after("Mon, 26 Oct 2026 12:00:00 GMT", now), Some(Duration::ZERO), "a date in the past");
        assert_eq!(parse_retry_after("soon", now), None);
        assert_eq!(parse_retry_after("999999999", now), Some(Duration::from_secs(86_400)), "capped at a day");
    }

    #[test]
    fn reads_retry_after_ms_and_body_retry_delay() {
        let mut h = HeaderMap::new();
        h.insert("retry-after-ms", HeaderValue::from_static("1500"));
        h.insert(RETRY_AFTER, HeaderValue::from_static("9"));
        assert_eq!(retry_after_headers(&h), Some(Duration::from_millis(1500)));
        assert_eq!(parse_retry_after_ms("-5"), None);
        assert_eq!(parse_retry_after_ms("999999999999"), Some(Duration::from_secs(86_400)));

        let gemini_obj = r#"{"error":{"code":429,"details":[{"@type":"type.googleapis.com/google.rpc.RetryInfo","retryDelay":"12.5s"}]}}"#;
        assert_eq!(parse_body_retry_delay(gemini_obj), Some(Duration::from_millis(12_500)));
        let gemini_arr = r#"[{"error":{"code":429,"details":[{"retryDelay":"500ms"}]}}]"#;
        assert_eq!(parse_body_retry_delay(gemini_arr), Some(Duration::from_millis(500)));
        assert_eq!(parse_body_retry_delay(r#"{"error":{"retryDelay":"4s"}}"#), Some(Duration::from_secs(4)));
        assert_eq!(parse_body_retry_delay("not json"), None);
    }

    #[test]
    fn reads_the_error_message() {
        assert_eq!(
            pretty_error(r#"{"error":{"message":"bad key","type":"authentication_error"}}"#),
            "authentication_error: bad key"
        );
        assert_eq!(pretty_error("plain"), "plain");
    }
}

#[cfg(test)]
mod client_tests {
    use super::*;

    fn rt() -> tokio::runtime::Runtime {
        tokio::runtime::Builder::new_current_thread().build().unwrap()
    }

    #[test]
    fn each_runtime_has_a_client_of_its_own_and_reuses_it() {
        let (a, b) = (rt(), rt());
        let mut all = Kept::new();
        let mut get = |r: &tokio::runtime::Runtime, tag: &str| {
            kept_or_new(&mut all, Some(r.handle().id()), || Err(tag.to_string())).unwrap_err()
        };
        assert_eq!(get(&a, "a"), "a");
        assert_eq!(get(&b, "b"), "b", "another runtime gets its own client");
        assert_eq!(get(&a, "new"), "a", "the same runtime keeps its client");
    }

    #[test]
    fn the_list_of_clients_stays_short_and_drops_the_oldest() {
        let mut all = Kept::new();
        let first = rt();
        kept_or_new(&mut all, Some(first.handle().id()), || Err("first".into())).unwrap_err();
        let rts: Vec<_> = (0..RUNTIMES_KEPT).map(|_| rt()).collect();
        for r in &rts {
            kept_or_new(&mut all, Some(r.handle().id()), || Err("x".into())).unwrap_err();
        }
        assert_eq!(all.len(), RUNTIMES_KEPT);
        assert!(!all.iter().any(|(k, _)| *k == Some(first.handle().id())));
    }

    #[test]
    fn outside_a_runtime_there_is_still_a_client() {
        assert!(client().is_ok());
    }
}
