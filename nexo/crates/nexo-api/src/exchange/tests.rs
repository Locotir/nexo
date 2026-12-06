use super::*;

fn raw(url: &str) -> Raw {
    Raw { method: "get".into(), url: url.into(), status: 200, ..Raw::default() }
}

fn h(n: &str, v: &str) -> (String, String) {
    (n.to_string(), v.to_string())
}

#[test]
fn secret_names_are_recognised() {
    for n in [
        "Authorization",
        "x-api-key",
        "access_token",
        "csrfToken",
        "X-XSRF-TOKEN",
        "sessionid",
        "Cookie",
        "client_secret",
        "password",
        "jwt",
        "signature",
        "sid",
        "OTP",
        "auth",
        "oauth",
        "authToken",
        "refresh",
        "PrivateKey",
        "accessKey",
    ] {
        assert!(secret_name(n), "{n} should be secret");
    }
}

#[test]
fn plain_names_are_not_secret() {
    for n in ["author", "authors", "name", "content-type", "page", "id", "key", "user-agent", ""] {
        assert!(!secret_name(n), "{n} should not be secret");
    }
}

#[test]
fn bare_key_is_a_secret_param_but_not_a_secret_name() {
    assert!(secret_param("key"));
    assert!(secret_param("KEY"));
    assert!(secret_param("access_token"));
    assert!(!secret_param("keyword"));
    assert!(!secret_name("key"));
}

#[test]
fn unparsable_url_gives_none() {
    assert!(raw("not a url").into_exchange(0).is_none());
    assert!(raw("").into_exchange(0).is_none());
}

#[test]
fn method_is_upper_case_and_headers_lower_case_without_pseudo_headers() {
    let mut r = raw("https://a.test/x");
    r.req_headers = vec![h(":path", "/x"), h("Accept", "text/html"), h(":authority", "a.test")];
    let x = r.into_exchange(3).unwrap();
    assert_eq!(x.seq, 3);
    assert_eq!(x.method, "GET");
    assert_eq!(x.req_headers, vec![h("accept", "text/html")]);
}

#[test]
fn bearer_scheme_is_kept_and_token_replaced() {
    let mut r = raw("https://a.test/x");
    r.req_headers = vec![h("Authorization", "Bearer abc123tokenvalue")];
    let x = r.into_exchange(0).unwrap();
    assert_eq!(x.req_header("authorization"), Some("Bearer <secret>"));
    assert_eq!(
        x.sent,
        vec![Secret { place: Place::Header, name: "authorization".into(), fp: fingerprint("abc123tokenvalue") }]
    );
}

#[test]
fn other_schemes_are_kept_and_a_bare_value_is_replaced_whole() {
    let mut r = raw("https://a.test/x");
    r.req_headers = vec![h("authorization", "Basic dXNlcjpwYXNz"), h("proxy-authorization", "rawtokenvalue")];
    let x = r.into_exchange(0).unwrap();
    assert_eq!(x.req_header("authorization"), Some("Basic <secret>"));
    assert_eq!(x.req_header("proxy-authorization"), Some("<secret>"));
    assert_eq!(x.sent.len(), 2);
}

#[test]
fn cookie_pairs_are_replaced_one_by_one() {
    let mut r = raw("https://a.test/x");
    r.req_headers = vec![h("Cookie", "sid=abc; theme=dark")];
    let x = r.into_exchange(0).unwrap();
    assert_eq!(x.req_header("cookie"), Some("sid=<secret>; theme=<secret>"));
    assert_eq!(x.sent.len(), 2);
    assert_eq!(x.sent[0], Secret { place: Place::Cookie, name: "sid".into(), fp: fingerprint("abc") });
    assert_eq!(x.sent[1], Secret { place: Place::Cookie, name: "theme".into(), fp: fingerprint("dark") });
}

#[test]
fn secret_named_request_headers_are_replaced() {
    let mut r = raw("https://a.test/x");
    r.req_headers = vec![h("X-Api-Key", "k-12345678"), h("x-csrf-token", "cs"), h("accept", "*/*")];
    let x = r.into_exchange(0).unwrap();
    assert_eq!(x.req_header("x-api-key"), Some("<secret>"));
    assert_eq!(x.req_header("x-csrf-token"), Some("<secret>"));
    assert_eq!(x.req_header("accept"), Some("*/*"));
    assert!(x.sent.iter().all(|s| s.place == Place::Header));
    assert_eq!(x.sent.len(), 2);
}

#[test]
fn scrub_json_hides_secret_fields_and_their_echoes() {
    let mut v = serde_json::json!({
        "access_token": "tkAAAA1111bbbb",
        "user": { "name": "Ann", "note": "tkAAAA1111bbbb" },
        "list": [{ "refresh_token": "rrrr22223333" }],
    });
    scrub_json(&mut v);
    let text = v.to_string();
    assert!(!text.contains("tkAAAA1111bbbb") && !text.contains("rrrr22223333"), "{text}");
    assert_eq!(v["access_token"], SECRET);
    assert_eq!(v["user"]["note"], SECRET);
    assert_eq!(v["user"]["name"], "Ann");
}

#[test]
fn scrub_json_hides_secret_arrays_and_numbers() {
    let mut v = serde_json::json!({
        "tokens": ["tkAAAA1111bbbb", "tkBBBB2222cccc"],
        "otp": 482913,
        "session_id": 88123456,
        "name": "Ann",
    });
    scrub_json(&mut v);
    let text = v.to_string();
    for leaked in ["tkAAAA1111bbbb", "tkBBBB2222cccc", "482913", "88123456"] {
        assert!(!text.contains(leaked), "{text}");
    }
    assert_eq!(v["tokens"][0], SECRET);
    assert_eq!(v["tokens"][1], SECRET);
    assert_eq!(v["otp"], SECRET);
    assert_eq!(v["session_id"], SECRET);
    assert_eq!(v["name"], "Ann");
}

#[test]
fn secret_arrays_and_numbers_in_a_body_are_fingerprinted() {
    let mut r = raw("https://a.test/x");
    r.resp_body =
        Some(("application/json".into(), r#"{"tokens":["tkAAAA1111bbbb","tkBBBB2222cccc"],"otp":482913}"#.into()));
    let x = r.into_exchange(0).unwrap();
    let json = x.resp_body.unwrap().json.unwrap();
    assert_eq!(json["tokens"][0], SECRET);
    assert_eq!(json["otp"], SECRET);
    for value in ["tkAAAA1111bbbb", "tkBBBB2222cccc", "482913"] {
        assert!(x.got.iter().any(|s| s.fp == fingerprint(value)), "no fingerprint for {value}");
    }
    assert_eq!(x.got.len(), 3);
}

#[test]
fn set_cookie_keeps_its_attributes_and_goes_to_got() {
    let mut r = raw("https://a.test/login");
    r.resp_headers = vec![h("Set-Cookie", "sid=abc; Path=/; HttpOnly")];
    let x = r.into_exchange(0).unwrap();
    assert_eq!(x.resp_header("set-cookie"), Some("sid=<secret>; Path=/; HttpOnly"));
    assert_eq!(x.got, vec![Secret { place: Place::Cookie, name: "sid".into(), fp: fingerprint("abc") }]);
    assert!(x.sent.is_empty());
}

#[test]
fn joined_set_cookie_lines_are_each_cleaned() {
    let mut r = raw("https://a.test/login");
    r.resp_headers = vec![h("set-cookie", "a=1111; Path=/\nb=2222; Secure")];
    let x = r.into_exchange(0).unwrap();
    assert_eq!(x.resp_header("set-cookie"), Some("a=<secret>; Path=/\nb=<secret>; Secure"));
    assert_eq!(x.got.len(), 2);
}

#[test]
fn secret_query_values_are_replaced_and_others_kept() {
    let x = raw("https://a.test/x?api_key=AIzaSECRETVALUE&q=cats&key=k1k1k1k1#frag-token").into_exchange(0).unwrap();
    let pairs: Vec<(String, String)> = x.url.query_pairs().map(|(k, v)| (k.into_owned(), v.into_owned())).collect();
    assert_eq!(pairs, vec![h("api_key", "<secret>"), h("q", "cats"), h("key", "<secret>")]);
    assert_eq!(x.url.fragment(), None);
    assert_eq!(x.sent.len(), 2);
    assert!(x.sent.iter().all(|s| s.place == Place::Query));
}

#[test]
fn query_without_secrets_is_left_byte_for_byte() {
    let x = raw("https://a.test/x?q=a%20b&page=2").into_exchange(0).unwrap();
    assert_eq!(x.url.as_str(), "https://a.test/x?q=a%20b&page=2");
    assert!(x.sent.is_empty());
}

#[test]
fn password_in_the_url_is_dropped() {
    let x = raw("https://bob:hunter2hunter2@a.test/x").into_exchange(0).unwrap();
    assert!(!x.url.as_str().contains("hunter2"));
    assert_eq!(x.sent.len(), 1);
}

#[test]
fn json_body_secret_fields_get_their_path() {
    let mut r = raw("https://a.test/login");
    r.resp_body = Some((
        "application/json; charset=utf-8".into(),
        r#"{"data":{"access_token":"tok-abcdef","name":"Ann"},"items":[{"refresh":"r-123456"}]}"#.into(),
    ));
    let x = r.into_exchange(0).unwrap();
    let b = x.resp_body.unwrap();
    assert_eq!(b.mime, "application/json");
    let j = b.json.unwrap();
    assert_eq!(j["data"]["access_token"], "<secret>");
    assert_eq!(j["data"]["name"], "Ann");
    assert_eq!(j["items"][0]["refresh"], "<secret>");
    let names: Vec<&str> = x.got.iter().map(|s| s.name.as_str()).collect();
    assert_eq!(names, vec!["$.data.access_token", "$.items[0].refresh"]);
    assert!(x.got.iter().all(|s| s.place == Place::Body));
    assert!(x.sent.is_empty());
}

#[test]
fn request_body_secrets_go_to_sent() {
    let mut r = raw("https://a.test/login");
    r.method = "POST".into();
    r.req_body = Some(("application/json".into(), r#"{"user":"ann","password":"pw-secret-1"}"#.into()));
    let x = r.into_exchange(0).unwrap();
    assert_eq!(x.sent.len(), 1);
    assert_eq!(x.sent[0].name, "$.password");
    assert_eq!(x.req_body.unwrap().json.unwrap()["user"], "ann");
}

#[test]
fn empty_secret_field_is_left_alone() {
    let mut r = raw("https://a.test/x");
    r.resp_body = Some(("application/json".into(), r#"{"token":""}"#.into()));
    let x = r.into_exchange(0).unwrap();
    assert_eq!(x.resp_body.unwrap().json.unwrap()["token"], "");
    assert!(x.got.is_empty());
}

#[test]
fn json_is_found_by_sniffing_when_the_mime_does_not_say() {
    let mut r = raw("https://a.test/x");
    r.resp_body = Some(("text/plain".into(), "  [1,2,3]".into()));
    let b = r.into_exchange(0).unwrap().resp_body.unwrap();
    assert_eq!(b.mime, "text/plain");
    assert!(b.json.is_some());
    assert_eq!(b.size, 9);
}

#[test]
fn mime_falls_back_to_the_content_type_header() {
    let mut r = raw("https://a.test/x");
    r.resp_headers = vec![h("Content-Type", "Application/JSON; charset=utf-8")];
    r.resp_body = Some((String::new(), r#"{"a":1}"#.into()));
    let b = r.into_exchange(0).unwrap().resp_body.unwrap();
    assert_eq!(b.mime, "application/json");
    assert!(b.json.is_some());
}

#[test]
fn anti_xssi_prefixes_are_removed() {
    for (text, ok) in [(")]}'\n{\"a\":1}", true), ("while(1);{\"a\":1}", true), ("for(;;);[1]", true), (")]}'", false)]
    {
        let mut r = raw("https://a.test/x");
        r.resp_body = Some(("application/json".into(), text.into()));
        let b = r.into_exchange(0).unwrap().resp_body.unwrap();
        assert_eq!(b.json.is_some(), ok, "{text}");
    }
}

#[test]
fn html_and_binary_bodies_have_no_json() {
    let mut r = raw("https://a.test/x");
    r.resp_body = Some(("text/html".into(), "<html>token=abc</html>".into()));
    let b = r.into_exchange(0).unwrap().resp_body.unwrap();
    assert!(b.json.is_none());
    assert_eq!(b.size, 22);
}

#[test]
fn invalid_json_gives_none_without_failing() {
    let mut r = raw("https://a.test/x");
    r.resp_body = Some(("application/json".into(), "{oops".into()));
    assert!(r.into_exchange(0).unwrap().resp_body.unwrap().json.is_none());
}

#[test]
fn texts_over_four_megabytes_are_not_parsed() {
    let mut r = raw("https://a.test/x");
    let big = format!("[\"{}\"]", "a".repeat(MAX_PARSE));
    r.resp_body = Some(("application/json".into(), big));
    let b = r.into_exchange(0).unwrap().resp_body.unwrap();
    assert!(b.json.is_none());
    assert!(b.size > MAX_PARSE);
}

#[test]
fn form_body_becomes_an_object_of_strings() {
    let mut r = raw("https://a.test/login");
    r.method = "POST".into();
    r.req_body = Some(("application/x-www-form-urlencoded".into(), "user=ann&password=p%40ssw0rd1&n=3".into()));
    let x = r.into_exchange(0).unwrap();
    let j = x.req_body.unwrap().json.unwrap();
    assert_eq!(j["user"], "ann");
    assert_eq!(j["n"], "3");
    assert_eq!(j["password"], "<secret>");
    assert_eq!(x.sent[0].fp, fingerprint("p@ssw0rd1"));
}

#[test]
fn a_secret_echoed_under_a_plain_name_is_replaced_too() {
    let mut r = raw("https://a.test/x");
    r.req_headers = vec![h("authorization", "Bearer echoed-token-1234")];
    r.resp_body = Some(("application/json".into(), r#"{"you_sent":"echoed-token-1234","n":"short"}"#.into()));
    let x = r.into_exchange(0).unwrap();
    assert_eq!(x.resp_body.unwrap().json.unwrap()["you_sent"], "<secret>");
}

#[test]
fn debug_output_of_a_whole_exchange_holds_no_raw_secret() {
    let secrets = [
        "BearerSecretAAA111",
        "cookieSecretBBB222",
        "setCookieSecretCCC333",
        "apiKeyHeaderSecretDDD444",
        "queryKeySecretEEE555",
        "reqBodyPasswordFFF666",
        "respBodyTokenGGG777",
        "formSecretHHH888",
        "echoedElsewhereIII999",
        "urlPasswordJJJ000",
    ];
    let mut r =
        raw(&format!("https://u:{}@a.test/x?api_key={}&q=1#access_token={}", secrets[9], secrets[4], secrets[0]));
    r.method = "post".into();
    r.req_headers = vec![
        h("Authorization", &format!("Bearer {}", secrets[0])),
        h("Cookie", &format!("sid={}", secrets[1])),
        h("x-api-key", secrets[3]),
    ];
    r.req_body = Some((
        "application/json".into(),
        format!(r#"{{"password":"{}","nested":[{{"client_secret":"{}"}}]}}"#, secrets[5], secrets[7]),
    ));
    r.resp_headers = vec![h("set-cookie", &format!("s={}; Path=/", secrets[2]))];
    r.resp_body =
        Some(("application/json".into(), format!(r#"{{"access_token":"{}","debug":"{}"}}"#, secrets[6], secrets[1])));
    let x = r.into_exchange(0).unwrap();
    let dump = format!("{:?}", x);
    for s in secrets {
        assert!(!dump.contains(s), "{s} leaked in {dump}");
    }
    assert!(dump.contains("<secret>"));
    assert!(!x.sent.is_empty() && !x.got.is_empty());
}
#[test]
fn clean_url_hides_secret_values_the_password_and_the_fragment() {
    let a = clean_url("https://u:pw1234xyz@a.test/cb?code=1&access_token=tok98765&key=k5555#id_token=frag777");
    for s in ["pw1234xyz", "tok98765", "k5555", "frag777"] {
        assert!(!a.contains(s), "{s} leaked in {a}");
    }
    assert!(a.contains("code=1") && a.contains("access_token="));
    let r = clean_url("/login?next=%2Fhome&token=abc12345");
    assert!(r.starts_with("/login?next="), "{r}");
    assert!(!r.contains("abc12345"), "{r}");
    assert_eq!(clean_url("/plain/path"), "/plain/path");
}
