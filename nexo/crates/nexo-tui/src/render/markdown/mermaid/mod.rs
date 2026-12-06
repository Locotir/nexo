//! Native terminal renderer for Mermaid diagrams (`flowchart`, `graph`, `sequenceDiagram`,
//! `stateDiagram` / `stateDiagram-v2`, `pie`). Converts diagrams into crisp, width-safe
//! Unicode box-drawing art coloured with the active theme, falling back to `None` when a
//! snippet is incomplete or uses an unsupported diagram type.

use std::collections::{HashMap, VecDeque};

use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};

use crate::render::wrap::{truncate, width};
use crate::theme::Theme;

/// Renders a Mermaid snippet into styled lines fitting within `max_w` columns.
/// Returns `None` if the diagram type is unsupported or has nothing structured to draw yet
/// (e.g. while the opening lines are still streaming).
pub fn render(src: &str, max_w: usize, theme: &Theme) -> Option<Vec<Line<'static>>> {
    let max_w = max_w.max(12);
    let first = src.lines().map(str::trim).find(|l| !l.is_empty() && !l.starts_with("%%"))?;
    let lower = first.to_ascii_lowercase();
    if lower.starts_with("sequencediagram") {
        render_sequence(src, max_w, theme)
    } else if lower.starts_with("pie") {
        render_pie(src, max_w, theme)
    } else if lower.starts_with("statediagram") {
        render_state(src, max_w, theme)
    } else if lower.starts_with("flowchart") || lower.starts_with("graph") {
        render_flowchart(src, max_w, theme)
    } else {
        None
    }
}

/// Short human subtitle for the code fence header (`flowchart`, `sequence`, `state`, `pie`).
pub fn diagram_kind(src: &str) -> &'static str {
    let first =
        src.lines().map(str::trim).find(|l| !l.is_empty() && !l.starts_with("%%")).unwrap_or("").to_ascii_lowercase();
    if first.starts_with("sequencediagram") {
        "sequence"
    } else if first.starts_with("pie") {
        "pie"
    } else if first.starts_with("statediagram") {
        "state"
    } else {
        "diagram"
    }
}

mod flowchart;
mod pie;
mod sequence;
mod state;

use flowchart::render_flowchart;
use pie::render_pie;
use sequence::render_sequence;
use state::render_state;

fn strip_comment(line: &str) -> &str {
    match line.find("%%") {
        Some(i) => &line[..i],
        None => line,
    }
}

fn clean_label(s: &str) -> String {
    let s = s.trim();
    let s = s.strip_prefix('"').and_then(|x| x.strip_suffix('"')).unwrap_or(s);
    s.replace("<br/>", " / ").replace("<br>", " / ").replace("<br />", " / ").trim().to_string()
}

#[cfg(test)]
mod tests;
