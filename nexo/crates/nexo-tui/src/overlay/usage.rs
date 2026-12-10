//! The `/usage` tab: the plan windows, the spend and the sparklines.

use super::*;

mod providers;

/// Eight levels of a sparkline.
pub(super) const SPARK: [char; 8] = ['▁', '▂', '▃', '▄', '▅', '▆', '▇', '█'];

/// A sparkline of `values`, the last `w` of them, grown to `t` of their height.
pub fn sparkline(values: &[u64], w: usize, t: f64) -> String {
    let tail = &values[values.len().saturating_sub(w)..];
    let max = tail.iter().copied().max().unwrap_or(0).max(1) as f64;
    tail.iter()
        .map(|&v| {
            let h = (v as f64 / max * t * 7.0).round() as usize;
            SPARK[h.min(7)]
        })
        .collect()
}

pub(super) fn usage_lines(app: &App, w: usize, t: f64, period: Period) -> Vec<Line<'static>> {
    let theme = &app.theme;
    let plan_account = providers::on_plan(app);
    let u = app.session_usage;
    let mut out = Vec::new();
    if plan_account {
        out.push(Line::from(Span::styled(crate::app::plan_value(app.cost * t), theme.dim())));
        out.push(Line::from(Span::styled("this session".to_string(), theme.dim())));
    } else {
        out.push(Line::from(vec![
            Span::styled(format!("${:.4}", app.cost * t), theme.bold(theme.money)),
            Span::styled("  this session".to_string(), theme.dim()),
        ]));
    }
    out.extend(providers::lines(app, w, t));
    // The provider's own tools are authoritative, not the cached plan reading.
    let login = app.opts.providers.iter().find(|(name, _)| name == &app.provider).and_then(|(_, c)| c.login.as_deref());
    if let Some((guidance, tool)) = match login.filter(|_| plan_account) {
        Some("codex" | "chatgpt") => Some(("Check resets and redemption in:", "Codex CLI: /usage")),
        Some("claude") => Some(("Check usage and reset in:", "https://claude.ai/settings/usage")),
        _ => None,
    } {
        out.push(Line::default());
        out.push(Line::from(Span::styled(guidance, theme.dim())));
        out.push(Line::from(Span::styled(tool, theme.dim())));
        out.push(Line::from(Span::styled("Use the matching provider account.", theme.dim())));
    }
    if app.plan_usage.is_some() {
        out.push(Line::default());
    }
    let input = u.total_input();
    let pal = usage_palette(theme);
    let rows = [
        ("sent", input, pal[0]),
        ("  from cache", u.cache_read, pal[1]),
        ("written", u.output, pal[2]),
        ("  reasoning", u.reasoning, pal[3]),
    ];
    let max = rows.iter().map(|r| r.1).max().unwrap_or(0).max(1) as f64;
    let cells = w.saturating_sub(24).clamp(8, 30);
    for (label, n, c) in rows {
        let mut spans =
            vec![Span::raw(format!("{label:<13}")), Span::styled(format!("{:>7}  ", fmt_k(n)), theme.dim())];
        spans.extend(bar_spans(theme, n as f64 / max, cells, c, t));
        out.push(Line::from(spans));
    }
    if let Some(hit) = (u.cache_read * 100).checked_div(input) {
        out.push(Line::default());
        out.push(Line::from(vec![
            Span::styled("cache hit  ", theme.dim()),
            Span::styled(format!("{hit}%"), theme.bold(theme.level_color(100 - hit.min(100)))),
        ]));
    }
    if !app.call_inputs.is_empty() {
        out.push(Line::default());
        let spark_w = w.saturating_sub(2).min(60);
        out.push(Line::from(Span::styled(
            format!(
                "sent per call · {} call{}",
                app.call_inputs.len(),
                if app.call_inputs.len() == 1 { "" } else { "s" }
            ),
            theme.dim(),
        )));
        out.push(Line::from(Span::styled(sparkline(&app.call_inputs, spark_w, t), theme.style(theme.accent))));
    }
    if let Some((s, d, sl, dl)) = app.budget {
        out.push(Line::default());
        for (label, spent, limit) in [("session", s, sl), ("today", d, dl)] {
            let mut spans = vec![
                Span::raw(format!("{label:<9}")),
                if plan_account {
                    Span::styled(format!("≈${spent:.4} API value"), theme.dim())
                } else {
                    Span::styled(format!("${spent:.4}"), theme.style(theme.money))
                },
            ];
            if let Some(l) = limit.filter(|l| *l > 0.0) {
                let share = (spent / l).min(1.0);
                let c = theme.level_color((share * 100.0) as u64);
                spans.push(Span::styled(format!(" / ${l:.2}  "), theme.dim()));
                spans.extend(bar_spans(theme, share, 12, c, t));
                spans.push(Span::styled(format!(" {}%", (share * 100.0).round()), theme.dim()));
            }
            out.push(Line::from(spans));
        }
    }
    out.push(Line::default());
    out.extend(crate::insights::lines(theme, &app.insights.view(), period, w, t, crate::insights::home().as_deref()));
    out
}
