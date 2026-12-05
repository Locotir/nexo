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

// ---------------------------------------------------------------------------
// Flowchart / Graph
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Shape {
    Box,
    Pill,
    Diamond,
    Database,
    Subroutine,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum EdgeStyle {
    Solid,
    Dotted,
    Thick,
}

#[derive(Debug, Clone)]
struct Node {
    id: String,
    label: String,
    shape: Shape,
    group: Option<String>,
}

#[derive(Debug, Clone)]
struct Edge {
    from: usize,
    to: usize,
    label: Option<String>,
    style: EdgeStyle,
    bidir: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Dir {
    Td,
    Lr,
}

fn render_flowchart(src: &str, max_w: usize, theme: &Theme) -> Option<Vec<Line<'static>>> {
    let mut dir = Dir::Td;
    let mut nodes: Vec<Node> = Vec::new();
    let mut index: HashMap<String, usize> = HashMap::new();
    let mut edges: Vec<Edge> = Vec::new();
    let mut group_stack: Vec<String> = Vec::new();

    for raw in src.lines() {
        let line = strip_comment(raw).trim();
        if line.is_empty() {
            continue;
        }
        let lower = line.to_ascii_lowercase();
        if lower.starts_with("flowchart") || lower.starts_with("graph") {
            let tok = line.split_whitespace().nth(1).unwrap_or("TD").to_ascii_uppercase();
            if tok == "LR" || tok == "RL" {
                dir = Dir::Lr;
            }
            continue;
        }
        if lower.starts_with("classdef ")
            || lower.starts_with("class ")
            || lower.starts_with("style ")
            || lower.starts_with("linkstyle ")
            || lower.starts_with("click ")
            || lower.starts_with("direction ")
        {
            if lower.starts_with("direction lr") || lower.starts_with("direction rl") {
                dir = Dir::Lr;
            }
            continue;
        }
        if lower.starts_with("subgraph ") {
            let title = parse_subgraph_title(line["subgraph".len()..].trim());
            group_stack.push(title);
            continue;
        }
        if lower == "end" {
            group_stack.pop();
            continue;
        }
        let cur_group = group_stack.last().cloned();
        // Split semicolon-separated statements on a single line.
        for stmt in line.split(';') {
            let stmt = stmt.trim();
            if stmt.is_empty() {
                continue;
            }
            parse_flow_statement(stmt, &cur_group, &mut nodes, &mut index, &mut edges);
        }
    }

    if nodes.is_empty() || (nodes.len() == 1 && edges.is_empty()) {
        return None;
    }

    let layers = assign_layers(nodes.len(), &edges);
    // Use horizontal 3-row boxes for LR graphs that are clean chains and fit comfortably.
    let is_chain = layers.iter().all(|l| l.len() == 1) && edges.iter().all(|e| e.to == e.from + 1 || e.from != e.to);
    if dir == Dir::Lr && is_chain {
        if let Some(lines) = draw_horizontal_chain(&nodes, &edges, &layers, max_w, theme) {
            return Some(lines);
        }
    }
    Some(draw_layered_vertical(&nodes, &edges, &layers, max_w, theme))
}

fn strip_comment(line: &str) -> &str {
    match line.find("%%") {
        Some(i) => &line[..i],
        None => line,
    }
}

fn parse_subgraph_title(rest: &str) -> String {
    if let (Some(a), Some(b)) = (rest.find('['), rest.rfind(']')) {
        if a < b {
            return clean_label(&rest[a + 1..b]);
        }
    }
    clean_label(rest)
}

fn clean_label(s: &str) -> String {
    let s = s.trim();
    let s = s.strip_prefix('"').and_then(|x| x.strip_suffix('"')).unwrap_or(s);
    s.replace("<br/>", " / ").replace("<br>", " / ").replace("<br />", " / ").trim().to_string()
}

fn intern_node(
    spec: &str,
    group: &Option<String>,
    nodes: &mut Vec<Node>,
    index: &mut HashMap<String, usize>,
) -> Option<usize> {
    let spec = spec.trim();
    if spec.is_empty() {
        return None;
    }
    // Strip trailing `:::className`
    let spec = spec.split(":::").next().unwrap_or(spec).trim();
    let (id, parsed) = parse_node_spec(spec)?;
    if let Some(&i) = index.get(&id) {
        if let Some((label, shape)) = parsed {
            if nodes[i].label == nodes[i].id || nodes[i].shape == Shape::Box {
                nodes[i].label = label;
                nodes[i].shape = shape;
            }
        }
        if nodes[i].group.is_none() && group.is_some() {
            nodes[i].group = group.clone();
        }
        return Some(i);
    }
    let (label, shape) = parsed.unwrap_or_else(|| (id.clone(), Shape::Box));
    let i = nodes.len();
    nodes.push(Node { id: id.clone(), label, shape, group: group.clone() });
    index.insert(id, i);
    Some(i)
}

fn parse_node_spec(spec: &str) -> Option<(String, Option<(String, Shape)>)> {
    let bytes = spec.as_bytes();
    let mut end = 0;
    while end < bytes.len() {
        let c = bytes[end] as char;
        if c.is_ascii_alphanumeric() || matches!(c, '_' | '-' | '.') {
            end += 1;
        } else {
            break;
        }
    }
    if end == 0 {
        return None;
    }
    let id = spec[..end].to_string();
    let rest = spec[end..].trim();
    if rest.is_empty() {
        return Some((id, None));
    }
    let wrappers: &[(&str, &str, Shape)] = &[
        ("([", "])", Shape::Pill),
        ("[(", ")]", Shape::Database),
        ("[[", "]]", Shape::Subroutine),
        ("((", "))", Shape::Pill),
        ("{{", "}}", Shape::Diamond),
        ("[", "]", Shape::Box),
        ("(", ")", Shape::Pill),
        ("{", "}", Shape::Diamond),
    ];
    for &(open, close, shape) in wrappers {
        if let Some(inner) = rest.strip_prefix(open).and_then(|s| s.strip_suffix(close)) {
            let label = clean_label(inner);
            if !label.is_empty() {
                return Some((id, Some((label, shape))));
            }
        }
    }
    Some((id, None))
}

fn parse_flow_statement(
    stmt: &str,
    group: &Option<String>,
    nodes: &mut Vec<Node>,
    index: &mut HashMap<String, usize>,
    edges: &mut Vec<Edge>,
) {
    let mut rest = stmt.trim();
    let Some((first_part, after)) = split_next_edge(rest) else {
        // Standalone node declaration.
        for piece in rest.split('&') {
            intern_node(piece, group, nodes, index);
        }
        return;
    };
    let mut left_ids: Vec<usize> = first_part.split('&').filter_map(|p| intern_node(p, group, nodes, index)).collect();
    rest = after.1;
    let mut pending_edge = after.0;

    loop {
        if let Some((mid_part, next_after)) = split_next_edge(rest) {
            let right_ids: Vec<usize> =
                mid_part.split('&').filter_map(|p| intern_node(p, group, nodes, index)).collect();
            for &a in &left_ids {
                for &b in &right_ids {
                    edges.push(Edge {
                        from: a,
                        to: b,
                        label: pending_edge.0.clone(),
                        style: pending_edge.1,
                        bidir: pending_edge.2,
                    });
                }
            }
            left_ids = right_ids;
            pending_edge = next_after.0;
            rest = next_after.1;
        } else {
            let right_ids: Vec<usize> = rest.split('&').filter_map(|p| intern_node(p, group, nodes, index)).collect();
            for &a in &left_ids {
                for &b in &right_ids {
                    edges.push(Edge {
                        from: a,
                        to: b,
                        label: pending_edge.0.clone(),
                        style: pending_edge.1,
                        bidir: pending_edge.2,
                    });
                }
            }
            break;
        }
    }
}

type EdgeSpec = (Option<String>, EdgeStyle, bool);

/// Splits `s` at the first Mermaid arrow outside brackets/quotes: returns `(left, (edge, right))`.
fn split_next_edge(s: &str) -> Option<(&str, (EdgeSpec, &str))> {
    let bytes = s.as_bytes();
    let mut depth = 0usize;
    let mut in_quote = false;
    let mut i = 0;
    while i < bytes.len() {
        let ch = bytes[i] as char;
        if ch == '"' {
            in_quote = !in_quote;
            i += 1;
            continue;
        }
        if in_quote {
            i += 1;
            continue;
        }
        match ch {
            '[' | '(' | '{' => {
                depth += 1;
                i += 1;
                continue;
            }
            ']' | ')' | '}' => {
                depth = depth.saturating_sub(1);
                i += 1;
                continue;
            }
            _ => {}
        }
        if depth == 0 && i > 0 {
            if let Some((spec, consumed)) = match_arrow(&s[i..]) {
                let left = s[..i].trim();
                let right = s[i + consumed..].trim();
                if !left.is_empty() && !right.is_empty() {
                    return Some((left, (spec, right)));
                }
            }
        }
        i += 1;
    }
    None
}

fn match_arrow(s: &str) -> Option<(EdgeSpec, usize)> {
    // Inline labeled arrows: `-- label -->`, `-. label .->`, `== label ==>`
    for &(open, close, style) in
        &[("-- ", " -->", EdgeStyle::Solid), ("-. ", " .->", EdgeStyle::Dotted), ("== ", " ==>", EdgeStyle::Thick)]
    {
        if let Some(rest) = s.strip_prefix(open) {
            if let Some(end) = rest.find(close) {
                let label = clean_label(&rest[..end]);
                let total = open.len() + end + close.len();
                return Some(((Some(label).filter(|l| !l.is_empty()), style, false), total));
            }
        }
    }
    // Standard arrows optionally followed by `|label|`
    let patterns: &[(&str, EdgeStyle, bool)] = &[
        ("<-->", EdgeStyle::Solid, true),
        ("<==>", EdgeStyle::Thick, true),
        ("<-.->", EdgeStyle::Dotted, true),
        ("-.->", EdgeStyle::Dotted, false),
        ("-..->", EdgeStyle::Dotted, false),
        ("--->", EdgeStyle::Solid, false),
        ("-->", EdgeStyle::Solid, false),
        ("===>", EdgeStyle::Thick, false),
        ("==>", EdgeStyle::Thick, false),
        ("---", EdgeStyle::Solid, false),
        ("-.-", EdgeStyle::Dotted, false),
        ("===", EdgeStyle::Thick, false),
    ];
    for &(pat, style, bidir) in patterns {
        if let Some(after) = s.strip_prefix(pat) {
            let trimmed = after.trim_start();
            let ws = after.len() - trimmed.len();
            if let Some(lbl_rest) = trimmed.strip_prefix('|') {
                if let Some(end) = lbl_rest.find('|') {
                    let label = clean_label(&lbl_rest[..end]);
                    let consumed = pat.len() + ws + 1 + end + 1;
                    return Some(((Some(label).filter(|l| !l.is_empty()), style, bidir), consumed));
                }
            }
            return Some(((None, style, bidir), pat.len()));
        }
    }
    None
}

/// Assigns nodes to topological layers (longest-path BFS with cycle guard).
fn assign_layers(n: usize, edges: &[Edge]) -> Vec<Vec<usize>> {
    let mut adj = vec![Vec::new(); n];
    let mut indeg = vec![0usize; n];
    for e in edges {
        if e.from != e.to && !adj[e.from].contains(&e.to) {
            adj[e.from].push(e.to);
            indeg[e.to] += 1;
        }
    }
    let mut layer = vec![0usize; n];
    let mut q: VecDeque<usize> = (0..n).filter(|&i| indeg[i] == 0).collect();
    if q.is_empty() && n > 0 {
        q.push_back(0);
    }
    let mut visited = vec![false; n];
    while let Some(u) = q.pop_front() {
        if visited[u] {
            continue;
        }
        visited[u] = true;
        for &v in &adj[u] {
            if !visited[v] {
                layer[v] = layer[v].max(layer[u] + 1);
            }
            indeg[v] = indeg[v].saturating_sub(1);
            if indeg[v] == 0 && !visited[v] {
                q.push_back(v);
            }
        }
    }
    // Any remaining nodes in cycles get placed after their earliest seen predecessor.
    for i in 0..n {
        if !visited[i] {
            let pred = edges.iter().filter(|e| e.to == i && visited[e.from]).map(|e| layer[e.from] + 1).max();
            layer[i] = pred.unwrap_or(0);
        }
    }
    let max_l = layer.iter().copied().max().unwrap_or(0);
    let mut out = vec![Vec::new(); max_l + 1];
    for (i, &l) in layer.iter().enumerate() {
        out[l].push(i);
    }
    out.into_iter().filter(|l| !l.is_empty()).collect()
}

fn node_color(node: &Node, is_entry: bool, theme: &Theme) -> Color {
    if theme.mono {
        return Color::Reset;
    }
    match node.shape {
        Shape::Diamond => theme.warn,
        Shape::Database => theme.accent2,
        Shape::Subroutine => theme.info,
        Shape::Pill => theme.success,
        Shape::Box if is_entry => theme.accent,
        Shape::Box => theme.info,
    }
}

/// Renders a 3-row box for a node: returns `(top, mid, bot, box_width)`.
fn render_node_box(
    node: &Node,
    max_inner: usize,
    is_entry: bool,
    theme: &Theme,
) -> (Vec<Span<'static>>, Vec<Span<'static>>, Vec<Span<'static>>, usize) {
    let color = node_color(node, is_entry, theme);
    let border = if theme.mono { Style::default() } else { theme.style(color) };
    let text_st =
        if theme.mono { Style::default().add_modifier(Modifier::BOLD) } else { Style::default().fg(theme.strong) };
    let text = truncate(&node.label, max_inner.max(3));
    let tw = width(&text);
    let (tl, tr, bl, br, l, r, h) = match node.shape {
        Shape::Box => ("╭", "╮", "╰", "╯", "│ ", " │", "─"),
        Shape::Pill => ("╭", "╮", "╰", "╯", "( ", " )", "─"),
        Shape::Diamond => ("╭", "╮", "╰", "╯", "◇ ", " ◇", "─"),
        Shape::Database => ("╭", "╮", "╰", "╯", "⌸ ", " │", "═"),
        Shape::Subroutine => ("╭", "╮", "╰", "╯", "╠ ", " ╣", "─"),
    };
    let inner_w = tw + 2;
    let total_w = inner_w + 2;
    let top = vec![Span::styled(format!("{tl}{}{tr}", h.repeat(inner_w)), border)];
    let mid = vec![Span::styled(l, border), Span::styled(text, text_st), Span::styled(r, border)];
    let bot = vec![Span::styled(format!("{bl}{}{br}", h.repeat(inner_w)), border)];
    (top, mid, bot, total_w)
}

fn draw_horizontal_chain(
    nodes: &[Node],
    edges: &[Edge],
    layers: &[Vec<usize>],
    max_w: usize,
    theme: &Theme,
) -> Option<Vec<Line<'static>>> {
    let order: Vec<usize> = layers.iter().map(|l| l[0]).collect();
    if order.len() < 2 {
        return None;
    }
    let mut boxes = Vec::with_capacity(order.len());
    let mut conn_widths = Vec::with_capacity(order.len() - 1);
    let mut total_w = 0usize;
    for (pos, &ni) in order.iter().enumerate() {
        let b = render_node_box(&nodes[ni], 22, pos == 0, theme);
        total_w += b.3;
        boxes.push(b);
        if pos + 1 < order.len() {
            let next = order[pos + 1];
            let edge = edges.iter().find(|e| e.from == ni && e.to == next);
            let lbl_w = edge.and_then(|e| e.label.as_deref()).map(width).unwrap_or(0);
            let cw = lbl_w.saturating_add(4).max(5);
            total_w += cw;
            conn_widths.push((cw, edge));
        }
    }
    if total_w > max_w {
        return None;
    }
    let arrow_st = theme.dim();
    let lbl_st = if theme.mono { Style::default() } else { theme.style(theme.accent2) };
    let mut top = Vec::new();
    let mut mid = Vec::new();
    let mut bot = Vec::new();
    for (pos, (t, m, b, _)) in boxes.into_iter().enumerate() {
        top.extend(t);
        mid.extend(m);
        bot.extend(b);
        if let Some(&(cw, edge)) = conn_widths.get(pos) {
            let lbl = edge.and_then(|e| e.label.as_deref()).unwrap_or("");
            let lpad = cw.saturating_sub(width(lbl)) / 2;
            let rpad = cw.saturating_sub(width(lbl) + lpad);
            top.push(Span::raw(" ".repeat(lpad)));
            if !lbl.is_empty() {
                top.push(Span::styled(lbl.to_string(), lbl_st));
            }
            top.push(Span::raw(" ".repeat(rpad)));

            let (line_ch, head, bidir) = match edge {
                Some(e) => {
                    let ch = match e.style {
                        EdgeStyle::Solid => "─",
                        EdgeStyle::Dotted => "┄",
                        EdgeStyle::Thick => "━",
                    };
                    (ch, "▶", e.bidir)
                }
                None => ("─", "▶", false),
            };
            let arrow = if bidir && cw >= 4 {
                format!(" ◀{}{head} ", line_ch.repeat(cw.saturating_sub(4)))
            } else {
                format!(" {}{head} ", line_ch.repeat(cw.saturating_sub(3)))
            };
            mid.push(Span::styled(arrow, arrow_st));
            bot.push(Span::raw(" ".repeat(cw)));
        }
    }
    Some(vec![Line::from(top), Line::from(mid), Line::from(bot)])
}

fn draw_layered_vertical(
    nodes: &[Node],
    edges: &[Edge],
    layers: &[Vec<usize>],
    max_w: usize,
    theme: &Theme,
) -> Vec<Line<'static>> {
    let mut out: Vec<Line<'static>> = Vec::new();
    let layer_of: HashMap<usize, usize> =
        layers.iter().enumerate().flat_map(|(li, ns)| ns.iter().map(move |&n| (n, li))).collect();
    let mut incoming = vec![0usize; nodes.len()];
    for e in edges {
        incoming[e.to] += 1;
    }

    let arrow_st = theme.dim();
    let lbl_st = if theme.mono { Style::default() } else { theme.style(theme.accent2) };
    let group_st = if theme.mono { theme.dim() } else { theme.style(theme.h2) };
    let mut active_group: Option<&str> = None;

    // Pre-measure every layer so single- and multi-node layers share one clean vertical spine.
    let layer_widths: Vec<usize> = layers
        .iter()
        .map(|layer| {
            let count = layer.len();
            let gap = 2usize;
            let per_node = max_w.saturating_sub(gap * count.saturating_sub(1)) / count.max(1);
            if count == 1 || per_node >= 10 {
                layer
                    .iter()
                    .map(|&ni| render_node_box(&nodes[ni], per_node.saturating_sub(4).max(3), false, theme).3)
                    .sum::<usize>()
                    + gap * count.saturating_sub(1)
            } else {
                layer
                    .iter()
                    .map(|&ni| render_node_box(&nodes[ni], max_w.saturating_sub(4).max(3), false, theme).3)
                    .max()
                    .unwrap_or(0)
            }
        })
        .collect();
    let diagram_w = layer_widths.iter().copied().max().unwrap_or(0).min(max_w);

    for (li, layer) in layers.iter().enumerate() {
        // Show a clean inline group divider when entering a new subgraph.
        let layer_group = layer.first().and_then(|&n| nodes[n].group.as_deref());
        if layer_group != active_group {
            active_group = layer_group;
            if let Some(g) = layer_group {
                let title = truncate(g, max_w.saturating_sub(6).max(4));
                let bar = "─".repeat(max_w.saturating_sub(width(&title) + 4).min(24));
                out.push(Line::from(vec![
                    Span::styled("── ", theme.dim2()),
                    Span::styled(title, group_st),
                    Span::styled(format!(" {bar}"), theme.dim2()),
                ]));
            }
        }

        // Compute per-node max width so sibling boxes sit cleanly side-by-side when possible.
        let count = layer.len();
        let gap = 2usize;
        let per_node = max_w.saturating_sub(gap * count.saturating_sub(1)) / count.max(1);
        let pad_left = diagram_w.saturating_sub(layer_widths[li]) / 2;
        if count == 1 || per_node >= 10 {
            let mut top = Vec::new();
            let mut mid = Vec::new();
            let mut bot = Vec::new();
            if pad_left > 0 {
                let sp = " ".repeat(pad_left);
                top.push(Span::raw(sp.clone()));
                mid.push(Span::raw(sp.clone()));
                bot.push(Span::raw(sp));
            }
            let mut centers: Vec<usize> = Vec::new();
            let mut cursor = pad_left;
            for (k, &ni) in layer.iter().enumerate() {
                if k > 0 {
                    top.push(Span::raw("  "));
                    mid.push(Span::raw("  "));
                    bot.push(Span::raw("  "));
                    cursor += gap;
                }
                let (t, m, b, bw) =
                    render_node_box(&nodes[ni], per_node.saturating_sub(4).max(3), incoming[ni] == 0, theme);
                centers.push(cursor + bw / 2);
                cursor += bw;
                top.extend(t);
                mid.extend(m);
                bot.extend(b);
            }
            out.push(Line::from(top));
            out.push(Line::from(mid));
            out.push(Line::from(bot));

            // Draw outgoing connectors to the next layer.
            if li + 1 < layers.len() {
                let next_layer = &layers[li + 1];
                let fwd: Vec<&Edge> =
                    edges.iter().filter(|e| layer.contains(&e.from) && next_layer.contains(&e.to)).collect();
                if !fwd.is_empty() {
                    let anchor = if centers.len() == 1 { centers[0] } else { diagram_w / 2 };
                    let indent = " ".repeat(anchor);
                    if fwd.len() == 1 {
                        let e = fwd[0];
                        let (stem, tip) = match e.style {
                            EdgeStyle::Solid => ("│", "▼"),
                            EdgeStyle::Dotted => ("┆", "▼"),
                            EdgeStyle::Thick => ("┃", "▼"),
                        };
                        if let Some(lbl) = &e.label {
                            let lbl = truncate(lbl, max_w.saturating_sub(anchor + 3).max(4));
                            out.push(Line::from(vec![
                                Span::raw(indent.clone()),
                                Span::styled(stem, arrow_st),
                                Span::styled(format!(" {lbl}"), lbl_st),
                            ]));
                        }
                        out.push(Line::from(vec![Span::raw(indent), Span::styled(tip, arrow_st)]));
                    } else {
                        for (ei, e) in fwd.iter().enumerate() {
                            let branch = if ei + 1 == fwd.len() { "└─" } else { "├─" };
                            let target = &nodes[e.to].label;
                            let mut spans =
                                vec![Span::raw(indent.clone()), Span::styled(format!("{branch} "), arrow_st)];
                            if let Some(lbl) = &e.label {
                                spans.push(Span::styled(format!("{} ", truncate(lbl, max_w / 3)), lbl_st));
                            }
                            let used: usize = spans.iter().map(|s| width(&s.content)).sum();
                            let room = max_w.saturating_sub(used + 2).max(4);
                            spans.push(Span::styled("→ ", arrow_st));
                            spans.push(Span::styled(truncate(target, room), theme.dim()));
                            out.push(Line::from(spans));
                        }
                    }
                }
            }
        } else {
            // Very narrow pane: stack each node in the layer vertically.
            for &ni in layer {
                let (t, m, b, _) =
                    render_node_box(&nodes[ni], max_w.saturating_sub(4).max(3), incoming[ni] == 0, theme);
                out.push(Line::from(t));
                out.push(Line::from(m));
                out.push(Line::from(b));
            }
        }

        // Note any back-edges / cross-layer jumps leaving this layer.
        for e in edges.iter().filter(|e| layer.contains(&e.from)) {
            let from_l = layer_of.get(&e.from).copied().unwrap_or(0);
            let to_l = layer_of.get(&e.to).copied().unwrap_or(0);
            if to_l <= from_l || to_l > from_l + 1 {
                let glyph = if to_l <= from_l { "↺" } else { "↳" };
                let mut spans = vec![
                    Span::raw("  "),
                    Span::styled(format!("{glyph} "), arrow_st),
                    Span::styled(truncate(&nodes[e.from].label, max_w / 4), theme.dim()),
                    Span::styled(" → ", arrow_st),
                    Span::styled(truncate(&nodes[e.to].label, max_w / 4), theme.style(theme.accent)),
                ];
                if let Some(lbl) = &e.label {
                    let used: usize = spans.iter().map(|s| width(&s.content)).sum();
                    if max_w > used + 4 {
                        spans.push(Span::styled(
                            format!(" ({})", truncate(lbl, max_w.saturating_sub(used + 3))),
                            lbl_st,
                        ));
                    }
                }
                out.push(Line::from(spans));
            }
        }
    }

    out
}

// ---------------------------------------------------------------------------
// Sequence Diagram
// ---------------------------------------------------------------------------

#[derive(Debug, Clone)]
enum SeqStep {
    Msg { from: usize, to: usize, label: String, dashed: bool },
    Note { text: String },
}

fn render_sequence(src: &str, max_w: usize, theme: &Theme) -> Option<Vec<Line<'static>>> {
    let mut actors: Vec<(String, String)> = Vec::new();
    let mut idx: HashMap<String, usize> = HashMap::new();
    let mut steps: Vec<SeqStep> = Vec::new();

    let mut intern = |id: &str, alias: Option<&str>| -> usize {
        let id = id.trim();
        if let Some(&i) = idx.get(id) {
            if let Some(a) = alias {
                actors[i].1 = clean_label(a);
            }
            return i;
        }
        let i = actors.len();
        let label = alias.map(clean_label).unwrap_or_else(|| id.to_string());
        actors.push((id.to_string(), label));
        idx.insert(id.to_string(), i);
        i
    };

    for raw in src.lines().skip(1) {
        let line = strip_comment(raw).trim();
        if line.is_empty() {
            continue;
        }
        let lower = line.to_ascii_lowercase();
        if let Some(rest) = line.strip_prefix("participant ").or_else(|| line.strip_prefix("actor ")) {
            if let Some((id, alias)) = rest.split_once(" as ") {
                intern(id, Some(alias));
            } else {
                intern(rest, None);
            }
            continue;
        }
        if lower.starts_with("note ") {
            if let Some((_, text)) = line.split_once(':') {
                steps.push(SeqStep::Note { text: text.trim().to_string() });
            }
            continue;
        }
        if lower.starts_with("activate ")
            || lower.starts_with("deactivate ")
            || lower.starts_with("autonumber")
            || lower == "end"
            || lower.starts_with("loop ")
            || lower.starts_with("alt ")
            || lower.starts_with("else")
            || lower.starts_with("opt ")
        {
            if lower.starts_with("loop ") || lower.starts_with("alt ") || lower.starts_with("opt ") {
                steps.push(SeqStep::Note { text: line.to_string() });
            }
            continue;
        }
        for &(op, dashed) in &[
            ("-->>", true),
            ("->>", false),
            ("-->", true),
            ("->", false),
            ("--)", true),
            ("-)", false),
            ("--x", true),
            ("-x", false),
        ] {
            if let Some((lhs, rhs)) = line.split_once(op) {
                let (to_raw, msg) = rhs.split_once(':').unwrap_or((rhs, ""));
                let from_id = lhs.trim().trim_end_matches(['+', '-']);
                let to_id = to_raw.trim().trim_start_matches(['+', '-']);
                if !from_id.is_empty() && !to_id.is_empty() {
                    let from = intern(from_id, None);
                    let to = intern(to_id, None);
                    steps.push(SeqStep::Msg { from, to, label: msg.trim().to_string(), dashed });
                }
                break;
            }
        }
    }

    if actors.is_empty() || steps.is_empty() {
        return None;
    }

    let palette =
        if theme.mono { [Color::Reset; 5] } else { [theme.accent, theme.info, theme.accent2, theme.h1, theme.success] };

    let n = actors.len();
    let min_col = 12usize;
    if n <= 5 && n * min_col <= max_w {
        let col_w = (max_w / n).min(24);
        let centers: Vec<usize> = (0..n).map(|i| i * col_w + col_w / 2).collect();
        let mut out = Vec::new();
        // Participant headers (3 rows).
        let (mut top, mut mid, mut bot) = (Vec::new(), Vec::new(), Vec::new());
        for (i, (_, label)) in actors.iter().enumerate() {
            let color = palette[i % palette.len()];
            let border = if theme.mono { Style::default() } else { theme.style(color) };
            let txt_st = if theme.mono {
                Style::default().add_modifier(Modifier::BOLD)
            } else {
                Style::default().fg(theme.strong).add_modifier(Modifier::BOLD)
            };
            let lbl = truncate(label, col_w.saturating_sub(5).max(3));
            let bw = width(&lbl) + 4;
            let lpad = col_w.saturating_sub(bw) / 2;
            let rpad = col_w.saturating_sub(bw + lpad);
            top.push(Span::raw(" ".repeat(lpad)));
            top.push(Span::styled(format!("╭{}╮", "─".repeat(bw - 2)), border));
            top.push(Span::raw(" ".repeat(rpad)));
            mid.push(Span::raw(" ".repeat(lpad)));
            mid.push(Span::styled("│ ", border));
            mid.push(Span::styled(lbl, txt_st));
            mid.push(Span::styled(" │", border));
            mid.push(Span::raw(" ".repeat(rpad)));
            let stem_l = (bw - 2) / 2;
            let stem_r = (bw - 2).saturating_sub(stem_l + 1);
            bot.push(Span::raw(" ".repeat(lpad)));
            bot.push(Span::styled(format!("╰{}┬{}╯", "─".repeat(stem_l), "─".repeat(stem_r)), border));
            bot.push(Span::raw(" ".repeat(rpad)));
        }
        out.push(Line::from(top));
        out.push(Line::from(mid));
        out.push(Line::from(bot));

        let total_cols = n * col_w;
        let rail_st = if theme.mono { theme.dim() } else { theme.style(theme.border) };
        let draw_lifelines = |buf: &mut Vec<(char, Style)>| {
            for &c in &centers {
                if c < buf.len() {
                    buf[c] = ('│', rail_st);
                }
            }
        };
        let to_line = |buf: Vec<(char, Style)>| -> Line<'static> {
            let mut spans: Vec<Span<'static>> = Vec::new();
            for (ch, st) in buf {
                match spans.last_mut() {
                    Some(last) if last.style == st => last.content.to_mut().push(ch),
                    _ => spans.push(Span::styled(ch.to_string(), st)),
                }
            }
            Line::from(spans)
        };

        for step in &steps {
            match step {
                SeqStep::Note { text } => {
                    let mut buf = vec![(' ', Style::default()); total_cols];
                    draw_lifelines(&mut buf);
                    let note = truncate(text, total_cols.saturating_sub(4).max(4));
                    let st = if theme.mono { theme.dim() } else { theme.style(theme.warn) };
                    let start = 2.min(total_cols);
                    for (k, ch) in note.chars().enumerate() {
                        if start + k < total_cols {
                            buf[start + k] = (ch, st);
                        }
                    }
                    out.push(to_line(buf));
                }
                SeqStep::Msg { from, to, label, dashed } => {
                    let a_col = centers[*from];
                    let b_col = centers[*to];
                    let msg_color = if *dashed { theme.success } else { palette[*from % palette.len()] };
                    let arrow_st = if theme.mono { Style::default() } else { theme.style(msg_color) };
                    let lbl_st = if theme.mono { Style::default() } else { theme.style(theme.fg) };
                    if *from == *to {
                        let mut buf = vec![(' ', Style::default()); total_cols];
                        draw_lifelines(&mut buf);
                        let room = total_cols.saturating_sub(a_col + 4).max(3);
                        let lbl = truncate(label, room);
                        let tag = format!("↻ {lbl}");
                        for (k, ch) in tag.chars().enumerate() {
                            if a_col + 2 + k < total_cols {
                                buf[a_col + 2 + k] = (ch, arrow_st);
                            }
                        }
                        out.push(to_line(buf));
                        continue;
                    }
                    let (lo, hi) = (a_col.min(b_col), a_col.max(b_col));
                    let span_w = hi.saturating_sub(lo + 1);
                    // Label row above arrow
                    if !label.is_empty() {
                        let mut lbuf = vec![(' ', Style::default()); total_cols];
                        draw_lifelines(&mut lbuf);
                        let lbl = truncate(label, span_w.saturating_sub(1).max(2));
                        let lw = width(&lbl);
                        let start = lo + 1 + span_w.saturating_sub(lw) / 2;
                        let mut col = start;
                        for ch in lbl.chars() {
                            let cw = unicode_width::UnicodeWidthChar::width(ch).unwrap_or(1);
                            if col + cw <= total_cols && cw == 1 {
                                lbuf[col] = (ch, lbl_st);
                            }
                            col += cw;
                        }
                        out.push(to_line(lbuf));
                    }
                    // Arrow row
                    let mut abuf = vec![(' ', Style::default()); total_cols];
                    draw_lifelines(&mut abuf);
                    let line_ch = if *dashed { '┄' } else { '─' };
                    abuf[lo] = ('├', arrow_st);
                    abuf[hi] = ('┤', arrow_st);
                    for cell in &mut abuf[(lo + 1)..hi] {
                        *cell = (line_ch, arrow_st);
                    }
                    if a_col < b_col && hi > lo + 1 {
                        abuf[hi - 1] = ('▶', arrow_st);
                    } else if b_col < a_col && lo + 1 < hi {
                        abuf[lo + 1] = ('◀', arrow_st);
                    }
                    out.push(to_line(abuf));
                }
            }
        }
        return Some(out);
    }

    // Narrow fallback: aligned step list.
    let mut out = Vec::new();
    for step in &steps {
        match step {
            SeqStep::Note { text } => {
                out.push(Line::from(Span::styled(
                    format!("  · {}", truncate(text, max_w.saturating_sub(4))),
                    theme.style(theme.warn),
                )));
            }
            SeqStep::Msg { from, to, label, dashed } => {
                let arrow = if *dashed { " ┄▶ " } else { " ──▶ " };
                let a = &actors[*from].1;
                let b = &actors[*to].1;
                let head = format!("{a}{arrow}{b}");
                let room = max_w.saturating_sub(width(&head) + 2).max(4);
                out.push(Line::from(vec![
                    Span::styled(a.clone(), theme.style(palette[*from % palette.len()])),
                    Span::styled(arrow, theme.dim()),
                    Span::styled(b.clone(), theme.style(palette[*to % palette.len()])),
                    Span::raw(if label.is_empty() { "" } else { "  " }),
                    Span::styled(truncate(label, room), Style::default().fg(theme.fg)),
                ]));
            }
        }
    }
    Some(out)
}

// ---------------------------------------------------------------------------
// State Diagram
// ---------------------------------------------------------------------------

fn render_state(src: &str, max_w: usize, theme: &Theme) -> Option<Vec<Line<'static>>> {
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

// ---------------------------------------------------------------------------
// Pie Chart
// ---------------------------------------------------------------------------

fn render_pie(src: &str, max_w: usize, theme: &Theme) -> Option<Vec<Line<'static>>> {
    let mut title: Option<String> = None;
    let mut items: Vec<(String, f64)> = Vec::new();
    for raw in src.lines() {
        let line = strip_comment(raw).trim();
        if line.is_empty() {
            continue;
        }
        let lower = line.to_ascii_lowercase();
        if lower.starts_with("pie") {
            if let Some(i) = lower.find("title ") {
                title = Some(line[i + 6..].trim().to_string());
            }
            continue;
        }
        if let Some(rest) = line.strip_prefix("title ") {
            title = Some(rest.trim().to_string());
            continue;
        }
        if let Some((lhs, rhs)) = line.split_once(':') {
            let name = clean_label(lhs);
            if let Ok(val) = rhs.trim().parse::<f64>() {
                if !name.is_empty() && val >= 0.0 && val.is_finite() {
                    items.push((name, val));
                }
            }
        }
    }
    let total: f64 = items.iter().map(|(_, v)| *v).sum();
    if items.is_empty() || total <= 0.0 {
        return None;
    }
    let palette = if theme.mono {
        [Color::Reset; 6]
    } else {
        [theme.accent, theme.info, theme.accent2, theme.h1, theme.success, theme.inline]
    };
    let mut out = Vec::new();
    if let Some(t) = title {
        out.push(Line::from(Span::styled(truncate(&t, max_w), theme.heading(3))));
    }
    // Stacked proportional ribbon bar across the top.
    let ribbon_w = max_w.clamp(10, 48);
    let mut ribbon_spans = Vec::new();
    let mut filled = 0usize;
    for (i, (_, v)) in items.iter().enumerate() {
        let share = *v / total;
        let cells = if i + 1 == items.len() {
            ribbon_w.saturating_sub(filled)
        } else {
            (share * ribbon_w as f64).round() as usize
        }
        .min(ribbon_w.saturating_sub(filled));
        if cells > 0 {
            let ch = if theme.mono { ["█", "▓", "▒", "░"][i % 4] } else { "█" };
            ribbon_spans.push(Span::styled(ch.repeat(cells), theme.style(palette[i % palette.len()])));
            filled += cells;
        }
    }
    if !ribbon_spans.is_empty() {
        out.push(Line::from(ribbon_spans));
    }
    // Ranked legend rows with proportional micro-bars and percentages.
    let label_w = items.iter().map(|(l, _)| width(l)).max().unwrap_or(4).min(max_w / 3).max(4);
    let bar_w = max_w.saturating_sub(label_w + 18).clamp(6, 24);
    for (i, (label, val)) in items.iter().enumerate() {
        let pct = (*val / total) * 100.0;
        let lbl = truncate(label, label_w);
        let pad = " ".repeat(label_w.saturating_sub(width(&lbl)));
        let color = palette[i % palette.len()];
        let (fill, rest) = crate::ui::gauge_cells(*val / total, bar_w);
        let val_str = if (val - val.round()).abs() < 1e-6 { format!("{:.0}", val) } else { format!("{val:.1}") };
        out.push(Line::from(vec![
            Span::styled("● ", theme.style(color)),
            Span::styled(format!("{lbl}{pad} "), Style::default().fg(theme.fg)),
            Span::styled(fill, theme.style(color)),
            Span::styled("░".repeat(rest), theme.dim2()),
            Span::styled(format!(" {:>5.1}% ({val_str})", pct), theme.dim()),
        ]));
    }
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::render::markdown::text_of;

    #[test]
    fn renders_horizontal_flowchart_with_box_drawing_and_labels() {
        let md = "flowchart LR\n  A[Client] -->|HTTPS| B{Router}\n  B -->|OK| C[(Postgres)]";
        let lines = render(md, 80, &Theme::nexo()).expect("flowchart");
        let joined = lines.iter().map(text_of).collect::<Vec<_>>().join("\n");
        assert!(joined.contains("Client") && joined.contains("Router") && joined.contains("Postgres"), "{joined}");
        assert!(joined.contains("HTTPS") && joined.contains('▶'), "{joined}");
        assert!(lines.iter().all(|l| width(&text_of(l)) <= 80), "{joined}");
    }

    #[test]
    fn renders_sequence_diagram_with_lifelines_and_arrows() {
        let md = "sequenceDiagram\n  participant C as Client\n  participant S as API\n  C->>S: POST /login\n  S-->>C: 200 OK";
        let lines = render(md, 70, &Theme::nexo()).expect("sequence");
        let joined = lines.iter().map(text_of).collect::<Vec<_>>().join("\n");
        assert!(joined.contains("Client") && joined.contains("API"), "{joined}");
        assert!(joined.contains("POST /login") && joined.contains("200 OK"), "{joined}");
        assert!(joined.contains('▶') && joined.contains('◀'), "{joined}");
        assert!(lines.iter().all(|l| width(&text_of(l)) <= 70), "{joined}");
    }

    #[test]
    fn renders_state_and_pie_diagrams_within_width() {
        let st = "stateDiagram-v2\n  [*] --> Idle\n  Idle --> Running : start\n  Running --> [*]";
        let slines = render(st, 50, &Theme::nexo()).expect("state");
        let sjoined = slines.iter().map(text_of).collect::<Vec<_>>().join("\n");
        assert!(sjoined.contains("Idle") && sjoined.contains("Running") && sjoined.contains("start"), "{sjoined}");

        let pie = "pie title Token split\n  \"Cached\" : 74\n  \"Fresh\" : 26";
        let plines = render(pie, 50, &Theme::nexo()).expect("pie");
        let pjoined = plines.iter().map(text_of).collect::<Vec<_>>().join("\n");
        assert!(pjoined.contains("Token split") && pjoined.contains("74.0%") && pjoined.contains("26.0%"), "{pjoined}");
        assert!(plines.iter().all(|l| width(&text_of(l)) <= 50), "{pjoined}");
    }

    #[test]
    fn narrow_widths_never_overflow_or_panic() {
        let md = "flowchart TD\n  A[Very Long Node Name Here] -->|edge label| B[Another Long Node]\n  B --> C[Third]";
        for w in [12, 20, 32, 60] {
            let lines = render(md, w, &Theme::nexo()).expect("renders at narrow width");
            assert!(lines.iter().all(|l| width(&text_of(l)) <= w), "overflow at {w}");
        }
    }
}
