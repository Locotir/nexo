//! One request and its response, as read from a capture (a HAR file, or nexo's own browser). Secret values do not
//! survive the reading: a header, cookie, query parameter or body field that carries one is replaced by [`SECRET`]
//! there and then, and only a short fingerprint ([`Fp`]) is kept, so that a token a request sends can still be traced
//! to the earlier response that handed it out. Nothing nexo api prints or writes can hold a secret.

use serde_json::Value;
use sha2::{Digest, Sha256};

/// What a secret value is shown as, everywhere.
pub const SECRET: &str = "<secret>";

/// A short fingerprint of a secret value (the first 8 bytes of its SHA-256): enough to tell that the token one request
/// sends is the one an earlier response gave, without keeping the token.
pub type Fp = [u8; 8];

/// The fingerprint of a value.
pub fn fingerprint(value: &str) -> Fp {
    let digest = Sha256::digest(value.as_bytes());
    let mut fp = [0u8; 8];
    fp.copy_from_slice(&digest[..8]);
    fp
}

/// A fingerprint as 16 lower-case hex digits.
pub fn fp_hex(fp: &Fp) -> String {
    fp.iter().map(|b| format!("{b:02x}")).collect()
}

/// Reads [`fp_hex`] back; `None` for anything else.
pub fn fp_from_hex(text: &str) -> Option<Fp> {
    if text.len() != 16 || !text.is_ascii() {
        return None;
    }
    let mut fp = [0u8; 8];
    for (i, b) in fp.iter_mut().enumerate() {
        *b = u8::from_str_radix(&text[2 * i..2 * i + 2], 16).ok()?;
    }
    Some(fp)
}

/// Whether a string looks like a token, a hash or an encoded blob rather than words, a date or a link: 24 characters
/// or more without a space, a colon or a leading `/`, made of 32 or more hex digits or of at least three of lower case,
/// upper case, digits and symbols. Such a string is never shown as an example.
pub fn opaque(s: &str) -> bool {
    let n = s.chars().count();
    if n < 24 || s.contains(char::is_whitespace) || s.contains(':') || s.starts_with('/') {
        return false;
    }
    if n >= 32 && s.chars().all(|c| c.is_ascii_hexdigit()) {
        return true;
    }
    let classes = [
        s.chars().any(|c| c.is_ascii_lowercase()),
        s.chars().any(|c| c.is_ascii_uppercase()),
        s.chars().any(|c| c.is_ascii_digit()),
        s.chars().any(|c| !c.is_ascii_alphanumeric()),
    ];
    classes.iter().filter(|&&b| b).count() >= 3
}

/// Where a secret was.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Place {
    Header,
    Cookie,
    Query,
    Body,
}

/// A secret seen in a capture: where it was, under which name (a header, cookie or parameter name, or the JSON path of
/// a body field such as `$.data.access_token`), and its fingerprint.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Secret {
    pub place: Place,
    pub name: String,
    pub fp: Fp,
}

/// A request or response body.
#[derive(Debug, Clone, PartialEq)]
pub struct Body {
    /// The media type, lower case, without parameters (`application/json`).
    pub mime: String,
    /// The body as JSON with its secrets replaced, when it was JSON (an anti-XSSI prefix such as `)]}'` removed) or a
    /// form (`application/x-www-form-urlencoded`, read as an object of strings); `None` for anything else.
    pub json: Option<Value>,
    /// Its size in bytes as captured.
    pub size: usize,
}

/// One request and its response.
#[derive(Debug, Clone, PartialEq)]
pub struct Exchange {
    /// Its place in the capture (0, 1, ...): an earlier request has a smaller number.
    pub seq: usize,
    /// Upper case.
    pub method: String,
    /// The URL with secret query values replaced.
    pub url: url::Url,
    /// Lower-case names, HTTP/2 pseudo-headers (`:path`) left out, secret values replaced (`Bearer <secret>` keeps
    /// its scheme word).
    pub req_headers: Vec<(String, String)>,
    pub req_body: Option<Body>,
    /// 0 when no response arrived.
    pub status: u16,
    /// Lower-case names, secret values replaced (`set-cookie: sid=<secret>; Path=/`).
    pub resp_headers: Vec<(String, String)>,
    pub resp_body: Option<Body>,
    /// What the browser called the request, lower case (`xhr`, `fetch`, `document`, `script`, `image`, `ping`,
    /// `websocket`, ...); empty when the capture does not say.
    pub kind: String,
    /// The secrets the request sent: headers, cookies, query parameters, body fields.
    pub sent: Vec<Secret>,
    /// The secrets the response handed out: `set-cookie`, body fields with secret names.
    pub got: Vec<Secret>,
}

impl Exchange {
    /// The first request header with this lower-case name.
    pub fn req_header(&self, name: &str) -> Option<&str> {
        self.req_headers.iter().find(|(n, _)| n == name).map(|(_, v)| v.as_str())
    }

    /// The first response header with this lower-case name.
    pub fn resp_header(&self, name: &str) -> Option<&str> {
        self.resp_headers.iter().find(|(n, _)| n == name).map(|(_, v)| v.as_str())
    }

    /// `https://host` or `https://host:port`.
    pub fn origin(&self) -> String {
        self.url.origin().ascii_serialization()
    }
}

/// An exchange as a capture gives it, secrets and all; [`Raw::into_exchange`] takes them out.
#[derive(Debug, Clone, Default)]
pub struct Raw {
    pub method: String,
    pub url: String,
    pub req_headers: Vec<(String, String)>,
    /// (media type as captured, text)
    pub req_body: Option<(String, String)>,
    pub status: u16,
    pub resp_headers: Vec<(String, String)>,
    /// (media type as captured, text)
    pub resp_body: Option<(String, String)>,
    pub kind: String,
}

/// Names (normalized) that contain one of these carry a secret.
const SECRET_PARTS: [&str; 16] = [
    "token",
    "secret",
    "password",
    "passwd",
    "apikey",
    "authorization",
    "session",
    "sessid",
    "cookie",
    "jwt",
    "signature",
    "csrf",
    "xsrf",
    "credential",
    "privatekey",
    "accesskey",
];

/// Names (normalized) that are a secret only when they are exactly one of these.
const SECRET_EXACT: [&str; 8] = ["auth", "sid", "sig", "otp", "pwd", "pass", "refresh", "bearer"];

/// Texts longer than this many bytes are not parsed as JSON.
const MAX_PARSE: usize = 4 * 1024 * 1024;

/// A value shorter than this is not hunted for elsewhere in the same exchange (too likely to be a common word).
const MIN_ECHO: usize = 8;

/// The name with only ASCII letters and digits left, lower case.
fn normalize(name: &str) -> String {
    name.chars().filter(|c| c.is_ascii_alphanumeric()).map(|c| c.to_ascii_lowercase()).collect()
}

/// Whether a header, cookie, form or JSON field name says its value is a secret (`x-api-key`, `access_token`,
/// `Authorization`, `csrfToken`, `sid`). `author` is not one; `auth` and `oauth` are.
pub fn secret_name(name: &str) -> bool {
    let n = normalize(name);
    if n.is_empty() {
        return false;
    }
    SECRET_PARTS.iter().any(|p| n.contains(p))
        || SECRET_EXACT.contains(&n.as_str())
        || (n.starts_with("auth") && !n.starts_with("author"))
        || n.ends_with("auth")
}

/// Whether a query parameter carries a secret: a [`secret_name`], or a bare `key` (`?key=AIza...`).
pub fn secret_param(name: &str) -> bool {
    secret_name(name) || normalize(name) == "key"
}

/// A URL taken from a response (a `Location` header, a next-page link) made safe to print: the password and the
/// fragment are cut, and the value of every secret query parameter becomes [`SECRET`], by the same rules as
/// [`Raw::into_exchange`]. A relative URL stays relative. Nothing is recorded.
pub fn clean_url(text: &str) -> String {
    let t = text.trim();
    let (mut u, relative) = match url::Url::parse(t) {
        Ok(u) => (u, false),
        Err(_) => match url::Url::parse("http://relative.invalid/").and_then(|b| b.join(t)) {
            Ok(u) => (u, true),
            Err(_) => return "<unreadable url>".to_string(),
        },
    };
    let _ = u.set_password(None);
    u.set_fragment(None);
    let pairs: Vec<(String, String)> = u.query_pairs().map(|(k, v)| (k.into_owned(), v.into_owned())).collect();
    if pairs.iter().any(|(k, v)| secret_param(k) && !v.is_empty()) {
        let clean: Vec<(String, String)> = pairs
            .into_iter()
            .map(|(k, v)| if secret_param(&k) && !v.is_empty() { (k, SECRET.to_string()) } else { (k, v) })
            .collect();
        u.set_query(None);
        u.query_pairs_mut().extend_pairs(clean.iter().map(|(k, v)| (k.as_str(), v.as_str())));
    }
    if !relative {
        return u.to_string();
    }
    match u.query() {
        Some(q) => format!("{}?{}", u.path(), q),
        None => u.path().to_string(),
    }
}

/// Records a secret and remembers its raw value so that the same string can be hunted for elsewhere.
fn mark(list: &mut Vec<Secret>, raw: &mut std::collections::HashSet<String>, place: Place, name: &str, value: &str) {
    list.push(Secret { place, name: name.to_string(), fp: fingerprint(value) });
    raw.insert(value.to_string());
}

type Echo = std::collections::HashSet<String>;

/// `Bearer abc` becomes `Bearer <secret>`; a value with no scheme becomes `<secret>`.
fn clean_authorization(name: &str, value: &str, list: &mut Vec<Secret>, raw: &mut Echo) -> String {
    let v = value.trim();
    if v.is_empty() {
        return value.to_string();
    }
    match v.split_once(char::is_whitespace) {
        Some((scheme, rest)) if !rest.trim().is_empty() => {
            mark(list, raw, Place::Header, name, rest.trim());
            format!("{} {}", scheme, SECRET)
        }
        _ => {
            mark(list, raw, Place::Header, name, v);
            SECRET.to_string()
        }
    }
}

/// `a=1; b=2` becomes `a=<secret>; b=<secret>`.
fn clean_cookie(value: &str, list: &mut Vec<Secret>, raw: &mut Echo) -> String {
    let mut parts = Vec::new();
    for part in value.split(';') {
        let part = part.trim();
        if part.is_empty() {
            continue;
        }
        match part.split_once('=') {
            Some((n, v)) => {
                let n = n.trim();
                mark(list, raw, Place::Cookie, n, v.trim());
                parts.push(format!("{}={}", n, SECRET));
            }
            None => {
                mark(list, raw, Place::Cookie, "", part);
                parts.push(SECRET.to_string());
            }
        }
    }
    parts.join("; ")
}

/// `sid=abc; Path=/` becomes `sid=<secret>; Path=/` (one line per cookie).
fn clean_set_cookie(value: &str, list: &mut Vec<Secret>, raw: &mut Echo) -> String {
    let mut lines = Vec::new();
    for line in value.split('\n') {
        let (first, attrs) = match line.split_once(';') {
            Some((f, a)) => (f, Some(a)),
            None => (line, None),
        };
        let cleaned = match first.split_once('=') {
            Some((n, v)) => {
                let n = n.trim();
                mark(list, raw, Place::Cookie, n, v.trim());
                format!("{}={}", n, SECRET)
            }
            None if first.trim().is_empty() => first.to_string(),
            None => {
                mark(list, raw, Place::Cookie, "", first.trim());
                SECRET.to_string()
            }
        };
        match attrs {
            Some(a) => lines.push(format!("{};{}", cleaned, a)),
            None => lines.push(cleaned),
        }
    }
    lines.join("\n")
}

/// Lower-case names, pseudo-headers dropped, secret values replaced.
fn clean_headers(headers: Vec<(String, String)>, list: &mut Vec<Secret>, raw: &mut Echo) -> Vec<(String, String)> {
    let mut out = Vec::with_capacity(headers.len());
    for (name, value) in headers {
        let name = name.trim().to_ascii_lowercase();
        if name.starts_with(':') {
            continue;
        }
        let value = if name == "authorization" || name == "proxy-authorization" {
            clean_authorization(&name, &value, list, raw)
        } else if name == "cookie" {
            clean_cookie(&value, list, raw)
        } else if name == "set-cookie" {
            clean_set_cookie(&value, list, raw)
        } else if secret_name(&name) && !value.is_empty() {
            mark(list, raw, Place::Header, &name, &value);
            SECRET.to_string()
        } else {
            value
        };
        out.push((name, value));
    }
    out
}

/// The value of a header, whatever the case of its name.
fn find_header(headers: &[(String, String)], name: &str) -> Option<String> {
    headers.iter().find(|(n, _)| n.eq_ignore_ascii_case(name)).map(|(_, v)| v.clone())
}

/// A media type: lower case, parameters cut, trimmed.
fn media_type(s: &str) -> String {
    s.split(';').next().unwrap_or("").trim().to_ascii_lowercase()
}

/// Takes off an anti-XSSI prefix: a `)]}'` line, `while(1);` or `for(;;);`.
fn strip_xssi(text: &str) -> &str {
    let t = text.trim_start();
    if t.starts_with(")]}'") {
        return match t.find('\n') {
            Some(i) => &t[i + 1..],
            None => "",
        };
    }
    for prefix in ["while(1);", "for(;;);"] {
        if let Some(rest) = t.strip_prefix(prefix) {
            return rest.trim_start();
        }
    }
    t
}

/// Replaces the value of a secret-named field and records it with its JSON path. A non-empty string or a number
/// becomes [`SECRET`]; an array has each of its strings and numbers replaced the same way (`$.tokens[0]`); anything
/// else (empty string, null, bool, object) goes on through [`redact_json`], where nested names are judged on their own.
fn redact_secret_value(v: &mut Value, path: &str, list: &mut Vec<Secret>, raw: &mut Echo) {
    if let Value::Array(items) = v {
        for (i, item) in items.iter_mut().enumerate() {
            redact_secret_value(item, &format!("{}[{}]", path, i), list, raw);
        }
        return;
    }
    let text = match &*v {
        Value::String(s) if !s.is_empty() => s.clone(),
        Value::Number(n) => n.to_string(),
        _ => return redact_json(v, path, list, raw),
    };
    mark(list, raw, Place::Body, path, &text);
    *v = Value::String(SECRET.to_string());
}

/// Replaces the secret fields of a JSON value (an object field with a secret name: a non-empty string, a number, or an
/// array of those) and records them with their JSON path.
fn redact_json(v: &mut Value, path: &str, list: &mut Vec<Secret>, raw: &mut Echo) {
    match v {
        Value::Object(map) => {
            for (key, child) in map.iter_mut() {
                let here = format!("{}.{}", path, key);
                if secret_name(key) {
                    redact_secret_value(child, &here, list, raw);
                } else {
                    redact_json(child, &here, list, raw);
                }
            }
        }
        Value::Array(items) => {
            for (i, child) in items.iter_mut().enumerate() {
                redact_json(child, &format!("{}[{}]", path, i), list, raw);
            }
        }
        _ => {}
    }
}

/// Replaces every string that equals a secret value seen in this exchange, wherever it sits.
fn scrub_echo(v: &mut Value, raw: &Echo) {
    match v {
        Value::String(s) => {
            if s.len() >= MIN_ECHO && raw.contains(s.as_str()) {
                *s = SECRET.to_string();
            }
        }
        Value::Array(items) => items.iter_mut().for_each(|x| scrub_echo(x, raw)),
        Value::Object(map) => map.iter_mut().for_each(|(_, x)| scrub_echo(x, raw)),
        _ => {}
    }
}

/// Cleans a JSON answer the way a capture is cleaned: every string field with a secret name becomes [`SECRET`], and
/// so does every string equal to one of those values anywhere else in the document. Used before an answer is saved.
pub fn scrub_json(v: &mut Value) {
    let mut list = Vec::new();
    let mut raw = Echo::new();
    redact_json(v, "$", &mut list, &mut raw);
    scrub_echo(v, &raw);
}

/// Builds a [`Body`] from captured text.
fn make_body(mime: &str, text: &str, header_type: Option<&str>, list: &mut Vec<Secret>, raw: &mut Echo) -> Body {
    let mut mime = media_type(mime);
    if mime.is_empty() {
        mime = header_type.map(media_type).unwrap_or_default();
    }
    let mut json = None;
    if text.len() <= MAX_PARSE {
        if mime == "application/x-www-form-urlencoded" {
            let mut map = serde_json::Map::new();
            for (k, v) in url::form_urlencoded::parse(text.as_bytes()) {
                map.insert(k.into_owned(), Value::String(v.into_owned()));
            }
            if !map.is_empty() {
                json = Some(Value::Object(map));
            }
        } else {
            let t = strip_xssi(text);
            let t = t.trim();
            if mime.contains("json") || t.starts_with('{') || t.starts_with('[') {
                json = serde_json::from_str::<Value>(t).ok();
            }
        }
    }
    if let Some(v) = json.as_mut() {
        redact_json(v, "$", list, raw);
    }
    Body { mime, json, size: text.len() }
}

impl Raw {
    /// Turns a captured exchange into an [`Exchange`] with every secret replaced by [`SECRET`] and recorded as a
    /// fingerprint: `Authorization` and `Cookie` values, secret-named headers, query parameters and body fields,
    /// `Set-Cookie` values in the response, and any other string equal to one of those values. `None` when the URL
    /// does not parse.
    pub fn into_exchange(self, seq: usize) -> Option<Exchange> {
        let mut url = url::Url::parse(self.url.trim()).ok()?;
        let mut sent = Vec::new();
        let mut got = Vec::new();
        let mut echo = Echo::new();

        // A password in the URL and a fragment (OAuth implicit grants put tokens there) never survive.
        if let Some(p) = url.password() {
            let p = p.to_string();
            mark(&mut sent, &mut echo, Place::Header, "url-password", &p);
            let _ = url.set_password(None);
        }
        url.set_fragment(None);

        let pairs: Vec<(String, String)> = url.query_pairs().map(|(k, v)| (k.into_owned(), v.into_owned())).collect();
        if pairs.iter().any(|(k, v)| secret_param(k) && !v.is_empty()) {
            let mut clean = Vec::with_capacity(pairs.len());
            for (k, v) in pairs {
                if secret_param(&k) && !v.is_empty() {
                    mark(&mut sent, &mut echo, Place::Query, &k, &v);
                    clean.push((k, SECRET.to_string()));
                } else {
                    clean.push((k, v));
                }
            }
            url.set_query(None);
            url.query_pairs_mut().extend_pairs(clean.iter().map(|(k, v)| (k.as_str(), v.as_str())));
        }

        let req_type = find_header(&self.req_headers, "content-type");
        let resp_type = find_header(&self.resp_headers, "content-type");
        let req_headers = clean_headers(self.req_headers, &mut sent, &mut echo);
        let mut req_body =
            self.req_body.map(|(mime, text)| make_body(&mime, &text, req_type.as_deref(), &mut sent, &mut echo));
        let resp_headers = clean_headers(self.resp_headers, &mut got, &mut echo);
        let mut resp_body =
            self.resp_body.map(|(mime, text)| make_body(&mime, &text, resp_type.as_deref(), &mut got, &mut echo));

        for body in [req_body.as_mut(), resp_body.as_mut()].into_iter().flatten() {
            if let Some(v) = body.json.as_mut() {
                scrub_echo(v, &echo);
            }
        }

        let method = self.method.trim().to_ascii_uppercase();
        Some(Exchange {
            seq,
            method: if method.is_empty() { "GET".to_string() } else { method },
            url,
            req_headers,
            req_body,
            status: self.status,
            resp_headers,
            resp_body,
            kind: self.kind.trim().to_ascii_lowercase(),
            sent,
            got,
        })
    }
}

#[cfg(test)]
mod tests;
