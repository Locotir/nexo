use super::*;

pub(super) fn texts(lines: &[Line]) -> Vec<String> {
    lines.iter().map(markdown::text_of).collect()
}
pub(super) fn opts() -> RenderOpts {
    RenderOpts {
        show_reasoning: true,
        fold_after: 3,
        spinner: 0,
        intro_ms: None,
        interpreted: false,
        timestamps: true,
        fx: false,
        detail: nexo_core::config::Detail::Full,
        open_cap: 0,
        icons: nexo_core::config::IconMode::Unicode,
    }
}

pub(super) fn notice_rows(text: &str, cols: usize) -> Vec<String> {
    let theme = Theme::nexo();
    texts(&Block::Notice { level: Level::Info, text: text.into() }.render(cols, &theme, opts()))
}

pub(super) fn cells(lines: &[Line]) -> Vec<Vec<(String, Style)>> {
    lines
        .iter()
        .map(|l| l.spans.iter().flat_map(|s| s.content.chars().map(move |c| (c.to_string(), s.style))).collect())
        .collect()
}
