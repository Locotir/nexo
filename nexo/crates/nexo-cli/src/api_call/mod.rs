//! `nexo api call|describe|watch`: runs an endpoint of a saved map (`nexo api analyze HAR --save FILE`).
//!
//! How a secret moves here: it is read from an environment variable the person named (`--auth NAME=ENVVAR`) or the
//! default one `describe` prints, or it is a token a login call returned (`--login`). It goes straight into a
//! `nexo_api::call::Val`, which prints as `<secret>`; the one place that reads it back is [`send`], which puts it in the
//! request. It is never written to disk and never printed. `--dry-run` sends nothing. A `watch --state` file holds the
//! last answer after `exchange::scrub_json`, so a token in an answer is saved as `<secret>`.

mod follow;
#[cfg(test)]
mod tests;
mod watch;

use follow::*;
pub(crate) use follow::{broken, follow_report};
pub(crate) use watch::write_private;
pub use watch::{watch, watch_out};

use crate::api_browser;
use crate::api_cmd::Target;
use crate::headless::EXIT_USAGE;
use nexo_api::spec::{Api, Endpoint};
use nexo_api::{call, diff, exchange, store, summary};
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::io::Write;
use std::path::Path;
use std::time::Duration;

/// How many bytes of an answer are read; the rest is counted.
const READ_CAP: usize = 8 << 20;
/// How long one call may take.
const TIMEOUT: Duration = Duration::from_secs(30);
/// How many changes a `watch` tick prints.
const MAX_CHANGES: usize = 100;

/// An exit code and what to say.
type Fail = (i32, String);

fn usage(e: String) -> Fail {
    (EXIT_USAGE, e)
}

fn failed(e: String) -> Fail {
    (1, e)
}

fn lookup(name: &str) -> Option<String> {
    std::env::var(name).ok().filter(|v| !v.is_empty())
}

fn load_map(path: &Path) -> Result<Api, Fail> {
    let text = std::fs::read_to_string(path).map_err(|e| usage(format!("cannot read {}: {e}", path.display())))?;
    store::from_text(&text).map_err(|e| usage(format!("{}: {e}", path.display())))
}

/// A JSON value from the command line: the text itself, or `@file`.
fn json_arg(arg: &str) -> Result<Value, String> {
    let text = match arg.strip_prefix('@') {
        Some(file) => std::fs::read_to_string(file).map_err(|e| format!("cannot read {file}: {e}"))?,
        None => arg.to_string(),
    };
    serde_json::from_str(&text).map_err(|e| format!("not valid JSON ({e})"))
}

fn inputs(params: &[String], body: Option<&str>, what: &str) -> Result<call::Inputs, Fail> {
    let mut list = Vec::new();
    for p in params {
        list.push(call::parse_param(p, &lookup).map_err(usage)?);
    }
    let body = match body {
        Some(b) => Some(json_arg(b).map_err(|e| usage(format!("{what}: {e}")))?),
        None => None,
    };
    Ok(call::Inputs { params: list, body })
}

/// What a call returns.
struct Answer {
    status: u16,
    content_type: String,
    location: Option<String>,
    text: String,
    /// Bytes past the read cap.
    cut: usize,
}

/// A transport error without the URL, which may hold a secret query value.
fn net_error(e: reqwest::Error) -> String {
    if e.is_timeout() {
        "the call timed out".to_string()
    } else if e.is_connect() {
        "could not connect".to_string()
    } else {
        e.without_url().to_string()
    }
}

/// Opens a request. This is the only place a secret value is read back out of a `Val`.
async fn open(client: &reqwest::Client, req: &call::Request) -> Result<reqwest::Response, String> {
    let mut url = url::Url::parse(&req.url).map_err(|e| format!("bad url: {e}"))?;
    if !req.query.is_empty() {
        let mut q = url.query_pairs_mut();
        for (k, v) in &req.query {
            q.append_pair(k, v.reveal());
        }
    }
    let method =
        reqwest::Method::from_bytes(req.method.as_bytes()).map_err(|_| format!("bad method {}", req.method))?;
    let mut b = client.request(method, url);
    for (k, v) in &req.headers {
        b = b.header(k.as_str(), v.reveal());
    }
    if let Some(body) = &req.body {
        b = b.body(body.wire());
    }
    b.send().await.map_err(net_error)
}

/// Sends a request and reads the whole answer.
async fn send(client: &reqwest::Client, req: &call::Request) -> Result<Answer, String> {
    let mut resp = open(client, req).await?;
    let status = resp.status().as_u16();
    let header =
        |name: reqwest::header::HeaderName| resp.headers().get(name).and_then(|v| v.to_str().ok()).map(str::to_string);
    let content_type = header(reqwest::header::CONTENT_TYPE).unwrap_or_default();
    let location = header(reqwest::header::LOCATION);
    let mut buf: Vec<u8> = Vec::new();
    let mut cut = 0usize;
    while let Some(chunk) = resp.chunk().await.map_err(net_error)? {
        let room = READ_CAP.saturating_sub(buf.len());
        buf.extend_from_slice(&chunk[..chunk.len().min(room)]);
        cut += chunk.len().saturating_sub(room);
    }
    Ok(Answer { status, content_type, location, text: String::from_utf8_lossy(&buf).into_owned(), cut })
}

fn client() -> Result<reqwest::Client, Fail> {
    nexo_providers::build_client(|| {
        reqwest::Client::builder()
            .timeout(TIMEOUT)
            .redirect(reqwest::redirect::Policy::none())
            .user_agent(concat!("nexo/", env!("CARGO_PKG_VERSION")))
    })
    .map_err(failed)
}

/// What one run needs: the map, the endpoint, what the person gave, and how auth is found.
struct Prepared {
    api: Api,
    ep: usize,
    inputs: call::Inputs,
    explicit: Vec<(usize, String)>,
    login_inputs: call::Inputs,
}

fn prepare(t: &Target) -> Result<Prepared, Fail> {
    let api = load_map(&t.map)?;
    let ep = {
        let e = call::find(&api, &t.endpoint).map_err(usage)?;
        api.endpoints.iter().position(|x| x.id == e.id).unwrap_or(0)
    };
    let explicit = call::auth_map(&api, &t.auth).map_err(usage)?;
    let inputs = inputs(&t.params, t.body.as_deref(), "--body")?;
    let login_inputs = inputs_for_login(t)?;
    Ok(Prepared { api, ep, inputs, explicit, login_inputs })
}

fn inputs_for_login(t: &Target) -> Result<call::Inputs, Fail> {
    inputs(&t.login_params, t.login_body.as_deref(), "--login-body")
}

/// The calls of one run: finds each scheme's value, running the login first when `--login` is given.
struct Session<'a> {
    api: &'a Api,
    client: reqwest::Client,
    explicit: Vec<(usize, String)>,
    login_inputs: call::Inputs,
    use_login: bool,
    /// The answers of the login calls, by endpoint id. In memory only.
    logins: BTreeMap<String, Value>,
    /// The tokens read from them, by scheme index. In memory only.
    logged: BTreeMap<usize, String>,
}

impl<'a> Session<'a> {
    async fn run_login(&self, lep: &Endpoint) -> Result<Value, Fail> {
        let (vals, missing) = call::auth_values(self.api, lep, &self.explicit, &BTreeMap::new(), &lookup);
        if !missing.is_empty() {
            return Err(usage(format!("the login {} needs {} set", lep.id, missing.join(", "))));
        }
        let req = call::build(self.api, lep, &self.login_inputs, &vals)
            .map_err(|e| usage(format!("login {}: {e}", lep.id)))?;
        let ans = send(&self.client, &req).await.map_err(failed)?;
        if !(200..300).contains(&ans.status) {
            return Err(failed(format!("the login {} answered {}", lep.id, ans.status)));
        }
        serde_json::from_str(&ans.text).map_err(|_| failed(format!("the login {} did not answer with JSON", lep.id)))
    }

    /// The value of each auth scheme of an endpoint, and the variables that are needed and not set.
    async fn values(&mut self, ep: &Endpoint) -> Result<(Vec<(usize, String)>, Vec<String>), Fail> {
        let api = self.api;
        if self.use_login {
            for need in call::needs(api, ep) {
                if self.logged.contains_key(&need.index) || self.explicit.iter().any(|(i, _)| *i == need.index) {
                    continue;
                }
                let Some(l) = &need.login else { continue };
                let lep = call::login_endpoint(api, l)
                    .ok_or_else(|| usage(format!("the map has no endpoint for the login {} {}", l.method, l.path)))?;
                if !self.logins.contains_key(&lep.id) {
                    let answer = self.run_login(lep).await?;
                    self.logins.insert(lep.id.clone(), answer);
                }
                let token = call::json_get(&self.logins[&lep.id], &l.json_path)
                    .and_then(Value::as_str)
                    .map(str::to_string)
                    .ok_or_else(|| failed(format!("the login {} has no text at {}", lep.id, l.json_path)))?;
                self.logged.insert(need.index, token);
            }
        }
        Ok(call::auth_values(api, ep, &self.explicit, &self.logged, &lookup))
    }

    /// One call; after a 401 or 403 with `--login`, it logs in again and tries once more.
    async fn once(&mut self, ep: &Endpoint, inp: &call::Inputs) -> Result<Answer, Fail> {
        for attempt in 0..2 {
            let (vals, missing) = self.values(ep).await?;
            if !missing.is_empty() {
                return Err(usage(format!(
                    "set {} (or name another variable with --auth NAME=ENVVAR, or use --login); `nexo api describe` lists them",
                    missing.join(", ")
                )));
            }
            let req = call::build(self.api, ep, inp, &vals).map_err(usage)?;
            let ans = send(&self.client, &req).await.map_err(failed)?;
            if self.use_login && attempt == 0 && matches!(ans.status, 401 | 403) {
                self.logged.clear();
                self.logins.clear();
                continue;
            }
            return Ok(ans);
        }
        Err(failed("the call was refused after a new login".to_string()))
    }
}

fn session<'a>(p: &'a Prepared, t: &Target) -> Result<Session<'a>, Fail> {
    Ok(Session {
        api: &p.api,
        client: client()?,
        explicit: p.explicit.clone(),
        login_inputs: p.login_inputs.clone(),
        use_login: t.login,
        logins: BTreeMap::new(),
        logged: BTreeMap::new(),
    })
}

/// A text answer with every token-looking word (see `exchange::opaque`) replaced by `<secret>`.
fn scrub_text(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut word = String::new();
    let flush = |word: &mut String, out: &mut String| {
        if exchange::opaque(word) {
            out.push_str(exchange::SECRET);
        } else {
            out.push_str(word);
        }
        word.clear();
    };
    for c in text.chars() {
        if c.is_ascii_alphanumeric() || matches!(c, '_' | '-' | '.' | '+' | '/' | '=') {
            word.push(c);
        } else {
            flush(&mut word, &mut out);
            out.push(c);
        }
    }
    flush(&mut word, &mut out);
    out
}

/// A `Location` URL made safe: `clean_url`, and also the value of an OAuth `code` param, which `clean_url` keeps.
fn scrub_location(l: &str) -> String {
    let clean = exchange::clean_url(l);
    let Some((head, query)) = clean.split_once('?') else { return clean };
    let pairs: Vec<String> = query
        .split('&')
        .map(|p| match p.split_once('=') {
            Some((k, v)) if !v.is_empty() && k.eq_ignore_ascii_case("code") => format!("{k}={}", exchange::SECRET),
            _ => p.to_string(),
        })
        .collect();
    format!("{head}?{}", pairs.join("&"))
}

/// What `call` prints. Unless `reveal`, secrets are scrubbed as `watch` does: JSON through `scrub_json`, text through
/// `scrub_text`, the `Location` URL through `clean_url` (secret params and the fragment go).
fn render_answer(a: &Answer, as_json: bool, reveal: bool) -> String {
    let parsed: Option<Value> = serde_json::from_str(&a.text).ok().map(|mut v: Value| {
        if !reveal {
            exchange::scrub_json(&mut v);
        }
        v
    });
    let location = a.location.as_ref().map(|l| if reveal { l.clone() } else { scrub_location(l) });
    let text = |t: &str| {
        let t = if reveal { t.to_string() } else { scrub_text(t) };
        call::show_text(&t)
    };
    let mut out = String::new();
    if as_json {
        let body = match &parsed {
            Some(v) => v.clone(),
            None => Value::String(text(&a.text)),
        };
        let v = json!({ "status": a.status, "content_type": a.content_type, "location": location, "body": body, "bytes_not_read": a.cut });
        out.push_str(&serde_json::to_string_pretty(&v).unwrap_or_default());
        out.push('\n');
        return out;
    }
    out.push_str(&format!("HTTP {} {}\n", a.status, a.content_type));
    if let Some(l) = &location {
        out.push_str(&format!("location: {l}\n"));
    }
    match parsed {
        Some(v) => out.push_str(&format!("{}\n", serde_json::to_string_pretty(&v).unwrap_or_default())),
        None => {
            let t = text(&a.text);
            out.push_str(&t);
            if !t.ends_with('\n') {
                out.push('\n');
            }
        }
    }
    out
}

/// What a run says: the text for stdout, the notes for stderr (each printed as `nexo api: NOTE`), and the exit code.
/// The CLI prints them; the agent's `api` tool joins them.
pub struct Out {
    pub text: String,
    pub notes: Vec<String>,
    pub code: i32,
}

fn answer_out(a: &Answer, as_json: bool, reveal: bool) -> Out {
    let mut notes = Vec::new();
    if reveal {
        notes.push("--reveal: secrets in the answer are shown".to_string());
    }
    if a.cut > 0 {
        notes.push(format!("{} bytes of the answer were not read (cap {} MiB)", a.cut, READ_CAP >> 20));
    }
    Out { text: render_answer(a, as_json, reveal), notes, code: if a.status >= 400 { 1 } else { 0 } }
}

/// Prints what a run says and gives its exit code (an error prints as a note).
fn exit_of(r: Result<Out, Fail>) -> i32 {
    match r {
        Ok(o) => {
            print!("{}", o.text);
            for n in &o.notes {
                eprintln!("nexo api: {n}");
            }
            o.code
        }
        Err((code, msg)) => {
            eprintln!("nexo api: {msg}");
            code
        }
    }
}

/// `nexo api call`.
pub async fn call(t: &Target, dry_run: bool, as_json: bool, reveal: bool) -> i32 {
    exit_of(call_out(t, dry_run, as_json, reveal).await)
}

/// The method and the origin (`https://host`, no path, no query, no secret) of the endpoint a call names: what the
/// agent's `api` tool decides its permission by. Reads the map only.
pub fn target_info(map: &Path, endpoint: &str) -> Result<(String, String), Fail> {
    let api = load_map(map)?;
    let ep = call::find(&api, endpoint).map_err(usage)?;
    Ok((ep.method.clone(), ep.origin.clone()))
}

/// `nexo api call`, as text. An error carries its exit code.
pub async fn call_out(t: &Target, dry_run: bool, as_json: bool, reveal: bool) -> Result<Out, Fail> {
    let p = prepare(t)?;
    let ep = &p.api.endpoints[p.ep];
    if let Some(id) = &t.via_browser {
        return via_browser(&p, t, id, dry_run, as_json, reveal).await;
    }
    if dry_run {
        let (mut vals, missing) = call::auth_values(&p.api, ep, &p.explicit, &BTreeMap::new(), &lookup);
        for n in call::needs(&p.api, ep) {
            if !vals.iter().any(|(i, _)| *i == n.index) {
                vals.push((n.index, String::new()));
            }
        }
        let req = call::build(&p.api, ep, &p.inputs, &vals).map_err(usage)?;
        let mut notes = Vec::new();
        if !missing.is_empty() && !t.login {
            notes.push(format!("not set: {} (a real call needs them)", missing.join(", ")));
        }
        if t.login {
            notes.push("with --login the token would come from the login call first".to_string());
        }
        return Ok(Out { text: req.render(), notes, code: 0 });
    }
    let mut s = session(&p, t)?;
    let ans = s.once(ep, &p.inputs).await?;
    if !t.select.is_empty() {
        let mut out = answer_out(&ans, as_json, reveal);
        out.text = crate::api_watch::select_text(&ans.text, &t.select, as_json, reveal).map_err(usage)?;
        if ans.status >= 400 {
            out.notes.push(format!("the answer was HTTP {}", ans.status));
        }
        return Ok(out);
    }
    let mut out = answer_out(&ans, as_json, reveal);
    crate::api_next::add(&mut out, &p.api, &ep.id, &t.map, &ans.text, ans.location.as_deref(), as_json);
    Ok(out)
}

/// `--via-browser`: the page of the person's own browser sends the call; see `api_browser`.
async fn via_browser(
    p: &Prepared,
    t: &Target,
    id: &str,
    dry_run: bool,
    as_json: bool,
    reveal: bool,
) -> Result<Out, Fail> {
    if reveal {
        return Err(usage(api_browser::refuse_flags(t, true).unwrap_err()));
    }
    let ep = &p.api.endpoints[p.ep];
    let plan = api_browser::plan(&p.api, ep, &p.inputs, t).map_err(usage)?;
    if dry_run {
        let notes = vec!["--via-browser: the page of your browser would send it, with its own session".to_string()];
        return Ok(Out { text: plan.shown.clone(), notes, code: 0 });
    }
    let page = api_browser::run(&plan, id, READ_CAP, TIMEOUT.as_millis() as u64).await?;
    let ans =
        Answer { status: page.status, content_type: page.content_type, location: None, text: page.text, cut: page.cut };
    Ok(answer_out(&ans, as_json, false))
}

/// `nexo api describe`.
pub fn describe(map: &Path, endpoint: Option<&str>, budget: usize, flows: bool) -> i32 {
    exit_of(describe_out(map, endpoint, budget, flows))
}

/// `nexo api describe`, as text. Without an endpoint the summary of the map takes about `budget` characters.
pub fn describe_out(map: &Path, endpoint: Option<&str>, budget: usize, flows: bool) -> Result<Out, Fail> {
    let api = load_map(map)?;
    if flows {
        return Ok(Out { text: nexo_api::links::flows(&api), notes: Vec::new(), code: 0 });
    }
    let mut text = String::new();
    match endpoint {
        Some(key) => {
            let ep = call::find(&api, key).map_err(usage)?;
            text.push_str(&call::describe(&api, ep));
        }
        None => {
            text.push_str(&summary::render(&api, budget));
            if !api.auth.is_empty() {
                text.push_str("variables `call` reads (--auth NAME=ENVVAR names another):\n");
                for l in call::labels(&api) {
                    text.push_str(&format!("  {l}: ${}\n", call::env_name(&l)));
                }
            }
        }
    }
    Ok(Out { text, notes: Vec::new(), code: 0 })
}
