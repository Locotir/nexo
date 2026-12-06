use super::*;

// ---------------------------------------------------------------- OpenAPI

/// `$.items[].id` as the JSON pointer `/items/0/id` (the first item).
pub(super) fn pointer(path: &str) -> String {
    let mut out = String::new();
    for part in short(path).split('.') {
        let (name, arrays) = match part.find('[') {
            Some(i) => (&part[..i], part[i..].matches("[]").count()),
            None => (part, 0),
        };
        if !name.is_empty() {
            out.push('/');
            out.push_str(&name.replace('~', "~0").replace('/', "~1"));
        }
        for _ in 0..arrays {
            out.push_str("/0");
        }
    }
    out
}

/// A runtime expression for where a link's value is in the response.
pub(super) fn expression(l: &Link) -> String {
    if let Some(h) = l.path.strip_prefix("header:") {
        let name = h.split(['#', '?']).next().unwrap_or(h);
        return format!("$response.header.{name}");
    }
    if l.path.starts_with("cookie:") {
        return "$response.header.set-cookie".to_string();
    }
    format!("$response.body#{}", pointer(&l.path))
}

pub(super) fn component_name(s: &str) -> String {
    s.chars().map(|c| if c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_') { c } else { '_' }).collect()
}

/// The OpenAPI Link Objects of one endpoint's responses: (status, name, object). They go on the response the value
/// was seen in.
pub fn openapi(api: &Api, e: &Endpoint) -> Vec<(u16, String, Value)> {
    let mut out: Vec<(u16, String, Value)> = Vec::new();
    for l in api.links.iter().filter(|l| l.from == e.id) {
        let base = if l.kind == Kind::Auth { format!("auth_{}", l.to) } else { l.to.clone() };
        let mut name = component_name(&base);
        if out.iter().any(|(s, n, _)| *s == l.status && *n == name) {
            name = component_name(&format!("{base}_{}", l.param));
        }
        let mut n = 2;
        let stem = name.clone();
        while out.iter().any(|(s, x, _)| *s == l.status && *x == name) {
            name = format!("{stem}_{n}");
            n += 1;
        }
        let expr = expression(l);
        let mut o = Map::new();
        o.insert("operationId".into(), json!(l.to));
        match l.place {
            Place::Body => {
                o.insert("x-nexo-body".into(), json!({ (l.param.clone()): expr }));
            }
            p => {
                o.insert("parameters".into(), json!({ (format!("{}.{}", p.name(), l.param)): expr }));
            }
        }
        let mut note = format!("seen {} time{}", l.seen, if l.seen == 1 { "" } else { "s" });
        if let Some((_, seg)) = l.path.split_once('#') {
            note.push_str(&format!("; path segment {seg} of the location"));
        } else if let Some((_, q)) = l.path.split_once('?') {
            note.push_str(&format!("; query value {q} of the location"));
        }
        o.insert("description".into(), json!(note));
        o.insert("x-nexo-kind".into(), json!(l.kind.name()));
        out.push((l.status, name, Value::Object(o)));
    }
    out
}
