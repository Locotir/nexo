use super::*;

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

pub(super) fn draw_horizontal_chain(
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

pub(super) fn draw_layered_vertical(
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
