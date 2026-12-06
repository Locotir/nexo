use super::*;
use crate::spec::Options;

const TOKEN: &str = "tkAAAA1111bbbbCCCC2222dddd";
const PASSWORD: &str = "hunter2hunter2";

/// A HAR of `(method, url, request headers, request body, status, response body)`.
#[allow(clippy::type_complexity)]
fn har(list: &[(&str, &str, &[(&str, &str)], Option<&str>, u16, &str)]) -> String {
    let entries: Vec<Value> = list
        .iter()
        .map(|(method, url, headers, body, status, resp)| {
            let hs: Vec<Value> = headers.iter().map(|(n, v)| json!({ "name": n, "value": v })).collect();
            let mut request = json!({ "method": method, "url": url, "headers": hs });
            if let Some(b) = body {
                request["postData"] = json!({ "mimeType": "application/json", "text": b });
            }
            json!({
                "_resourceType": "xhr",
                "request": request,
                "response": { "status": status, "headers": [],
                    "content": { "mimeType": "application/json", "text": resp } },
            })
        })
        .collect();
    json!({ "log": { "entries": entries } }).to_string()
}

fn analyze(text: &str) -> Api {
    crate::analyze_har(text, &Options::default()).unwrap()
}

fn list_detail() -> Api {
    analyze(&har(&[
        (
            "GET",
            "https://shop.test/api/items?limit=10",
            &[],
            None,
            200,
            r#"{"items":[{"id":4711,"name":"Lamp"},{"id":4712,"name":"Desk"}],"total":2}"#,
        ),
        ("GET", "https://shop.test/api/items/4711", &[], None, 200, r#"{"id":4711,"name":"Lamp","price":12}"#),
        ("GET", "https://shop.test/api/items/4712", &[], None, 200, r#"{"id":4712,"name":"Desk","price":80}"#),
    ]))
}

#[test]
fn a_list_hands_its_ids_to_the_detail_call() {
    let api = list_detail();
    let l = api.links.iter().find(|l| l.to == "get_api_items_item_id").expect("a link to the detail");
    assert_eq!((l.kind, l.from.as_str(), l.path.as_str()), (Kind::Value, "get_api_items", "$.items[].id"));
    assert_eq!((l.place, l.param.as_str(), l.seen, l.first), (Place::Path, "item_id", 2, 1));
    // the detail call only echoes the id it was given, so it is not a source
    assert!(api.links.iter().all(|l| l.from != "get_api_items_item_id"), "{:?}", api.links);
    let line = endpoint_line(&api, find_ep(&api, "get_api_items_item_id").unwrap()).unwrap();
    assert_eq!(line, "  links: item_id from GET /api/items items[].id");
}

#[test]
fn a_logins_token_is_an_auth_link_and_no_value_is_kept() {
    let bearer = format!("Bearer {TOKEN}");
    let login = format!(r#"{{"email":"ann@example.com","password":"{PASSWORD}"}}"#);
    let resp = format!(r#"{{"access_token":"{TOKEN}","user":{{"name":"Ann"}}}}"#);
    let h: &[(&str, &str)] = &[("authorization", bearer.as_str())];
    let api = analyze(&har(&[
        ("POST", "https://app.test/api/login", &[], Some(login.as_str()), 200, resp.as_str()),
        ("GET", "https://app.test/api/me", h, None, 200, r#"{"name":"Ann"}"#),
        ("GET", "https://app.test/api/orders", h, None, 200, r#"{"orders":[]}"#),
    ]));
    let auth: Vec<&Link> = api.links.iter().filter(|l| l.kind == Kind::Auth).collect();
    assert_eq!(auth.len(), 2, "{:?}", api.links);
    for l in &auth {
        assert_eq!((l.from.as_str(), l.path.as_str()), ("post_api_login", "$.access_token"));
        assert_eq!((l.place, l.param.as_str()), (Place::Header, "authorization"));
    }
    // nothing that prints holds the token or the password
    let steps = next(&api, "post_api_login", Some(&json!({"access_token": SECRET})), None);
    let outs = [
        format!("{:?}", api.links),
        crate::store::to_text(&api),
        crate::summary::render(&api, 6000),
        flows(&api),
        openapi_text(&api),
        format!("{steps:?}"),
    ];
    for out in &outs {
        for secret in [TOKEN, PASSWORD] {
            assert!(!out.contains(secret), "{secret} leaked in {out}");
        }
    }
    assert_eq!(steps.list.len(), 1);
    assert_eq!(steps.list[0].kind, Kind::Auth);
    assert!(steps.list[0].params.is_empty());
    assert!(flows(&api).contains("login -> token -> calls: POST /api/login access_token -> get_api_me (x1)"));
}

fn openapi_text(api: &Api) -> String {
    crate::openapi::to_openapi(api, "t").to_string()
}

#[test]
fn a_cursor_goes_from_a_page_to_the_next_request_of_the_same_endpoint() {
    let api = analyze(&har(&[
        (
            "GET",
            "https://app.test/api/feed?limit=20",
            &[],
            None,
            200,
            r#"{"items":[{"id":5001},{"id":5002}],"next_cursor":"cur_page2_aB3x"}"#,
        ),
        (
            "GET",
            "https://app.test/api/feed?limit=20&cursor=cur_page2_aB3x",
            &[],
            None,
            200,
            r#"{"items":[{"id":5003}],"next_cursor":"cur_page3_zZ9q"}"#,
        ),
        (
            "GET",
            "https://app.test/api/feed?limit=20&cursor=cur_page3_zZ9q",
            &[],
            None,
            200,
            r#"{"items":[],"next_cursor":null}"#,
        ),
    ]));
    let l = api.links.iter().find(|l| l.param == "cursor").expect("a cursor link");
    assert_eq!((l.from.as_str(), l.to.as_str(), l.path.as_str()), ("get_api_feed", "get_api_feed", "$.next_cursor"));
    assert_eq!((l.place, l.seen, l.first), (Place::Query, 2, 1));
    assert!(flows(&api).contains("page -> next: GET /api/feed"), "{}", flows(&api));
    let steps = next(&api, "get_api_feed", Some(&json!({"items": [], "next_cursor": "cur_page4_q"})), None);
    assert_eq!(steps.list.len(), 1);
    assert_eq!(steps.list[0].params, vec![("cursor".to_string(), "cur_page4_q".to_string())]);
}

#[test]
fn a_false_link_is_ignored_and_counted() {
    let api = analyze(&har(&[
        ("GET", "https://app.test/api/stats", &[], None, 200, r#"{"count":1,"active":true}"#),
        ("GET", "https://app.test/api/search?page=1&flag=true", &[], None, 200, r#"{"results":[]}"#),
    ]));
    assert!(api.links.is_empty(), "{:?}", api.links);
    assert_eq!(api.links_ignored.get("small number"), Some(&1), "{:?}", api.links_ignored);
    assert_eq!(api.links_ignored.get("boolean"), Some(&1), "{:?}", api.links_ignored);
    assert_eq!(ignored_text(&api), "2 ignored (1 boolean, 1 small number)");
    assert!(crate::summary::render(&api, 3000).contains("links: 0 found (0 auth), 2 ignored"));
}

#[test]
fn a_small_number_is_a_link_when_its_field_is_an_id() {
    let api = analyze(&har(&[
        ("GET", "https://app.test/api/teams", &[], None, 200, r#"{"teams":[{"id":7,"name":"red"}]}"#),
        ("GET", "https://app.test/api/teams/7", &[], None, 200, r#"{"id":7,"name":"red"}"#),
    ]));
    assert!(api.links.iter().any(|l| l.from == "get_api_teams" && l.param.ends_with("id")), "{:?}", api.links);
}

#[test]
fn links_survive_a_save_and_an_old_map_without_them_still_loads() {
    let api = list_detail();
    let text = crate::store::to_text(&api);
    let back = crate::store::from_text(&text).unwrap();
    assert_eq!(back.links, api.links);
    assert_eq!(back.links_ignored, api.links_ignored);
    let mut v: Value = serde_json::from_str(&text).unwrap();
    let o = v.as_object_mut().unwrap();
    o.remove("links");
    o.remove("links_ignored");
    let old = crate::store::from_json(&v).unwrap();
    assert!(old.links.is_empty() && old.links_ignored.is_empty());
    assert!(!crate::summary::render(&old, 3000).contains("links:"));
}

#[test]
fn openapi_has_link_objects_on_the_source_response() {
    let oa = crate::openapi::to_openapi(&list_detail(), "t");
    let link = &oa["paths"]["/api/items"]["get"]["responses"]["200"]["links"]["get_api_items_item_id"];
    assert_eq!(link["operationId"], "get_api_items_item_id");
    assert_eq!(link["parameters"]["path.item_id"], "$response.body#/items/0/id");
}

#[test]
fn the_summary_says_where_the_values_of_an_endpoint_come_from() {
    let s = crate::summary::render(&list_detail(), 4000);
    assert!(s.contains("item_id from GET /api/items items[].id"), "{s}");
    assert!(s.contains("links: 1 found (0 auth), 0 ignored"), "{s}");
}

#[test]
fn the_next_steps_fill_the_value_in_and_skip_what_the_answer_lacks() {
    let api = list_detail();
    let body = json!({"items": [{"id": 9001, "name": "x"}], "total": 1});
    let steps = next(&api, "get_api_items", Some(&body), None);
    assert_eq!(steps.list.len(), 1);
    assert_eq!(steps.list[0].to, vec!["get_api_items_item_id".to_string()]);
    assert_eq!(steps.list[0].params, vec![("item_id".to_string(), "9001".to_string())]);
    let empty = next(&api, "get_api_items", Some(&json!({"items": []})), None);
    assert!(empty.list.is_empty());
    assert_eq!(empty.skipped, 1);
}

#[test]
fn a_created_resource_hands_its_location_to_the_next_call() {
    let (ok, resp) = (json!({}).to_string(), r#"{"ok":true}"#);
    let mut text: Value = serde_json::from_str(&har(&[
        ("POST", "https://app.test/api/notes", &[], Some(ok.as_str()), 201, resp),
        ("GET", "https://app.test/api/notes/note-48213", &[], None, 200, r#"{"title":"hi"}"#),
        ("GET", "https://app.test/api/notes/note-48214", &[], None, 200, r#"{"title":"yo"}"#),
    ]))
    .unwrap();
    text["log"]["entries"][0]["response"]["headers"] =
        json!([{ "name": "Location", "value": "/api/notes/note-48213" }]);
    let api = analyze(&text.to_string());
    let l = api.links.iter().find(|l| l.path.starts_with("header:location")).expect("a link from the location");
    assert_eq!((l.from.as_str(), l.place, l.param.as_str()), ("post_api_notes", Place::Path, "note_id"));
    assert_eq!(l.path, "header:location#2");
    let steps = next(&api, "post_api_notes", None, Some("/api/notes/note-48299"));
    assert_eq!(steps.list[0].params[0].1, "note-48299");
}
