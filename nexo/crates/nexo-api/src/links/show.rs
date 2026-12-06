use super::*;

// ---------------------------------------------------------------- showing them

pub(super) fn find_ep<'a>(api: &'a Api, id: &str) -> Option<&'a Endpoint> {
    api.endpoints.iter().find(|e| e.id == id)
}

/// `GET /api/items`.
pub(super) fn name_of(api: &Api, id: &str) -> String {
    find_ep(api, id).map(|e| format!("{} {}", e.method, e.path)).unwrap_or_else(|| id.to_string())
}

/// `item_id from GET /api/items items[].id; auth from POST /api/login access_token`, for the summary: one short
/// line for an endpoint, `None` when nothing feeds it.
pub fn endpoint_line(api: &Api, e: &Endpoint) -> Option<String> {
    let mut seen: Vec<String> = Vec::new();
    for l in api.links.iter().filter(|l| l.to == e.id) {
        let label = if l.kind == Kind::Auth { "auth".to_string() } else { l.arg() };
        let item = format!("{label} from {} {}", name_of(api, &l.from), l.from_short());
        if !seen.contains(&item) {
            seen.push(item);
        }
    }
    if seen.is_empty() {
        return None;
    }
    let more = seen.len().saturating_sub(MAX_LINE);
    seen.truncate(MAX_LINE);
    let tail = if more > 0 { format!("; …+{more}") } else { String::new() };
    Some(format!("  links: {}{}", seen.join("; "), tail))
}

/// How many candidate links were dropped, with the reasons: `3 ignored (2 small number, 1 echo)`.
pub fn ignored_text(api: &Api) -> String {
    let total: usize = api.links_ignored.values().sum();
    if total == 0 {
        return "0 ignored".to_string();
    }
    let by: Vec<String> = api.links_ignored.iter().map(|(r, n)| format!("{n} {r}")).collect();
    format!("{total} ignored ({})", by.join(", "))
}

/// The line of the summary header: `links: 4 found (1 auth), 3 ignored (2 small number, 1 echo)`; empty when the
/// capture gave neither.
pub fn header_line(api: &Api) -> String {
    if api.links.is_empty() && api.links_ignored.is_empty() {
        return String::new();
    }
    let auth = api.links.iter().filter(|l| l.kind == Kind::Auth).count();
    format!("links: {} found ({} auth), {}\n", api.links.len(), auth, ignored_text(api))
}

/// The chains of a map as text: how to log in and what the token opens, what a list hands to a detail call, how a
/// list pages, and how many candidates were dropped.
pub fn flows(api: &Api) -> String {
    let mut out = format!("flows: {} links, {}\n", api.links.len(), ignored_text(api));
    let mut groups: IndexMap<(Kind, String, String), Vec<&Link>> = IndexMap::new();
    for l in &api.links {
        groups.entry((l.kind, l.from.clone(), l.path.clone())).or_default().push(l);
    }
    let mut any = false;
    for kind in [Kind::Auth, Kind::Value] {
        for ((k, from, path), ls) in &groups {
            if *k != kind {
                continue;
            }
            any = true;
            let mut to: Vec<String> = Vec::new();
            for l in ls {
                let item = if kind == Kind::Auth {
                    format!("{} (x{})", find_ep(api, &l.to).map(|e| e.id.as_str()).unwrap_or(&l.to), l.seen)
                } else {
                    format!("{} {} ({} x{})", name_of(api, &l.to), l.place.name(), l.arg(), l.seen)
                };
                if !to.contains(&item) {
                    to.push(item);
                }
            }
            let more = to.len().saturating_sub(MAX_FLOW);
            to.truncate(MAX_FLOW);
            let tail = if more > 0 { format!(", …+{more}") } else { String::new() };
            let label = match kind {
                Kind::Auth => "login -> token -> calls",
                Kind::Value if path.starts_with("header:") => "created -> item",
                Kind::Value if path.contains("[]") => "list -> item",
                Kind::Value => "value -> call",
            };
            out.push_str(&format!("{label}: {} {} -> {}{}\n", name_of(api, from), short(path), to.join(", "), tail));
        }
    }
    for e in &api.endpoints {
        if let Some(p) = &e.paging {
            any = true;
            out.push_str(&format!("page -> next: {} {}: {}\n", e.method, e.path, p.describe()));
        }
    }
    if !any {
        out.push_str("no chains found\n");
    }
    out
}
