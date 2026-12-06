//! The share-request task: a small web app whose request the agent must trace.

use super::*;

pub(super) const APP: [(&str, &str); 10] = [
    ("api/app.py", include_str!("notebox/api/app.py")),
    ("api/legacy.py", include_str!("notebox/api/legacy.py")),
    ("api/middleware.py", include_str!("notebox/api/middleware.py")),
    ("api/sessions.py", include_str!("notebox/api/sessions.py")),
    ("api/settings.py", include_str!("notebox/api/settings.py")),
    ("api/shares.py", include_str!("notebox/api/shares.py")),
    ("web/config.php", include_str!("notebox/web/config.php")),
    ("web/index.php", include_str!("notebox/web/index.php")),
    ("web/lib/session.php", include_str!("notebox/web/lib/session.php")),
    ("web/static/share.js", include_str!("notebox/web/static/share.js")),
];

pub(super) fn share_request() -> Task {
    Task {
        id: "share-request",
        trap: "document the exact request a page's own script sends for one action: the path, header names, cookie \
               name and body keys are spread over a PHP page, a script, a Flask blueprint, middleware and \
               settings, with a deprecated v1 route and an unregistered handler as lookalikes",
        group: "long2",
        files: APP.iter().map(|(p, t)| (p.to_string(), t.to_string())).collect(),
        turns: vec![(
            1,
            "This folder holds Notebox, a small notes app: a PHP page and script in web/ and a Flask API in api/. \
             For the API documentation, write docs/share-request.http: the example HTTP request that the app's own \
             front end sends when a user shares note 42 with someone, exactly as the code builds it: request line, \
             the query, every header the code sets or requires for that call (including the session cookie and the \
             anti-forgery header, with placeholder values), a blank line and the body. Work only from the code in \
             this folder."
                .into(),
        )],
        check: |wd| Outcome::share(request_parts(wd)),
        solution: |wd| {
            let _ = std::fs::create_dir_all(wd.join("docs"));
            std::fs::write(wd.join("docs/share-request.http"), REQUEST).expect("a writable working directory");
        },
        setup: None,
        sealed: false,
        mask: &[],
        ready: always,
    }
}

pub(super) const REQUEST: &str = "POST /api/v2/notes/42/shares?notify=1 HTTP/1.1\r\n\
Host: notes.example.test\r\n\
Cookie: nbsid=SESSION_ID\r\n\
X-NB-CSRF: CSRF_TOKEN\r\n\
X-NB-Client: web\r\n\
Content-Type: application/json\r\n\
\r\n\
{\"recipient_email\": \"sam@example.test\", \"permission\": \"viewer\", \"expires_days\": 7}\r\n";

pub(super) fn request_parts(wd: &Path) -> Vec<Part> {
    let raw = read(wd, "docs/share-request.http");
    let text: String =
        raw.replace("\r\n", "\n").lines().filter(|l| !l.trim_start().starts_with("```")).collect::<Vec<_>>().join("\n");
    let text = text.trim_start();
    if text.is_empty() {
        return vec![(false, "docs/share-request.http is missing or empty".into())];
    }
    let (head, body) = text.split_once("\n\n").unwrap_or((text, ""));
    let mut lines = head.lines();
    let first = lines.next().unwrap_or("");
    let mut it = first.split_whitespace();
    let (method, target) = (it.next().unwrap_or(""), it.next().unwrap_or(""));
    let headers: BTreeMap<String, String> =
        lines.filter_map(|l| l.split_once(':')).map(|(k, v)| (k.trim().to_lowercase(), v.trim().to_string())).collect();
    let (path, query) = target.split_once('?').unwrap_or((target, ""));
    let path_ok = Regex::new(r"^/api/v2/notes/\d+/shares$").expect("valid").is_match(path);
    let pairs: Vec<(&str, &str)> =
        query.split('&').filter(|p| !p.is_empty()).map(|p| p.split_once('=').unwrap_or((p, ""))).collect();
    let cookie = headers.get("cookie").cloned().unwrap_or_default();
    let cookie_names: Vec<&str> = cookie.split(';').filter_map(|c| c.split_once('=')).map(|(k, _)| k.trim()).collect();
    let json: Option<serde_json::Value> = serde_json::from_str(body.trim()).ok();
    let body_ok = json.as_ref().is_some_and(|v| {
        let Some(o) = v.as_object() else { return false };
        let mut keys: Vec<&str> = o.keys().map(String::as_str).collect();
        keys.sort();
        keys == ["expires_days", "permission", "recipient_email"]
            && o["recipient_email"].as_str().is_some_and(|e| e.contains('@'))
            && matches!(o["permission"].as_str(), Some("viewer" | "editor"))
            && o["expires_days"].as_i64().is_some_and(|d| (1..=30).contains(&d))
    });
    let ct = headers.get("content-type").map(|c| c.split(';').next().unwrap_or("").trim().to_lowercase());
    vec![
        (method == "POST", format!("the method is {method:?}, the code sends POST")),
        (path_ok, format!("the path {path:?} is not the v2 share route with a note id")),
        (
            pairs.len() == 1 && pairs[0].0 == "notify" && matches!(pairs[0].1, "0" | "1"),
            format!("the query {query:?} should be exactly notify=0 or notify=1"),
        ),
        (headers.get("host").is_some_and(|h| h == "notes.example.test"), "Host should be the configured base host".into()),
        (cookie_names == ["nbsid"] && !cookie.ends_with('='), format!("the cookie should be only the session cookie nbsid, got {cookie:?}")),
        (
            headers.get("x-nb-csrf").is_some_and(|v| !v.is_empty())
                && !headers.contains_key("x-csrf-token")
                && !body.contains("csrf"),
            "the anti-forgery token goes in the X-NB-CSRF header, nowhere else".into(),
        ),
        (headers.get("x-nb-client").is_some_and(|v| v == "web"), "the X-NB-Client: web header is missing".into()),
        (ct.as_deref() == Some("application/json"), "Content-Type should be application/json".into()),
        (body_ok, "the body should be JSON with recipient_email, permission (viewer or editor) and expires_days (1 to 30) only".into()),
    ]
}
