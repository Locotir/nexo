use super::*;

// ---------------------------------------------------------------- parameters

/// What the person gives: `-p name=value` pairs and a whole `--body`.
#[derive(Debug, Clone, Default)]
pub struct Inputs {
    pub params: Vec<(String, String)>,
    pub body: Option<Value>,
}

/// Reads one `-p name=value`. A value written `@env:NAME` is read from that environment variable, so a password does
/// not have to be typed on the command line.
pub fn parse_param(arg: &str, lookup: &dyn Fn(&str) -> Option<String>) -> Result<(String, String), String> {
    let (name, value) = arg.split_once('=').ok_or_else(|| format!("-p {arg:?}: write name=value"))?;
    let name = name.trim();
    if name.is_empty() {
        return Err(format!("-p {arg:?}: the name is empty"));
    }
    match value.strip_prefix("@env:") {
        Some(var) => match lookup(var) {
            Some(v) => Ok((name.to_string(), v)),
            None => Err(format!("-p {name}: the variable {var} is not set")),
        },
        None => Ok((name.to_string(), value.to_string())),
    }
}

pub(super) enum Slot {
    Path(String),
    Query(String),
    Body(String),
}

/// The shape of the body, which for a GraphQL operation is the shape of its variables.
pub(super) fn body_shape(ep: &Endpoint) -> Option<&Shape> {
    ep.body.as_ref().map(|b| &b.shape).filter(|s| s.objects > 0)
}

pub(super) fn shape_at<'a>(s: &'a Shape, path: &str) -> Option<&'a Shape> {
    let mut cur = s;
    for part in path.split('.') {
        cur = cur.fields.get(part)?;
    }
    Some(cur)
}

/// The query names an endpoint's auth fills (`?api_key=`).
pub(super) fn auth_query_names<'a>(api: &'a Api, ep: &Endpoint) -> Vec<&'a str> {
    ep.auth
        .iter()
        .filter_map(|&i| match &api.auth.get(i)?.scheme {
            Scheme::ApiKeyQuery { name } => Some(name.as_str()),
            _ => None,
        })
        .collect()
}

pub(super) fn known_names(api: &Api, ep: &Endpoint) -> String {
    let skip = auth_query_names(api, ep);
    let mut names: Vec<String> = ep.path_params.iter().map(|p| format!("{} (path)", p.name)).collect();
    names.extend(ep.query.iter().filter(|p| !skip.contains(&p.name.as_str())).map(|p| format!("{} (query)", p.name)));
    if let Some(s) = body_shape(ep) {
        names.extend(s.fields.keys().map(|k| format!("{k} (body)")));
    }
    if names.is_empty() {
        "this endpoint takes no parameters (use query.NAME or body.NAME to add one)".to_string()
    } else {
        format!("this endpoint takes: {}", names.join(", "))
    }
}

pub(super) fn slot(api: &Api, ep: &Endpoint, name: &str) -> Result<Slot, String> {
    if let Some(r) = name.strip_prefix("query.") {
        return Ok(Slot::Query(r.to_string()));
    }
    if let Some(r) = name.strip_prefix("body.") {
        return Ok(Slot::Body(r.to_string()));
    }
    if ep.path_params.iter().any(|p| p.name == name) {
        return Ok(Slot::Path(name.to_string()));
    }
    if ep.query.iter().any(|p| p.name == name) {
        return Ok(Slot::Query(name.to_string()));
    }
    if body_shape(ep).is_some_and(|s| shape_at(s, name).is_some()) {
        return Ok(Slot::Body(name.to_string()));
    }
    Err(format!("unknown parameter {name:?}: {}", known_names(api, ep)))
}

/// The value of a body field, typed by what the map saw there: a number where only numbers were seen, a boolean, JSON
/// for an array or an object, a string otherwise.
pub(super) fn typed(shape: Option<&Shape>, raw: &str) -> Value {
    let text = || Value::String(raw.to_string());
    let Some(s) = shape else { return text() };
    if s.strs > 0 {
        return text();
    }
    if s.ints + s.nums > 0 && s.bools + s.arrays + s.objects == 0 {
        if let Ok(n) = raw.trim().parse::<i64>() {
            return Value::from(n);
        }
        if let Some(n) = raw.trim().parse::<f64>().ok().and_then(serde_json::Number::from_f64) {
            return Value::Number(n);
        }
    }
    if s.bools > 0 && s.ints + s.nums + s.arrays + s.objects == 0 {
        match raw.trim() {
            "true" => return Value::Bool(true),
            "false" => return Value::Bool(false),
            _ => {}
        }
    }
    if s.arrays + s.objects > 0 && s.ints + s.nums + s.bools == 0 {
        if let Ok(v) = serde_json::from_str::<Value>(raw) {
            return v;
        }
    }
    text()
}

pub(super) fn set_path(doc: &mut Value, path: &str, v: Value) -> Result<(), String> {
    let parts: Vec<&str> = path.split('.').collect();
    let mut cur = doc;
    for (i, part) in parts.iter().enumerate() {
        let Value::Object(m) = cur else {
            return Err(format!("cannot set {path}: the body is not a JSON object"));
        };
        if i + 1 == parts.len() {
            m.insert(part.to_string(), v);
            return Ok(());
        }
        cur = m.entry(part.to_string()).or_insert_with(|| Value::Object(Map::new()));
    }
    Ok(())
}

/// One example value of a shape for a message; none when it is a placeholder.
pub(super) fn example_of(s: &Shape) -> Option<String> {
    match s.example.as_ref()? {
        Value::String(t) if t == SECRET || t == "<opaque>" => None,
        Value::String(t) => Some(t.clone()),
        other => Some(other.to_string()),
    }
}

pub(super) fn describe_missing(name: &str, place: &str, s: &Shape) -> String {
    match example_of(s) {
        Some(e) => format!("{name} ({place}, e.g. {e})"),
        None => format!("{name} ({place})"),
    }
}

pub(super) fn enc_segment(s: &str) -> String {
    let mut out = String::new();
    for b in s.bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'~') {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}
