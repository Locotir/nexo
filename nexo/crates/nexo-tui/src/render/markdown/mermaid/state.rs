use super::*;

pub(super) fn render_state(src: &str, max_w: usize, theme: &Theme) -> Option<Vec<Line<'static>>> {
    let mut labels: HashMap<String, String> = HashMap::new();
    let mut transitions: Vec<(String, String, Option<String>)> = Vec::new();
    for raw in src.lines().skip(1) {
        let line = strip_comment(raw).trim();
        if line.is_empty() || line.starts_with("direction ") || line == "{" || line == "}" {
            continue;
        }
        if let Some(rest) = line.strip_prefix("state ") {
            if let Some((quoted, id)) = rest.split_once(" as ") {
                labels.insert(id.trim().to_string(), clean_label(quoted));
                continue;
            }
        }
        if let Some((lhs, rhs)) = line.split_once("-->") {
            let (to_raw, lbl) = rhs.split_once(':').map_or((rhs, None), |(t, l)| {
                let l = l.trim();
                (t, (!l.is_empty()).then(|| l.to_string()))
            });
            let from = lhs.trim().to_string();
            let to = to_raw.trim().to_string();
            if !from.is_empty() && !to.is_empty() {
                transitions.push((from, to, lbl));
            }
        }
    }
    if transitions.is_empty() {
        return None;
    }
    let fmt_state = |s: &str| -> (String, Style) {
        if s == "[*]" {
            ("●".to_string(), if theme.mono { Style::default() } else { theme.bold(theme.accent) })
        } else {
            let name = labels.get(s).map(String::as_str).unwrap_or(s);
            (
                format!("[ {name} ]"),
                if theme.mono { Style::default().add_modifier(Modifier::BOLD) } else { theme.style(theme.info) },
            )
        }
    };
    let mut out = Vec::new();
    let lbl_st = if theme.mono { Style::default() } else { theme.style(theme.accent2) };
    for (from, to, lbl) in &transitions {
        let (fs, fst) = fmt_state(from);
        let (ts, tst) = if to == "[*]" {
            ("◉".to_string(), if theme.mono { Style::default() } else { theme.bold(theme.success) })
        } else {
            fmt_state(to)
        };
        let mut spans = vec![Span::styled(fs, fst), Span::styled(" ──▶ ", theme.dim()), Span::styled(ts, tst)];
        if let Some(l) = lbl {
            let used: usize = spans.iter().map(|s| width(&s.content)).sum();
            if max_w > used + 4 {
                spans.push(Span::styled("  ", Style::default()));
                spans.push(Span::styled(truncate(l, max_w.saturating_sub(used + 2)), lbl_st));
            }
        }
        out.push(Line::from(spans));
    }
    Some(out)
}
