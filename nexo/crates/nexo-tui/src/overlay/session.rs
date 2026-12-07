//! The session tab: model, ids and paths of this session.

use super::*;

pub(super) fn session_lines(app: &App, w: usize) -> Vec<Line<'static>> {
    let theme = &app.theme;
    let mut rows: Vec<(&str, String)> = vec![
        ("model", app.model.clone()),
        ("provider", app.provider.clone()),
        ("effort", app.effort.clone().unwrap_or_else(|| "default".into())),
        ("session", app.session_id.clone().unwrap_or_else(|| "new".into())),
    ];
    if !app.session_title.is_empty() {
        rows.push(("title", app.session_title.clone()));
    }
    rows.push(("folder", app.cwd.display().to_string()));
    if let Some(b) = &app.branch {
        rows.push(("branch", b.clone()));
    }
    if let Some(l) = &app.limits {
        if let Some(cw) = l.context_window {
            rows.push(("window", format!("{} tokens", fmt_k(cw as u64))));
        }
        if let Some(mo) = l.max_output {
            rows.push(("max output", format!("{} tokens", fmt_k(mo as u64))));
        }
        if let Some(p) = &l.pricing {
            rows.push(("price / 1M", format!("${} in · ${} out · ${} cached", p.input, p.output, p.cache_read)));
        }
        if !l.source.is_empty() {
            rows.push(("known from", l.source.clone()));
        }
    }
    rows.into_iter()
        .map(|(k, v)| {
            Line::from(vec![
                Span::styled(format!("{k:<11}"), theme.dim()),
                Span::raw(truncate(&v, w.saturating_sub(12))),
            ])
        })
        .collect()
}
