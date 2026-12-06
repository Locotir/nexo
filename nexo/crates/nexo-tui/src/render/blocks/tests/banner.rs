use super::*;

#[test]
fn model_card_and_welcome_box() {
    let b = Block::Model {
        provider: "deepseek".into(),
        model: "deepseek-chat".into(),
        pricing: Some(Pricing {
            input: 0.28,
            output: 0.42,
            cache_read: 0.028,
            cache_write: 0.0,
            cache_write_1h: 0.0,
            long: None,
        }),
        context_window: Some(128_000),
        max_output: Some(8192),
        source: "catalogue".into(),
    };
    let t = texts(&b.render(120, &Theme::nexo(), opts()));
    assert_eq!(
            t[0],
            "◈ model deepseek/deepseek-chat · 128k context · 8.2k max reply · $0.28 in · $0.42 out · $0.028 cached · from catalogue"
        );
    let b = Block::Model {
        provider: "p".into(),
        model: "m".into(),
        pricing: None,
        context_window: None,
        max_output: None,
        source: String::new(),
    };
    assert!(texts(&b.render(120, &Theme::nexo(), opts()))[0].contains("no prices (/pricing)"));
    let w = Block::Welcome {
        provider: "p".into(),
        model: "m".into(),
        cwd: "~/x".into(),
        branch: Some("main".into()),
        permission_mode: "ask".into(),
        last: None,
    };
    let t = texts(&w.render(60, &Theme::nexo(), opts()));
    assert!(t[0].starts_with("╭──"));
    assert!(t[1].contains("●─╮") && t[1].contains("nexo"));
    assert!(t.iter().any(|l| l.contains("p/m · ask")));
    assert!(t.iter().any(|l| l.contains("~/x · main")));
    // with a model the keys under the card say it all: no command line in the card, no second palette key
    assert!(!t.iter().any(|l| l.contains("/model sets up a model") || l.contains("Ctrl+Space")));
    let unset = Block::Welcome {
        provider: String::new(),
        model: String::new(),
        cwd: "~/x".into(),
        branch: None,
        permission_mode: "ask".into(),
        last: None,
    };
    let u = texts(&unset.render(100, &Theme::nexo(), opts()));
    assert!(u.iter().any(|l| l.contains("/model sets up a model")), "no model yet: the card says how");
    let narrow = texts(&w.render(30, &Theme::nexo(), opts()));
    assert!(narrow[1].contains("nexo") && !narrow[1].contains('●'), "a narrow box drops the mark");
    assert!(t.iter().any(|l| l.starts_with("╰──")), "the card closes");
    assert_eq!(fmt_price(0.28), "0.28");
    assert_eq!(fmt_price(15.0), "15");
    assert_eq!(fmt_price(3.0), "3.00");
}

#[test]
fn the_caret_blinks_and_the_mark_lights_up() {
    let theme = Theme::nexo();
    let live = Block::Assistant { text: "Hello".into(), streaming: true, at: None, started: None, took_ms: None };
    let on = live.render(40, &theme, RenderOpts { spinner: 0, ..opts() });
    let last = on.last().unwrap().spans.last().unwrap().clone();
    assert_eq!(last.content, "▍");
    assert_eq!(last.style.fg, Some(theme.accent), "lit");
    let off = live.render(40, &theme, RenderOpts { spinner: 6, ..opts() });
    assert_eq!(off.last().unwrap().spans.last().unwrap().style.fg, Some(theme.dim2), "and dark half the time");
    let done = Block::Assistant { text: "Hello".into(), streaming: false, at: None, started: None, took_ms: None };
    assert!(!texts(&done.render(40, &theme, opts()))[0].contains('▍'), "no caret once the reply is done");
    // the first node is born as a white-hot dot, the last one is not there yet, the centre waits as a seed
    let born = crate::fx_ignite::BORN;
    assert_eq!(intro_cell(&theme, '●', theme.accent2, 0, 0, born[0] - 1).0, ' ');
    assert_eq!(intro_cell(&theme, '●', theme.accent2, 0, 0, born[0]), ('·', theme.fg));
    assert_eq!(intro_cell(&theme, '●', theme.accent2, 2, 0, 100).0, ' ', "the last node waits its turn");
    assert_eq!(intro_cell(&theme, '●', theme.accent, 1, 3, 100), ('·', theme.dim2));
    assert_eq!(intro_cell(&theme, '●', theme.accent2, 2, 0, INTRO_MS), ('●', theme.accent2));
    assert_eq!(intro_cell(&theme, '●', theme.accent, 1, 3, INTRO_MS), ('●', theme.accent), "the centre settles");
}

#[test]
fn the_banner_mark_keeps_time_with_the_ignition_in_the_sky() {
    use crate::fx_ignite::{reach, BORN, CENTRE_MS};
    let theme = Theme::nexo();
    // the outer nodes ignite when the large ones do, clockwise from the top left
    for (i, (r, c)) in [(0, 0), (0, 6), (2, 6), (2, 0)].into_iter().enumerate() {
        assert_eq!(cell_born(r, c), BORN[i]);
        // and the ties of its own row light after it, the one nearer the centre later
        let side = |d: usize| if c == 0 { d } else { 6 - d };
        let (near, far) = (cell_born(r, side(1)), cell_born(r, side(2)));
        assert!(BORN[i] < near && near < far, "stroke {i}: {near} {far}");
        // the tie beside the centre is on two strokes: it lights no later than this one's light gets there
        assert!(cell_born(1, side(2)) <= reach(i, 0.75).ceil() as u64, "stroke {i}");
    }
    // the ties beside the centre light with the first light that comes down either stroke they are on
    assert_eq!(cell_born(1, 2), reach(0, 0.75).ceil() as u64);
    assert_eq!(cell_born(1, 4), reach(1, 0.75).ceil() as u64);
    assert_eq!(cell_born(1, 3), CENTRE_MS);
    assert!((0..3).flat_map(|r| (0..7).map(move |c| (r, c))).all(|(r, c)| cell_born(r, c) <= CENTRE_MS));
    // a tie is white-hot as the light passes and cools to its colour; the seed brightens as the lights gather
    let (r, c) = (0, 2);
    let lit = cell_born(r, c);
    assert_eq!(intro_cell(&theme, '╮', theme.accent, r, c, lit), ('╮', theme.fg));
    assert_eq!(intro_cell(&theme, '╮', theme.accent, r, c, lit + 400).1, theme.accent);
    let seed = |ms: u64| intro_cell(&theme, '●', theme.accent, 1, 3, ms);
    assert_ne!(seed(CENTRE_MS - 1).1, seed(100).1, "{:?}", seed(CENTRE_MS - 1));
    assert_eq!(seed(CENTRE_MS), ('●', theme.fg), "the centre ignites white-hot");
    // the light the centre sends back flashes over the nodes after they settled
    let back = crate::fx_ignite::echo(1.0).ceil() as u64;
    assert_eq!(intro_cell(&theme, '●', theme.accent2, 0, 0, back - 20).1, theme.accent2);
    assert_ne!(intro_cell(&theme, '●', theme.accent2, 0, 0, back + 20).1, theme.accent2);
}

/// Every cell of `lines` with its style, so frames split into spans differently compare.

#[test]
fn the_banner_intro_never_jumps_and_ends_on_the_still_banner() {
    // a long folder is typed faster, so it too is in by the end
    let long = format!("~/{}work · main", "a_long_folder_name/".repeat(4));
    let places = ["~/work · main"; 4].into_iter().chain([long.as_str()]);
    for theme in [Theme::nexo(), Theme::mono()] {
        for (w, place) in [30, 44, 80, 120, 120].into_iter().zip(places.clone()) {
            let at = |ms| {
                welcome(
                    w,
                    &theme,
                    ("deepseek/deepseek-flash", place, "auto"),
                    ms,
                    nexo_core::config::Detail::Full,
                    None,
                    None,
                )
            };
            let still = at(None);
            let widths: Vec<usize> = still.iter().map(Line::width).collect();
            let mut ms = 0;
            while ms <= INTRO_MS {
                let frame = at(Some(ms));
                assert_eq!(frame.iter().map(Line::width).collect::<Vec<_>>(), widths, "w {w} at {ms} ms");
                ms += 16;
            }
            assert_eq!(cells(&at(Some(INTRO_MS))), cells(&still), "w {w}: the last frame is the still banner");
        }
    }
    // halfway the title is being typed with its caret, and the place is not there yet
    let theme = Theme::nexo();
    let mid = texts(&welcome(
        80,
        &theme,
        ("m/m", "~/work", "auto"),
        Some(TYPE_TITLE.0 + 2 * TYPE_TITLE.1),
        nexo_core::config::Detail::Full,
        None,
        None,
    ));
    assert!(mid[1].contains("nex▍") && !mid[3].contains("~/work"), "{mid:?}");
}

/// The card's model name is never empty and never wider than its room, whatever the name.
#[test]
fn fit_model_never_empty() {
    use crate::render::blocks::banner::fit_model;
    let names = [
        "anthropic/claude-opus-4-5-20251101-extended-thinking",
        "20251101",
        "20251101-20250101",
        "openai/20251101",
        "openai/",
        "claude-opus-4-5",
        "模型/通义千问-20251101-超长名字",
        "",
    ];
    for name in names {
        for room in 0..=10 {
            let got = fit_model(name, room);
            assert!(width(&got) <= room, "{name:?} in {room}: {got:?}");
            assert!(room == 0 || name.is_empty() || !got.is_empty(), "{name:?} in {room} is empty");
        }
    }
    assert_eq!(fit_model("claude-opus-4-5", 15), "claude-opus-4-5", "fits exactly");
    assert_eq!(fit_model("openai/gpt-5", 5), "gpt-5", "drops the provider");
    assert_eq!(fit_model("gpt-5-20251101-mini", 10), "gpt-5-mini", "drops the date");
    assert_eq!(fit_model("20251101", 8), "20251101");
    assert_eq!(fit_model("20251101", 5), "2025…", "a name that is only a date is cut, not emptied");
    assert_eq!(fit_model("openai/", 4), "ope…", "only a provider is cut, not emptied");
}
