use super::*;

// ---------------------------------------------------------------- text

/// Whether a text from the map may be written out: not a marker and not token-like.
pub fn safe(s: &str) -> bool {
    !s.contains("<secret>") && !s.contains("<opaque>") && !opaque(s)
}

/// One line of plain text for a comment: markers become `?`, line breaks and control characters a space.
pub fn clean(s: &str) -> String {
    let s = s.replace("<secret>", "?").replace("<opaque>", "?").replace("*/", "* /");
    let mut out = String::new();
    for c in s.chars() {
        let c = if c.is_control() { ' ' } else { c };
        if c == ' ' && out.ends_with(' ') {
            continue;
        }
        out.push(c);
    }
    out.trim().to_string()
}

/// A string literal of JavaScript or Python (JSON is both).
pub fn lit(s: &str) -> String {
    serde_json::to_string(s).unwrap_or_else(|_| "\"\"".to_string())
}

/// A POSIX shell word in single quotes.
pub fn shq(s: &str) -> String {
    format!("'{}'", s.replace('\'', "'\\''"))
}

/// The header comment all three languages open with. `c` is the comment prefix; `how` says what the file is.
pub fn header(m: &Model, c: &str, names: &[Names], how: &str) -> String {
    let mut out = String::new();
    let mut line = |s: String| {
        out.push_str(c);
        if !s.is_empty() {
            out.push(' ');
            out.push_str(&s);
        }
        out.push('\n');
    };
    line(format!("nexo api client: {how}"));
    line(format!("Written by `nexo api client` on {}. It needs nothing from nexo to run.", m.date));
    line(format!("Origin: {}", m.origins.iter().map(|o| clean(o)).collect::<Vec<_>>().join(", ")));
    line("Operations (the names `nexo api call MAP NAME` takes):".to_string());
    for (o, n) in m.ops.iter().zip(names) {
        let mut s = format!("  {}: {} {}", n.func, o.method, clean(&o.path));
        if let Some(g) = &o.gql {
            s.push_str(&format!(" (GraphQL {})", clean(&g.kind)));
        }
        if let Some(p) = &n.pages {
            s.push_str(&format!("; all pages: {p}"));
        }
        line(s);
    }
    line(String::new());
    if m.slots.is_empty() {
        line("No credentials were seen on these operations.".to_string());
    } else {
        line("Secrets come only from environment variables, read when a call runs; none is written here:".to_string());
        for s in &m.slots {
            let mut t = format!("  {}: {}", s.env, s.what());
            if let Some(src) = &s.source {
                t.push_str(&format!(" (in the capture: {src})"));
            }
            line(t);
        }
    }
    for ch in &m.channels {
        line(format!("Channel {ch} is not in this client; follow it with `nexo api watch MAP ID --for 60s`."));
    }
    line("Every call times out after 30 s, sends a User-Agent naming nexo, and retries once on 429 (Retry-After, at most 30 s).".to_string());
    out
}

/// The comment lines that describe one operation (without the comment prefix).
pub fn notes(o: &Op, env: &dyn Fn(&str) -> String) -> Vec<String> {
    let mut out = Vec::new();
    let mut first = format!("{} {}", o.method, clean(&o.path));
    if let Some(g) = &o.gql {
        first.push_str(&format!(" (GraphQL {}", clean(&g.kind)));
        if let Some(n) = &g.operation {
            first.push_str(&format!(" {}", clean(n)));
        }
        first.push(')');
    }
    out.push(first);
    if !o.path_args.is_empty() {
        out.push(format!("path: {}", o.path_args.iter().map(|n| clean(n)).collect::<Vec<_>>().join(", ")));
    }
    if !o.query.is_empty() {
        let l: Vec<String> = o.query.iter().map(field_note).collect();
        out.push(format!("query: {}  (* required)", l.join(", ")));
    }
    if let Some(b) = &o.body {
        let what = if o.gql.is_some() { "variables" } else { "body" };
        if b.sketch.is_empty() {
            out.push(format!("{what} ({})", b.mime));
        } else {
            out.push(format!("{what} ({}): {}", b.mime, b.sketch));
        }
    }
    if !o.response_sketch.is_empty() {
        out.push(format!("returns: {}", o.response_sketch));
    }
    if let Some(p) = &o.pager {
        out.push(format!("paging: {}", p.text));
    }
    if !o.auth.is_empty() {
        let l: Vec<String> = o.auth.iter().map(|a| env(a)).collect();
        out.push(format!("reads: {}", l.join(", ")));
    }
    out
}

pub(super) fn field_note(f: &Field) -> String {
    let star = if f.required { "*" } else { "" };
    if f.note.is_empty() {
        format!("{}{star}", clean(&f.name))
    } else {
        format!("{}{star} ({})", clean(&f.name), f.note)
    }
}

/// Where a paging parameter goes in the generated runtimes: `query` or `body`; a GraphQL variable is a field of the
/// body's `variables`.
pub fn place_path(t: &Target) -> (&'static str, Vec<String>) {
    match t {
        Target::Query(n) => ("query", vec![n.clone()]),
        Target::Body(p) => ("body", p.clone()),
        Target::Var(p) => {
            let mut v = vec!["variables".to_string()];
            v.extend(p.iter().cloned());
            ("body", v)
        }
    }
}

/// A JSON array of strings (valid in JavaScript and Python).
pub fn json_arr(v: &[String]) -> String {
    serde_json::to_string(v).unwrap_or_else(|_| "[]".to_string())
}
