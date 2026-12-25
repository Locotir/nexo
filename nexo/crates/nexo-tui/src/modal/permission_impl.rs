//! The body lines of a permission dialog and the help page.

use super::*;

/// Window width from which the help's key groups go in two columns, and the columns between them.
const HELP_TWO_COLUMNS_AT: usize = 112;
const HELP_GAP: usize = 3;

impl Modal {
    /// The body lines of a permission dialog at `w` columns.
    pub fn permission_lines(req: &PermissionRequest, w: usize, theme: &Theme) -> Vec<Line<'static>> {
        Self::permission_lines_with(req, w, theme, false, true)
    }

    /// `compact`: without the blank lines between the parts, for a screen too short to show all.
    pub fn permission_lines_with(
        req: &PermissionRequest,
        w: usize,
        theme: &Theme,
        compact: bool,
        with_rules: bool,
    ) -> Vec<Line<'static>> {
        let gap = |lines: &mut Vec<Line<'static>>| {
            if !compact {
                lines.push(Line::default());
            }
        };
        let rest = req
            .summary
            .strip_prefix(req.tool.as_str())
            .map(|r| r.trim_start_matches(':').trim_start())
            .unwrap_or(req.summary.as_str());
        // a command shown whole below under `$` and a tool named in the title: the summary line would say both again
        let repeats = matches!(&req.detail, ToolDisplay::Shell { command, .. } if command.lines().next() == Some(rest));
        let mut lines = Vec::new();
        if !repeats {
            lines.push(Line::from(vec![
                Span::styled(req.tool.clone(), Style::default().add_modifier(Modifier::BOLD)),
                Span::raw("  "),
                Span::raw(truncate(&crate::render::wrap::clean(rest), w.saturating_sub(req.tool.len() + 2))),
            ]));
            gap(&mut lines);
        }
        match &req.detail {
            ToolDisplay::Diff { path, old, new, start_line } => {
                // the diff reads a carriage return alone as a line break and would show what follows it as a new
                // line, so one inside a line is marked first (a CRLF ending is the line's own)
                let (old, new) = (&mark_inner_cr(old), &mark_inner_cr(new));
                let (added, removed) = diff::stats(old, new);
                lines.push(Line::from(vec![
                    // the path comes from the model: escape and bidi characters show as markers, never as themselves or as nothing
                    Span::styled(
                        truncate(&crate::render::wrap::one_line(&reveal(path)), w.saturating_sub(12)),
                        theme.style(theme.accent),
                    ),
                    Span::raw("  "),
                    Span::styled(format!("+{added}"), theme.style(theme.success)),
                    Span::raw(" "),
                    Span::styled(format!("-{removed}"), theme.style(theme.error)),
                ]));
                // Wrapped under the gutter, not cut at the edge: the part of a long line that changed is the part
                // being approved. `reveal` shows hidden characters as markers first, so file content cannot hide in the row.
                for row in diff::unified(old, new, *start_line, theme) {
                    if let Some((gutter, body)) = row.spans.split_first().filter(|(_, b)| !b.is_empty()) {
                        let indent = Span::raw(" ".repeat(crate::render::wrap::width(&gutter.content) + 2));
                        let runs: Vec<(String, Style)> = body
                            .iter()
                            .map(|s| (reveal(&s.content).trim_end_matches('\r').to_string(), s.style))
                            .collect();
                        lines.extend(crate::render::wrap::wrap_runs(&runs, w, std::slice::from_ref(gutter), &[indent]));
                    } else {
                        lines.push(row);
                    }
                }
            }
            ToolDisplay::Shell { command, .. } => {
                // All of it, wrapped: what is being allowed must be seen whole.
                let dollar = [Span::styled("$ ", theme.style(theme.accent))];
                for (i, l) in command.lines().enumerate() {
                    let first: &[Span<'static>] = if i == 0 { &dollar } else { &[Span::raw("  ")] };
                    lines.extend(crate::render::wrap::wrap_runs(
                        &[(l.to_string(), Style::default())],
                        w,
                        first,
                        &[Span::raw("  ")],
                    ));
                }
            }
            ToolDisplay::File { path, text, .. } => {
                lines.extend(wrap_plain(
                    &crate::render::wrap::one_line(&reveal(path)),
                    w,
                    theme.style(theme.accent),
                    &[],
                ));
                if is_markdown_path(path) {
                    lines.extend(crate::render::markdown::md_lines(text, w, theme, Style::default(), false, &[]));
                } else {
                    lines.extend(wrap_plain(text, w, Style::default(), &[]));
                }
            }
            ToolDisplay::List { items } | ToolDisplay::Remembered { items, .. } => {
                for it in items {
                    // what an edit of several files replaces: `- old` and `+ new` read as a diff does;
                    // a path, or the count of what is left, stays plain
                    let style = match (req.tool == "edit", it.as_str()) {
                        (true, t) if t.starts_with("- ") => theme.diff_del_line(),
                        (true, t) if t.starts_with("+ ") => theme.diff_add_line(),
                        (true, t) if t.starts_with("+") => theme.dim(),
                        _ => Style::default(),
                    };
                    lines.extend(wrap_plain(it, w, style, &[]));
                }
            }
            ToolDisplay::Todo { items } => {
                for it in items {
                    lines.extend(crate::render::todo::todo_row(it, w, theme, Default::default()));
                }
            }
            ToolDisplay::Plain | ToolDisplay::NoBrowser | ToolDisplay::OldExtension { .. } | ToolDisplay::Skipped => {}
        }
        if with_rules {
            gap(&mut lines);
            lines.extend(Self::permission_rules(req, w, theme, true));
        }
        lines
    }

    /// The rules the window offers for "allow always", at `w` columns: a header (when `header`), which says how long
    /// each key holds, and one line each.
    pub fn permission_rules(req: &PermissionRequest, w: usize, theme: &Theme, header: bool) -> Vec<Line<'static>> {
        let mut lines = Vec::new();
        if req.suggested_rules.is_empty() {
            return lines;
        }
        if header {
            let head = [
                "Allow always with a rule: a, 1-9 this session · A saves 1 in the project",
                "Allow always with a rule · A saves 1 in the project",
                "Allow always with a rule",
            ];
            let head = head.into_iter().find(|h| crate::render::wrap::width(h) <= w).unwrap_or(head[2]);
            lines.push(Line::from(Span::styled(head, theme.dim())));
        }
        for (i, r) in req.suggested_rules.iter().take(9).enumerate() {
            lines.push(Line::from(vec![
                Span::styled(format!("  {}  ", i + 1), theme.style(theme.accent)),
                Span::raw(rule_label(r, w.saturating_sub(5))),
            ]));
        }
        lines
    }

    /// The help at `w` columns: keys and commands in two columns, the descriptions wrapped
    /// under their own column (a long command takes a line of its own).
    pub fn help_lines(theme: &Theme, w: usize, query: &str) -> Vec<Line<'static>> {
        Self::help_rows_lines(theme, w, query).0
    }

    /// The help lines, and where each listed command sits: `(table index, first line, line count)`.
    pub fn help_rows_lines(theme: &Theme, w: usize, query: &str) -> (Vec<Line<'static>>, Vec<(usize, usize, usize)>) {
        let mut at: Vec<(usize, usize, usize)> = Vec::new();
        let bold = Style::default().add_modifier(Modifier::BOLD);
        let q = query.trim().to_lowercase();
        let hit = |s: &str| q.is_empty() || s.to_lowercase().contains(&q);
        let mut lines = Vec::new();
        let table = help_rows(cfg!(target_os = "macos"));
        // From a wide window the key groups sit in two columns; below that, in one.
        let wide = w >= HELP_TWO_COLUMNS_AT;
        let cw = if wide { (w - HELP_GAP) / 2 } else { w };
        // the key column: the longest key of the whole table (so it does not move while filtering) plus two
        let longest = table
            .iter()
            .flat_map(|(_, keys)| keys.iter())
            .map(|(k, _)| crate::render::wrap::width(k))
            .max()
            .unwrap_or(0);
        let key_col = (longest + 2).clamp(12, (cw / 2).max(12));
        let mut groups: Vec<Vec<Line<'static>>> = Vec::new();
        for (group, keys) in table.iter() {
            // a group's own name keeps all of it
            let all = hit(group);
            let keys: Vec<&(&str, &str)> = keys.iter().filter(|(k, d)| all || hit(k) || hit(d)).collect();
            if keys.is_empty() {
                continue;
            }
            let mut g = vec![Line::from(Span::styled(group.to_string(), bold))];
            for (k, d) in keys {
                g.extend(two_columns(
                    Span::styled(k.to_string(), theme.style(theme.accent)),
                    d,
                    &[],
                    key_col,
                    cw,
                    theme,
                ));
            }
            groups.push(g);
        }
        if wide && groups.len() > 1 {
            let total: usize = groups.iter().map(|g| g.len() + 1).sum();
            let mut left: Vec<Line<'static>> = Vec::new();
            let mut right: Vec<Line<'static>> = Vec::new();
            for g in groups {
                let side = if left.len() < total / 2 { &mut left } else { &mut right };
                if !side.is_empty() {
                    side.push(Line::default());
                }
                side.extend(g);
            }
            for i in 0..left.len().max(right.len()) {
                let mut spans = left.get(i).map(|l| l.spans.clone()).unwrap_or_default();
                if let Some(r) = right.get(i).filter(|r| !r.spans.is_empty()) {
                    let used: usize = spans.iter().map(|s| crate::render::wrap::width(&s.content)).sum();
                    spans.push(Span::raw(" ".repeat((cw + HELP_GAP).saturating_sub(used))));
                    spans.extend(r.spans.clone());
                }
                lines.push(Line::from(spans));
            }
        } else {
            for g in groups {
                if !lines.is_empty() {
                    lines.push(Line::default());
                }
                lines.extend(g);
            }
        }
        let mut commands = crate::commands::COMMANDS
            .iter()
            .enumerate()
            .filter(|(_, s)| crate::commands::is_listed(s))
            .filter(|(_, s)| {
                hit(s.name)
                    || hit(s.description)
                    || s.aliases.iter().any(|a| hit(a))
                    || crate::commands::sub_words(s.name).any(&hit)
            })
            .peekable();
        if commands.peek().is_some() {
            if !lines.is_empty() {
                lines.push(Line::default());
            }
            lines.push(Line::from(Span::styled("Commands", bold)));
        }
        for (idx, s) in commands {
            let first = lines.len();
            let left = if s.hint.is_empty() { format!("/{}", s.name) } else { format!("/{} {}", s.name, s.hint) };
            let also = if s.aliases.is_empty() {
                Vec::new()
            } else {
                let a: Vec<String> = s.aliases.iter().map(|a| format!("/{a}")).collect();
                vec![Span::styled(format!("  ({})", a.join(" ")), theme.dim())]
            };
            lines.extend(two_columns(
                Span::styled(left, theme.style(theme.accent)),
                &s.description.replace('`', ""),
                &also,
                24,
                w,
                theme,
            ));
            at.push((idx, first, lines.len() - first));
        }
        if lines.is_empty() {
            lines.push(Line::from(Span::styled(format!("nothing matches \"{}\"", query.trim()), theme.dim())));
        }
        (lines, at)
    }
}

/// A rule on one row of `room` columns. Cut in the middle: its end says whether it holds for more than one command.
fn rule_label(rule: &str, room: usize) -> String {
    use crate::render::wrap::{one_line, width};
    let rule = one_line(rule);
    let head = rule.trim_end_matches([' ', '*', ')', '/']);
    let end = &rule[head.len()..];
    if width(&rule) <= room {
        return rule;
    }
    format!("{}{end}", truncate(head, room.saturating_sub(width(end))))
}

impl Permission {
    /// The body lines without the rules, from the cache when the width, layout and theme are those of the last
    /// draw. The request never changes while the dialog is open, so those three are all the lines depend on.
    pub fn body(&mut self, w: usize, theme: &Theme, compact: bool) -> Vec<Line<'static>> {
        let slot = &mut self.body_cache[usize::from(compact)];
        if let Some(c) = slot.as_ref().filter(|c| c.width == w && c.theme == *theme) {
            return c.lines.clone();
        }
        let lines = Modal::permission_lines_with(&self.req, w, theme, compact, false);
        *slot = Some(BodyCache { width: w, theme: theme.clone(), lines: lines.clone() });
        lines
    }
}

/// `s` with each carriage return that is not part of a CRLF ending shown as `␍`.
fn mark_inner_cr(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut it = s.chars().peekable();
    while let Some(c) = it.next() {
        if c == '\r' && it.peek() != Some(&'\n') {
            out.push('\u{240D}');
        } else {
            out.push(c);
        }
    }
    out
}

/// `s` with what a terminal would act on or hide made visible, for text the model supplies and the owner approves: a
/// carriage return in the middle of a line (it would write over what comes before it), the other control characters and
/// the bidirectional and zero-width characters that make text read differently from how it is stored. Each shows as its
/// control picture or as `<U+XXXX>`, so the dialog never shows less than what is written. A carriage return at the
/// end of a line (CRLF) is the line ending and stays as it is.
fn reveal(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut it = s.chars().peekable();
    while let Some(c) = it.next() {
        match c {
            '\n' | '\t' => out.push(c),
            '\r' if it.peek().is_none() => out.push(c),
            '\0'..='\u{1f}' => out.push(char::from_u32(0x2400 + c as u32).unwrap_or('\u{fffd}')),
            '\u{7f}' => out.push('\u{2421}'),
            c if c.is_control()
                || matches!(c, '\u{200B}'..='\u{200F}' | '\u{202A}'..='\u{202E}' | '\u{2060}'..='\u{2069}' | '\u{FEFF}' | '\u{E0020}'..='\u{E007F}') =>
            {
                out.push_str(&format!("<U+{:04X}>", c as u32));
            }
            c => out.push(c),
        }
    }
    out
}
