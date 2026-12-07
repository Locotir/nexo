use super::context::context_live_key;
use super::*;

#[test]
fn sparkline_scales_to_the_largest() {
    assert_eq!(sparkline(&[0, 50, 100], 10, 1.0), "▁▅█");
    assert_eq!(sparkline(&[1, 2, 3, 4], 2, 1.0), "▆█", "only the last w values");
    assert_eq!(sparkline(&[100], 5, 0.0), "▁", "grows from the floor");
}

#[test]
fn the_window_keeps_to_its_bounds() {
    let r = window_rect(Rect::new(0, 0, 200, 60), 100);
    assert_eq!((r.width, r.height), (100, 30));
    let r = window_rect(Rect::new(0, 0, 50, 20), 3);
    assert_eq!((r.width, r.height), (44, 10));
    assert_eq!(r.x, 3);
}

fn fg_of(sp: &Span) -> Option<Color> {
    sp.style.fg
}

fn filled(spans: &[Span]) -> usize {
    spans.iter().filter(|s| !s.content.contains('░') && !s.content.is_empty()).count()
}

#[test]
fn usage_bars_grow_and_settle_at_the_value() {
    let th = Theme::by_name("nexo").unwrap();
    let n = |t| filled(&bar_spans(&th, 0.5, 10, th.accent, t));
    assert_eq!(n(0.0), 0);
    assert!(n(0.5) < n(1.0));
    assert_eq!(n(1.0), 5);
}

#[test]
fn usage_palette_is_four_distinct_colours() {
    for name in crate::theme::NAMES.iter().filter(|n| **n != "mono") {
        let p = usage_palette(&Theme::by_name(name).unwrap());
        for i in 0..4 {
            for j in i + 1..4 {
                assert_ne!(p[i], p[j], "{name}");
            }
        }
    }
}

#[test]
fn mono_bars_have_no_colour() {
    let th = Theme::mono();
    let b = bar_spans(&th, 0.7, 10, th.accent, 1.0);
    assert!(b.iter().all(|s| fg_of(s).is_none() && s.style == Style::default()));
}

#[test]
fn gradient_bar_is_one_span_per_cell_and_still_equals_full() {
    let th = Theme::by_name("nexo").unwrap();
    let b = bar_spans(&th, 1.0, 8, th.accent, 1.0);
    assert_eq!(b.len(), 9, "8 cells and an empty track");
    assert_ne!(fg_of(&b[0]), fg_of(&b[7]));
    let mut i = Info::new(1);
    i.still = true;
    assert_eq!(i.fill(), 1.0);
    assert!(!i.animating());
}

#[test]
fn info_stops_animating_after_fill_ms() {
    let mut i = Info::new(1);
    let old = Instant::now() - std::time::Duration::from_millis(OPEN_MS.max(FILL_MS) + 200);
    i.opened = old;
    i.shown = old;
    assert!(!i.animating());
}

#[test]
fn tabs_wrap_around() {
    let mut i = Info::new(0);
    i.next(-1);
    assert_eq!(i.tab, 2);
    i.next(1);
    assert_eq!(i.tab, 0);
    assert_eq!(Info::new(9).tab, 2);
}

#[test]
fn context_ends_with_one_line_about_context_live_and_no_legend() {
    let theme = Theme::by_name("nexo").unwrap();
    let lines = context_live_key(&theme, 200);
    assert_eq!(lines.len(), 1);
    let text = lines[0].to_string();
    assert!(text.contains("/context-live"));
    for gone in ["map key", "Anchor", "rounded up", "not a health score", "capped at 1%"] {
        assert!(!text.contains(gone), "legend text left: {gone}");
    }
    for w in [28, 80] {
        assert!(context_live_key(&theme, w).iter().all(|l| l.width() <= w));
    }
}
