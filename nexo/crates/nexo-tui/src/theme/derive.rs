//! `nexo` on the terminal's own background. The window is never painted, so the panels, the borders, the grounds of a
//! diff and the text follow the ground the terminal says it has ([`crate::ground`]): each surface keeps the distance
//! in light it was drawn with, and each text colour moves only as far as it must to read on all of them.

use super::*;

type Rgb = (u8, u8, u8);

/// Where `nexo` is drawn. Empty for a theme that paints a ground of its own.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct Place {
    /// The terminal's background, when it said it.
    ground: Option<Rgb>,
    /// The surface text reads worst on. None: the colours are as they were drawn.
    worst: Option<Color>,
    /// Dark text on a light ground.
    pub(super) light: bool,
}

/// The ground `nexo` was drawn on: there, and on one the eye takes for it, its surfaces are the drawn ones.
const HOME: Rgb = (0x27, 0x28, 0x22);
const LIGHT_HOME: Rgb = (0xfa, 0xfa, 0xfa);
const WHITE: Color = Color::Rgb(255, 255, 255);
const BLACK: Color = Color::Rgb(0, 0, 0);
/// The contrast text needs (WCAG AA).
const READS: f64 = 4.5;
/// The least contrast between `dim` and `dim2` (1.16 as drawn).
const SOFT_STEP: f64 = 1.12;
/// How far, per channel, an entry of the 256-colour palette may be from a surface and still stand for it.
const CLOSE: u8 = 12;

fn linear(v: u8) -> f64 {
    let v = f64::from(v) / 255.0;
    if v <= 0.04045 {
        v / 12.92
    } else {
        ((v + 0.055) / 1.055).powf(2.4)
    }
}

fn encoded(l: f64) -> u8 {
    let l = l.clamp(0.0, 1.0);
    let v = if l <= 0.003_130_8 { l * 12.92 } else { 1.055 * l.powf(1.0 / 2.4) - 0.055 };
    (v * 255.0).round() as u8
}

/// What a terminal shows for `c`. People change the first 16 colours: their standard values are the nearest guess.
pub(crate) fn shown_rgb(c: Color) -> Option<Rgb> {
    Some(match c {
        Color::Rgb(r, g, b) => (r, g, b),
        Color::Indexed(n @ 16..) => return crate::motion::indexed_rgb(n),
        Color::Black | Color::Indexed(0) => (0, 0, 0),
        Color::Red | Color::Indexed(1) => (128, 0, 0),
        Color::Green | Color::Indexed(2) => (0, 128, 0),
        Color::Yellow | Color::Indexed(3) => (128, 128, 0),
        Color::Blue | Color::Indexed(4) => (0, 0, 128),
        Color::Magenta | Color::Indexed(5) => (128, 0, 128),
        Color::Cyan | Color::Indexed(6) => (0, 128, 128),
        Color::Gray | Color::Indexed(7) => (192, 192, 192),
        Color::DarkGray | Color::Indexed(8) => (128, 128, 128),
        Color::LightRed | Color::Indexed(9) => (255, 0, 0),
        Color::LightGreen | Color::Indexed(10) => (0, 255, 0),
        Color::LightYellow | Color::Indexed(11) => (255, 255, 0),
        Color::LightBlue | Color::Indexed(12) => (0, 0, 255),
        Color::LightMagenta | Color::Indexed(13) => (255, 0, 255),
        Color::LightCyan | Color::Indexed(14) => (0, 255, 255),
        Color::White | Color::Indexed(15) => (255, 255, 255),
        Color::Reset => return None,
    })
}

/// The contrast of two colours as a terminal shows them. One with no value of its own (`Reset`) never fails.
fn ratio(a: Color, b: Color) -> f64 {
    let rgb = |c| shown_rgb(c).map(|(r, g, b)| Color::Rgb(r, g, b));
    rgb(a).zip(rgb(b)).and_then(|(a, b)| contrast_ratio(a, b)).unwrap_or(f64::INFINITY)
}

/// The largest difference of a channel.
fn apart(a: Rgb, b: Rgb) -> u8 {
    a.0.abs_diff(b.0).max(a.1.abs_diff(b.1)).max(a.2.abs_diff(b.2))
}

/// Whether dark text reads better than light text on `(r, g, b)`.
pub(super) fn light_ground((r, g, b): Rgb) -> bool {
    let g = Color::Rgb(r, g, b);
    ratio(BLACK, g) > ratio(WHITE, g)
}

/// `c`, drawn on `home`, at the same distance in light from `g`: added on a dark ground, in proportion on a light one.
/// A `grey` surface takes the hue of `g`.
fn moved(c: Color, home: Rgb, g: Rgb, light: bool, grey: bool) -> Color {
    let Color::Rgb(cr, cg, cb) = c else { return c };
    let hue = |(r, g, b): Rgb| {
        let (r, g, b) = (linear(r), linear(g), linear(b));
        // near black a channel says little about hue: the floor keeps the lift neutral there
        let y = 0.2126 * r + 0.7152 * g + 0.0722 * b + 0.01;
        [(r + 0.01) / y, (g + 0.01) / y, (b + 0.01) / y]
    };
    let (to, from) = (hue(g), hue(home));
    let channel = |i: usize, c: u8, home: u8, g: u8| {
        let (c, home, g) = (linear(c), linear(home), linear(g));
        encoded(if light { g * c / home } else { g + (c - home) * if grey { to[i] / from[i] } else { 1.0 } })
    };
    Color::Rgb(channel(0, cr, home.0, g.0), channel(1, cg, home.1, g.1), channel(2, cb, home.2, g.2))
}

impl Theme {
    /// `nexo` on the terminal's `ground`. None: it did not say, and `light` is what the environment hints; panels
    /// then keep the terminal's own ground and stand out by their border, and plain and bold text its own ink.
    pub fn nexo_on(ground: Option<Rgb>, light: bool) -> Theme {
        let drawn = Theme { place: Place { ground, ..Place::default() }, ..Theme::nexo() };
        let light = ground.map_or(light, light_ground);
        let mut t = if light {
            Theme {
                name: drawn.name,
                description: drawn.description,
                bg: Color::Reset,
                bar_bg: Color::Reset,
                place: Place { light: true, ..drawn.place },
                ..Theme::light()
            }
        } else {
            drawn
        };
        match ground {
            // there the surfaces are the drawn ones
            Some(g) if apart(g, HOME) <= 2 => {}
            Some(g) => t.lift(g, light),
            None => {
                t.panels_mut().into_iter().for_each(|c| *c = Color::Reset);
                (t.fg, t.strong, t.bar_fg) = (Color::Reset, Color::Reset, Color::Reset);
                t.border = rgb(0x6c6c6c);
                t.selection_bg = rgb(if light { 0xd6ece9 } else { 0x2c324c });
            }
        }
        t.fit(light, |c| c);
        t
    }

    /// Every surface at its drawn distance from `g`.
    fn lift(&mut self, g: Rgb, light: bool) {
        let ground = Color::Rgb(g.0, g.1, g.2);
        let (home, ink) = if light { (LIGHT_HOME, BLACK) } else { (HOME, WHITE) };
        if light {
            // `light` has cool greys; these take the hue of the ground
            (self.modal_bg, self.border) = (rgb(0xf5f5f5), rgb(0xa3a3a3));
            (self.bg_alt, self.code_bg) = (rgb(0xefefef), rgb(0xefefef));
        }
        self.border = moved(self.border, home, g, light, true);
        for c in [&mut self.modal_bg, &mut self.bg_alt, &mut self.code_bg] {
            *c = moved(*c, home, g, light, true);
        }
        for c in [&mut self.selection_bg, &mut self.diff_add_bg, &mut self.diff_del_bg] {
            *c = moved(*c, home, g, light, false);
        }
        // the drawn selection leaves the softer text short of contrast
        self.selection_bg = mix(ground, self.selection_bg, 0.6);
        // on a middle ground a surface comes back towards it until text can read there
        let back = |c: Color| {
            let mut steps = (0..4).map(|n| mix(c, ground, n as f32 / 4.0));
            steps.find(|c| ratio(ink, *c) >= READS + 0.05).unwrap_or(ground)
        };
        self.selection_bg = back(self.selection_bg);
        self.panels_mut().into_iter().for_each(|c| *c = back(*c));
    }

    /// Moves each text colour towards black or white until it reads on the ground and on the panels, with the colours as
    /// `shown`. The fills of a diff, the tints and the rows have no say here: see [`Theme::fit_rows`].
    fn fit(&mut self, light: bool, shown: fn(Color) -> Color) {
        let ink = if light { BLACK } else { WHITE };
        let Some((r, g, b)) = self.place.ground else {
            // nobody knows whether it is black or white: a colour that reads on both, or the terminal's own ink
            self.inks_mut().into_iter().for_each(|c| *c = on_either(*c, shown));
            self.place.worst = Some(if light { WHITE } else { BLACK });
            return;
        };
        let ground = Color::Rgb(r, g, b);
        let mut worst = ground;
        for c in [self.modal_bg, self.bg_alt, self.code_bg] {
            let c = shown(c);
            if ratio(ink, c) < ratio(ink, worst) {
                worst = c;
            }
        }
        for c in self.inks_mut() {
            *c = nudge(*c, ink, worst, shown);
        }
        // the two soft texts keep a step between them; 16 colours have none to spare
        if !matches!(shown(self.dim), Color::Rgb(..) | Color::Indexed(_)) {
            self.place.worst = Some(worst);
            return;
        }
        let soft = shown(self.dim2);
        let apart_and_read = |c: &Color| ratio(shown(*c), soft) >= SOFT_STEP && ratio(shown(*c), worst) >= READS;
        let mut steps = (0..20).map(|n| mix(self.dim, ink, n as f32 / 20.0));
        self.dim = steps.find(apart_and_read).unwrap_or(self.dim);
        self.place.worst = Some(worst);
    }

    /// Readies `nexo` for a palette of `depth` before its colours are mapped to it: a surface with no entry close to
    /// it, or with one no text reads on, is left to the terminal, and the text is fitted again as it will show.
    pub(super) fn fit_palette(&mut self, depth: Depth) {
        if self.place.worst.is_none() {
            return;
        }
        let light = self.is_light();
        if depth == Depth::Ansi16 {
            self.panels_mut().into_iter().for_each(|c| *c = Color::Reset);
            self.border = Color::DarkGray;
            self.selection_bg = if light { Color::Gray } else { Color::Blue };
            self.fit(light, to_ansi16);
            return;
        }
        let (ink, away) = if light { (BLACK, WHITE) } else { (WHITE, BLACK) };
        for c in self.panels_mut() {
            let entry = to_indexed(*c);
            let far = shown_rgb(*c).zip(shown_rgb(entry)).is_some_and(|(a, b)| apart(a, b) > CLOSE);
            if far || ratio(ink, entry) < READS {
                *c = Color::Reset;
            }
        }
        // the chosen row is always painted: towards black or white until text reads on the entry it falls on
        let mut steps = (0..10).map(|n| mix(self.selection_bg, away, n as f32 / 10.0));
        self.selection_bg = steps.find(|c| ratio(ink, to_indexed(*c)) >= READS).unwrap_or(away);
        self.fit(light, to_indexed);
    }

    fn panels_mut(&mut self) -> [&mut Color; 5] {
        [&mut self.modal_bg, &mut self.bg_alt, &mut self.code_bg, &mut self.diff_add_bg, &mut self.diff_del_bg]
    }

    /// The colours text is written in.
    pub(super) fn inks_mut(&mut self) -> [&mut Color; 22] {
        [
            &mut self.fg,
            &mut self.dim,
            &mut self.dim2,
            &mut self.accent,
            &mut self.accent2,
            &mut self.h1,
            &mut self.h2,
            &mut self.strong,
            &mut self.inline,
            &mut self.code_fg,
            &mut self.user,
            &mut self.assistant,
            &mut self.success,
            &mut self.money,
            &mut self.error,
            &mut self.warn,
            &mut self.warn2,
            &mut self.info,
            &mut self.diff_add,
            &mut self.diff_del,
            &mut self.hunk,
            &mut self.bar_fg,
        ]
    }

    /// What is behind a cell with no background of its own, where a fade starts: the theme's ground, or for `nexo` the
    /// terminal's when it said it (`Reset` when it did not, and on 16 colours, which have no steps).
    pub fn ground(&self) -> Color {
        match (self.bg, self.place.ground) {
            (Color::Reset, Some((r, g, b))) => match self.palette()(Color::Rgb(r, g, b)) {
                c @ (Color::Rgb(..) | Color::Indexed(_)) => c,
                _ => Color::Reset,
            },
            _ => self.bg,
        }
    }

    /// How this theme's colours were mapped to what the terminal shows.
    fn palette(&self) -> fn(Color) -> Color {
        // not `fg`: that is the terminal's own where its ground is not known
        // nor a text colour: one that does not read there is `Reset`
        match self.border {
            Color::Rgb(..) => |c| c,
            Color::Indexed(_) => to_indexed,
            _ => to_ansi16,
        }
    }

    /// `c`, or what shows through when it paints nothing: where a fade over it starts.
    pub fn under(&self, c: Color) -> Color {
        if c == Color::Reset {
            self.ground()
        } else {
            c
        }
    }

    /// The ground the stars rise from. `Reset` is taken as black.
    pub(crate) fn sky(&self) -> Color {
        if self.place.worst.is_none() {
            return self.bg;
        }
        match self.ground() {
            Color::Reset if self.is_light() => self.palette()(WHITE),
            c => c,
        }
    }

    /// A colour that is not one of the theme's (syntax, a provider's tone), moved until it reads where `nexo` was
    /// fitted to the terminal; on any other theme as it is, mapped to what the terminal shows.
    pub fn readable(&self, c: Color) -> Color {
        let Some(worst) = self.place.worst else { return self.adapt(c) };
        let (ink, shown) = (if self.is_light() { BLACK } else { WHITE }, self.palette());
        match self.place.ground {
            Some(_) => shown(nudge(c, ink, worst, shown)),
            None => shown(on_either(c, shown)),
        }
    }

    /// `hue` laid over the surface `base` at `amount`; where `nexo` was fitted, only as much as lets `text` read.
    pub(crate) fn wash(&self, base: Color, hue: Color, amount: f32, text: &[Color]) -> Color {
        let at = |k: f32| crate::motion::fade(self, base, hue, amount * k);
        if self.place.worst.is_none() {
            return at(1.0);
        }
        let reads = |c: &Color| text.iter().all(|t| ratio(*t, *c) >= READS);
        (0..8).map(|n| at(1.0 - n as f32 / 8.0)).find(reads).unwrap_or(base)
    }

    /// The text of a chosen row, of the one under the pointer and of any fill that is not a panel (a diff, a tint), moved
    /// until it reads there where `nexo` was fitted to the terminal. Only those cells: a fill of a few rows must not
    /// decide the colours of all the text.
    pub(crate) fn fit_rows(&self, buf: &mut ratatui::buffer::Buffer) {
        if self.place.worst.is_none() {
            return;
        }
        let rows = [self.selection_bg, self.hover().bg.unwrap_or(Color::Reset)];
        let panels = [Color::Reset, self.modal_bg, self.bg_alt, self.code_bg];
        let written = |s: &str| s.chars().next().is_some_and(|c| c.is_alphanumeric() || c.is_ascii_graphic());
        let mut done: Vec<([Color; 2], Color)> = Vec::new();
        for cell in &mut buf.content {
            let fitted = !rows.contains(&cell.bg) && (panels.contains(&cell.bg) || !written(cell.symbol()));
            if fitted || cell.bg == Color::Reset || cell.fg == cell.bg {
                continue;
            }
            let key = [cell.fg, cell.bg];
            cell.fg = match done.iter().find(|(k, _)| *k == key) {
                Some((_, c)) => *c,
                None => {
                    let c = self.on_row(cell.fg, cell.bg);
                    done.push((key, c));
                    c
                }
            };
        }
    }

    /// `text` as it reads on the row `row`; the terminal's own ink, which nobody knows, as black or white.
    pub(super) fn on_row(&self, text: Color, row: Color) -> Color {
        let (ink, shown) = (if ratio(BLACK, row) > ratio(WHITE, row) { BLACK } else { WHITE }, self.palette());
        match shown_rgb(text) {
            None => shown(ink),
            Some(_) if ratio(text, row) >= READS => text,
            Some((r, g, b)) => shown(nudge(Color::Rgb(r, g, b), ink, row, shown)),
        }
    }

    /// The text on a fill of `fill` (a badge, a lit button).
    pub(crate) fn ink_on(&self, fill: Color) -> Color {
        // a fill the terminal has no colour for is not painted: its own ink reads there
        if self.place.worst.is_none() || fill == Color::Reset {
            return self.bg;
        }
        let inks = [self.ground(), self.palette()(BLACK), self.palette()(WHITE)];
        inks.into_iter().find(|c| *c != Color::Reset && ratio(*c, fill) >= READS).unwrap_or(inks[1])
    }

    /// Whether `text` reads on `on`. A mapped colour counts by what it shows where `nexo` was fitted, else it passes.
    pub(super) fn reads(&self, text: Color, on: Color) -> bool {
        match self.place.worst {
            Some(_) => ratio(text, on) >= READS,
            None => contrast_ratio(text, on).is_none_or(|r| r >= READS),
        }
    }
}

/// The entry of the 256-colour palette nearest in hue to a colour that reads on black and on white. Only these and 98,
/// a purple, do.
fn either_entry((r, g, b): Rgb) -> Color {
    let most = r.max(g).max(b);
    Color::Indexed(match most {
        _ if most - r.min(g).min(b) <= 30 => 243, // grey
        _ if g == most => 29,                     // green
        _ if b == most => 63,                     // blue
        _ if b > g => 163,                        // red
        _ => 131,                                 // orange
    })
}

/// `c` moved as little as it takes to read on black and on white. When no step does, 256 colours keep the hue, and
/// else it is `Reset`, the terminal's own ink.
fn on_either(c: Color, shown: fn(Color) -> Color) -> Color {
    let Some(drawn) = shown_rgb(c) else { return c };
    let none = if matches!(shown(c), Color::Indexed(_)) { either_entry(drawn) } else { Color::Reset };
    let mut steps = (0..=100).flat_map(|n| [BLACK, WHITE].map(|ink| mix(c, ink, n as f32 / 100.0)));
    steps.find(|c| [BLACK, WHITE].iter().all(|on| ratio(shown(*c), *on) >= READS)).unwrap_or(none)
}

/// `c` moved towards `ink` until it reads on `worst`.
fn nudge(c: Color, ink: Color, worst: Color, shown: fn(Color) -> Color) -> Color {
    let mut steps = (0..20).map(|n| mix(c, ink, n as f32 / 20.0));
    steps.find(|c| ratio(shown(*c), worst) >= READS).unwrap_or(ink)
}

#[cfg(test)]
mod tests;
