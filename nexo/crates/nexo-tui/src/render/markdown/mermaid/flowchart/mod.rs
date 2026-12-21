use super::*;

mod drawing;
use drawing::{draw_horizontal_chain, draw_layered_vertical};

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

pub(super) fn render_flowchart(src: &str, max_w: usize, theme: &Theme) -> Option<Vec<Line<'static>>> {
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

fn parse_subgraph_title(rest: &str) -> String {
    if let (Some(a), Some(b)) = (rest.find('['), rest.rfind(']')) {
        if a < b {
            return clean_label(&rest[a + 1..b]);
        }
    }
    clean_label(rest)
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
        // an arrow starts with an ASCII byte; any other byte may sit inside a wider character (`·`, `é`, an emoji),
        // where slicing would cut it in two
        if depth == 0 && i > 0 && bytes[i].is_ascii() {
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
