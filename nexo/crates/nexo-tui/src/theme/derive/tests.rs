use super::*;

const GROUNDS: [u32; 10] =
    [0x000000, 0x0c0c0c, 0x1e1e1e, 0x272822, 0x282a36, 0x002b36, 0x1a1b26, 0x300a24, 0xffffff, 0xfdf6e3];

fn on(hex: u32) -> Theme {
    Theme::nexo_on(Some(((hex >> 16) as u8, (hex >> 8) as u8, hex as u8)), false)
}

/// The surfaces that carry text, the terminal's ground included.
fn surfaces(t: &Theme) -> [Color; 7] {
    let (r, g, b) = t.place.ground.unwrap();
    [Color::Rgb(r, g, b), t.modal_bg, t.bg_alt, t.code_bg, t.diff_add_bg, t.diff_del_bg, t.user_band().bg.unwrap()]
}

/// Every text colour of `t` on every surface that carries text, and on a diff and the two rows as they are drawn.
fn all_read(t: &Theme, what: &str) {
    let mut inks = t.clone();
    for ink in inks.inks_mut() {
        // on a diff the text is fitted as the frame is drawn: `on_rows`
        for s in surfaces(t).into_iter().filter(|s| ![t.diff_add_bg, t.diff_del_bg].contains(s)) {
            let r = ratio(*ink, s);
            assert!(r >= READS, "{what}: {ink:?} on {s:?} is {r:.2}");
        }
        on_rows(t, *ink, what);
    }
    let r = ratio(t.highlight_fg, t.highlight_bg);
    assert!(r >= READS, "{what}: the search mark is {r:.2}");
}

/// `ink` in a cell of the chosen row, of the one under the pointer and of a diff, through what a frame does last.
fn on_rows(t: &Theme, ink: Color, what: &str) {
    let rows = [t.selection_bg, t.hover().bg.unwrap_or(Color::Reset), t.diff_add_bg, t.diff_del_bg];
    on_fills(t, ink, &rows, what);
}

fn on_fills(t: &Theme, ink: Color, rows: &[Color], what: &str) {
    let area = ratatui::layout::Rect::new(0, 0, rows.len() as u16 + 1, 1);
    let mut buf = ratatui::buffer::Buffer::empty(area);
    buf.set_string(0, 0, "a".repeat(area.width as usize), Style::default().fg(ink));
    (0..).zip(rows).for_each(|(x, row)| buf[(x, 0)].bg = *row);
    t.fit_rows(&mut buf);
    for (x, row) in rows.iter().enumerate() {
        let r = ratio(buf[(x as u16, 0)].fg, *row);
        assert!(r >= READS, "{what}: {ink:?} is {r:.2} on the row {row:?}");
    }
    assert_eq!(buf[(area.width - 1, 0)].fg, ink, "{what}: off the rows a colour is left alone");
}

/// A grid of the whole cube, dark to light.
fn sweep() -> impl Iterator<Item = u32> {
    (0..16u32.pow(3)).map(|n| (n / 256) * 0x110000 + (n / 16 % 16) * 0x1100 + (n % 16) * 0x11)
}

#[test]
fn on_the_ground_it_was_drawn_on_the_surfaces_are_the_drawn_ones_and_text_moves_only_where_it_fell_short() {
    let (t, drawn) = (on(0x272822), Theme::nexo());
    for (got, today) in [
        (t.modal_bg, 0x2b2c26),
        (t.bg_alt, 0x2f302a),
        (t.code_bg, 0x2f302a),
        (t.border, 0x49483e),
        (t.selection_bg, 0x414868),
        (t.diff_add_bg, 0x2f3b1c),
        (t.diff_del_bg, 0x40202b),
    ] {
        assert_eq!(got, rgb(today));
    }
    let (mut fitted, mut before) = (t.clone(), drawn.clone());
    for (now, was) in fitted.inks_mut().into_iter().zip(before.inks_mut()) {
        let read = surfaces(&t).iter().all(|s| ratio(*was, *s) >= READS);
        assert!(!read || now == was, "{was:?} read already and is {now:?}");
    }
    assert!((SOFT_STEP..1.2).contains(&ratio(t.dim, t.dim2)), "{:?} moves no further than the step", t.dim);
    assert_eq!((t.fg, t.accent, t.success, t.warn), (drawn.fg, drawn.accent, drawn.success, drawn.warn));
    assert_eq!(on(0x262921).colours(), t.colours(), "a ground the eye takes for it is the same one");
}

/// The green fill of a diff asks for a red as light as `#fb72b7`: only the red written on it moves that far.
#[test]
fn a_diff_does_not_decide_the_red_of_all_the_text() {
    let t = on(0x272822);
    for red in [t.error, t.assistant, t.diff_del] {
        assert!(ratio(red, t.diff_add_bg) < READS, "{red:?} is fitted to the diff");
        assert!((READS..READS + 0.35).contains(&ratio(red, t.bg_alt)), "{red:?} moves only as a card asks");
    }
    assert_eq!(t.accent2, Theme::nexo().accent2, "the purple reads on a card as it was drawn");
}

#[test]
fn a_row_does_not_decide_the_colours_of_all_the_text() {
    // red moves only as far as the cards ask for
    for (hex, most) in [(0x000000, 0), (0x0c0c0c, 0), (0x1e1e1e, 40), (0x1a1b26, 40), (0x282a36, 80), (0x002b36, 70)] {
        let (Color::Rgb(r, g, b), Color::Rgb(dr, dg, db)) = (on(hex).error, Theme::nexo().error) else { panic!("rgb") };
        assert!(apart((r, g, b), (dr, dg, db)) <= most, "#{hex:06x}: red is {r:02x}{g:02x}{b:02x}");
    }
    for hex in GROUNDS.into_iter().chain(sweep()) {
        let t = on(hex);
        // on a middle ground both are at the end of the scale
        if ![BLACK, WHITE].contains(&t.dim) && ratio(BLACK, rgb(hex)).max(ratio(WHITE, rgb(hex))) > 7.0 {
            assert!(ratio(t.dim, t.dim2) >= 1.1, "#{hex:06x}: {:?} and {:?} are one colour", t.dim, t.dim2);
        }
    }
}

#[test]
fn text_reads_on_every_surface_of_every_ground() {
    for hex in GROUNDS.into_iter().chain(sweep()) {
        all_read(&on(hex), &format!("#{hex:06x}"));
    }
}

#[test]
fn text_reads_with_256_colours_too() {
    for hex in GROUNDS.into_iter().chain(sweep().step_by(7)) {
        let t = on(hex).downsampled_to(Depth::Indexed256);
        all_read(&t, &format!("#{hex:06x} in 256"));
        assert!(t.colours().iter().all(|c| matches!(c, Color::Indexed(_) | Color::Reset)));
    }
}

#[test]
fn with_16_colours_text_reads_on_the_ground_and_on_a_chosen_row() {
    for hex in GROUNDS.into_iter().chain(sweep()) {
        let mut t = on(hex).downsampled_to(Depth::Ansi16);
        let ground = rgb(hex);
        assert_eq!([t.modal_bg, t.bg_alt, t.code_bg, t.diff_add_bg, t.diff_del_bg], [Color::Reset; 5]);
        assert!(!t.colours().iter().any(|c| matches!(c, Color::Rgb(..) | Color::Indexed(_))));
        let text = t.chosen().fg.unwrap();
        assert!(ratio(text, t.selection_bg) >= READS, "#{hex:06x}: {text:?} on {:?}", t.selection_bg);
        let drawn = t.clone();
        for ink in t.inks_mut() {
            on_rows(&drawn, *ink, &format!("#{hex:06x} in 16"));
            assert!(ratio(*ink, ground) >= READS, "#{hex:06x}: {ink:?} is {:.2}", ratio(*ink, ground));
        }
    }
}

#[test]
fn a_panel_stands_out_quietly_and_has_the_hue_of_the_ground() {
    for hex in GROUNDS {
        let (t, ground) = (on(hex), rgb(hex));
        let lift = |c| ratio(c, ground);
        assert!((1.03..1.12).contains(&lift(t.modal_bg)), "#{hex:06x}: panel {:.2}", lift(t.modal_bg));
        assert!((1.08..1.25).contains(&lift(t.bg_alt)), "#{hex:06x}: card {:.2}", lift(t.bg_alt));
        assert!(lift(t.border) > 1.5, "#{hex:06x}: border {:.2}", lift(t.border));
        assert!(lift(t.selection_bg) > 1.15, "#{hex:06x}: chosen row {:.2}", lift(t.selection_bg));
        // the strongest and the weakest channel of the ground are the panel's
        let (Color::Rgb(gr, gg, gb), Color::Rgb(pr, pg, pb)) = (ground, t.modal_bg) else { panic!("rgb") };
        for (a, b, x, y) in [(gr, gg, pr, pg), (gg, gb, pg, pb), (gr, gb, pr, pb)] {
            let (d, e) = (i32::from(a) - i32::from(b), i32::from(x) - i32::from(y));
            assert!(d.abs() < 12 || d.signum() == e.signum(), "#{hex:06x}: {:?}", t.modal_bg);
            assert!((d - e).abs() <= 6, "#{hex:06x}: the panel {:?} has another hue", t.modal_bg);
        }
    }
}

#[test]
fn washes_and_foreign_colours_read_too() {
    for hex in GROUNDS.into_iter() {
        let t = on(hex);
        for hue in [t.accent, t.accent2, t.success, t.warn, t.error, t.info] {
            for amount in [0.07, 0.09, 0.14] {
                let wash = t.surface_tint(hue, amount).unwrap();
                assert_ne!(wash, t.bg_alt, "#{hex:06x}: the tint of {hue:?} shows");
                [hue, t.dim2].iter().for_each(|ink| on_fills(&t, *ink, &[wash], &format!("#{hex:06x}")));
            }
        }
        assert!(ratio(t.accent, t.todo_now_bg(1.0).bg.unwrap()) >= READS, "#{hex:06x}: the task being done");
        for c in [0x75715e, 0x000000, 0x808080, 0xffffff, 0xf92672] {
            assert!(ratio(t.readable(rgb(c)), t.code_bg) >= READS, "#{hex:06x}: #{c:06x} of the syntax");
        }
        for fill in [t.accent, t.accent2, t.error, t.success] {
            assert!(ratio(t.ink_on(fill), fill) >= READS, "#{hex:06x}: text on a badge");
        }
    }
}

#[test]
fn a_terminal_that_is_not_asked_is_black_where_that_is_known() {
    let wsl = Some("Ubuntu");
    for (term, windows, wsl, light, ground) in [
        (Some("linux"), false, None, false, Some((0, 0, 0))),
        (Some("linux"), false, None, true, Some((0, 0, 0))),
        (None, true, None, false, Some((0, 0, 0))),
        (None, true, None, true, None),
        (Some("xterm-256color"), false, wsl, false, Some((0, 0, 0))),
        (Some("xterm-256color"), false, wsl, true, None),
        (Some("xterm-256color"), false, Some(""), false, None),
        (Some("xterm-256color"), false, None, false, None),
        (None, false, None, false, None),
    ] {
        let got = unasked_ground(term, windows, wsl, light);
        assert_eq!(got, ground, "{term:?}, windows {windows}, wsl {wsl:?}, light {light}");
    }
    // there the accents are the drawn ones and the panels have a fill
    let (t, drawn) = (Theme::nexo_on(Some((0, 0, 0)), false), Theme::nexo());
    assert_eq!([t.accent, t.success], [drawn.accent, drawn.success]);
    assert!([t.modal_bg, t.code_bg, t.diff_add_bg].iter().all(|c| *c != Color::Reset));
}

#[test]
fn without_an_answer_no_surface_is_painted() {
    for light in [false, true] {
        let t = Theme::nexo_on(None, light);
        let unpainted = [t.bg, t.bar_bg, t.modal_bg, t.bg_alt, t.code_bg, t.diff_add_bg, t.diff_del_bg];
        assert_eq!(unpainted, [Color::Reset; 7]);
        assert_eq!(t.is_light(), light);
        assert_eq!(t.hover().bg, None, "the pointer underlines: there is no card to lift");
        assert_eq!(t.surface_tint(t.accent, 0.1), None);
        assert_eq!(t.ground(), Color::Reset);
        for ground in [0x000000, 0xffffff, 0x272822, 0xfdf6e3, 0x300a24] {
            assert!(ratio(t.border, rgb(ground)) >= 2.4, "the border shows on #{ground:06x}");
        }
        let paper = if light { WHITE } else { BLACK };
        let mut inks = t.clone();
        for ink in inks.inks_mut() {
            assert!(ratio(*ink, paper) >= READS, "{ink:?}");
            on_rows(&t, *ink, "unknown");
        }
        // nobody knows the ground: what is read most has the ink the terminal gives it
        assert_eq!([t.fg, t.strong, t.bar_fg], [Color::Reset; 3]);
        assert_eq!([1, 2, 3].map(|n| t.heading(n).fg), [Some(Color::Reset); 3]);
        assert!(ratio(t.chosen().fg.unwrap(), t.selection_bg) >= READS);
        assert!(t.on_chosen().fg.is_some_and(|c| c != Color::Reset && ratio(c, t.selection_bg) >= READS));
        for fill in [t.accent, t.accent2, t.error] {
            assert!(ratio(t.ink_on(fill), fill) >= READS);
        }
    }
}

/// The colours of `nexo` and of the code in it, where nobody knows whether the terminal is black or white.
#[test]
fn without_an_answer_every_text_reads_on_black_and_on_white() {
    for light in [false, true] {
        for depth in [Depth::True, Depth::Indexed256, Depth::Ansi16] {
            let mut t = Theme::nexo_on(None, light);
            if depth != Depth::True {
                t = t.downsampled_to(depth);
            }
            let code = "// a note\nfn main() { let s = \"text\"; print(42); }";
            let lines = crate::render::code::highlight(code, "rust", &t);
            let mut inks: Vec<Color> = lines.iter().flat_map(|l| &l.spans).filter_map(|s| s.style.fg).collect();
            assert!(inks.len() > 5, "the code is highlighted");
            inks.extend(t.clone().inks_mut().map(|c| *c));
            for ink in inks {
                for paper in [BLACK, WHITE] {
                    assert!(ratio(ink, paper) >= READS, "{depth:?}: {ink:?} is {:.2} on {paper:?}", ratio(ink, paper));
                }
            }
            for fill in [t.accent, t.accent2, t.error] {
                assert!(fill != Color::Reset || t.ink_on(fill) == Color::Reset, "{depth:?}: a badge with no fill");
            }
        }
    }
    let t = Theme::nexo_on(None, false);
    assert!([t.accent, t.error, t.success].iter().all(|c| matches!(c, Color::Rgb(..))), "24-bit colour keeps the hues");
}

/// A diff has no fill there: its two sides are told apart by their colour.
#[test]
fn without_an_answer_256_colours_keep_the_hues() {
    let t = Theme::nexo_on(None, false).downsampled_to(Depth::Indexed256);
    let hues = [t.diff_add, t.diff_del, t.accent, t.warn, t.success, t.error];
    assert_eq!(hues, [29, 163, 63, 131, 29, 163].map(Color::Indexed));
    let t = Theme::nexo_on(None, true).downsampled_to(Depth::Indexed256);
    assert!([t.diff_add, t.diff_del, t.accent, t.warn, t.info].iter().all(|c| matches!(c, Color::Indexed(_))));
    assert_ne!(t.diff_add, t.diff_del);
}

#[test]
fn a_light_ground_gets_dark_text_and_stays_nexo() {
    for hex in [0xffffff, 0xfdf6e3, 0xeee8d5] {
        let t = on(hex);
        assert!(t.is_light() && t.name == "nexo");
        assert_eq!((t.bg, t.bar_bg), (Color::Reset, Color::Reset), "the window is not painted");
        assert_eq!(t.syntax, Theme::light().syntax);
    }
    assert!(!on(0x000000).is_light() && !on(0x300a24).is_light());
}

#[test]
fn a_fade_starts_at_the_ground_of_the_terminal() {
    let t = on(0x002b36);
    assert_eq!(t.ground(), rgb(0x002b36));
    let half = crate::motion::fade(&t, t.ground(), t.accent, 0.5);
    assert!(half != t.ground() && half != t.accent, "{half:?} is a step, not a switch");
    assert_eq!(on(0x002b36).downsampled_to(Depth::Ansi16).ground(), Color::Reset);
    assert_eq!(Theme::dark().ground(), Theme::dark().bg);
}

#[test]
fn the_other_themes_are_as_they_were_drawn() {
    for n in NAMES.iter().filter(|n| **n != "nexo") {
        let t = Theme::by_name(n).unwrap();
        assert_eq!(t.place, Place::default());
        assert_eq!((t.ground(), t.ink_on(t.accent)), (t.bg, t.bg));
        assert_eq!(t.wash(t.bg_alt, t.accent, 0.14, &[t.dim]), crate::motion::fade(&t, t.bg_alt, t.accent, 0.14));
        assert_eq!(t.readable(rgb(0x75715e)), t.adapt(rgb(0x75715e)));
    }
}

#[test]
fn a_name_picks_the_colours_of_the_ground_the_terminal_said() {
    crate::ground::KNOWN.set(Some((0, 0, 0)));
    assert_eq!(Theme::by_name("nexo"), Some(on(0)));
    crate::ground::KNOWN.set(Some((255, 255, 255)));
    assert_eq!(Theme::by_name("nexo"), Some(on(0xffffff)));
    assert_eq!(Theme::by_name("dracula"), Some(Theme::dracula()), "a theme chosen by its name keeps its colours");
    if !nexo_core::env::no_color() {
        assert_eq!(Theme::pick("auto").name, "light");
        crate::ground::KNOWN.set(Some((0, 0, 0)));
        assert_eq!(Theme::pick("auto").name, "nexo");
    }
    crate::ground::KNOWN.set(None);
    // Windows is not asked and counts as black
    let unasked = if cfg!(windows) { on(0).modal_bg } else { Color::Reset };
    assert_eq!(Theme::by_name("nexo").unwrap().modal_bg, unasked);
    crate::ground::KNOWN.set(Some(HOME));
}
