use super::*;

// ---------------------------------------------------------------- next steps of a call

/// A call that the answer just read makes possible.
#[derive(Debug, Clone, PartialEq)]
pub struct Next {
    pub kind: Kind,
    /// The endpoint ids it opens (one for a value, several for an auth link).
    pub to: Vec<String>,
    /// `-p` arguments with their values; empty for auth.
    pub params: Vec<(String, String)>,
    /// Where in this answer they come from (`items[].id`).
    pub from: String,
    /// The endpoint the answer came from.
    pub source: String,
    /// How often the link was seen in the capture.
    pub seen: usize,
}

/// What an answer makes possible: the steps (value steps first, the most seen first, then auth), and how many
/// candidate steps could not be made (a value that is not in this answer, a target with path parameters the answer
/// does not hold).
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Steps {
    pub list: Vec<Next>,
    pub skipped: usize,
}

/// The first value at a generalized path of an answer, or in its `Location`.
pub(super) fn value_at(body: Option<&Value>, location: Option<&str>, path: &str) -> Option<String> {
    if let Some(h) = path.strip_prefix("header:location") {
        let loc = location?;
        let u = url::Url::parse("http://relative.invalid/").and_then(|b| b.join(loc.trim())).ok()?;
        if let Some(n) = h.strip_prefix('#') {
            let n: usize = n.parse().ok()?;
            return u.path().split('/').filter(|s| !s.is_empty()).nth(n).map(decode);
        }
        let name = h.strip_prefix('?')?;
        if secret_param(name) || name.eq_ignore_ascii_case("code") {
            return None;
        }
        return u.query_pairs().find(|(k, _)| k == name).map(|(_, v)| v.into_owned());
    }
    let mut rest = path.strip_prefix('$')?;
    let mut cur = body?;
    while !rest.is_empty() {
        if let Some(r) = rest.strip_prefix("[]") {
            cur = cur.as_array()?.first()?;
            rest = r;
        } else {
            let r = rest.strip_prefix('.')?;
            let end = r.find(['.', '[']).unwrap_or(r.len());
            cur = cur.get(&r[..end])?;
            rest = &r[end..];
        }
    }
    match cur {
        Value::String(s) if !s.is_empty() => Some(s.clone()),
        Value::Number(n) => Some(n.to_string()),
        _ => None,
    }
}

/// The calls the answer of endpoint `id` makes possible, with the values filled in from `body` (an answer already
/// scrubbed of secrets) and `location`. A secret is never a value here: an auth link says where the secret comes from.
pub fn next(api: &Api, id: &str, body: Option<&Value>, location: Option<&str>) -> Steps {
    let mut steps = Steps::default();
    let mut by: IndexMap<String, Next> = IndexMap::new();
    let mut auth: IndexMap<String, Next> = IndexMap::new();
    for l in api.links.iter().filter(|l| l.from == id) {
        if l.kind == Kind::Auth {
            let n = auth.entry(l.path.clone()).or_insert_with(|| Next {
                kind: Kind::Auth,
                to: Vec::new(),
                params: Vec::new(),
                from: short(&l.path),
                source: id.to_string(),
                seen: 0,
            });
            if !n.to.contains(&l.to) {
                n.to.push(l.to.clone());
            }
            n.seen += l.seen;
            continue;
        }
        let key_secret = l.path.rsplit('.').next().is_some_and(secret_name);
        let value = value_at(body, location, &l.path).filter(|v| v != SECRET && !key_secret);
        let arg = match l.place {
            Place::Path | Place::Query => Some(l.arg()),
            Place::Body if !l.param.contains("[]") => Some(l.arg()),
            _ => None,
        };
        let (Some(value), Some(arg)) = (value, arg) else {
            steps.skipped += 1;
            continue;
        };
        let n = by.entry(l.to.clone()).or_insert_with(|| Next {
            kind: Kind::Value,
            to: vec![l.to.clone()],
            params: Vec::new(),
            from: l.from_short(),
            source: id.to_string(),
            seen: 0,
        });
        if !n.params.iter().any(|(a, _)| *a == arg) {
            n.params.push((arg, value));
            n.seen += l.seen;
        }
    }
    let mut values: Vec<Next> = Vec::new();
    for (to, n) in by {
        let covered = find_ep(api, &to)
            .map(|e| e.path_params.iter().all(|p| n.params.iter().any(|(a, _)| *a == p.name)))
            .unwrap_or(false);
        if covered {
            values.push(n);
        } else {
            steps.skipped += 1;
        }
    }
    values.sort_by_key(|n| std::cmp::Reverse(n.seen));
    steps.list = values;
    steps.list.extend(auth.into_values());
    steps
}
