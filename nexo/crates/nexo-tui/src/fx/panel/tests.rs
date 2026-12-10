use super::motion::clamp_in;
use super::*;
use nexo_supervise::EvDetail;

fn theme() -> Theme {
    Theme::by_name("dark").unwrap()
}

fn ev(kind: EvKind, at: Secs) -> Ev {
    Ev::new(at, kind)
}

const ALL: [EvKind; 37] = [
    EvKind::SessionStart,
    EvKind::SessionEnd,
    EvKind::TurnStart,
    EvKind::TurnEnd,
    EvKind::Thinking,
    EvKind::Read,
    EvKind::Search,
    EvKind::Edit,
    EvKind::Run,
    EvKind::Web,
    EvKind::Tool,
    EvKind::PermissionWait,
    EvKind::PermissionDone,
    EvKind::Question,
    EvKind::Answer,
    EvKind::SubSpawn,
    EvKind::SubDone,
    EvKind::MsgOut,
    EvKind::MsgIn,
    EvKind::MsgRead,
    EvKind::Compact,
    EvKind::Error,
    EvKind::Retry,
    EvKind::RateLimit,
    EvKind::FileWritten,
    EvKind::TestsPass,
    EvKind::TestsFail,
    EvKind::GitCommit,
    EvKind::GitPush,
    EvKind::Todo,
    EvKind::JobStart,
    EvKind::JobDone,
    EvKind::Idle,
    EvKind::Stall,
    EvKind::Loop,
    EvKind::ModelSwitch,
    EvKind::Cost,
];

#[test]
fn every_glyph_is_one_cell_wide_and_the_ascii_form_is_one_plain_character() {
    for k in ALL {
        let u = glyph(k, false);
        let a = glyph(k, true);
        assert_eq!(width(u), 1, "{k:?} {u}");
        assert!(a.len() == 1 && a.is_ascii(), "{k:?} {a}");
        // no emoji presentation selector hides in any of them
        assert!(!u.contains('\u{fe0f}'), "{k:?}");
    }
    for f in ["◜", "◝", "◞", "◟", "⠁", "⠂", "⠄", "◐", "◓", "◑", "◒", "·", "•", "◉", "⠋", "⠏"]
    {
        assert_eq!(width(f), 1, "{f}");
    }
}

#[test]
fn the_ribbon_is_exactly_its_width_newest_at_the_right() {
    let t = theme();
    let evs: Vec<Ev> = [EvKind::Read, EvKind::Search, EvKind::Edit, EvKind::Run, EvKind::TestsPass]
        .iter()
        .enumerate()
        .map(|(i, k)| ev(*k, 100 + i as i64))
        .collect();
    let (cells, marks) = ribbon(&evs, 12, &t, false, 110, None);
    let text: String = cells.iter().map(|c| c.text.as_str()).collect();
    assert_eq!(width(&text), 12);
    assert!(text.ends_with("◦◎✎❯✔"), "{text:?}");
    assert!(text.starts_with("       "));
    assert_eq!(marks.len(), 5);
    assert_eq!(marks[4], (11, EvKind::TestsPass, 104));
}

#[test]
fn a_run_of_one_kind_takes_two_columns_and_the_oldest_events_make_room() {
    let t = theme();
    let mut evs: Vec<Ev> = (0..12).map(|i| ev(EvKind::Read, i)).collect();
    evs.push(Ev { at: 20, kind: EvKind::Edit, n: 3, detail: EvDetail::None });
    let (cells, _) = ribbon(&evs, 12, &t, false, 21, None);
    let text: String = cells.iter().map(|c| c.text.as_str()).collect();
    assert_eq!(width(&text), 12);
    assert!(text.ends_with("✎3"), "{text:?}");
    assert_eq!(text.matches('◦').count(), 10);
}

#[test]
fn the_live_slot_animates_only_when_asked_and_the_oldest_cells_fade() {
    let t = theme();
    let evs: Vec<Ev> = (0..12).map(|i| ev(if i == 11 { EvKind::Run } else { EvKind::Edit }, i)).collect();
    let still: String = ribbon(&evs, 12, &t, false, 12, None).0.iter().map(|c| c.text.clone()).collect();
    assert!(still.ends_with('❯'));
    let frames: Vec<String> = [0u64, 166, 332, 498]
        .iter()
        .map(|ms| ribbon(&evs, 12, &t, false, 12, Some(*ms)).0.last().map(|c| c.text.clone()).unwrap_or_default())
        .collect();
    assert_eq!(frames, ["◜", "◝", "◞", "◟"]);
    let (cells, _) = ribbon(&evs, 12, &t, false, 12, None);
    assert_ne!(cells[0].style.fg, cells[5].style.fg, "the oldest cell is dimmer than the middle ones");
    assert_eq!(cells[5].style.fg, Some(t.accent));
    assert_eq!(cells[6].style.fg, Some(t.accent), "past 40% they are the same");
}

#[test]
fn an_error_keeps_its_red_for_thirty_seconds_and_then_fades_like_the_rest() {
    let t = theme();
    let evs = vec![ev(EvKind::Error, 0), ev(EvKind::Read, 1), ev(EvKind::Read, 2), ev(EvKind::Read, 3)];
    let fresh = ribbon(&evs, 4, &t, false, 20, None).0;
    let old = ribbon(&evs, 4, &t, false, 100, None).0;
    assert_eq!(fresh[0].style.fg, Some(t.error));
    assert_ne!(old[0].style.fg, Some(t.error));
}

#[test]
fn the_todo_bar_fills_in_eighths() {
    assert_eq!(eighths(0.0, 6), (String::new(), "░░░░░░".to_string()));
    assert_eq!(eighths(1.0, 6), ("██████".to_string(), String::new()));
    let (f, e) = eighths(3.5 / 6.0, 6);
    assert_eq!((f.as_str(), e.as_str()), ("███▌", "░░"));
    for i in 0..=48 {
        let (f, e) = eighths(i as f64 / 48.0, 6);
        assert_eq!(width(&f) + width(&e), 6, "{i}");
    }
}

#[test]
fn the_todo_bar_has_a_fixed_width() {
    let t = theme();
    for (d, n) in [(0u16, 7u16), (3, 7), (7, 7), (12, 40)] {
        let spans = todo_spans(&t, d as f64 / n as f64, d, n, false);
        let w: usize = spans.iter().map(|s| width(&s.content)).sum();
        assert_eq!(w, todo_width(d, n), "{d}/{n}");
    }
}

#[test]
fn the_sparkline_is_scaled_to_its_own_maximum() {
    assert_eq!(spark(&[], 12), "");
    assert_eq!(spark(&[0, 0, 0], 12), "");
    assert_eq!(spark(&[1, 2, 4, 8], 12), "▂▃▅█");
    assert_eq!(spark(&[0, 8], 12), "▁█");
    assert_eq!(width(&spark(&(0..30).collect::<Vec<u32>>(), 12)), 12);
}

#[test]
fn the_drain_bar_shrinks_with_the_wait() {
    assert_eq!(drain(30, 30, 5), "▰▰▰▰▰");
    assert_eq!(drain(18, 30, 5), "▰▰▰▱▱");
    assert_eq!(drain(1, 30, 5), "▰▱▱▱▱");
    assert_eq!(drain(0, 30, 5), "▱▱▱▱▱");
}

#[test]
fn squash_keeps_the_centre_and_the_colours() {
    let a = Style::default().fg(Color::Red);
    let b = Style::default().fg(Color::Blue);
    let spans = vec![Span::styled("abcde", a), Span::styled("fghij", b)];
    let out = squash(spans.clone(), 10, 0.0);
    assert_eq!(out, spans);
    let out = squash(spans, 10, 0.6);
    let text: String = out.iter().map(|s| s.content.as_ref()).collect();
    assert_eq!(text, "   defg   ");
    assert_eq!(out[0].style, a);
    assert_eq!(out[1].style, b);
    // all squeezed away
    let gone: String = squash(vec![Span::raw("abc")], 3, 1.0).iter().map(|s| s.content.to_string()).collect();
    assert_eq!(gone, "   ");
}

#[test]
fn squash_level_peaks_in_the_middle_and_is_zero_outside() {
    assert_eq!(squash_level(0), 0.0);
    assert!((squash_level(180) - 0.8).abs() < 0.001);
    assert_eq!(squash_level(360), 0.0);
    assert_eq!(squash_level(9999), 0.0);
    assert!(squash_level(90) < squash_level(180));
}

#[test]
fn the_letter_legs_follow_the_timeline() {
    assert_eq!(leg(0), Leg::Lift);
    assert_eq!(leg(119), Leg::Lift);
    assert!(matches!(leg(120), Leg::Fly(p) if p == 0.0));
    assert!(matches!(leg(570), Leg::Fly(p) if (p - 0.5).abs() < 0.01));
    assert!(matches!(leg(1019), Leg::Fly(p) if p > 0.99));
    assert!(matches!(leg(1020), Leg::Land(p) if p == 0.0));
    assert!(matches!(leg(1439), Leg::Land(p) if p > 0.99));
    assert_eq!(leg(1440), Leg::Gone);
    assert_eq!(path_p(0), 0.0);
    assert_eq!(path_p(1200), 1.0);
    let mut last = 0.0;
    for ms in (0..1440).step_by(30) {
        let p = path_p(ms);
        assert!(p >= last, "never goes back");
        last = p;
    }
}

#[test]
fn a_bounce_goes_out_half_way_and_comes_back() {
    assert_eq!(bounce_p(0), 0.0);
    assert!((bounce_p(300) - 0.5).abs() < 0.001);
    assert_eq!(bounce_p(600), 0.0);
    assert_eq!(bounce_p(5000), 0.0);
}

#[test]
fn the_path_runs_from_anchor_to_anchor_and_never_leaves_the_body() {
    let body = Rect::new(2, 3, 60, 20);
    for (a, b) in [((50, 5), (5, 5)), ((5, 5), (50, 20)), ((30, 5), (30, 18)), ((10, 3), (12, 3)), ((59, 22), (2, 3))] {
        let path = Path::new(a, b);
        assert_eq!(path.at(0.0, body), clamp_in(a.0 as f32, a.1 as f32, body));
        assert_eq!(path.at(1.0, body), clamp_in(b.0 as f32, b.1 as f32, body));
        for i in 0..=40 {
            let (x, y) = path.at(i as f32 / 40.0, body);
            assert!(
                x >= body.x && x < body.x + body.width && y >= body.y && y < body.y + body.height,
                "{a:?}->{b:?} {x},{y}"
            );
        }
    }
}

#[test]
fn the_curve_rises_above_a_flat_pair_and_bows_right_for_one_column() {
    let body = Rect::new(0, 0, 100, 40);
    let flat = Path::new((60, 20), (10, 20));
    let mid = flat.at(0.5, body);
    assert!(mid.1 < 20, "the letter arcs up: {mid:?}");
    let tall = Path::new((30, 5), (30, 25));
    let mid = tall.at(0.5, body);
    assert!(mid.0 > 30, "bows right: {mid:?}");
}

#[test]
fn the_trail_has_five_samples_behind_the_head_and_none_before_the_lift() {
    let body = Rect::new(0, 0, 100, 40);
    let path = Path::new((70, 10), (10, 10));
    assert!(trail(50, &path, body).is_empty());
    let t = trail(570, &path, body);
    assert_eq!(t.len(), 5);
    let head = path.at(path_p(570), body);
    assert!(t[0].0 >= head.0, "behind the head, nearer the sender: {t:?} {head:?}");
    assert_eq!(trail_glyph(0, false), "•");
    assert_eq!(trail_glyph(4, false), ".");
    assert_eq!(trail_glyph(0, true), ".");
}

#[test]
fn a_hop_steps_between_blocks() {
    let (a, b) = ((2, 2), (50, 8));
    assert_eq!(hop(a, b, 0.0, 5), a);
    assert_eq!(hop(a, b, 1.0, 5), b);
    let mid = hop(a, b, 0.5, 5);
    assert!(mid.0 > 2 && mid.0 < 50);
    assert_eq!(hop(a, b, 0.19, 5), a, "holds a stop until the next");
}

#[test]
fn the_burst_radiates_six_particles_and_dies_at_400_ms() {
    assert_eq!(particles(0).len(), 6);
    assert!(particles(0).iter().all(|p| *p == (0, 0)));
    let wide = particles(399).iter().map(|p| p.0.abs()).max().unwrap();
    assert!(wide >= 5, "{wide}");
    assert!(particles(400).is_empty());
    assert!(particles(100).iter().map(|p| p.0.abs()).max() < particles(300).iter().map(|p| p.0.abs()).max());
}

#[test]
fn a_failed_run_shakes_four_times_then_stops() {
    let seq: Vec<i32> = [0u64, 60, 120, 180, 240, 500].iter().map(|m| shake(*m)).collect();
    assert_eq!(seq, [1, -1, 1, -1, 0, 0]);
}

#[test]
fn a_commit_goes_through_three_frames() {
    assert_eq!(commit_frame(0, false), "·");
    assert_eq!(commit_frame(80, false), "•");
    assert_eq!(commit_frame(160, false), "◉");
    assert_eq!(commit_frame(900, false), "◉");
    assert_eq!(commit_frame(0, true), ".");
}

#[test]
fn satellites_sit_two_cells_apart_from_the_right_corner() {
    let card = Rect::new(10, 5, 36, 6);
    assert_eq!(satellite_x(card, 0), 43);
    assert_eq!(satellite_x(card, 1), 41);
    assert_eq!(satellite_x(card, 3), 37);
    assert!(satellite_x(card, 3) > card.x);
}

fn sat(flight: Flight, angle: f32, age_ms: u64, end_ms: u64) -> Sat {
    Sat { flight, angle, age_ms, end_ms }
}

fn glyphs(marks: &[Mark]) -> Vec<&'static str> {
    marks.iter().map(|m| m.glyph).collect()
}

const HALF_PI: f32 = std::f32::consts::FRAC_PI_2;

#[test]
fn an_orbit_seen_edge_on_stays_between_its_columns_and_is_in_front_half_the_turn() {
    let mut front = 0;
    for i in 0..64 {
        let a = i as f32 / 64.0 * std::f32::consts::TAU;
        let (x, d) = orbit_at(10.0, 20.0, a, 1.0);
        assert!((10.0..=20.0).contains(&x), "{x} at {a}");
        front += usize::from(d > 0.0);
    }
    assert_eq!(front, 31, "the top half of the turn, ends excluded");
    assert_eq!(orbit_at(10.0, 20.0, 0.0, 0.0).0, 15.0, "a closed orbit is its middle");
}

#[test]
fn the_orbit_is_slower_when_quiet_quicker_when_busy_and_never_frantic() {
    let mut last = u64::MAX;
    for rate in [0, 10, 100, 1000, 10_000, 1_000_000] {
        let p = orbit_period(rate, false);
        assert!(p <= last && p >= 4000 && p.is_multiple_of(500), "{rate}: {p}");
        assert!(orbit_period(rate, true) <= p);
        last = p;
    }
    assert_eq!(orbit_period(0, false), 9000);
    assert_eq!(orbit_period(1_000_000, true), 4000);
}

#[test]
fn the_angle_goes_round_once_a_period_and_holds_when_still() {
    assert!((orbit_angle(1.0, 0, Some(6000)) - 1.0).abs() < 1e-5);
    assert!((orbit_angle(1.0, 6000, Some(6000)) - 1.0).abs() < 1e-4);
    assert!((orbit_angle(0.0, 1500, Some(6000)) - HALF_PI).abs() < 1e-4);
    assert_eq!(orbit_angle(2.0, 99_999, None), 2.0);
    // hours later it is still a small angle, not a float that lost its precision
    assert!(orbit_angle(0.0, 36_000_000 + 1500, Some(6000)) < std::f32::consts::TAU);
}

#[test]
fn the_orbit_eases_to_its_new_width_without_overshoot() {
    assert_eq!(ease_orbit((10.0, 20.0), (14.0, 20.0), 0), (10.0, 20.0));
    assert_eq!(ease_orbit((10.0, 20.0), (14.0, 20.0), ORBIT_EASE_MS), (14.0, 20.0));
    let mut last = 10.0;
    for ms in (0..=ORBIT_EASE_MS).step_by(20) {
        let (lo, _) = ease_orbit((10.0, 20.0), (14.0, 20.0), ms);
        assert!(lo >= last && lo <= 14.0);
        last = lo;
    }
}

#[test]
fn a_satellite_grows_from_a_point_and_is_big_in_front_and_small_behind() {
    let t = theme();
    let o = (10.0, 20.0);
    let born =
        |ms| glyphs(&sat_marks(&t, sat(Flight::Orbit { busy: false }, HALF_PI, ms, 0), o, t.modal_bg, false, false));
    assert_eq!(born(0), ["·"]);
    assert_eq!(born(60), ["•"]);
    assert_eq!(born(SAT_SPAWN_MS), ["●"]);
    let behind = sat_marks(&t, sat(Flight::Orbit { busy: false }, -HALF_PI, 5000, 0), o, t.modal_bg, false, false);
    assert_eq!(glyphs(&behind), ["·"]);
    let front = sat_marks(&t, sat(Flight::Orbit { busy: false }, HALF_PI, 5000, 0), o, t.modal_bg, false, false);
    assert!(front[0].bold && !behind[0].bold);
    assert_eq!(front[0].color, t.accent, "in front it has the accent itself");
    assert_ne!(behind[0].color, t.accent, "behind it is dimmer");
    // ASCII terminals get the same sizes in plain letters
    let a = sat_marks(&t, sat(Flight::Orbit { busy: false }, HALF_PI, 5000, 0), o, t.modal_bg, true, false);
    assert_eq!(glyphs(&a), ["O"]);
}

#[test]
fn a_busy_satellite_trails_two_fading_dots_behind_it_and_a_quiet_one_none() {
    let t = theme();
    let o = (10.0, 20.0);
    let busy = sat_marks(&t, sat(Flight::Orbit { busy: true }, HALF_PI, 5000, 0), o, t.modal_bg, false, false);
    assert_eq!(glyphs(&busy), ["·", "∙", "●"], "farthest first, the head last");
    // going round, the front half moves left: the trail is to the right of the head
    assert!(busy[0].x > busy[1].x && busy[1].x > busy[2].x);
    assert_eq!(busy[1].color, trail_color(&t, t.modal_bg, 2));
    let quiet = sat_marks(&t, sat(Flight::Orbit { busy: false }, HALF_PI, 5000, 0), o, t.modal_bg, false, false);
    assert_eq!(quiet.len(), 1);
    let still = sat_marks(&t, sat(Flight::Orbit { busy: true }, HALF_PI, 0, 0), o, t.modal_bg, false, true);
    assert_eq!(glyphs(&still), ["●"], "the reduced motion draws the end state alone");
}

#[test]
fn a_waiting_satellite_breathes_in_the_warning_colour_and_a_resting_one_is_dim() {
    let t = theme();
    let o = (10.0, 20.0);
    let wait = |ms, still| sat_marks(&t, sat(Flight::Wait, 0.0, ms, 0), o, t.modal_bg, false, still)[0].clone();
    assert_eq!(wait(SAT_BREATH_MS * 3, false).color, t.warn);
    assert_ne!(wait(SAT_BREATH_MS * 3 + SAT_BREATH_MS / 2, false).color, t.warn);
    assert_eq!(wait(SAT_BREATH_MS * 3 + SAT_BREATH_MS / 2, true).color, t.warn, "still, it does not breathe");
    let rest = sat_marks(&t, sat(Flight::Rest, 0.0, 9000, 0), o, t.modal_bg, false, false);
    assert_eq!((rest[0].glyph, rest[0].color), ("•", t.dim2));
}

#[test]
fn an_ending_satellite_pulses_then_sinks_into_the_middle_and_is_gone() {
    let t = theme();
    let o = (10.0, 20.0);
    let end = |ok, ms| sat_marks(&t, sat(Flight::End { ok }, 0.0, 9000, ms), o, t.modal_bg, false, false);
    let pulse = end(true, 0);
    assert_eq!(glyphs(&pulse), ["·", "·", "●"]);
    assert!(pulse[2].bold && pulse[0].x < pulse[2].x && pulse[1].x > pulse[2].x);
    let wider = end(true, SAT_DONE_MS / 4);
    assert!(wider[1].x - wider[2].x > pulse[1].x - pulse[2].x, "the pulse runs out along the line");
    assert_eq!(wider[2].color, t.success);
    // it sinks from where it was (the right end at angle 0) towards the middle, shrinking
    let mut last = 21.0;
    let mut size = 3;
    for ms in (SAT_DONE_MS * 2 / 5..SAT_DONE_MS).step_by(25) {
        let m = end(true, ms);
        assert_eq!(m.len(), 1);
        let k = ["·", "•", "●"].iter().position(|g| *g == m[0].glyph).unwrap();
        assert!(m[0].x <= last && m[0].x >= 15.0 && k <= size, "{ms}: {m:?}");
        last = m[0].x;
        size = k;
    }
    assert!(end(true, SAT_DONE_MS).is_empty());
    // a failure shows its cross for most of a second and a half, in the error colour
    let fail = end(false, SAT_FAIL_MS / 2);
    assert_eq!((fail[2].glyph, fail[2].color), ("✗", t.error));
    let a = sat_marks(&t, sat(Flight::End { ok: false }, 0.0, 9000, 100), o, t.modal_bg, true, false);
    assert_eq!(a[2].glyph, "x");
    assert!(end(false, SAT_FAIL_MS).is_empty());
}
#[test]
fn breath_and_hump_are_bounded_and_periodic() {
    assert!(breath(0, 1600) < 0.001);
    assert!(breath(800, 1600) > 0.999);
    assert!((breath(1600, 1600) - breath(0, 1600)).abs() < 0.001);
    assert_eq!(hump_ms(450, 450), 0.0);
    assert!(hump_ms(225, 450) > 0.99);
}

#[test]
fn the_heartbeat_has_a_bright_cell_only_when_asked() {
    let t = theme();
    let beat = heartbeat(&[1, 3, 5, 7, 5, 3, 1, 2], 8, &t, Some(2));
    let text: String = beat.iter().map(|s| s.content.as_ref()).collect();
    assert_eq!(width(&text), 10);
    assert_eq!(beat[3].style.fg, Some(t.accent));
    assert_eq!(beat[1].style.fg, Some(t.accent2));
    let calm = heartbeat(&[1, 3, 5], 8, &t, None);
    assert!(calm.iter().all(|s| s.style.fg != Some(t.accent)));
}
