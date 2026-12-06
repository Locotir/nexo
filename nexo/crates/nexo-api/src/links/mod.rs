//! Where a request's values come from: a value that one response hands out and a later request to another endpoint
//! sends back (an id from a list used in the path of the detail call, a cursor, a `Location`), and a secret that one
//! response hands out and later requests send (a login's token). An agent can then chain calls without guessing.
//!
//! The map keeps paths and names only, never a value. A secret is followed by its fingerprint ([`Exchange::sent`] and
//! [`Exchange::got`]) and becomes a link of kind `auth`. A candidate that means nothing is dropped and counted, by
//! reason: a boolean, a small number whose field is not an id, an empty or tiny string, a value an endpoint only
//! echoes, a value seen in many unrelated places, a link from an endpoint to itself (but a cursor), a secret that a
//! page (not an endpoint) handed out.

use crate::call::path_matches;
use crate::exchange::{fingerprint, secret_name, secret_param, Exchange, Fp, Place as Spot, SECRET};
use crate::graphql;
use crate::noise;
use crate::spec::{standard, Api, Endpoint};
use indexmap::IndexMap;
use serde_json::{json, Map, Value};
use std::collections::{BTreeSet, HashMap, HashSet};

mod next;
mod openapi;
mod show;
pub use next::*;
pub use openapi::*;
pub use show::*;

/// Why a candidate link is dropped; the last one is what a file with another reason reads as.
pub const REASONS: [&str; 9] = [
    "boolean",
    "empty or short",
    "small number",
    "same endpoint",
    "echo",
    "too common",
    "source is not an endpoint",
    "over the cap",
    "other",
];

/// How many scalar values of one body are looked at, and of the whole capture; the rest is counted as `over the cap`.
const MAX_LEAVES: usize = 4000;
const MAX_TOTAL: usize = 200_000;
/// How many earlier places that hold the same value are weighed for one request value (more is `too common` anyway),
/// and how many links a map keeps.
const MAX_SCAN: usize = 32;
const MAX_LINKS: usize = 5000;
/// A text longer than this is not a value an id or a cursor is made of.
const MAX_TEXT: usize = 512;
/// A number under this is not a link unless its field name says it is an id.
const SMALL: f64 = 1000.0;
/// A text shorter than this (in characters) is not a link.
const MIN_TEXT: usize = 3;
/// A value found in responses at more places than this, or sent to more parameters than [`MAX_TARGETS`], is too common.
const MAX_SOURCES: usize = 3;
const MAX_TARGETS: usize = 6;
/// How many steps `nexo api call` prints, how many links one summary line and one flow group list.
pub const MAX_NEXT: usize = 3;
const MAX_LINE: usize = 3;
const MAX_FLOW: usize = 6;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Kind {
    /// A plain value (an id, a cursor).
    Value,
    /// A secret; no value is kept anywhere.
    Auth,
}

impl Kind {
    pub fn name(self) -> &'static str {
        match self {
            Kind::Value => "value",
            Kind::Auth => "auth",
        }
    }

    pub fn of(s: &str) -> Option<Kind> {
        match s {
            "value" => Some(Kind::Value),
            "auth" => Some(Kind::Auth),
            _ => None,
        }
    }
}

/// Where the value goes in the later request.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Place {
    Path,
    Query,
    Body,
    Header,
    Cookie,
}

impl Place {
    pub fn name(self) -> &'static str {
        match self {
            Place::Path => "path",
            Place::Query => "query",
            Place::Body => "body",
            Place::Header => "header",
            Place::Cookie => "cookie",
        }
    }

    pub fn of(s: &str) -> Option<Place> {
        [Place::Path, Place::Query, Place::Body, Place::Header, Place::Cookie].into_iter().find(|p| p.name() == s)
    }
}

/// A value that came out of one endpoint's response and went into another's request.
#[derive(Debug, Clone, PartialEq)]
pub struct Link {
    pub kind: Kind,
    /// The id of the endpoint whose response holds it.
    pub from: String,
    /// Where in that response: a JSON path (`$.items[].id`, `[]` stands for any array item), `header:location` (with
    /// `#2` for the third path segment of it, `?name` for a query value) or `cookie:NAME` for a `set-cookie`.
    pub path: String,
    /// The status of the response it was first seen in.
    pub status: u16,
    /// The id of the endpoint whose request takes it.
    pub to: String,
    pub place: Place,
    /// The parameter: a path or query name, a header or cookie name, or the JSON path of a body field without `$.`.
    pub param: String,
    /// In how many requests it was seen.
    pub seen: usize,
    /// The number (in the capture) of the first of them.
    pub first: usize,
}

impl Link {
    /// The source as a short text: `items[].id`, `header:location`.
    pub fn from_short(&self) -> String {
        short(&self.path)
    }

    /// The parameter as the person says it to `nexo api call -p`: a body field is `body.NAME`.
    pub fn arg(&self) -> String {
        match self.place {
            Place::Body => format!("body.{}", self.param),
            _ => self.param.clone(),
        }
    }
}

/// A JSON path without its `$.`.
pub fn short(path: &str) -> String {
    path.strip_prefix("$.").or_else(|| path.strip_prefix('$')).unwrap_or(path).to_string()
}

// ---------------------------------------------------------------- reading a capture

#[derive(Clone, Copy, PartialEq, Eq)]
enum Ty {
    Bool,
    Num,
    Str,
}

/// A scalar of a JSON body: its generalized path, the name of its field, its text.
struct Leaf {
    path: String,
    name: String,
    text: String,
    ty: Ty,
}

fn walk(v: &Value, path: &str, name: &str, out: &mut Vec<Leaf>, n: &mut usize, cut: &mut usize, max: usize) {
    let (text, ty) = match v {
        Value::Object(m) => {
            for (k, c) in m {
                walk(c, &format!("{path}.{k}"), k, out, n, cut, max);
            }
            return;
        }
        Value::Array(a) => {
            let inner = format!("{path}[]");
            for c in a {
                walk(c, &inner, name, out, n, cut, max);
            }
            return;
        }
        Value::Null => return,
        Value::Bool(b) => (b.to_string(), Ty::Bool),
        Value::Number(x) => (x.to_string(), Ty::Num),
        Value::String(s) => (s.clone(), Ty::Str),
    };
    if text == SECRET {
        return;
    }
    if *n >= max || text.chars().count() > MAX_TEXT {
        *cut += 1;
        return;
    }
    *n += 1;
    out.push(Leaf { path: path.to_string(), name: name.to_string(), text, ty });
}

/// The scalars of a body, `[3]` as `[]`; `budget` is what is left of the capture's total, and it shrinks.
fn leaves(v: &Value, cut: &mut usize, budget: &mut usize) -> Vec<Leaf> {
    let mut out = Vec::new();
    let mut n = 0;
    walk(v, "$", "", &mut out, &mut n, cut, (*budget).min(MAX_LEAVES));
    *budget -= out.len();
    out
}

/// `$.a[0].b` as `$.a[].b`.
fn general(path: &str) -> String {
    let mut out = String::with_capacity(path.len());
    let mut chars = path.chars().peekable();
    while let Some(c) = chars.next() {
        out.push(c);
        if c == '[' {
            while chars.peek().is_some_and(|d| d.is_ascii_digit()) {
                chars.next();
            }
        }
    }
    out
}

fn decode(s: &str) -> String {
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'%' && i + 2 < b.len() {
            let hex = std::str::from_utf8(&b[i + 1..i + 3]).ok().and_then(|h| u8::from_str_radix(h, 16).ok());
            if let Some(byte) = hex {
                out.push(byte);
                i += 3;
                continue;
            }
        }
        out.push(b[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// Whether a field name says its value is an id: `id`, `user_id`, `userId`, `item-id`, not `paid`.
fn id_name(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    if lower == "id" {
        return true;
    }
    if !lower.ends_with("id") || name.len() < 3 {
        return false;
    }
    let before = name[..name.len() - 2].chars().last().unwrap_or(' ');
    !before.is_alphanumeric() || name.ends_with("Id") || name.ends_with("ID")
}

fn small_number(text: &str, ty: Ty) -> bool {
    ty != Ty::Bool && text.parse::<f64>().is_ok_and(|f| f.is_finite() && f.abs() < SMALL)
}

/// A value of a request: where it goes and what it is.
struct Req {
    place: Place,
    param: String,
    /// The last name on the way (for an id check).
    name: String,
    text: String,
    ty: Ty,
}

/// A value of a response: the first one seen at a place (an endpoint and a path).
struct Src {
    seq: usize,
    ep: usize,
    path: String,
    ty: Ty,
    id: bool,
    status: u16,
}

/// One exchange as the matching needs it.
struct Ex {
    ep: Option<usize>,
    reqs: Vec<Req>,
}

/// The endpoint a call belongs to: same method, origin and a path that fits its template (the one with the fewest
/// parameters when several do). A GraphQL call belongs to none: its operations share one URL.
fn endpoint_of(api: &Api, x: &Exchange) -> Option<usize> {
    if !graphql::ops(x).is_empty() {
        return None;
    }
    let origin = x.origin();
    let path = x.url.path();
    api.endpoints
        .iter()
        .enumerate()
        .filter(|(_, e)| e.gql.is_none() && e.method == x.method && e.origin == origin && path_matches(&e.path, path))
        .min_by_key(|(_, e)| e.path.matches('{').count())
        .map(|(i, _)| i)
}

fn requests(e: &Endpoint, x: &Exchange, cut: &mut usize, budget: &mut usize) -> Vec<Req> {
    let mut out = Vec::new();
    let t: Vec<&str> = e.path.split('/').collect();
    let c: Vec<&str> = x.url.path().split('/').collect();
    for (t, c) in t.iter().zip(&c) {
        if t.len() > 2 && t.starts_with('{') && t.ends_with('}') {
            let name = t[1..t.len() - 1].to_string();
            out.push(Req { place: Place::Path, param: name.clone(), name, text: decode(c), ty: Ty::Str });
        }
    }
    for (k, v) in x.url.query_pairs() {
        if v != SECRET {
            out.push(Req {
                place: Place::Query,
                param: k.to_string(),
                name: k.to_string(),
                text: v.to_string(),
                ty: Ty::Str,
            });
        }
    }
    if let Some(v) = x.req_body.as_ref().and_then(|b| b.json.as_ref()) {
        for l in leaves(v, cut, budget) {
            out.push(Req { place: Place::Body, param: short(&l.path), name: l.name, text: l.text, ty: l.ty });
        }
    }
    for (n, v) in &x.req_headers {
        if !standard(n) && !secret_name(n) && !v.is_empty() && v != SECRET {
            out.push(Req { place: Place::Header, param: n.clone(), name: n.clone(), text: v.clone(), ty: Ty::Str });
        }
    }
    out
}

/// The path segments and query values of a `Location` as leaves (`header:location#2`, `header:location?name`), the
/// segments that are words of the path of the call itself left out.
fn location_leaves(x: &Exchange, own: &Endpoint) -> Vec<Leaf> {
    let Some(loc) = x.resp_header("location") else { return Vec::new() };
    let Ok(u) = url::Url::parse("http://relative.invalid/").and_then(|b| b.join(loc.trim())) else {
        return Vec::new();
    };
    let own_words: HashSet<&str> = own.path.split('/').filter(|s| !s.starts_with('{')).collect();
    let mut out = Vec::new();
    for (i, seg) in u.path().split('/').filter(|s| !s.is_empty()).enumerate() {
        let text = decode(seg);
        if !own_words.contains(text.as_str()) && text != SECRET {
            out.push(Leaf { path: format!("header:location#{i}"), name: String::new(), text, ty: Ty::Str });
        }
    }
    for (k, v) in u.query_pairs() {
        if !secret_param(&k) && v != SECRET && !v.is_empty() {
            out.push(Leaf {
                path: format!("header:location?{k}"),
                name: k.to_string(),
                text: v.to_string(),
                ty: Ty::Str,
            });
        }
    }
    out
}

/// What accumulates for one link while the capture is read.
struct Acc {
    seen: BTreeSet<usize>,
    status: u16,
    why: Option<&'static str>,
}

type Key = (Kind, usize, String, usize, Place, String);

fn note(accs: &mut IndexMap<Key, Acc>, key: Key, status: u16, i: usize, why: Option<&'static str>) {
    let acc = accs.entry(key).or_insert_with(|| Acc { seen: BTreeSet::new(), status, why: None });
    match why {
        None => {
            acc.seen.insert(i);
        }
        Some(w) => {
            if acc.why.is_none() {
                acc.why = Some(w);
            }
        }
    }
}

/// Whether the endpoint pages through this very parameter.
fn pages(api: &Api, ep: usize, r: &Req) -> bool {
    let want = match r.place {
        Place::Query => r.param.clone(),
        Place::Body => format!("body.{}", r.param),
        _ => return false,
    };
    api.endpoints[ep].paging.as_ref().and_then(|p| p.param.as_deref()) == Some(want.as_str())
}

/// Finds the links of a capture: `all` are its exchanges in order, `api` the endpoints worked out from them (the
/// same `hosts` filter). Returns the links and, by reason, how many candidate links were dropped.
pub fn find(all: &[Exchange], api: &Api, hosts: &[String]) -> (Vec<Link>, IndexMap<&'static str, usize>) {
    let mut cut = 0usize;
    let mut budget = MAX_TOTAL;
    let (kept, _) = noise::sift(all, hosts);
    let mut exs: Vec<Ex> = all.iter().map(|_| Ex { ep: None, reqs: Vec::new() }).collect();
    let mut index: HashMap<String, IndexMap<(usize, String), Src>> = HashMap::new();
    for &i in &kept {
        let x = &all[i];
        let Some(e) = endpoint_of(api, x) else { continue };
        exs[i].ep = Some(e);
        exs[i].reqs = requests(&api.endpoints[e], x, &mut cut, &mut budget);
        if !(200..400).contains(&x.status) {
            continue;
        }
        let mut found = x
            .resp_body
            .as_ref()
            .and_then(|b| b.json.as_ref())
            .map(|v| leaves(v, &mut cut, &mut budget))
            .unwrap_or_default();
        found.extend(location_leaves(x, &api.endpoints[e]));
        for l in found {
            let path = general(&l.path);
            let id = id_name(&l.name);
            index.entry(l.text).or_default().entry((e, path.clone())).or_insert(Src {
                seq: i,
                ep: e,
                path,
                ty: l.ty,
                id,
                status: x.status,
            });
        }
    }

    // a value that is a known secret (by fingerprint) is never a plain link, wherever it sits
    let fps: HashSet<Fp> = all.iter().flat_map(|x| x.sent.iter().chain(&x.got)).map(|s| s.fp).collect();
    let mut secret: HashMap<&str, bool> = HashMap::new();
    // where each value that a response holds is sent
    let mut targets: HashMap<&str, HashSet<(usize, Place, &str)>> = HashMap::new();
    for ex in &exs {
        if let Some(e) = ex.ep {
            for r in &ex.reqs {
                if index.contains_key(&r.text) {
                    let hidden = *secret.entry(r.text.as_str()).or_insert_with(|| fps.contains(&fingerprint(&r.text)));
                    if !hidden {
                        targets.entry(r.text.as_str()).or_default().insert((e, r.place, r.param.as_str()));
                    }
                }
            }
        }
    }
    // the texts each request sends, to tell an echo in O(1)
    let sent: Vec<HashSet<&str>> = exs.iter().map(|x| x.reqs.iter().map(|r| r.text.as_str()).collect()).collect();

    let mut accs: IndexMap<Key, Acc> = IndexMap::new();
    for &i in &kept {
        let Some(e) = exs[i].ep else { continue };
        for r in &exs[i].reqs {
            let Some(srcs) = index.get(&r.text) else { continue };
            if secret.get(r.text.as_str()).copied().unwrap_or(false) {
                continue;
            }
            let places = srcs.len();
            let sent_to = targets.get(r.text.as_str()).map(HashSet::len).unwrap_or(0);
            for s in srcs.values().filter(|s| s.seq < i).take(MAX_SCAN) {
                let why = if s.ty == Ty::Bool || r.ty == Ty::Bool || r.text == "true" || r.text == "false" {
                    Some("boolean")
                } else if r.text.trim().chars().count() < MIN_TEXT && !small_number(&r.text, s.ty) {
                    Some("empty or short")
                } else if small_number(&r.text, s.ty) && !(s.id || id_name(&r.name)) {
                    Some("small number")
                } else if s.ep == e && !pages(api, e, r) {
                    Some("same endpoint")
                } else if sent[s.seq].contains(r.text.as_str()) {
                    Some("echo")
                } else if places > MAX_SOURCES || sent_to > MAX_TARGETS {
                    Some("too common")
                } else {
                    None
                };
                note(&mut accs, (Kind::Value, s.ep, s.path.clone(), e, r.place, r.param.clone()), s.status, i, why);
            }
        }
    }

    // secrets: followed by fingerprint, never by value
    let mut handed: HashMap<Fp, (usize, Option<usize>, u16, String)> = HashMap::new();
    for (i, x) in all.iter().enumerate() {
        for s in &x.got {
            let path = match s.place {
                Spot::Body => general(&s.name),
                Spot::Header => format!("header:{}", s.name),
                Spot::Cookie => format!("cookie:{}", s.name),
                Spot::Query => continue,
            };
            handed.entry(s.fp).or_insert((i, exs[i].ep, x.status, path));
        }
    }
    let mut lost: HashMap<String, usize> = HashMap::new();
    for &i in &kept {
        let Some(e) = exs[i].ep else { continue };
        for s in &all[i].sent {
            let Some((seq, from, status, path)) = handed.get(&s.fp) else { continue };
            if *seq >= i {
                continue;
            }
            let (place, param) = match s.place {
                Spot::Body => (Place::Body, short(&general(&s.name))),
                Spot::Header => (Place::Header, s.name.clone()),
                Spot::Cookie => (Place::Cookie, s.name.clone()),
                Spot::Query => (Place::Query, s.name.clone()),
            };
            match from {
                None => {
                    *lost.entry(format!("{e}|{}|{param}", place.name())).or_insert(0) += 1;
                }
                Some(f) => {
                    let why = if *f == e { Some("same endpoint") } else { None };
                    note(&mut accs, (Kind::Auth, *f, path.clone(), e, place, param), *status, i, why);
                }
            }
        }
    }

    let mut counts: HashMap<&'static str, usize> = HashMap::new();
    *counts.entry("source is not an endpoint").or_insert(0) += lost.len();
    if cut > 0 {
        *counts.entry("over the cap").or_insert(0) += cut;
    }
    let mut links = Vec::new();
    for ((kind, from, path, to, place, param), acc) in accs {
        match (acc.seen.first(), acc.why) {
            (Some(first), _) => links.push(Link {
                kind,
                from: api.endpoints[from].id.clone(),
                path,
                status: acc.status,
                to: api.endpoints[to].id.clone(),
                place,
                param,
                seen: acc.seen.len(),
                first: *first,
            }),
            (None, why) => *counts.entry(why.unwrap_or("other")).or_insert(0) += 1,
        }
    }
    links.sort_by_key(|l| l.first);
    if links.len() > MAX_LINKS {
        *counts.entry("over the cap").or_insert(0) += links.len() - MAX_LINKS;
        links.truncate(MAX_LINKS);
    }
    let mut ignored = IndexMap::new();
    for r in REASONS {
        if let Some(n) = counts.get(r).filter(|n| **n > 0) {
            ignored.insert(r, *n);
        }
    }
    (links, ignored)
}

// ---------------------------------------------------------------- tests

#[cfg(test)]
mod tests;
