use super::*;

// ---------------------------------------------------------------- the request

/// A request body: its media type and the JSON it was built from (form bodies are encoded when sent).
#[derive(Clone)]
pub struct Body {
    pub mime: String,
    pub(super) value: Value,
}

impl Body {
    /// The text that goes on the wire.
    pub fn wire(&self) -> String {
        encode(&self.mime, &self.value)
    }

    /// The same, with every secret-named field hidden.
    pub fn shown(&self) -> String {
        encode(&self.mime, &mask(&self.value))
    }
}

impl fmt::Debug for Body {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.shown())
    }
}

pub(super) fn encode(mime: &str, v: &Value) -> String {
    match v {
        Value::Object(m) if mime.contains("x-www-form-urlencoded") => {
            let mut s = url::form_urlencoded::Serializer::new(String::new());
            for (k, v) in m {
                let text = match v {
                    Value::String(t) => t.clone(),
                    other => other.to_string(),
                };
                s.append_pair(k, &text);
            }
            s.finish()
        }
        _ => v.to_string(),
    }
}

/// A copy of a JSON value with every string under a secret-named field replaced by [`SECRET`].
pub(super) fn mask(v: &Value) -> Value {
    match v {
        Value::Object(m) => Value::Object(
            m.iter()
                .map(|(k, v)| match v {
                    Value::String(s) if secret_name(k) && !s.is_empty() => {
                        (k.clone(), Value::String(SECRET.to_string()))
                    }
                    other => (k.clone(), mask(other)),
                })
                .collect(),
        ),
        Value::Array(a) => Value::Array(a.iter().map(mask).collect()),
        other => other.clone(),
    }
}

/// A request ready to send. Its `Debug` and [`Request::render`] never hold a secret.
#[derive(Debug, Clone)]
pub struct Request {
    pub method: String,
    /// Origin and path, no query.
    pub url: String,
    pub query: Vec<(String, Val)>,
    /// Lower-case names.
    pub headers: Vec<(String, Val)>,
    pub body: Option<Body>,
}

impl Request {
    /// The request as text for a person: the line, the headers, the body; each secret as `<secret>`.
    pub fn render(&self) -> String {
        let mut url = self.url.clone();
        for (i, (k, v)) in self.query.iter().enumerate() {
            url.push(if i == 0 { '?' } else { '&' });
            url.push_str(&format!("{k}={}", v.shown()));
        }
        let mut out = format!("{} {}\n", self.method, url);
        for (k, v) in &self.headers {
            out.push_str(&format!("{k}: {}\n", v.shown()));
        }
        if let Some(b) = &self.body {
            out.push('\n');
            out.push_str(&b.shown());
            out.push('\n');
        }
        out
    }
}

pub(super) fn set_header(headers: &mut Vec<(String, Val)>, name: &str, v: Val) {
    headers.retain(|(n, _)| n != name);
    headers.push((name.to_string(), v));
}

/// Builds the request of an endpoint. `auth` holds a value for each scheme the endpoint uses (see [`auth_values`]);
/// a scheme without one is left out. A required parameter that is missing is an error that lists them all.
pub fn build(api: &Api, ep: &Endpoint, inp: &Inputs, auth: &[(usize, String)]) -> Result<Request, String> {
    let gql = ep.gql.is_some();
    let auth_names = auth_query_names(api, ep);

    // where each -p goes
    let mut path_vals: BTreeMap<String, String> = BTreeMap::new();
    let mut query_vals: Vec<(String, String)> = Vec::new();
    let mut body_vals: Vec<(String, String)> = Vec::new();
    for (name, value) in &inp.params {
        match slot(api, ep, name)? {
            Slot::Path(n) => {
                path_vals.insert(n, value.clone());
            }
            Slot::Query(n) => {
                query_vals.retain(|(k, _)| *k != n);
                query_vals.push((n, value.clone()));
            }
            Slot::Body(n) => {
                body_vals.retain(|(k, _)| *k != n);
                body_vals.push((n, value.clone()));
            }
        }
    }

    // the body
    let mime = match &ep.body {
        Some(b) if !gql && !b.mime.is_empty() => b.mime.clone(),
        _ => "application/json".to_string(),
    };
    let wants_body = inp.body.is_some() || !body_vals.is_empty() || gql;
    if matches!(ep.method.as_str(), "GET" | "HEAD") && (inp.body.is_some() || !body_vals.is_empty()) {
        return Err(format!("{} takes no body; remove --body and the body parameters", ep.method));
    }
    let mut doc = inp.body.clone().unwrap_or_else(|| Value::Object(Map::new()));
    if gql {
        if let (Some(name), Value::Object(m)) =
            (ep.gql.as_deref().and_then(|g| g.split_once(' ')).map(|(_, n)| n), &mut doc)
        {
            if !name.starts_with("anonymous") && !name.starts_with("persisted:") && !m.contains_key("operationName") {
                m.insert("operationName".to_string(), Value::String(name.to_string()));
            }
        }
    }
    for (name, raw) in &body_vals {
        let v = typed(body_shape(ep).and_then(|s| shape_at(s, name)), raw);
        let at = if gql { format!("variables.{name}") } else { name.clone() };
        set_path(&mut doc, &at, v)?;
    }

    // what is missing
    let mut missing: Vec<String> = Vec::new();
    for p in &ep.path_params {
        if !path_vals.contains_key(&p.name) {
            missing.push(describe_missing(&p.name, "path", &p.shape));
        }
    }
    for p in &ep.query {
        let given = query_vals.iter().any(|(k, _)| *k == p.name);
        let filled_by_auth = auth_names.contains(&p.name.as_str()) || secret_param(&p.name);
        if p.seen >= ep.calls && ep.calls > 0 && !given && !filled_by_auth {
            missing.push(describe_missing(&p.name, "query", &p.shape));
        }
    }
    if let Some(s) = body_shape(ep) {
        let holder = if gql { doc.get("variables") } else { Some(&doc) };
        let have: HashSet<&str> =
            holder.and_then(Value::as_object).map(|m| m.keys().map(String::as_str).collect()).unwrap_or_default();
        for (name, f) in &s.fields {
            if s.required(name) && !have.contains(name.as_str()) {
                missing.push(describe_missing(name, "body", f));
            }
        }
    }
    if !missing.is_empty() {
        return Err(format!("missing required parameters: {}; give each with -p name=value", missing.join(", ")));
    }

    // the url
    let mut parts: Vec<String> = Vec::new();
    for seg in ep.path.split('/') {
        match seg.strip_prefix('{').and_then(|s| s.strip_suffix('}')) {
            Some(name) => parts.push(enc_segment(path_vals.get(name).map(String::as_str).unwrap_or(""))),
            None => parts.push(seg.to_string()),
        }
    }
    let url = format!("{}{}", ep.origin, parts.join("/"));

    let mut query: Vec<(String, Val)> = Vec::new();
    for (k, v) in query_vals {
        let val = if secret_param(&k) { Val::secret(v, "") } else { Val::plain(&v) };
        query.push((k, val));
    }
    let mut headers: Vec<(String, Val)> = vec![("accept".to_string(), Val::plain("application/json"))];
    let body = if wants_body && !matches!(ep.method.as_str(), "GET" | "HEAD") {
        set_header(&mut headers, "content-type", Val::plain(&mime));
        Some(Body { mime, value: doc })
    } else {
        None
    };

    // the auth
    let mut cookies: Vec<&str> = Vec::new();
    for &i in &ep.auth {
        let Some(value) = auth.iter().rev().find(|(j, _)| *j == i).map(|(_, v)| v.as_str()) else { continue };
        let Some(a) = api.auth.get(i) else { continue };
        let word = |w: &str| -> Val {
            if value.to_ascii_lowercase().starts_with(&format!("{} ", w.to_ascii_lowercase())) {
                Val::secret(value.to_string(), w)
            } else {
                Val::secret(format!("{w} {value}"), w)
            }
        };
        match &a.scheme {
            Scheme::Bearer { header } => set_header(&mut headers, header, word("Bearer")),
            Scheme::Basic { header } => {
                let v = if value.contains(':') && !value.to_ascii_lowercase().starts_with("basic ") {
                    use base64::Engine;
                    let enc = base64::engine::general_purpose::STANDARD.encode(value.as_bytes());
                    Val::secret(format!("Basic {enc}"), "Basic")
                } else {
                    word("Basic")
                };
                set_header(&mut headers, header, v);
            }
            Scheme::ApiKeyHeader { name } => set_header(&mut headers, name, Val::secret(value.to_string(), "")),
            Scheme::Csrf { header, .. } => set_header(&mut headers, header, Val::secret(value.to_string(), "")),
            Scheme::ApiKeyQuery { name } => {
                query.retain(|(k, _)| k != name);
                query.push((name.clone(), Val::secret(value.to_string(), "")));
            }
            Scheme::Cookie { .. } => cookies.push(value),
        }
    }
    if !cookies.is_empty() {
        set_header(&mut headers, "cookie", Val::secret(cookies.join("; "), ""));
    }
    Ok(Request { method: ep.method.clone(), url, query, headers, body })
}
