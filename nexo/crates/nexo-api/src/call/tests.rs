use super::*;
use crate::store::tests::api;
use serde_json::json;

fn inputs(pairs: &[(&str, &str)]) -> Inputs {
    Inputs { params: pairs.iter().map(|(k, v)| (k.to_string(), v.to_string())).collect(), body: None }
}

#[test]
fn an_endpoint_is_found_by_id_by_method_and_path_or_by_a_real_path() {
    let a = api();
    assert_eq!(find(&a, "get_api_items").unwrap().path, "/api/items");
    assert_eq!(find(&a, "GET /api/items").unwrap().id, "get_api_items");
    assert_eq!(find(&a, "get /api/items/{item_id}").unwrap().id, "get_api_items_item_id");
    assert_eq!(find(&a, "GET /api/items/99").unwrap().id, "get_api_items_item_id");
    assert_eq!(find(&a, "POST /api/login").unwrap().id, "post_api_login");
    let e = find(&a, "nope").unwrap_err();
    assert!(e.contains("get_api_items") && e.contains("no endpoint"), "{e}");
    assert!(find(&a, "DELETE /api/items").is_err());
}

#[test]
fn path_and_query_are_filled_from_params() {
    let a = api();
    let ep = find(&a, "get_api_items_item_id").unwrap();
    let r = build(&a, ep, &inputs(&[("item_id", "a b/1")]), &[]).unwrap();
    assert_eq!(r.url, "https://app.test/api/items/a%20b%2F1");
    let ep = find(&a, "get_api_items").unwrap();
    let r = build(&a, ep, &inputs(&[("page", "3")]), &[]).unwrap();
    assert_eq!(r.render().lines().next(), Some("GET https://app.test/api/items?page=3"));
    assert!(r.body.is_none());
}

#[test]
fn missing_required_params_are_listed_with_their_examples() {
    let a = api();
    let e = build(&a, find(&a, "get_api_items_item_id").unwrap(), &inputs(&[]), &[]).unwrap_err();
    assert!(e.contains("missing required parameters: item_id (path, e.g. 42)"), "{e}");
    let e = build(&a, find(&a, "get_api_items").unwrap(), &inputs(&[]), &[]).unwrap_err();
    assert!(e.contains("page (query, e.g. 1)"), "{e}");
    let e = build(&a, find(&a, "post_api_login").unwrap(), &inputs(&[("email", "a@b.co")]), &[]).unwrap_err();
    assert!(e.contains("password (body") && !e.contains("email (body"), "{e}");
    let e = build(&a, find(&a, "get_api_items").unwrap(), &inputs(&[("nope", "1")]), &[]).unwrap_err();
    assert!(e.contains("unknown parameter") && e.contains("page (query)"), "{e}");
}

#[test]
fn body_fields_come_from_params_or_a_whole_body() {
    let a = api();
    let ep = find(&a, "post_api_login").unwrap();
    let r = build(&a, ep, &inputs(&[("email", "a@b.co"), ("password", "pw-1")]), &[]).unwrap();
    let b = r.body.as_ref().unwrap();
    assert_eq!(b.wire(), r#"{"email":"a@b.co","password":"pw-1"}"#);
    let whole = Inputs { params: vec![], body: Some(json!({"email": "x@y.zz", "password": "p"})) };
    assert!(build(&a, ep, &whole, &[]).is_ok());
    let partial = Inputs { params: vec![], body: Some(json!({"email": "x@y.zz"})) };
    assert!(build(&a, ep, &partial, &[]).unwrap_err().contains("password"));
}

#[test]
fn a_dry_run_shows_secret_and_never_the_value() {
    let a = api();
    let ep = find(&a, "get_api_items").unwrap();
    let var = "NEXO_API_TEST_TOKEN_9F3A7C1B";
    let value = "tok-9f3a7c1b-real-value";
    std::env::set_var(var, value);
    let lookup = |n: &str| std::env::var(n).ok();
    let explicit = auth_map(&a, &[format!("bearer={var}")]).unwrap();
    let (found, missing) = auth_values(&a, ep, &explicit, &BTreeMap::new(), &lookup);
    assert!(missing.is_empty() || !missing.contains(&var.to_string()), "{missing:?}");
    assert_eq!(found.len(), 1);
    let r = build(&a, ep, &inputs(&[("page", "1")]), &found).unwrap();
    let text = r.render();
    assert!(text.contains("authorization: Bearer <secret>"), "{text}");
    assert!(!text.contains(value) && !format!("{r:?}").contains(value), "{text}");
    assert_eq!(r.headers.iter().find(|(n, _)| n == "authorization").unwrap().1.reveal(), format!("Bearer {value}"));
    std::env::remove_var(var);
}

#[test]
fn a_secret_named_body_field_is_hidden_in_the_render() {
    let a = api();
    let ep = find(&a, "post_api_login").unwrap();
    let r = build(&a, ep, &inputs(&[("email", "a@b.co"), ("password", "pw-unique-7731")]), &[]).unwrap();
    let text = r.render();
    assert!(text.contains(r#""password":"<secret>""#) && !text.contains("pw-unique-7731"), "{text}");
    assert!(!format!("{r:?}").contains("pw-unique-7731"));
}

#[test]
fn auth_names_env_names_and_logins() {
    let a = api();
    assert_eq!(labels(&a), vec!["bearer".to_string()]);
    assert_eq!(env_name("bearer"), "NEXO_API_BEARER");
    assert_eq!(env_name("header:x-api-key"), "NEXO_API_HEADER_X_API_KEY");
    assert!(auth_map(&a, &["nope=X".to_string()]).is_err());
    assert!(auth_map(&a, &["bearer".to_string()]).is_err());
    let ep = find(&a, "get_api_items").unwrap();
    let n = needs(&a, ep);
    assert_eq!(n.len(), 1);
    let login = n[0].login.clone().unwrap();
    assert_eq!(login_endpoint(&a, &login).unwrap().id, "post_api_login");
    let none = |_: &str| None;
    let (found, missing) = auth_values(&a, ep, &[], &BTreeMap::new(), &none);
    assert!(found.is_empty() && missing == vec!["NEXO_API_BEARER".to_string()]);
    let logged = BTreeMap::from([(n[0].index, "from-login".to_string())]);
    let (found, missing) = auth_values(&a, ep, &[], &logged, &none);
    assert!(missing.is_empty() && found == vec![(n[0].index, "from-login".to_string())]);
}

#[test]
fn params_read_a_variable_when_asked() {
    let lookup = |n: &str| (n == "PW_VAR").then(|| "s3cret".to_string());
    assert_eq!(parse_param("a=1", &lookup).unwrap(), ("a".to_string(), "1".to_string()));
    assert_eq!(parse_param("password=@env:PW_VAR", &lookup).unwrap().1, "s3cret");
    assert!(parse_param("password=@env:NOPE", &lookup).is_err());
    assert!(parse_param("nope", &lookup).is_err());
}

#[test]
fn json_paths_durations_and_long_text() {
    let v = json!({"a": {"b": [10, {"c": "x"}]}});
    assert_eq!(json_get(&v, "$.a.b[1].c"), Some(&json!("x")));
    assert_eq!(json_get(&v, "$.a.b[0]"), Some(&json!(10)));
    assert_eq!(json_get(&v, "$"), Some(&v));
    assert_eq!(json_get(&v, "$.a.z"), None);
    assert_eq!(duration("30s").unwrap(), Duration::from_secs(30));
    assert_eq!(duration("5m").unwrap(), Duration::from_secs(300));
    assert_eq!(duration("2h").unwrap(), Duration::from_secs(7200));
    assert_eq!(duration("45").unwrap(), Duration::from_secs(45));
    assert!(duration("soon").is_err() && duration("5x").is_err());
    let long = "é".repeat(3000);
    let s = show_text(&long);
    assert!(s.contains("more bytes cut") && s.len() < 4200, "{}", s.len());
    assert_eq!(show_text("short"), "short");
}

#[test]
fn a_form_body_is_encoded_and_a_basic_login_is_built() {
    let b = Body { mime: "application/x-www-form-urlencoded".to_string(), value: json!({"a": "x y", "n": 1}) };
    assert_eq!(b.wire(), "a=x+y&n=1");
    let a = api();
    let text = describe(&a, find(&a, "get_api_items").unwrap());
    assert!(text.contains("NEXO_API_BEARER") && text.contains("--login runs POST /api/login"), "{text}");
    assert!(text.contains("page* (e.g. 1)"), "{text}");
}
