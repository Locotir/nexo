use super::*;
use crate::spec::Options;

fn har() -> String {
    let h = |n: &str, v: &str| json!({ "name": n, "value": v });
    let get = |url: &str, body: &str| {
        json!({
            "_resourceType": "xhr",
            "request": { "method": "GET", "url": url, "headers": [h("authorization", "Bearer tkAAAA1111bbbbCCCC2222dddd")] },
            "response": { "status": 200, "headers": [], "content": { "mimeType": "application/json", "text": body } },
        })
    };
    let login = json!({
        "_resourceType": "xhr",
        "request": { "method": "POST", "url": "https://app.test/api/login", "headers": [],
            "postData": { "mimeType": "application/json", "text": "{\"email\":\"a@b.co\",\"password\":\"hunter2hunter2\"}" } },
        "response": { "status": 200, "headers": [], "content": { "mimeType": "application/json",
            "text": "{\"access_token\":\"tkAAAA1111bbbbCCCC2222dddd\"}" } },
    });
    json!({ "log": { "entries": [
            login,
            get("https://app.test/api/items?page=1", "{\"items\":[{\"id\":1,\"name\":\"a\"}],\"total\":3}"),
            get("https://app.test/api/items?page=2", "{\"items\":[{\"id\":2,\"name\":\"b\"}],\"total\":3}"),
            get("https://app.test/api/items/42", "{\"id\":42,\"name\":\"a\"}"),
            get("https://app.test/api/items/43", "{\"id\":43,\"name\":\"b\"}"),
        ] } })
    .to_string()
}

pub(crate) fn api() -> Api {
    crate::analyze_har(&har(), &Options::default()).unwrap()
}

#[test]
fn a_header_token_keeps_its_fingerprint_and_never_the_token() {
    let a = api();
    let token = "tkAAAA1111bbbbCCCC2222dddd";
    let fp = a.auth.iter().find_map(|x| x.fp).expect("the bearer has a fingerprint");
    assert_eq!(fp, crate::exchange::fingerprint(token));
    let text = to_text(&a);
    assert!(!text.contains(token));
    assert!(text.contains(&crate::exchange::fp_hex(&fp)));
    assert_eq!(from_text(&text).unwrap().auth, a.auth);
    assert_eq!(crate::exchange::fp_from_hex("zz"), None);
}

#[test]
fn a_map_survives_a_save_and_a_load() {
    let a = api();
    assert!(!a.endpoints.is_empty() && !a.auth.is_empty());
    let back = from_text(&to_text(&a)).unwrap();
    assert_eq!(back.hosts, a.hosts);
    assert_eq!(back.total, a.total);
    assert_eq!(back.dropped, a.dropped);
    assert_eq!(back.auth, a.auth);
    assert_eq!(back.endpoints.len(), a.endpoints.len());
    for (x, y) in a.endpoints.iter().zip(&back.endpoints) {
        assert_eq!((&x.id, &x.method, &x.origin, &x.path, &x.gql), (&y.id, &y.method, &y.origin, &y.path, &y.gql));
        assert_eq!(x.calls, y.calls);
        assert_eq!(x.paging, y.paging);
        assert_eq!(x.auth, y.auth);
        assert_eq!(x.example, y.example);
        assert_eq!(x.headers, y.headers);
        assert_eq!(x.path_params.len(), y.path_params.len());
        for (p, q) in x.query.iter().chain(&x.path_params).zip(y.query.iter().chain(&y.path_params)) {
            assert_eq!((&p.name, p.seen, &p.shape), (&q.name, q.seen, &q.shape));
        }
        assert_eq!(
            x.body.as_ref().map(|b| (&b.mime, &b.shape, b.non_json)),
            y.body.as_ref().map(|b| (&b.mime, &b.shape, b.non_json))
        );
        assert_eq!(x.responses.len(), y.responses.len());
        for (s, p) in &x.responses {
            let q = &y.responses[s];
            assert_eq!((&p.mime, &p.shape, p.non_json), (&q.mime, &q.shape, q.non_json));
        }
    }
}

#[test]
fn a_saved_map_holds_no_secret() {
    let t = to_text(&api());
    for secret in ["tkAAAA1111bbbbCCCC2222dddd", "hunter2hunter2"] {
        assert!(!t.contains(secret), "{secret} in {t}");
    }
}

#[test]
fn a_file_that_is_not_a_map_is_refused() {
    assert!(from_text("nope").is_err());
    assert!(from_text("{}").unwrap_err().contains("not a nexo api map"));
    assert!(from_text("{\"nexo_api_map\": 99}").unwrap_err().contains("newer"));
    let bad = json!({ "nexo_api_map": 1, "endpoints": [{ "id": "x", "method": "GET", "origin": "o", "path": "/", "auth": [3] }] });
    assert!(from_json(&bad).unwrap_err().contains("out of range"));
}
