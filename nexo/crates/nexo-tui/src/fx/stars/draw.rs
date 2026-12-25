//! Drawing the figure and the starfield above the welcome card.

use super::*;

/// Draws the figure above the card whose first row is `top` in `area`, slid up by `slide` rows and
/// faded by `away` (0..1) while the home unlocks, and then the starfield over the blank cells of the free
/// area above the card (the figure is left alone). Nothing when the room is too small.
pub fn draw(f: &mut Frame, app: &App, area: Rect, top: u16, slide: u16, away: f64) {
    draw_figure(f, app, area, top, slide, away);
    draw_sky(f, app, area, top, slide, away);
}

/// The starfield (see `fx_starfield`) on the blank cells of the rows above the card, over the whole width. Only
/// where the figure is (no figure, no room for it, the motion off, a mono theme, no true colour or the ASCII
/// fallback: no stars).
fn draw_sky(f: &mut Frame, app: &App, area: Rect, top: u16, slide: u16, away: f64) {
    let free = Rect { height: top.saturating_sub(slide).saturating_sub(area.y).min(area.height), ..area };
    if !app.fx.stars.shown.get() || !app.fx_on() || crate::ascii::wanted() || free.is_empty() {
        return;
    }
    let now = app.now();
    let keep = (1.0 - away).clamp(0.0, 1.0) as f32;
    let Some(look) = Look::on(&app.theme, app.fx.stars.sky_time(now), app.fx.stars.visibility(now) * keep) else {
        return;
    };
    render_stars(free, None, None, look, f.buffer_mut());
}

fn draw_figure(f: &mut Frame, app: &App, area: Rect, top: u16, slide: u16, away: f64) {
    let free = top.saturating_sub(area.y).saturating_sub(1);
    let figure = app.opts.figure;
    let galaxy = figure == Figure::Galaxy;
    let size = match figure {
        Figure::None => None,
        Figure::Galaxy => fx_galaxy::fit(area.width, free),
        Figure::Constellation => fit(area.width, free),
    };
    let Some((cols, rows)) = size else {
        app.fx.stars.shown.set(false);
        return;
    };
    app.fx.stars.shown.set(true);
    let theme = &app.theme;
    let now = app.now();
    let still = !app.fx_on();
    let nice = if galaxy { fx_galaxy::NICE_MS } else { NICE_MS };
    let (phase, gather) = if still { (nice, 1.0) } else { (app.fx.stars.phase(now), app.fx.stars.gather(now)) };
    let scene = if galaxy { fx_galaxy::grid } else { grid };
    let grid = scene(phase, gather, cols, rows, crate::ascii::wanted());
    let x0 = area.x + (area.width - cols) / 2;
    let y0 = top as i32 - 1 - rows as i32 - slide as i32;
    let buf = f.buffer_mut();
    let keep = (1.0 - away).clamp(0.0, 1.0) as f32;
    for (i, c) in grid.cells.iter().enumerate() {
        if c.ch == ' ' {
            continue;
        }
        let (x, y) = (x0 + (i % cols as usize) as u16, y0 + (i / cols as usize) as i32);
        if y < area.y as i32 || y >= area.bottom() as i32 || x >= buf.area.right() || y >= buf.area.bottom() as i32 {
            continue;
        }
        let level = c.level * keep;
        let style = if theme.mono {
            // no colour: the near ones bold, the far ones dim (the galaxy: its core and knots bold)
            let m = if galaxy && (c.core || c.node) {
                Modifier::BOLD
            } else if galaxy {
                if level < 0.35 {
                    Modifier::DIM
                } else {
                    Modifier::empty()
                }
            } else if level > 0.66 {
                Modifier::BOLD
            } else if level < 0.35 {
                Modifier::DIM
            } else {
                Modifier::empty()
            };
            Style::default().add_modifier(m)
        } else {
            let to = if c.core {
                theme.fg
            } else if c.node {
                theme.accent2
            } else {
                theme.accent
            };
            let k = if c.soft { soft_k(level) } else { 0.18 + 0.82 * level };
            let s = Style::default().fg(fade(theme, theme.ground(), to, k));
            if level > 0.9 {
                s.add_modifier(Modifier::BOLD)
            } else {
                s
            }
        };
        buf[(x, y as u16)].set_char(c.ch).set_style(style);
    }
}
