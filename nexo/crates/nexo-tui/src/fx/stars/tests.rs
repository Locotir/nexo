use super::*;
use std::time::Duration;

fn dots(g: &[String]) -> u32 {
    g.iter().flat_map(|l| l.chars()).map(|c| (c as u32).saturating_sub(0x2800).count_ones()).sum()
}

#[test]
fn the_same_time_gives_the_same_frame() {
    assert_eq!(frame(1234, 36, 16), frame(1234, 36, 16));
    assert_ne!(frame(0, 36, 16), frame(2000, 36, 16));
}

#[test]
fn every_char_is_braille_or_a_space() {
    for t in (0..9000).step_by(500) {
        for line in frame(t, 36, 16) {
            assert_eq!(line.chars().count(), 36);
            assert!(line.chars().all(|c| c == ' ' || ('\u{2800}'..='\u{28ff}').contains(&c)), "{line}");
        }
    }
}

#[test]
fn the_dot_count_stays_within_a_fifth_over_a_turn() {
    for (c, r) in [FULL, SMALL, (29, 13)] {
        let counts: Vec<u32> = (0..90).map(|i| dots(&frame(i * 100, c, r))).collect();
        let (lo, hi) = (*counts.iter().min().unwrap(), *counts.iter().max().unwrap());
        assert!(lo > 0 && (hi - lo) as f32 <= 0.2 * hi as f32, "{c}x{r}: {lo}..{hi}");
    }
}

#[test]
fn the_turn_comes_round_after_a_period() {
    // the figure itself (nodes) comes round; the faint stars follow their own cycles
    let nodes = |t: f64| -> Vec<bool> { grid(t, 1.0, 36, 16, false).cells.iter().map(|c| c.node).collect() };
    assert_eq!(nodes(100.0), nodes(100.0 + TURN_MS));
    assert_ne!(nodes(100.0), nodes(2600.0));
}

#[test]
fn the_colour_weight_runs_from_nothing_to_full() {
    assert_eq!(soft_k(0.0), 0.0);
    assert!((soft_k(1.0) - 1.0).abs() < 1e-6);
}

#[test]
fn the_figure_has_no_faint_stars_of_its_own() {
    // the sky is `fx_starfield`'s: the figure's cells are the figure and its ring, the same at every time
    // within a gather, and the same when asked twice
    for ascii in [false, true] {
        for t in (0..9000).step_by(900) {
            let g = build(t as f64, 1.0, 36, 16, ascii);
            assert_eq!(g.cells, build(t as f64, 1.0, 36, 16, ascii).cells);
            assert!(g.cells.iter().all(|c| c.ch == ' ' || c.level > 0.0));
        }
    }
}

#[test]
fn the_stars_fade_out_while_the_figure_rests_and_then_ask_for_no_frames() {
    let t0 = Instant::now();
    let mut fx = StarsFx::default();
    fx.begin(t0);
    let rest = t0 + Duration::from_millis(REST_AFTER_MS);
    let at = |ms: u64| rest + Duration::from_millis(ms);
    // full while someone is at the keys, then a straight fade over STOP_MS
    assert_eq!(fx.visibility(t0 + Duration::from_millis(FADE_IN_MS)), 1.0);
    assert_eq!(fx.visibility(rest), 1.0);
    assert!((fx.visibility(at(STOP_MS / 2)) - 0.5).abs() < 1e-3);
    assert_eq!(fx.visibility(at(STOP_MS)), 0.0);
    assert_eq!(fx.visibility(at(STOP_MS + 5000)), 0.0);
    // each beat of the fade changes it by less than a fifth, so nothing pops
    let beat = crate::frame::BEAT.as_millis() as u64;
    let mut last = fx.visibility(rest);
    for ms in (beat..=STOP_MS + 500).step_by(beat as usize) {
        let v = fx.visibility(at(ms));
        assert!(v <= last && last - v < 0.2, "{last} -> {v} at {ms}");
        last = v;
    }
    // the frame after it is gone still comes (the last one drawn is the empty sky), then none
    assert!(!fx.settled(at(STOP_MS)));
    assert!(fx.settled(at(STOP_MS + 200)));
    assert!(fx.settled(at(STOP_MS + 60_000)));
    // the figure stopped for good: the same turn whenever it is asked
    let (a, b) = (fx.phase(at(STOP_MS + 500)), fx.phase(at(STOP_MS + 60_000)));
    assert_eq!(a, b);
    assert_eq!(grid(a, 1.0, 36, 16, false).cells, grid(b, 1.0, 36, 16, false).cells);
}

#[test]
fn a_key_brings_the_stars_back_from_where_they_were_without_a_jump() {
    let t0 = Instant::now();
    let mut fx = StarsFx::default();
    fx.begin(t0);
    let rest = t0 + Duration::from_millis(REST_AFTER_MS);
    // in the middle of the fade out
    let mid = rest + Duration::from_millis(STOP_MS * 4 / 10);
    let before = fx.visibility(mid);
    assert!((before - 0.6).abs() < 1e-3);
    fx.input(mid);
    assert!((fx.visibility(mid) - before).abs() < 1e-4, "no jump on the key");
    assert!(!fx.settled(mid));
    let mut last = before;
    let mut now = mid;
    for _ in 0..12 {
        now += Duration::from_millis(83);
        let v = fx.visibility(now);
        assert!(v >= last && v - last < 0.2, "{last} -> {v}");
        last = v;
    }
    assert!(fx.visibility(mid + Duration::from_millis(FADE_IN_MS)) > 0.999);
    // after the stars were gone altogether they come in from nothing
    let late = rest + Duration::from_millis(STOP_MS + 30_000);
    let mut fx = StarsFx::default();
    fx.begin(t0);
    fx.input(late);
    assert_eq!(fx.visibility(late), 0.0);
    assert!((fx.visibility(late + Duration::from_millis(FADE_IN_MS / 2)) - 0.5).abs() < 1e-3);
    assert!(!fx.settled(late + Duration::from_secs(1)));
    // the clock of the stars never restarts, so a star is where it was
    assert!(fx.sky_time(late) > fx.sky_time(t0));
}

#[test]
fn the_figure_has_something_in_every_part() {
    let f = frame(0, 36, 16);
    let rows_with_dots = f.iter().filter(|l| l.trim().chars().count() > 0).count();
    assert!(rows_with_dots >= 12, "{rows_with_dots}");
}

#[test]
fn fit_scales_from_the_full_size_down_to_the_smallest_and_then_nothing() {
    assert_eq!(fit(36, 16), Some(FULL));
    assert_eq!(fit(200, 60), Some(FULL));
    assert_eq!(fit(20, 9), Some(SMALL));
    assert_eq!(fit(80, 9), Some(SMALL));
    assert_eq!(fit(120, 13), Some((29, 13)));
    // narrower than the full one: a smaller one of the same shape
    assert_eq!(fit(29, 40), Some((29, 13)));
    assert_eq!(fit(35, 40), Some((34, 15)));
    assert_eq!(fit(19, 40), None);
    assert_eq!(fit(80, 8), None);
    assert_eq!(fit(0, 0), None);
    for w in 0..60 {
        for h in 0..30 {
            if let Some((c, r)) = fit(w, h) {
                assert!(c <= w && r <= h && c >= SMALL.0 && r >= SMALL.1, "{w}x{h}");
            }
        }
    }
}

#[test]
fn tiny_canvases_do_not_panic() {
    for c in 0..6 {
        for r in 0..6 {
            assert_eq!(frame(77, c, r).len(), r as usize);
            let a = grid(77.0, 0.3, c, r, true);
            assert_eq!(a.cells.len(), c as usize * r as usize);
        }
    }
}

#[test]
fn the_gather_starts_scattered_and_ends_in_the_figure() {
    let scattered = grid(0.0, 0.0, 36, 16, false);
    let done = grid(0.0, 1.0, 36, 16, false);
    let line = |g: &Grid| (0..g.rows).map(|y| g.line(y)).collect::<Vec<_>>();
    assert_ne!(line(&scattered), line(&done));
    // halfway is neither
    let half = grid(0.0, 0.5, 36, 16, false);
    assert_ne!(line(&half), line(&done));
    assert_ne!(line(&half), line(&scattered));
}

#[test]
fn ascii_uses_only_dots_colons_and_stars() {
    let g = grid(900.0, 1.0, 36, 16, true);
    assert!(g.cells.iter().all(|c| matches!(c.ch, ' ' | '.' | ':' | '*')));
    assert!(g.cells.iter().any(|c| c.ch == '*'));
}

#[test]
fn the_turn_runs_then_eases_to_a_stop_and_stays() {
    let t0 = Instant::now();
    let at = |s: f64| t0 + Duration::from_millis((s * 1000.0) as u64);
    let mut fx = StarsFx::default();
    fx.begin(t0);
    // running at full speed
    assert!((fx.phase(at(5.0)) - 5000.0).abs() < 1.0);
    assert!(!fx.at_rest(at(5.0)));
    // easing: slower than before, never backwards, ends at a third of the stop time further
    let run = REST_AFTER_MS as f64;
    let mut prev = fx.phase(at(20.0));
    assert!((prev - run).abs() < 1.0);
    for i in 1..=10 {
        let p = fx.phase(at(20.0 + i as f64 * 0.1));
        assert!(p >= prev && p - prev <= 100.0 + 0.5, "{prev} {p}");
        prev = p;
    }
    assert!((fx.phase(at(21.0)) - (run + STOP_MS as f64 / 3.0)).abs() < 1.0);
    // and then it stays
    assert_eq!(fx.phase(at(21.5)), fx.phase(at(90.0)));
    assert!(fx.at_rest(at(21.5)));
    // an input wakes it from where it stopped, without a jump
    let stopped = fx.phase(at(90.0));
    fx.input(at(90.0));
    assert!(!fx.at_rest(at(95.0)));
    assert!((fx.phase(at(90.0)) - stopped).abs() < 1.0);
    assert!((fx.phase(at(92.0)) - stopped - 2000.0).abs() < 1.0);
    // the rest clock counts from the last input
    fx.input(at(100.0));
    assert!(!fx.at_rest(at(119.0)));
    assert!(fx.at_rest(at(121.5)));
}

#[test]
fn the_gather_lasts_the_set_time() {
    let t0 = Instant::now();
    let mut fx = StarsFx::default();
    fx.begin(t0);
    assert_eq!(fx.gather(t0), 0.0);
    assert!(fx.gathering(t0 + Duration::from_millis(300)));
    assert_eq!(fx.gather(t0 + Duration::from_millis(GATHER_MS)), 1.0);
    assert!(!fx.gathering(t0 + Duration::from_millis(GATHER_MS + 10)));
    // a second start of the welcome does not gather again
    fx.begin(t0 + Duration::from_secs(5));
    assert_eq!(fx.gather(t0 + Duration::from_secs(5)), 1.0);
}

#[test]
fn a_near_dot_is_brighter_than_a_far_one() {
    assert!(lit(1.0) > lit(0.0) && lit(0.0) > lit(-1.0));
    assert!(lit(-5.0) > 0.0 && lit(5.0) <= 1.0, "out of range depths stay visible and in range");
}

#[test]
fn sin_and_cos_are_close_to_the_real_ones() {
    for i in -400..400 {
        let x = i as f32 * 0.05;
        assert!((sin(x) - x.sin()).abs() < 1e-4, "{x}");
        assert!((cos(x) - x.cos()).abs() < 1e-4, "{x}");
    }
}
