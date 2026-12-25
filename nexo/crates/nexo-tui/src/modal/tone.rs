//! Soft colour for picker rows: one hue per provider (its models are tones of it) and one calm colour and glyph
//! per permission mode. Pure functions; a mono theme gets no colour and nothing moves.

use nexo_core::permission::PermissionMode;
use ratatui::style::{Color, Modifier, Style};

use crate::theme::Theme;

/// Known providers: (name, hue in degrees, saturation).
const PROVIDERS: [(&str, f32, f32); 9] = [
    ("anthropic", 14.0, 0.55),
    ("anthropic-oauth", 14.0, 0.55),
    ("openai", 165.0, 0.45),
    ("codex", 165.0, 0.45),
    ("google", 215.0, 0.50),
    ("gemini", 215.0, 0.50),
    ("xai", 220.0, 0.05),
    ("deepseek", 240.0, 0.45),
    ("grok", 220.0, 0.05),
];

/// The calm palette every other provider hashes into.
const PALETTE: [(f32, f32); 6] =
    [(35.0, 0.40), (80.0, 0.38), (130.0, 0.38), (190.0, 0.42), (275.0, 0.40), (325.0, 0.38)];

fn fnv(s: &str) -> u32 {
    s.bytes().fold(0x811c_9dc5u32, |h, b| (h ^ b as u32).wrapping_mul(0x0100_0193))
}

/// Hue (degrees) and saturation of a provider; stable for a name.
pub fn provider_hue(provider: &str) -> (f32, f32) {
    let p = provider.trim().to_ascii_lowercase();
    match PROVIDERS.iter().find(|(n, _, _)| *n == p) {
        Some(&(_, h, s)) => (h, s),
        None => PALETTE[(fnv(&p) % PALETTE.len() as u32) as usize],
    }
}

fn hsl(h: f32, s: f32, l: f32) -> Color {
    let c = (1.0 - (2.0 * l - 1.0).abs()) * s;
    let x = c * (1.0 - ((h / 60.0) % 2.0 - 1.0).abs());
    let m = l - c / 2.0;
    let (r, g, b) = match (h.rem_euclid(360.0) / 60.0) as u32 {
        0 => (c, x, 0.0),
        1 => (x, c, 0.0),
        2 => (0.0, c, x),
        3 => (0.0, x, c),
        4 => (x, 0.0, c),
        _ => (c, 0.0, x),
    };
    let q = |v: f32| ((v + m) * 255.0).round().clamp(0.0, 255.0) as u8;
    Color::Rgb(q(r), q(g), q(b))
}

/// The tone of the `idx`-th model of `provider`: the provider's hue and saturation, lightness stepping 0.04 per
/// index (cycling over five steps), about 0.68 on dark themes and 0.36 on light ones. `None` on mono.
pub fn model_tone(theme: &Theme, provider: &str, idx: usize) -> Option<Color> {
    if theme.mono {
        return None;
    }
    let (h, s) = provider_hue(provider);
    let base = if theme.is_light() { 0.36 } else { 0.68 };
    let l = base + ((idx % 5) as f32 - 2.0) * 0.04;
    Some(theme.readable(hsl(h, s, l)))
}

/// The glyph and colour of a permission mode in the picker. The colour is `None` on mono.
pub fn mode_look(theme: &Theme, mode: PermissionMode) -> (&'static str, Option<Color>) {
    let glyph = match mode {
        PermissionMode::Ask => "○",
        PermissionMode::AcceptEdits => "✎",
        PermissionMode::Plan => "◇",
        PermissionMode::Auto => "▲",
        PermissionMode::ReadOnly => "◉",
    };
    if theme.mono {
        return (glyph, None);
    }
    // the colours `mode_tint` gives the rule over the draft (ask has none there: a calm success green here)
    let c = match mode {
        PermissionMode::Ask => theme.success,
        PermissionMode::AcceptEdits => theme.warn,
        PermissionMode::Auto => theme.error,
        PermissionMode::ReadOnly => theme.info,
        PermissionMode::Plan => theme.accent2,
    };
    (glyph, Some(c))
}

/// The provider a model picker row belongs to: `use:prov/model`, `prov/model`, `group:prov`.
pub fn row_provider(value: &str) -> Option<&str> {
    if let Some(g) = value.strip_prefix("group:") {
        return Some(g);
    }
    let v = value.strip_prefix("use:").unwrap_or(value);
    v.split_once('/').map(|(p, _)| p)
}

/// The style of an unselected row's glyph and label: the tone as its colour over `base`.
pub fn label_style(base: Style, tone: Option<Color>) -> Style {
    match tone {
        Some(c) => base.fg(c),
        None => base,
    }
}

/// The style of a row's hint: dimmed when the row is not selected, as the row itself when it is.
pub fn hint_style(theme: &Theme, base: Style, selected: bool) -> Style {
    if selected {
        base
    } else {
        base.patch(theme.dim())
    }
}

/// The bold the selected row keeps.
pub fn selected_style(theme: &Theme) -> Style {
    theme.selection().add_modifier(Modifier::BOLD)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn hue_of(c: Color) -> f32 {
        let Color::Rgb(r, g, b) = c else { panic!("{c:?}") };
        let (r, g, b) = (r as f32 / 255.0, g as f32 / 255.0, b as f32 / 255.0);
        let mx = r.max(g).max(b);
        let d = mx - r.min(g).min(b);
        let h = if mx == r {
            ((g - b) / d).rem_euclid(6.0)
        } else if mx == g {
            (b - r) / d + 2.0
        } else {
            (r - g) / d + 4.0
        };
        h * 60.0
    }

    #[test]
    fn a_provider_keeps_one_colour_and_unknown_ones_hash_into_the_palette() {
        let t = Theme::nexo();
        assert_eq!(model_tone(&t, "anthropic", 0), model_tone(&t, "anthropic", 0));
        assert_eq!(provider_hue("anthropic"), provider_hue("anthropic-oauth"));
        assert_ne!(provider_hue("anthropic"), provider_hue("openai"));
        assert_eq!(provider_hue("mistral"), provider_hue("Mistral"));
        assert!(PALETTE.contains(&provider_hue("mistral")));
    }

    #[test]
    fn models_share_their_providers_hue_and_differ_in_lightness() {
        let t = Theme::dark();
        let a = model_tone(&t, "openai", 0).unwrap();
        let b = model_tone(&t, "openai", 1).unwrap();
        assert_ne!(a, b);
        assert!((hue_of(a) - hue_of(b)).abs() < 4.0, "{a:?} {b:?}");
        assert!((hue_of(a) - 165.0).abs() < 4.0, "{a:?}");
    }

    #[test]
    fn light_themes_get_darker_tones() {
        let lum = |c: Color| {
            let Color::Rgb(r, g, b) = c else { panic!() };
            r as u32 + g as u32 + b as u32
        };
        let d = model_tone(&Theme::dark(), "google", 2).unwrap();
        let l = model_tone(&Theme::light(), "google", 2).unwrap();
        assert!(lum(l) < lum(d));
    }

    #[test]
    fn mono_gives_no_colour() {
        let t = Theme::mono();
        assert_eq!(model_tone(&t, "anthropic", 0), None);
        assert_eq!(mode_look(&t, PermissionMode::Auto).1, None);
        assert_eq!(label_style(Style::default(), None), Style::default());
    }

    #[test]
    fn rows_name_their_provider() {
        assert_eq!(row_provider("use:openai/gpt-5"), Some("openai"));
        assert_eq!(row_provider("group:xai"), Some("xai"));
        assert_eq!(row_provider("new:xai"), None);
    }

    #[test]
    fn the_selected_mode_row_is_bold_and_the_unselected_hint_is_dimmed() {
        let t = Theme::nexo();
        assert!(selected_style(&t).add_modifier.contains(Modifier::BOLD));
        let sel = hint_style(&t, selected_style(&t), true);
        let off = hint_style(&t, Style::default(), false);
        assert_eq!(off.fg, Some(t.dim));
        assert_ne!(sel.fg, off.fg);
        let (g, c) = mode_look(&t, PermissionMode::AcceptEdits);
        assert_eq!(g, "✎");
        assert_eq!(c, Some(t.warn));
    }
}
