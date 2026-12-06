//! Calling a saved map without a browser: finds the endpoint, fills its path, query and body from `name=value` pairs,
//! and puts each auth scheme the endpoint uses in the place the traffic had it. Nothing here touches the network or
//! the disk. A secret value (read from an environment variable by the caller, or taken from a login response) lives
//! in a [`Val`], which prints as `<secret>` in every `Debug` and in [`Request::render`]; only [`Val::reveal`] gives
//! it back, and only the code that sends the request calls that.

use crate::auth::{self, Login, Scheme};
use crate::exchange::{secret_name, secret_param, SECRET};
use crate::shape::Shape;
use crate::spec::{Api, Endpoint};
use serde_json::{Map, Value};
use std::collections::{BTreeMap, HashSet};
use std::fmt;
use std::time::Duration;

mod params;
mod request;
pub use params::*;
pub use request::*;

/// The shortest wait between two calls of `nexo api watch`.
pub const MIN_EVERY: Duration = Duration::from_secs(10);

/// How many bytes of a text answer are shown.
pub const SHOW_BYTES: usize = 4096;

// ---------------------------------------------------------------- finding an endpoint

/// Whether a concrete path fits a templated one: `/items/{item_id}` takes `/items/42`. A segment shown as `<opaque>`
/// (how an analysis writes an id it hid) fits any template segment.
pub fn path_matches(template: &str, concrete: &str) -> bool {
    let t: Vec<&str> = template.split('/').collect();
    let c: Vec<&str> = concrete.split('/').collect();
    t.len() == c.len()
        && t.iter().zip(&c).all(|(t, c)| t == c || (t.starts_with('{') && t.ends_with('}')) || *c == "<opaque>")
}

/// The endpoint a person means: its id (`get_api_items`), or `METHOD /path` (the templated path, or a real one).
pub fn find<'a>(api: &'a Api, key: &str) -> Result<&'a Endpoint, String> {
    let key = key.trim();
    if let Some(e) = api.endpoints.iter().find(|e| e.id == key) {
        return Ok(e);
    }
    if let Some((method, path)) = key.split_once(char::is_whitespace) {
        let method = method.to_ascii_uppercase();
        let path = path.trim();
        let exact: Vec<&Endpoint> = api.endpoints.iter().filter(|e| e.method == method && e.path == path).collect();
        let loose: Vec<&Endpoint> =
            api.endpoints.iter().filter(|e| e.method == method && path_matches(&e.path, path)).collect();
        for hits in [exact, loose] {
            match hits.len() {
                0 => {}
                1 => return Ok(hits[0]),
                _ => {
                    let ids: Vec<&str> = hits.iter().map(|e| e.id.as_str()).collect();
                    return Err(format!("{key:?} is more than one endpoint, name one by id: {}", ids.join(", ")));
                }
            }
        }
    }
    let ids: Vec<&str> = api.endpoints.iter().take(8).map(|e| e.id.as_str()).collect();
    let more = if api.endpoints.len() > 8 { format!(", and {} more", api.endpoints.len() - 8) } else { String::new() };
    Err(format!("no endpoint {key:?} in this map; ids: {}{more} (`nexo api describe MAP` lists all)", ids.join(", ")))
}

// ---------------------------------------------------------------- secrets and where they are read

/// A value that may be a secret: `reveal` gives it, everything that prints shows `shown`.
#[derive(Clone)]
pub struct Val {
    text: String,
    shown: String,
}

impl Val {
    pub fn plain(text: &str) -> Val {
        Val { text: text.to_string(), shown: text.to_string() }
    }

    /// A secret; `prefix` stays visible (`Bearer`): it shows as `Bearer <secret>`.
    pub fn secret(text: String, prefix: &str) -> Val {
        let shown = if prefix.is_empty() { SECRET.to_string() } else { format!("{prefix} {SECRET}") };
        Val { text, shown }
    }

    /// The real value. Only the code that sends the request may call this.
    pub fn reveal(&self) -> &str {
        &self.text
    }

    pub fn shown(&self) -> &str {
        &self.shown
    }
}

impl fmt::Debug for Val {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.shown)
    }
}

fn base_label(s: &Scheme) -> String {
    match s {
        Scheme::Bearer { header } if header == "authorization" => "bearer".to_string(),
        Scheme::Bearer { header } => format!("bearer:{header}"),
        Scheme::Basic { header } if header == "authorization" => "basic".to_string(),
        Scheme::Basic { header } => format!("basic:{header}"),
        Scheme::ApiKeyHeader { name } => format!("header:{name}"),
        Scheme::ApiKeyQuery { name } => format!("query:{name}"),
        Scheme::Cookie { .. } => "cookie".to_string(),
        Scheme::Csrf { header, .. } => format!("csrf:{header}"),
    }
}

/// The name of each scheme of the map (`bearer`, `header:x-api-key`, `cookie`), as `describe` shows it and
/// `--auth NAME=ENVVAR` takes it. Two schemes with the same name get `#N` (their place in the map, from 1).
pub fn labels(api: &Api) -> Vec<String> {
    let base: Vec<String> = api.auth.iter().map(|a| base_label(&a.scheme)).collect();
    base.iter()
        .enumerate()
        .map(|(i, l)| if base.iter().filter(|b| *b == l).count() > 1 { format!("{l}#{}", i + 1) } else { l.clone() })
        .collect()
}

/// The environment variable `call` reads for a scheme when `--auth` does not name one: `NEXO_API_BEARER`,
/// `NEXO_API_HEADER_X_API_KEY`.
pub fn env_name(label: &str) -> String {
    let mut out = String::from("NEXO_API_");
    for c in label.chars() {
        if c.is_ascii_alphanumeric() {
            out.push(c.to_ascii_uppercase());
        } else if !out.ends_with('_') {
            out.push('_');
        }
    }
    out.trim_end_matches('_').to_string()
}

/// Reads `--auth NAME=ENVVAR` pairs into (scheme index, variable name). NAME is a label, or what follows the `:` of
/// one (`x-api-key` for `header:x-api-key`) when that is not ambiguous.
pub fn auth_map(api: &Api, pairs: &[String]) -> Result<Vec<(usize, String)>, String> {
    let names = labels(api);
    let mut out = Vec::new();
    for p in pairs {
        let (name, var) = p.split_once('=').ok_or_else(|| format!("--auth {p:?}: write NAME=ENVVAR"))?;
        let (name, var) = (name.trim(), var.trim());
        if var.is_empty() {
            return Err(format!("--auth {p:?}: the variable name is empty"));
        }
        let by_label: Vec<usize> = (0..names.len()).filter(|i| names[*i].eq_ignore_ascii_case(name)).collect();
        let hits = if by_label.is_empty() {
            (0..names.len())
                .filter(|i| names[*i].split_once(':').is_some_and(|(_, rest)| rest.eq_ignore_ascii_case(name)))
                .collect()
        } else {
            by_label
        };
        match hits.as_slice() {
            [i] => out.push((*i, var.to_string())),
            [] => return Err(format!("--auth {name}: no such scheme; this map has: {}", names.join(", "))),
            _ => return Err(format!("--auth {name} is ambiguous; use one of: {}", names.join(", "))),
        }
    }
    Ok(out)
}

/// One auth scheme an endpoint uses.
#[derive(Debug, Clone)]
pub struct Need {
    /// Index into [`Api::auth`].
    pub index: usize,
    pub label: String,
    /// The variable read when `--auth` names none.
    pub env: String,
    /// The call that hands the secret out, when the traffic showed one.
    pub login: Option<Login>,
}

/// The schemes an endpoint uses.
pub fn needs(api: &Api, ep: &Endpoint) -> Vec<Need> {
    let names = labels(api);
    ep.auth
        .iter()
        .filter_map(|&i| {
            let a = api.auth.get(i)?;
            Some(Need {
                index: i,
                label: names[i].clone(),
                env: env_name(&names[i]),
                login: a.source.as_deref().and_then(auth::login_of),
            })
        })
        .collect()
}

/// The login endpoint of a [`Login`], if the map has it.
pub fn login_endpoint<'a>(api: &'a Api, l: &Login) -> Option<&'a Endpoint> {
    let all: Vec<&Endpoint> = api.endpoints.iter().filter(|e| e.gql.is_none() && e.method == l.method).collect();
    all.iter()
        .copied()
        .find(|e| e.path == l.path)
        .or_else(|| all.iter().copied().find(|e| path_matches(&e.path, &l.path)))
}

/// Where each scheme of an endpoint gets its value, in this order: the variable `--auth` names, a token the login
/// call returned (`logged`, by scheme index), the default variable. Returns the values found and the names of the
/// variables that were asked for and are not set. `lookup` reads an environment variable.
pub fn auth_values(
    api: &Api,
    ep: &Endpoint,
    explicit: &[(usize, String)],
    logged: &BTreeMap<usize, String>,
    lookup: &dyn Fn(&str) -> Option<String>,
) -> (Vec<(usize, String)>, Vec<String>) {
    let mut found = Vec::new();
    let mut missing: Vec<String> = Vec::new();
    for n in needs(api, ep) {
        let named = explicit.iter().rev().find(|(i, _)| *i == n.index).map(|(_, v)| v.as_str());
        let value = match named {
            Some(var) => lookup(var).filter(|v| !v.is_empty()).ok_or_else(|| var.to_string()),
            None => match logged.get(&n.index) {
                Some(v) => Ok(v.clone()),
                None => lookup(&n.env).filter(|v| !v.is_empty()).ok_or_else(|| n.env.clone()),
            },
        };
        match value {
            Ok(v) => found.push((n.index, v)),
            Err(var) => {
                if !missing.contains(&var) {
                    missing.push(var);
                }
            }
        }
    }
    (found, missing)
}

// ---------------------------------------------------------------- answers

/// The value at a JSON path of the form `$.a.b[0]` (what a login source records); `None` when it is not there.
pub fn json_get<'a>(v: &'a Value, path: &str) -> Option<&'a Value> {
    let mut rest = path.strip_prefix('$')?;
    let mut cur = v;
    while !rest.is_empty() {
        if let Some(r) = rest.strip_prefix('.') {
            let end = r.find(['.', '[']).unwrap_or(r.len());
            cur = cur.get(&r[..end])?;
            rest = &r[end..];
        } else {
            let r = rest.strip_prefix('[')?;
            let end = r.find(']')?;
            cur = cur.get(r[..end].parse::<usize>().ok()?)?;
            rest = &r[end + 1..];
        }
    }
    Some(cur)
}

/// A text answer for a person: at most [`SHOW_BYTES`] of it, cut at a character, and a count of what was left out.
pub fn show_text(text: &str) -> String {
    if text.len() <= SHOW_BYTES {
        return text.to_string();
    }
    let mut end = SHOW_BYTES;
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    format!("{}\n… {} more bytes cut\n", &text[..end], text.len() - end)
}

/// `30s`, `5m`, `2h`, `1d`, or a bare number of seconds.
pub fn duration(s: &str) -> Result<Duration, String> {
    let t = s.trim();
    let (num, unit) = match t.find(|c: char| !c.is_ascii_digit()) {
        Some(i) => t.split_at(i),
        None => (t, "s"),
    };
    let n: u64 = num.parse().map_err(|_| format!("{s:?} is not a duration (try 30s, 5m, 2h, 1d)"))?;
    let mult = match unit.trim() {
        "s" | "sec" => 1,
        "m" | "min" => 60,
        "h" => 3600,
        "d" => 86400,
        _ => return Err(format!("{s:?} is not a duration (try 30s, 5m, 2h, 1d)")),
    };
    Ok(Duration::from_secs(n.saturating_mul(mult)))
}

// ---------------------------------------------------------------- describe

/// What one endpoint takes and gives, for a person or an agent: parameters, body, auth and the variables read.
pub fn describe(api: &Api, ep: &Endpoint) -> String {
    let mut out = format!("[{}] {} {}{}  ({} calls seen)\n", ep.id, ep.method, ep.origin, ep.path, ep.calls);
    if let Some(g) = &ep.gql {
        out.push_str(&format!(
            "graphql: {g}; the map keeps no query text, so send it with --body '{{\"query\": \"...\"}}'; -p fills variables\n"
        ));
    }
    let one = |p: &crate::spec::Param, required: bool| {
        let star = if required { "*" } else { "" };
        match example_of(&p.shape) {
            Some(e) => format!("{}{star} (e.g. {e})", p.name),
            None => format!("{}{star}", p.name),
        }
    };
    if !ep.path_params.is_empty() {
        let l: Vec<String> = ep.path_params.iter().map(|p| one(p, true)).collect();
        out.push_str(&format!("path params: {}\n", l.join(", ")));
    }
    let skip = auth_query_names(api, ep);
    let q: Vec<String> = ep
        .query
        .iter()
        .filter(|p| !skip.contains(&p.name.as_str()))
        .map(|p| one(p, p.seen >= ep.calls && ep.calls > 0 && !secret_param(&p.name)))
        .collect();
    if !q.is_empty() {
        out.push_str(&format!("query: {}  (* required)\n", q.join(", ")));
    }
    if let Some(b) = &ep.body {
        if b.shape.seen > 0 {
            out.push_str(&format!(
                "body ({}): {}\n",
                if b.mime.is_empty() { "json" } else { &b.mime },
                b.shape.sketch(400)
            ));
        }
    }
    let mut statuses: Vec<(&u16, &crate::spec::Payload)> = ep.responses.iter().collect();
    statuses.sort_by_key(|(s, _)| **s);
    for (status, p) in statuses.into_iter().take(3) {
        if p.shape.seen > 0 {
            out.push_str(&format!("-> {status} json {}\n", p.shape.sketch(300)));
        } else {
            out.push_str(&format!("-> {status} {}\n", if p.mime.is_empty() { "empty" } else { &p.mime }));
        }
    }
    if let Some(p) = &ep.paging {
        out.push_str(&format!("paging: {}\n", p.describe()));
    }
    let n = needs(api, ep);
    if n.is_empty() {
        out.push_str("auth: none seen\n");
    } else {
        out.push_str("auth:\n");
        for need in n {
            out.push_str(&format!("  {}: reads ${} (or --auth {}=ENVVAR)", need.label, need.env, need.label));
            if let Some(l) = &need.login {
                out.push_str(&format!("; --login runs {} {} and reads {}", l.method, l.path, l.json_path));
            }
            out.push('\n');
        }
    }
    out
}

#[cfg(test)]
mod tests;
