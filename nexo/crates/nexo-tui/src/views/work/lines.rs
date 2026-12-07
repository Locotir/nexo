//! One drawn line per run or node, and the small text helpers they share.

use super::*;

pub(super) fn counts(nodes: &[WorkNode]) -> (usize, usize) {
    (nodes.iter().filter(|n| n.status.is_resolved()).count(), nodes.len())
}

pub(super) fn run_line(run: &WorkRun, selected: bool, width: usize, theme: &Theme) -> Line<'static> {
    let (done, total) = counts(&run.nodes);
    let mark = if selected { "▸ " } else { "  " };
    let text = cut(&format!("{mark}{} · {} · {done}/{total}", run.title, run.state.as_str()), width);
    let style = if selected { theme.bold(theme.fg) } else { theme.style(theme.fg) };
    Line::from(Span::styled(text, style))
}

pub(super) fn node_line(node: &WorkNode, selected: bool, width: usize, theme: &Theme) -> Line<'static> {
    let indent = "  ".repeat(node.depth.min(4));
    let mark = if selected { "▸" } else { " " };
    let glyph = node.status.glyph();
    let cost = money(node.cost_micros);
    let tail = format!("  ×{}  {cost}", node.attempt);
    let room = width.saturating_sub(indent.chars().count() + 2 + tail.chars().count() + 1).max(8);
    let title = cut(&node.title, room);
    let style = if selected { theme.bold(theme.fg) } else { theme.style(theme.fg) };
    Line::from(vec![
        Span::styled(format!("{indent}{mark}"), style),
        Span::styled(glyph.to_string(), theme.style(status_color(theme, node.status))),
        Span::styled(format!(" {title}"), style),
        Span::styled(tail, theme.style(theme.money)),
    ])
}

pub(super) fn status_color(theme: &Theme, status: NodeStatus) -> ratatui::style::Color {
    match status {
        NodeStatus::Done => theme.success,
        NodeStatus::Working | NodeStatus::Review => theme.accent,
        NodeStatus::Waiting => theme.warn,
        NodeStatus::Blocked | NodeStatus::Failed => theme.error,
        NodeStatus::Todo | NodeStatus::Skipped => theme.dim,
    }
}

pub(super) fn money(micros: u64) -> String {
    if micros == 0 {
        return "$0".to_string();
    }
    let usd = micros as f64 / 1_000_000.0;
    if usd < 0.01 {
        format!("${usd:.4}")
    } else {
        format!("${usd:.2}")
    }
}

pub(super) fn cut(s: &str, max: usize) -> String {
    if s.chars().count() <= max {
        return s.to_string();
    }
    let keep = max.saturating_sub(1);
    let mut out: String = s.chars().take(keep).collect();
    out.push('.');
    out
}
