//! Live channels: follows a stream (SSE, chunked) for a bounded time and reports what came.

use super::*;

/// How many bytes of a stream are read in one follow.
pub(super) const FOLLOW_CAP: usize = 8 << 20;
/// How many difference lines a follow prints.
pub(super) const MAX_FOLLOW_LINES: usize = 30;
/// Exit code of a follow that could not read the stream (exit 1 is only drift).
pub(super) const EXIT_STREAM: i32 = 3;

pub(crate) fn broken(e: String) -> Fail {
    (EXIT_STREAM, e)
}

/// A client for a long answer: no total timeout, the follow keeps its own clock.
pub(super) fn stream_client() -> Result<reqwest::Client, Fail> {
    nexo_providers::build_client(|| {
        reqwest::Client::builder()
            .connect_timeout(TIMEOUT)
            .redirect(reqwest::redirect::Policy::none())
            .user_agent(concat!("nexo/", env!("CARGO_PKG_VERSION")))
    })
    .map_err(broken)
}

/// `nexo api watch MAP CHANNEL --for 60s`: follows one channel of the map for a while and says which message types
/// came, how often, and what differs from the map. An event stream is followed with a plain streaming GET; a
/// WebSocket by `api_ws`, with the same auth, report and exit code.
pub(super) async fn follow_channel(
    api: &Api,
    c: &nexo_api::channel::Channel,
    t: &Target,
    window: &str,
    sel: Option<&crate::api_watch::Sel>,
) -> Result<i32, Fail> {
    use nexo_api::channel::{self, Kind};
    let span = call::duration(window).map_err(usage)?;
    if span.is_zero() || span > Duration::from_secs(3600) {
        return Err(usage(format!("--for {window} must be between 1s and 1h")));
    }
    let ep = Endpoint {
        id: c.id.clone(),
        method: "GET".to_string(),
        origin: c.origin.clone(),
        path: c.path.clone(),
        gql: None,
        calls: 0,
        path_params: Vec::new(),
        query: Vec::new(),
        headers: Vec::new(),
        body: None,
        responses: Default::default(),
        paging: None,
        auth: c.auth.clone(),
        example: String::new(),
    };
    if c.path.contains('{') {
        return Err(usage(format!(
            "{} has a path with parameters ({}); this follow cannot fill them in",
            c.id, c.path
        )));
    }
    let explicit = call::auth_map(api, &t.auth).map_err(usage)?;
    let (vals, missing) = call::auth_values(api, &ep, &explicit, &BTreeMap::new(), &lookup);
    if !missing.is_empty() {
        return Err(usage(format!(
            "set {} (or name another variable with --auth NAME=ENVVAR); `nexo api describe` lists them",
            missing.join(", ")
        )));
    }
    let mut req = call::build(api, &ep, &call::Inputs::default(), &vals).map_err(usage)?;
    let known: std::collections::HashSet<exchange::Fp> = vals.iter().map(|(_, v)| exchange::fingerprint(v)).collect();
    if c.kind == Kind::Ws {
        return crate::api_ws::follow(api, c, &req, &vals, &known, span, sel).await;
    }
    req.headers.push(("accept".to_string(), call::Val::plain("text/event-stream")));
    let client = stream_client()?;
    if sel.is_none() {
        println!("following {} (SSE {}{}) for {}s", c.id, c.origin, c.path, span.as_secs());
    }
    let started = std::time::Instant::now();
    let mut resp = match tokio::time::timeout(span, open(&client, &req)).await {
        Ok(r) => r.map_err(broken)?,
        Err(_) => return Err(broken("the server did not answer within the --for window".to_string())),
    };
    let status = resp.status().as_u16();
    if !(200..300).contains(&status) {
        return Err(broken(format!("the stream answered {status}")));
    }
    let ctype = resp.headers().get(reqwest::header::CONTENT_TYPE).and_then(|v| v.to_str().ok()).unwrap_or("");
    if !ctype.to_ascii_lowercase().starts_with("text/event-stream") {
        let shown: String = ctype.chars().take(60).collect();
        return Err(broken(format!("the answer is {shown:?}, not an event stream (text/event-stream)")));
    }
    let mut parser = channel::SseParser::new();
    let mut msgs: Vec<channel::Msg> = Vec::new();
    let mut read = 0usize;
    let mut ended = false;
    loop {
        let left = span.saturating_sub(started.elapsed());
        if left.is_zero() || read >= FOLLOW_CAP || msgs.len() >= channel::MAX_FRAMES {
            break;
        }
        match tokio::time::timeout(left, resp.chunk()).await {
            Err(_) => break,
            Ok(Err(e)) => return Err(broken(net_error(e))),
            Ok(Ok(None)) => {
                ended = true;
                break;
            }
            Ok(Ok(Some(chunk))) => {
                read += chunk.len();
                msgs.extend(parser.feed(&String::from_utf8_lossy(&chunk)));
            }
        }
    }
    msgs.extend(parser.finish());
    msgs.truncate(channel::MAX_FRAMES);
    for m in &mut msgs {
        m.text = channel::redact_text(&m.text, &known);
    }
    let secs = started.elapsed().as_secs_f64();
    let live = channel::observe(Kind::Sse, &c.origin, &c.path, &msgs, Some(secs));
    if let Some(sel) = sel {
        let (text, code) = crate::api_watch::channel_report(sel, &msgs).await;
        print!("{text}");
        let _ = std::io::stdout().flush();
        return Ok(code);
    }
    print!("{}", follow_report(c, &live, secs, ended));
    let _ = std::io::stdout().flush();
    let drift = nexo_api::drift::channel(c, &live).iter().any(|f| f.drift);
    Ok(if drift { 1 } else { 0 })
}

/// What a follow prints: the messages seen, one line per type, then what differs from the recorded channel.
pub(crate) fn follow_report(
    rec: &nexo_api::channel::Channel,
    live: &nexo_api::channel::Channel,
    secs: f64,
    ended: bool,
) -> String {
    use nexo_api::channel::rate_text;
    let mut out = format!(
        "{} messages in {:.0}s{}\n",
        live.messages,
        secs,
        if ended { " (the server closed the stream)" } else { "" }
    );
    for t in live.types.iter().take(20) {
        let rate = live.per_min(t.total()).map(|r| format!(" [{}]", rate_text(r))).unwrap_or_default();
        out.push_str(&format!("  {} x{}{}\n", t.name, t.total(), rate));
    }
    if live.types.len() > 20 {
        out.push_str(&format!("  ... {} more types\n", live.types.len() - 20));
    }
    if let Some(b) = &live.beat {
        out.push_str(&format!("  heartbeat: {} x{}\n", b.name, b.got + b.sent));
    }
    let found = nexo_api::drift::channel(rec, live);
    if found.is_empty() {
        out.push_str("same message types and shapes as the map\n");
    }
    for f in found.iter().take(MAX_FOLLOW_LINES) {
        out.push_str(&format!("{} {}\n", if f.drift { "drift:" } else { "new:  " }, f.text));
    }
    if found.len() > MAX_FOLLOW_LINES {
        out.push_str(&format!("... {} more differences\n", found.len() - MAX_FOLLOW_LINES));
    }
    out
}
