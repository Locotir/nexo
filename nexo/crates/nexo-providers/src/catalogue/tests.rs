use super::*;

const SAMPLE: &str = include_str!("../../tests/fixtures/models_dev_excerpt.json");

#[test]
fn parses_prices_and_limits() {
    let c = Catalogue::parse(SAMPLE).unwrap();
    let e = c.lookup("deepseek", "deepseek-chat").unwrap();
    assert_eq!(e.pricing.unwrap().cache_read, 0.028);
    assert_eq!(e.context, Some(128_000));
    assert_eq!(e.output, Some(8_192));
    let g = c.lookup("gemini", "gemini-2.5-pro").unwrap();
    assert_eq!(g.context, Some(1_048_576));
    assert!(c.lookup("openai", "gpt-5").unwrap().pricing.unwrap().input > 0.0);
}

#[test]
fn finds_dated_and_gateway_names() {
    let c = Catalogue::parse(SAMPLE).unwrap();
    assert_eq!(c.lookup("openai", "gpt-5-2026-01-01").unwrap().context, Some(400_000));
    assert_eq!(c.lookup("openrouter", "deepseek/deepseek-chat").unwrap().context, Some(128_000));
    assert!(c.lookup("deepseek", "nothing-like-this").is_none());
    assert!(c.model_names("anthropic").contains(&"claude-sonnet-4-5".to_string()));
}

#[test]
fn a_model_with_a_long_prompt_tier_keeps_it() {
    let c = Catalogue::parse(SAMPLE).unwrap();
    let p = c.lookup("gemini", "gemini-2.5-pro").unwrap().pricing.unwrap();
    let t = p.long.expect("the fixture gives gemini-2.5-pro a tier over 200K");
    assert_eq!((t.above, t.input, t.output), (200_000, 2.5, 15.0));
    // the tier leaves out the cache rate, so the base one stays
    assert_eq!(t.cache_read, p.cache_read);
    // a model without the field has no tier
    assert_eq!(c.lookup("openai", "gpt-5").unwrap().pricing.unwrap().long, None);
}

#[test]
fn a_free_model_has_a_zero_price_and_a_priceless_one_none() {
    let c = Catalogue::parse(SAMPLE).unwrap();
    let free = c.lookup("openrouter", "free/model").unwrap();
    assert_eq!(free.pricing, Some(Pricing::default()));
    assert_eq!(c.lookup("ollama", "qwen3:8b").unwrap().pricing, None);
    assert!(Catalogue::parse("{}").is_err());
    assert!(Catalogue::parse("[1]").is_err());
}

#[test]
fn a_wrongly_typed_field_reads_as_absent_and_never_fails_the_file() {
    let text = r#"{
            "broken": "not an object",
            "nomodels": { "models": [1, 2] },
            "p": { "models": {
                "str": "not an object",
                "m": {
                    "name": 7, "reasoning": "yes", "tool_call": true, "release_date": null,
                    "cost": { "input": "x", "output": [1], "cache_read": 0.5, "cache_write": -1 },
                    "limit": { "context": 1e5, "output": 4096 },
                    "modalities": { "input": ["text", 3, "image"], "output": "text" },
                    "status": "deprecated", "extra": { "deep": [1, { "a": null }] }
                }
            } }
        }"#;
    let c = Catalogue::parse(text).unwrap();
    assert_eq!(c.providers.len(), 1);
    assert_eq!(c.providers["p"]["str"], Entry::default());
    let e = &c.providers["p"]["m"];
    assert_eq!((e.name.clone(), e.reasoning, e.tools, e.released.clone()), (None, None, Some(true), None));
    assert_eq!(e.pricing.unwrap().cache_read, 0.5);
    assert_eq!((e.context, e.output), (None, Some(4096)));
    assert_eq!((e.vision, e.text_out, e.retired), (Some(true), None, true));
}

#[test]
fn a_repeated_key_keeps_its_last_value_and_never_fails_the_file() {
    let text = r#"{
            "p": { "models": { "m": {
                "cost": { "input": 1, "output": 2 },
                "cost": { "input": 3, "output": 4, "input": 5 },
                "limit": { "context": 1000, "context": 2000 },
                "modalities": { "input": ["text"], "input": ["image"] },
                "reasoning": false, "reasoning": true
            } } },
            "p": { "models": { "a": {}, "a": { "tool_call": true } } }
        }"#;
    let c = Catalogue::parse(text).unwrap();
    // the last provider wins whole, as the old value walk did
    assert_eq!(c.providers["p"].len(), 1);
    assert_eq!(c.providers["p"]["a"].tools, Some(true));
    let text = text.replace(r#""p": { "models": { "a": {}, "a": { "tool_call": true } } }"#, r#""q": {}"#);
    let c = Catalogue::parse(&text).unwrap();
    let e = &c.providers["p"]["m"];
    let p = e.pricing.unwrap();
    assert_eq!((p.input, p.output), (5.0, 4.0));
    assert_eq!((e.context, e.vision, e.reasoning), (Some(2000), Some(true), Some(true)));
}

#[test]
fn the_cache_is_a_day_old_at_most_as_the_docs_say() {
    // the module doc and ARCHITECTURE.md both say 24 hours; change them together with this value
    assert_eq!(MAX_AGE, Duration::from_secs(24 * 3600));
}

#[test]
fn names_map_both_ways() {
    assert_eq!(preset_name("google"), "gemini");
    assert_eq!(preset_name("deepseek"), "deepseek");
    assert_eq!(catalogue_ids("qwen"), vec!["qwen", "alibaba", "alibaba-cn"]);
}

#[cfg(test)]
mod fallback_tests {
    use super::*;

    fn cat(rows: &[(&str, &str, Option<u32>)]) -> Catalogue {
        let mut c = Catalogue::default();
        for (p, m, w) in rows {
            c.providers
                .entry(p.to_string())
                .or_default()
                .insert(m.to_string(), Entry { context: *w, ..Default::default() });
        }
        c
    }

    #[test]
    fn own_provider_wins() {
        let c = cat(&[("deepseek", "m", Some(64_000)), ("openai", "m", Some(8_000))]);
        assert_eq!(c.lookup("deepseek", "m").unwrap().context, Some(64_000));
    }

    #[test]
    fn missing_under_own_is_found_under_the_parent_api() {
        let c = cat(&[("abacus", "m", Some(1_000_000)), ("openai", "m", Some(1_050_000)), ("zed", "m", Some(5_000))]);
        assert_eq!(c.lookup("codex", "m").unwrap().context, Some(1_050_000));
    }

    #[test]
    fn several_others_give_the_smallest_window() {
        let c =
            cat(&[("a", "x/m", Some(900_000)), ("b", "m", Some(500_000)), ("c", "m", None), ("d", "m", Some(700_000))]);
        assert_eq!(c.lookup("nobody", "m").unwrap().context, Some(500_000));
        assert_eq!(c.lookup("nobody", "x/m").unwrap().context, Some(900_000));
    }

    fn priced(rows: &[(&str, &str, Option<u32>, f64)]) -> Catalogue {
        let mut c = Catalogue::default();
        for (p, m, w, price) in rows {
            let pricing = Pricing { input: *price, output: *price * 4.0, ..Default::default() };
            c.providers
                .entry(p.to_string())
                .or_default()
                .insert(m.to_string(), Entry { context: *w, pricing: Some(pricing), ..Default::default() });
        }
        c
    }

    #[test]
    fn a_bare_prefix_of_dearer_and_cheaper_ids_gets_the_smallest_window_but_no_price() {
        let c = priced(&[
            ("gemini", "gemini-2.5-flash", Some(1_000_000), 0.3),
            ("gemini", "gemini-2.5-pro", Some(2_000_000), 1.25),
        ]);
        let e = c.lookup("gemini", "gemini-2.5").unwrap();
        assert_eq!((e.context, e.pricing), (Some(1_000_000), None));
        // a longer query still finds the id it extends
        assert_eq!(c.lookup("gemini", "gemini-2.5-pro-preview").unwrap().pricing.unwrap().input, 1.25);
    }

    #[test]
    fn a_bare_prefix_of_ids_that_cost_the_same_keeps_the_price() {
        let c = priced(&[
            ("gemini", "gemini-2.5-flash", Some(1_000_000), 0.3),
            ("gemini", "gemini-2.5-flash-lite", Some(1_000_000), 0.3),
        ]);
        assert_eq!(c.lookup("gemini", "gemini-2.5").unwrap().pricing.unwrap().input, 0.3);
    }

    #[test]
    fn two_vendors_that_price_the_same_id_apart_give_the_window_but_no_price() {
        let c = priced(&[("a", "m", Some(500_000), 1.0), ("b", "m", Some(700_000), 3.0)]);
        let e = c.lookup("nobody", "m").unwrap();
        assert_eq!(e.context, Some(500_000));
        assert_eq!(e.pricing, None);
    }

    #[test]
    fn two_vendors_that_agree_on_the_price_keep_it() {
        let c = priced(&[("a", "m", Some(500_000), 1.0), ("b", "m", Some(700_000), 1.0)]);
        assert_eq!(c.lookup("nobody", "m").unwrap().pricing.unwrap().input, 1.0);
    }

    #[test]
    fn the_parent_api_price_stays_authoritative_over_a_reseller() {
        let c = priced(&[("openai", "m", Some(1_050_000), 2.0), ("zed", "m", Some(5_000), 9.0)]);
        assert_eq!(c.lookup("codex", "m").unwrap().pricing.unwrap().input, 2.0);
    }

    fn listed(rows: &[(&str, Pricing)]) -> Catalogue {
        let mut c = Catalogue::default();
        for (p, pricing) in rows {
            c.providers
                .entry(p.to_string())
                .or_default()
                .insert("m".into(), Entry { context: Some(100_000), pricing: Some(*pricing), ..Default::default() });
        }
        c
    }

    #[test]
    fn a_vendor_that_leaves_out_the_long_tier_does_not_make_the_base_price_doubtful() {
        let tier = LongTier { above: 200_000, input: 6.0, output: 22.5, cache_read: 0.6, cache_write: 7.5 };
        let base = Pricing { input: 3.0, output: 15.0, cache_read: 0.3, cache_write: 3.75, ..Default::default() };
        let c = listed(&[("a", Pricing { long: Some(tier), ..base }), ("b", base)]);
        let p = c.lookup("nobody", "m").unwrap().pricing.expect("the base rates agree");
        assert_eq!((p.input, p.output), (3.0, 15.0));
        assert_eq!(p.long, Some(tier), "the tier one vendor lists is kept: leaving it out is not saying there is none");
    }

    #[test]
    fn a_vendor_that_leaves_out_the_cache_rates_does_not_make_the_price_doubtful() {
        let base = Pricing { input: 3.0, output: 15.0, cache_read: 0.3, cache_write: 3.75, ..Default::default() };
        let bare = Pricing { cache_read: 0.0, cache_write: 0.0, ..base };
        let p = listed(&[("a", bare), ("b", base)]).lookup("nobody", "m").unwrap().pricing.unwrap();
        assert_eq!(p, base);
        // two cache rates that are both stated and differ are a real disagreement
        let dearer = Pricing { cache_read: 0.6, ..base };
        assert_eq!(listed(&[("a", dearer), ("b", base)]).lookup("nobody", "m").unwrap().pricing, None);
    }

    #[test]
    fn two_tiers_that_differ_are_a_disagreement() {
        let t = |input| LongTier { above: 200_000, input, output: 22.5, cache_read: 0.6, cache_write: 7.5 };
        let base = Pricing { input: 3.0, output: 15.0, ..Default::default() };
        let c = listed(&[("a", Pricing { long: Some(t(6.0)), ..base }), ("b", Pricing { long: Some(t(7.0)), ..base })]);
        assert_eq!(c.lookup("nobody", "m").unwrap().pricing, None);
    }

    #[test]
    fn nowhere_is_none() {
        let c = cat(&[("openai", "m", Some(1))]);
        assert!(c.lookup("codex", "other").is_none());
    }
}

#[test]
fn a_resellers_prefix_finds_the_window_and_nothing_else() {
    let c = Catalogue::parse(SAMPLE).unwrap();
    let e = c.lookup("nan", "nan-gpt-5").unwrap();
    assert_eq!(e.context, Some(400_000));
    // its price and largest reply are the reseller's, and what the model can do is not assumed either
    assert_eq!((e.pricing, e.output, e.vision, e.reasoning), (None, None, None, None));
    // only an exact id after the prefix: not a guess among the ids it starts
    assert!(c.lookup("nan", "nan-gpt").is_none());
    assert!(c.lookup("nan", "nan-nothing-known").is_none());
    // a known id keeps what it had
    assert_eq!(c.lookup("openai", "gpt-5").unwrap().output, Some(128_000));
}

#[test]
fn reseller_prefix_never_collides_with_model_families_or_generic_tier_suffixes() {
    let mut c = Catalogue::parse(SAMPLE).unwrap();
    // Simulate single-token catalogue entries that previously caused cross-vendor collisions.
    c.providers
        .entry("vendorx".into())
        .or_default()
        .insert("mini".into(), Entry { context: Some(16_000), ..Default::default() });
    c.providers
        .entry("vendorx".into())
        .or_default()
        .insert("auto".into(), Entry { context: Some(32_000), ..Default::default() });
    assert!(c.lookup("openai", "o4-mini").is_none(), "model-family prefix o4 must not strip to vendorx/mini");
    assert!(c.lookup("custom", "router-auto").is_none(), "generic suffix auto must not match unrelated entry");
    // Genuine reseller prefix on a real upstream model id (with or without org/) still works for window only.
    let e = c.lookup("acme", "acme/proxy-gpt-5").unwrap();
    assert_eq!(e.context, Some(400_000));
    assert_eq!(e.pricing, None);
    assert_eq!(e.output, None);
}

#[test]
fn parses_v2_provider_shards_in_direct_and_wrapped_shapes() {
    let direct = r#"{"models":{"m1":{"limit":{"context":128000,"output":8192},"cost":{"input":1.5,"output":6.0}}}}"#;
    let m = Catalogue::parse_provider_shard("acme", direct).unwrap();
    assert_eq!(m["m1"].context, Some(128_000));
    assert_eq!(m["m1"].output, Some(8_192));
    assert_eq!(m["m1"].pricing.unwrap().input, 1.5);

    let wrapped = r#"{"acme":{"models":{"m2":{"limit":{"context":64000}}}}}"#;
    let m2 = Catalogue::parse_provider_shard("acme", wrapped).unwrap();
    assert_eq!(m2["m2"].context, Some(64_000));
}

#[tokio::test]
async fn refresh_from_uses_etag_and_keeps_cache_on_304() {
    use httpmock::prelude::*;
    let s = MockServer::start();
    let d = tempfile::tempdir().unwrap();
    let file = d.path().join("models.json");
    let etag = d.path().join("models.json.etag");
    let first = s.mock(|w, t| {
        w.method(GET).path("/api.json").header_missing("if-none-match");
        t.status(200).header("etag", "\"v1\"").body(SAMPLE);
    });
    let second = s.mock(|w, t| {
        w.method(GET).path("/api.json").header("if-none-match", "\"v1\"");
        t.status(304);
    });
    let c1 = refresh_from(&format!("{}/api.json", s.base_url()), &file, &etag).await.unwrap();
    assert_eq!(first.calls(), 1);
    assert_eq!(std::fs::read_to_string(&etag).unwrap(), "\"v1\"");
    let c2 = refresh_from(&format!("{}/api.json", s.base_url()), &file, &etag).await.unwrap();
    assert_eq!(second.calls(), 1);
    assert_eq!(c1.providers.len(), c2.providers.len());
}
