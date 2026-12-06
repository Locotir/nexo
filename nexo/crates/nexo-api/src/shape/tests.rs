use super::*;
use serde_json::json;

fn merged(samples: &[Value]) -> Shape {
    let mut s = Shape::default();
    for v in samples {
        s.add(v);
    }
    s
}

#[test]
fn optional_and_nullable_fields_are_told_apart() {
    let s = merged(&[
        json!({"id": 1, "name": "a", "next": "u"}),
        json!({"id": 2, "name": "b", "next": null}),
        json!({"id": 3, "name": "c"}),
    ]);
    assert!(s.required("id"));
    assert!(s.required("name"));
    assert!(!s.required("next"));
    assert!(!s.required("missing"));
    assert_eq!(s.fields["next"].nulls, 1);
    assert_eq!(s.fields["next"].seen, 2);
    let schema = s.schema();
    assert_eq!(schema["required"], json!(["id", "name"]));
    assert_eq!(schema["properties"]["next"]["type"], json!(["string", "null"]));
    assert_eq!(schema["properties"]["id"]["type"], json!("integer"));
}

#[test]
fn numbers_with_a_fraction_make_a_number() {
    let s = merged(&[json!(1), json!(2.5)]);
    assert_eq!(s.ints, 1);
    assert_eq!(s.nums, 1);
    assert_eq!(s.schema()["type"], json!("number"));
    assert_eq!(s.sketch(40), "num");
    assert_eq!(Shape::of(&json!(true)).schema()["type"], json!("boolean"));
    assert_eq!(Shape::of(&json!(true)).sketch(40), "bool");
}

#[test]
fn nothing_seen_is_an_empty_schema() {
    assert_eq!(Shape::default().schema(), json!({}));
    assert_eq!(Shape::default().sketch(40), "any");
    assert_eq!(Shape::of(&json!(null)).schema(), json!({"type": "null"}));
}

#[test]
fn a_few_distinct_strings_make_an_enum() {
    let s = merged(&["a", "b", "a", "b", "a", "b"].map(|x| json!(x)));
    assert_eq!(s.schema()["enum"], json!(["a", "b"]));
    assert_eq!(s.sketch(40), "\"a\"|\"b\"");
    let with_null = merged(&[json!("a"), json!("b"), json!("a"), json!("b"), json!(null)]);
    assert_eq!(with_null.schema()["enum"], json!(["a", "b", null]));
    assert_eq!(with_null.schema()["type"], json!(["string", "null"]));
}

#[test]
fn many_distinct_strings_or_too_few_samples_make_no_enum() {
    let distinct = merged(&["a", "b", "c", "d"].map(|x| json!(x)));
    assert!(distinct.schema().get("enum").is_none());
    let few = merged(&[json!("a"), json!("a"), json!("a")]);
    assert!(few.schema().get("enum").is_none());
    let nine: Vec<Value> = (0..30).map(|i| json!(format!("v{}", i % 9))).collect();
    let s = merged(&nine);
    assert_eq!(s.enums.len(), 9);
    assert!(s.schema().get("enum").is_none());
    let eight: Vec<Value> = (0..30).map(|i| json!(format!("v{}", i % 8))).collect();
    assert_eq!(merged(&eight).schema()["enum"].as_array().map(Vec::len), Some(8));
}

#[test]
fn a_long_string_or_a_format_blocks_the_enum() {
    let long = "x".repeat(40);
    let s = merged(&[json!("a"), json!("a"), json!("a"), json!("a"), json!(long)]);
    assert!(s.long);
    assert!(s.schema().get("enum").is_none());
    let dates = merged(&["2024-01-02", "2024-01-02", "2024-01-02", "2024-01-02"].map(|x| json!(x)));
    assert!(dates.schema().get("enum").is_none());
    assert_eq!(dates.schema()["format"], json!("date"));
}

#[test]
fn string_formats_are_recognised() {
    let cases = [
        ("123e4567-e89b-12d3-a456-426614174000", "uuid", "uuid"),
        ("2024-05-01T10:20:30Z", "date-time", "time"),
        ("2024-05-01", "date", "date"),
        ("me@example.com", "email", "email"),
        ("https://example.com/a?b=c", "uri", "url"),
    ];
    for (text, format, word) in cases {
        let s = Shape::of(&json!(text));
        assert_eq!(s.schema()["format"], json!(format), "{text}");
        assert_eq!(s.sketch(40), word, "{text}");
    }
    let digits = Shape::of(&json!("12345"));
    assert_eq!(digits.schema()["pattern"], json!("^[0-9]+$"));
    assert!(digits.schema().get("format").is_none());
    assert_eq!(digits.sketch(40), "str");
    let plain = Shape::of(&json!("hello"));
    assert!(plain.schema().get("format").is_none());
    assert!(plain.schema().get("pattern").is_none());
}

#[test]
fn formats_merge_to_mixed_when_they_differ() {
    assert_eq!(Fmt::Unset.merge(Fmt::Date), Fmt::Date);
    assert_eq!(Fmt::Date.merge(Fmt::Unset), Fmt::Date);
    assert_eq!(Fmt::Date.merge(Fmt::Date), Fmt::Date);
    assert_eq!(Fmt::Date.merge(Fmt::Uuid), Fmt::Mixed);
    let s = merged(&[json!("2024-05-01"), json!("hello")]);
    assert_eq!(s.fmt, Fmt::Mixed);
    assert!(s.schema().get("format").is_none());
}

#[test]
fn an_object_keyed_by_ids_is_a_dictionary() {
    let mut m = Map::new();
    for i in 0..10 {
        m.insert((1000 + i).to_string(), json!({"name": format!("n{i}"), "n": i}));
    }
    let s = Shape::of(&Value::Object(m));
    assert!(s.fields.is_empty());
    let dict = s.dict.as_ref().expect("a dictionary");
    assert_eq!(dict.seen, 10);
    assert_eq!(s.schema()["additionalProperties"]["type"], json!("object"));
    assert!(s.schema().get("properties").is_none());
    assert!(s.sketch(80).starts_with("{[id]: {name: str, n: int}}"));
}

#[test]
fn eighty_percent_of_ids_is_enough_and_seven_keys_are_not() {
    let mut m = Map::new();
    for i in 0..8 {
        m.insert(format!("{}", 5000 + i), json!(1));
    }
    m.insert("meta".into(), json!(1));
    let ids8_of_9 = Shape::of(&Value::Object(m.clone()));
    assert!(ids8_of_9.dict.is_some());
    m.insert("more".into(), json!(1));
    m.insert("other".into(), json!(1));
    assert!(Shape::of(&Value::Object(m)).dict.is_none());
    let mut few = Map::new();
    for i in 0..7 {
        few.insert(format!("{}", 5000 + i), json!(1));
    }
    assert!(Shape::of(&Value::Object(few)).dict.is_none());
    let mut names = Map::new();
    for i in 0..10 {
        names.insert(format!("field{i}"), json!(1));
    }
    assert!(Shape::of(&Value::Object(names)).dict.is_none());
}

#[test]
fn uuid_and_long_hex_keys_count_as_ids() {
    assert!(id_like("123e4567-e89b-12d3-a456-426614174000"));
    assert!(id_like("deadbeefcafe"));
    assert!(id_like("42"));
    assert!(!id_like("deadbeef"));
    assert!(!id_like("name"));
    assert!(!id_like(""));
}

#[test]
fn caps_count_what_was_cut() {
    let big: Vec<Value> = (0..60).map(|i| json!(i)).collect();
    let s = Shape::of(&Value::Array(big));
    assert_eq!(s.max_items, 60);
    assert_eq!(s.items.as_ref().map(|i| i.seen), Some(50));
    assert_eq!(s.cut, 10);
    let mut m = Map::new();
    for i in 0..250 {
        m.insert(format!("f{i}"), json!(i));
    }
    let o = Shape::of(&Value::Object(m));
    assert_eq!(o.fields.len(), 200);
    assert_eq!(o.cut, 50);
    let mut deep = json!(1);
    for _ in 0..15 {
        deep = json!({"a": deep});
    }
    let d = Shape::of(&deep);
    // what lies below the depth cap is counted where the cap falls: the object `MAX_DEPTH` levels down
    let mut at = &d;
    for _ in 0..MAX_DEPTH {
        at = &at.fields["a"];
    }
    assert_eq!(at.cut, 1);
}

#[test]
fn an_empty_array_only_seen_empty_has_no_items() {
    let s = merged(&[json!({"tags": []}), json!({"tags": []})]);
    assert_eq!(s.sketch(40), "{tags: []}");
    assert_eq!(s.schema()["properties"]["tags"]["items"], json!({}));
    assert_eq!(s.schema()["properties"]["tags"]["type"], json!("array"));
}

#[test]
fn the_schema_of_nested_data_has_items_properties_and_examples() {
    let s = merged(&[json!({"data": [{"id": 1, "name": "ann"}]}), json!({"data": [{"id": 2, "name": "bob"}]})]);
    let schema = s.schema();
    assert_eq!(schema["type"], json!("object"));
    let item = &schema["properties"]["data"]["items"];
    assert_eq!(item["properties"]["id"]["type"], json!("integer"));
    assert_eq!(item["properties"]["id"]["examples"], json!([1]));
    assert_eq!(item["properties"]["name"]["examples"], json!(["ann"]));
    assert_eq!(item["required"], json!(["id", "name"]));
}

#[test]
fn the_sketch_lists_types_optionals_and_nulls() {
    let s = merged(&[
        json!({"id": 1, "name": "n", "tags": ["a"], "next": "u"}),
        json!({"id": 2, "name": "m", "tags": [], "next": null}),
        json!({"id": 3, "name": "o", "tags": ["b"]}),
    ]);
    assert_eq!(s.sketch(100), "{id: int, name: str, tags: [str], next?: str|null}");
}

#[test]
fn the_sketch_shows_enums_and_dates() {
    let s = merged(&[
        json!({"kind": "a", "at": "2024-05-01T10:20:30Z"}),
        json!({"kind": "b", "at": "2024-05-02T10:20:30Z"}),
        json!({"kind": "a", "at": "2024-05-03T10:20:30Z"}),
        json!({"kind": "b", "at": "2024-05-04T10:20:30Z"}),
    ]);
    assert_eq!(s.sketch(100), "{kind: \"a\"|\"b\", at: time}");
}

#[test]
fn the_sketch_goes_shallower_until_it_fits() {
    let s = Shape::of(&json!({"a": {"b": {"c": {"d": {"e": 1}}}}}));
    assert_eq!(s.sketch(100), "{a: {b: {c: {d: {…1}}}}}");
    assert_eq!(s.sketch(19), "{a: {b: {c: {…1}}}}");
    assert_eq!(s.sketch(14), "{a: {b: {…1}}}");
    assert_eq!(s.sketch(12), "{a: {…1}}");
    assert_eq!(s.sketch(5), "{…1}");
}

#[test]
fn the_sketch_is_cut_with_an_ellipsis_when_nothing_fits() {
    let s = Shape::of(&json!({"alpha": 1, "beta": 2, "gamma": 3}));
    let out = s.sketch(3);
    assert_eq!(out.chars().count(), 3);
    assert!(out.ends_with('…'));
    assert_eq!(s.sketch(0), "");
}

#[test]
fn the_sketch_lists_twelve_fields_and_counts_the_rest() {
    let mut m = Map::new();
    for i in 0..14 {
        m.insert(format!("f{i}"), json!(i));
    }
    let out = Shape::of(&Value::Object(m)).sketch(1000);
    assert!(out.starts_with("{f0: int, f1: int"));
    assert!(out.contains("f11: int"));
    assert!(!out.contains("f12"));
    assert!(out.ends_with(", …+2}"));
}

#[test]
fn walk_visits_fields_and_array_items_down_to_four_levels() {
    let s = Shape::of(&json!({"data": {"next": "x", "items": [{"id": 1}]}}));
    let mut seen = Vec::new();
    s.walk(&mut |path, key, _| seen.push((path.to_string(), key.to_string())));
    let paths: Vec<&str> = seen.iter().map(|(p, _)| p.as_str()).collect();
    assert_eq!(paths, ["$.data", "$.data.next", "$.data.items", "$.data.items[].id"]);
    assert_eq!(seen[1].1, "next");
    let deep = Shape::of(&json!({"a": {"b": {"c": {"d": {"e": {"f": 1}}}}}}));
    let mut count = 0;
    deep.walk(&mut |_, _, _| count += 1);
    assert_eq!(count, 4);
    let root_array = Shape::of(&json!([{"id": 1}]));
    let mut ids = Vec::new();
    root_array.walk(&mut |p, _, _| ids.push(p.to_string()));
    assert_eq!(ids, ["$[].id"]);
}

#[test]
fn an_example_is_cut_at_sixty_characters() {
    let text = "word ".repeat(20);
    let s = Shape::of(&json!(text));
    let ex = s.example.as_ref().and_then(Value::as_str).unwrap_or("").to_string();
    assert_eq!(ex.chars().count(), 61);
    assert!(ex.ends_with('…'));
}

const TOKEN: &str = "Zm9vYmFy_BazQux1234ABCDefgh-ij";

#[test]
fn an_opaque_string_never_appears_in_schema_or_sketch() {
    assert!(opaque(TOKEN));
    let samples: Vec<Value> = (0..6).map(|_| json!({"blob": TOKEN, "list": [TOKEN], "ok": "fine"})).collect();
    let s = merged(&samples);
    assert_eq!(s.fields["blob"].example, Some(json!("<opaque>")));
    assert!(s.fields["blob"].enums.is_empty());
    let schema = s.schema().to_string();
    assert!(!schema.contains(TOKEN));
    assert!(schema.contains("<opaque>"));
    assert!(!s.sketch(1000).contains(TOKEN));
    assert!(!format!("{s:?}").contains(TOKEN));
}

#[test]
fn an_opaque_field_name_is_hidden_too() {
    let mut m = Map::new();
    m.insert(TOKEN.to_string(), json!(1));
    m.insert("id".to_string(), json!(2));
    let s = Shape::of(&Value::Object(m));
    assert!(!s.schema().to_string().contains(TOKEN));
    assert!(!s.sketch(1000).contains(TOKEN));
    assert!(s.fields.contains_key("<opaque>"));
}

#[test]
fn a_real_example_replaces_an_opaque_placeholder() {
    let s = merged(&[json!(TOKEN), json!("hello")]);
    assert_eq!(s.example, Some(json!("hello")));
    let t = merged(&[json!("hello"), json!(TOKEN)]);
    assert_eq!(t.example, Some(json!("hello")));
}

#[test]
fn a_secret_stays_as_it_is_and_is_no_enum_value() {
    let samples: Vec<Value> = (0..6).map(|_| json!({"token": SECRET})).collect();
    let s = merged(&samples);
    let f = &s.fields["token"];
    assert_eq!(f.example, Some(json!("<secret>")));
    assert!(f.enums.is_empty());
    let schema = s.schema();
    assert_eq!(schema["properties"]["token"]["examples"], json!(["<secret>"]));
    assert!(schema["properties"]["token"].get("enum").is_none());
    assert_eq!(s.sketch(100), "{token: str}");
}
