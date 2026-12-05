//! Specialized visual renderers for structured content LLMs emit inside fenced blocks:
//! directory trees, unified diffs with intra-line word emphasis, HTTP exchanges, structured logs,
//! and simple horizontal bar charts (`chart` / `bar`).

use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use similar::{ChangeTag, TextDiff};

use crate::render::code;
use crate::render::wrap::{truncate, width};
use crate::theme::{mix, Theme};

/// Splits a Markdown fence info string into `(language_token, optional_title_or_path)`.
/// Handles `rust title="src/main.rs"`, `ts:src/api.ts`, `python app.py`, and bare `rust`.
pub fn parse_fence_info(raw: &str) -> (&str, Option<&str>) {
    let s = raw.trim();
    if s.is_empty() {
        return ("", None);
    }
    // `lang:path/to/file.rs` (avoid splitting URLs or Windows drive letters).
    if let Some((lang, rest)) = s.split_once(':') {
        if !lang.is_empty() && !lang.contains(char::is_whitespace) && !rest.is_empty() && !rest.starts_with("//") {
            return (lang.trim(), Some(rest.trim()));
        }
    }
    let mut parts = s.splitn(2, char::is_whitespace);
    let lang = parts.next().unwrap_or("").trim();
    let Some(rest) = parts.next().map(str::trim).filter(|r| !r.is_empty()) else {
        return (lang, None);
    };
    // Extract `title="..."` or `file="..."` if present, otherwise use the cleaned metadata token.
    for key in ["title=", "file=", "path=", "filename="] {
        if let Some(i) = rest.find(key) {
            let after = &rest[i + key.len()..];
            if let Some(q) = after.strip_prefix('"') {
                if let Some(end) = q.find('"') {
                    return (lang, Some(&q[..end]));
                }
            } else if let Some(q) = after.strip_prefix('\'') {
                if let Some(end) = q.find('\'') {
                    return (lang, Some(&q[..end]));
                }
            } else {
                let tok = after.split_whitespace().next().unwrap_or("");
                if !tok.is_empty() {
                    return (lang, Some(tok));
                }
            }
        }
    }
    let clean = rest.trim_matches(['"', '\'']);
    (lang, (!clean.is_empty()).then_some(clean))
}

/// Subtle semantic hue for a language family (used for the fence's quiet left rail and tag).
pub fn lang_accent(lang: &str, theme: &Theme) -> Color {
    if theme.mono {
        return Color::Reset;
    }
    match lang.to_ascii_lowercase().as_str() {
        "rust" | "rs" | "c" | "h" | "cpp" | "c++" | "cxx" | "zig" | "go" | "golang" | "asm" | "nasm" => theme.inline,
        "python" | "py" | "py3" | "js" | "javascript" | "ts" | "typescript" | "tsx" | "jsx" | "rb" | "ruby" | "lua"
        | "php" | "java" | "kt" | "kotlin" | "swift" | "html" | "css" | "scss" | "vue" => theme.info,
        "bash" | "sh" | "zsh" | "fish" | "shell" | "console" | "powershell" | "pwsh" | "dockerfile" | "docker"
        | "makefile" | "make" | "nix" | "terraform" | "tf" | "sql" | "http" => theme.success,
        "json" | "jsonc" | "json5" | "yaml" | "yml" | "toml" | "xml" | "csv" | "tsv" | "ini" | "md" | "markdown" => {
            theme.accent2
        }
        "diff" | "patch" => theme.hunk,
        "mermaid" | "math" | "latex" | "tex" | "tree" | "chart" | "bar" => theme.accent,
        "log" | "logs" => theme.warn,
        _ => theme.dim,
    }
}

/// True when an unlabelled fence looks like a directory tree (`├──`, `└──`, `|--`, `` `-- ``).
pub fn looks_like_tree(body: &str) -> bool {
    let mut tree_lines = 0usize;
    let mut total = 0usize;
    for l in body.lines().filter(|l| !l.trim().is_empty()) {
        total += 1;
        if l.contains("├──") || l.contains("└──") || l.contains("|--") || l.contains("`--") {
            tree_lines += 1;
        }
    }
    total >= 2 && tree_lines >= 2
}

/// Renders a directory tree with muted connectors, bold cerulean directories, subtle role-based
/// file colouring, and dim inline annotations (`# ...`, `// ...`, `— ...`). Keeps 1:1 line count.
pub fn render_tree(body: &str, theme: &Theme) -> Vec<Line<'static>> {
    let branch_st = if theme.mono { theme.dim() } else { theme.style(theme.dim2) };
    let dir_st = if theme.mono { Style::default().add_modifier(Modifier::BOLD) } else { theme.bold(theme.info) };
    let comment_st = theme.dim();
    body.split('\n')
        .map(|raw| {
            let line = code::detab(raw);
            let split = line
                .char_indices()
                .find(|&(_, c)| !matches!(c, ' ' | '│' | '├' | '└' | '─' | '|' | '`' | '+'))
                .map(|(i, _)| i)
                .unwrap_or(line.len());
            let (prefix, rest) = line.split_at(split);
            let mut spans = Vec::new();
            if !prefix.is_empty() {
                spans.push(Span::styled(prefix.to_string(), branch_st));
            }
            if rest.is_empty() {
                return Line::from(spans);
            }
            let (name, note) = split_tree_note(rest);
            let trimmed = name.trim_end();
            let style = if trimmed.ends_with('/') {
                dir_st
            } else if theme.mono {
                Style::default()
            } else {
                tree_file_style(trimmed, theme)
            };
            spans.push(Span::styled(name.to_string(), style));
            if let Some(n) = note {
                spans.push(Span::styled(n.to_string(), comment_st));
            }
            Line::from(spans)
        })
        .collect()
}

fn split_tree_note(s: &str) -> (&str, Option<&str>) {
    for pat in ["  #", "  //", "  —", "  --", " ← ", " # "] {
        if let Some(i) = s.find(pat) {
            return (&s[..i], Some(&s[i..]));
        }
    }
    (s, None)
}

fn tree_file_style(name: &str, theme: &Theme) -> Style {
    let lower = name.to_ascii_lowercase();
    if lower.starts_with('.') {
        theme.dim()
    } else if lower.ends_with(".md") || lower.ends_with(".txt") || lower == "license" {
        theme.style(theme.accent)
    } else if lower.ends_with(".toml")
        || lower.ends_with(".yaml")
        || lower.ends_with(".yml")
        || lower.ends_with(".json")
        || lower.ends_with(".lock")
        || lower == "dockerfile"
        || lower == "makefile"
    {
        theme.style(theme.h2)
    } else if lower.contains("test") || lower.contains("spec") {
        theme.style(theme.success)
    } else {
        Style::default().fg(theme.fg)
    }
}

/// Renders a fenced `diff` / `patch` block with semantic add/del backgrounds, purple hunk
/// headers, bold file headers, and word-level emphasis on adjacent `-`/`+` line pairs.
pub fn render_diff_fence(body: &str, theme: &Theme) -> Vec<Line<'static>> {
    let lines: Vec<String> = body.split('\n').map(code::detab).collect();
    let mut out: Vec<Line<'static>> = Vec::with_capacity(lines.len());
    let mut i = 0;
    while i < lines.len() {
        let l = &lines[i];
        if l.starts_with("diff --git") || l.starts_with("index ") || l.starts_with("--- ") || l.starts_with("+++ ") {
            out.push(Line::from(Span::styled(l.clone(), theme.dim().add_modifier(Modifier::BOLD))));
            i += 1;
            continue;
        }
        if l.starts_with("@@") {
            out.push(Line::from(Span::styled(l.clone(), theme.style(theme.hunk))));
            i += 1;
            continue;
        }
        // Detect a run of `-` lines immediately followed by `+` lines for intra-line emphasis.
        if l.starts_with('-') && !l.starts_with("---") {
            let del_start = i;
            while i < lines.len() && lines[i].starts_with('-') && !lines[i].starts_with("---") {
                i += 1;
            }
            let del_end = i;
            let add_start = i;
            while i < lines.len() && lines[i].starts_with('+') && !lines[i].starts_with("+++") {
                i += 1;
            }
            let add_end = i;
            let del_slice = &lines[del_start..del_end];
            let add_slice = &lines[add_start..add_end];
            if del_slice.len() == add_slice.len() && !del_slice.is_empty() && del_slice.len() <= 24 {
                let mut del_lines = Vec::with_capacity(del_slice.len());
                let mut add_lines = Vec::with_capacity(add_slice.len());
                for (d, a) in del_slice.iter().zip(add_slice.iter()) {
                    let (ds, as_) = inline_diff_pair(&d[1..], &a[1..], theme);
                    let mut d_spans = vec![Span::styled("-".to_string(), theme.diff_del_line())];
                    d_spans.extend(ds);
                    let mut a_spans = vec![Span::styled("+".to_string(), theme.diff_add_line())];
                    a_spans.extend(as_);
                    del_lines.push(Line::from(d_spans));
                    add_lines.push(Line::from(a_spans));
                }
                out.extend(del_lines);
                out.extend(add_lines);
            } else {
                for d in del_slice {
                    out.push(Line::from(Span::styled(d.clone(), theme.diff_del_line())));
                }
                for a in add_slice {
                    out.push(Line::from(Span::styled(a.clone(), theme.diff_add_line())));
                }
            }
            continue;
        }
        if l.starts_with('+') && !l.starts_with("+++") {
            out.push(Line::from(Span::styled(l.clone(), theme.diff_add_line())));
        } else {
            out.push(Line::from(Span::styled(l.clone(), theme.dim())));
        }
        i += 1;
    }
    out
}

/// Computes word-level emphasized spans for a replaced `(old_line, new_line)` pair.
pub fn inline_diff_pair(old_body: &str, new_body: &str, theme: &Theme) -> (Vec<Span<'static>>, Vec<Span<'static>>) {
    let base_del = theme.diff_del_line();
    let base_add = theme.diff_add_line();
    if theme.mono {
        return (
            vec![Span::styled(old_body.to_string(), base_del)],
            vec![Span::styled(new_body.to_string(), base_add)],
        );
    }
    let emph_del = emph_diff_style(theme, base_del, theme.diff_del_bg, theme.diff_del);
    let emph_add = emph_diff_style(theme, base_add, theme.diff_add_bg, theme.diff_add);
    let diff = TextDiff::from_words(old_body, new_body);
    let mut del_spans: Vec<Span<'static>> = Vec::new();
    let mut add_spans: Vec<Span<'static>> = Vec::new();
    let push = |target: &mut Vec<Span<'static>>, text: &str, st: Style| {
        if text.is_empty() {
            return;
        }
        match target.last_mut() {
            Some(last) if last.style == st => last.content.to_mut().push_str(text),
            _ => target.push(Span::styled(text.to_string(), st)),
        }
    };
    for c in diff.iter_all_changes() {
        match c.tag() {
            ChangeTag::Equal => {
                push(&mut del_spans, c.value(), base_del);
                push(&mut add_spans, c.value(), base_add);
            }
            ChangeTag::Delete => push(&mut del_spans, c.value(), emph_del),
            ChangeTag::Insert => push(&mut add_spans, c.value(), emph_add),
        }
    }
    (del_spans, add_spans)
}

/// Emphasized inline diff style: brighter tinted background + bold foreground on the exact
/// changed tokens inside a modified diff line.
pub fn emph_diff_style(theme: &Theme, base: Style, bg: Color, fg: Color) -> Style {
    if theme.mono {
        return base.add_modifier(Modifier::BOLD | Modifier::UNDERLINED);
    }
    let bg = match (bg, fg) {
        (Color::Rgb(..), Color::Rgb(..)) => theme.adapt(mix(bg, fg, 0.28)),
        _ => bg,
    };
    base.bg(bg).add_modifier(Modifier::BOLD)
}

/// Renders an `http` fenced block: coloured methods & status codes, accented headers, and
/// syntax-highlighted JSON body after the blank separator line. Keeps 1:1 line count.
pub fn render_http(body: &str, theme: &Theme) -> Vec<Line<'static>> {
    let lines: Vec<&str> = body.split('\n').collect();
    let blank = lines.iter().position(|l| l.trim().is_empty());
    let head_end = blank.unwrap_or(lines.len());
    let mut out = Vec::with_capacity(lines.len());

    for (idx, raw) in lines[..head_end].iter().enumerate() {
        let l = code::detab(raw);
        if idx == 0 {
            out.push(style_http_first_line(&l, theme));
        } else if let Some((k, v)) = l.split_once(':') {
            let key_st =
                if theme.mono { Style::default().add_modifier(Modifier::BOLD) } else { theme.style(theme.accent2) };
            out.push(Line::from(vec![
                Span::styled(k.to_string(), key_st),
                Span::styled(":", theme.dim()),
                Span::styled(v.to_string(), Style::default().fg(theme.fg)),
            ]));
        } else {
            out.push(Line::from(Span::styled(l, Style::default().fg(theme.fg))));
        }
    }
    if let Some(bi) = blank {
        out.push(Line::default());
        if bi + 1 < lines.len() {
            let rest = lines[bi + 1..].join("\n");
            let trimmed = rest.trim_start();
            let body_lang = if trimmed.starts_with('{') || trimmed.starts_with('[') {
                "json"
            } else if trimmed.starts_with('<') {
                "html"
            } else {
                "text"
            };
            out.extend(code::highlight(&rest, body_lang, theme));
        }
    }
    out
}

fn style_http_first_line(line: &str, theme: &Theme) -> Line<'static> {
    let mut parts = line.splitn(3, ' ');
    let first = parts.next().unwrap_or("");
    let second = parts.next();
    let third = parts.next();
    if first.starts_with("HTTP/") {
        let code_color = match second.and_then(|s| s.chars().next()) {
            Some('2') => theme.success,
            Some('3') => theme.info,
            Some('4') => theme.warn,
            Some('5') => theme.error,
            _ => theme.fg,
        };
        let mut spans = vec![Span::styled(first.to_string(), theme.dim())];
        if let Some(s) = second {
            spans.push(Span::raw(" "));
            spans.push(Span::styled(s.to_string(), theme.bold(code_color)));
        }
        if let Some(t) = third {
            spans.push(Span::raw(" "));
            spans.push(Span::styled(t.to_string(), theme.style(code_color)));
        }
        return Line::from(spans);
    }
    let method_color = match first {
        "GET" | "HEAD" | "OPTIONS" => theme.info,
        "POST" => theme.success,
        "PUT" | "PATCH" => theme.warn,
        "DELETE" => theme.error,
        _ => theme.accent,
    };
    let mut spans = vec![Span::styled(first.to_string(), theme.bold(method_color))];
    if let Some(path) = second {
        spans.push(Span::raw(" "));
        spans.push(Span::styled(path.to_string(), Style::default().fg(theme.strong)));
    }
    if let Some(ver) = third {
        spans.push(Span::raw(" "));
        spans.push(Span::styled(ver.to_string(), theme.dim()));
    }
    Line::from(spans)
}

/// Renders a structured `log` block with semantic severity colouring and dimmed timestamps.
pub fn render_log(body: &str, theme: &Theme) -> Vec<Line<'static>> {
    body.split('\n')
        .map(|raw| {
            let line = code::detab(raw);
            let mut spans: Vec<Span<'static>> = Vec::new();
            for tok in line.split_inclusive(' ') {
                let core = tok.trim().trim_matches(['[', ']', '(', ')', ':', ',']);
                let style = if is_timestamp_tok(core) {
                    theme.dim2()
                } else {
                    match core.to_ascii_uppercase().as_str() {
                        "ERROR" | "ERR" | "FATAL" | "CRIT" | "CRITICAL" | "PANIC" | "FAIL" | "FAILED" => {
                            theme.bold(theme.error)
                        }
                        "WARN" | "WARNING" => theme.bold(theme.warn),
                        "INFO" | "OK" | "PASS" | "PASSED" => theme.style(theme.info),
                        "DEBUG" | "TRACE" => theme.dim(),
                        _ => Style::default().fg(theme.fg),
                    }
                };
                match spans.last_mut() {
                    Some(last) if last.style == style => last.content.to_mut().push_str(tok),
                    _ => spans.push(Span::styled(tok.to_string(), style)),
                }
            }
            Line::from(spans)
        })
        .collect()
}

fn is_timestamp_tok(s: &str) -> bool {
    let b = s.as_bytes();
    (b.len() >= 8 && b[2] == b':' && b[5] == b':' && b[0].is_ascii_digit())
        || (b.len() >= 10 && b[4] == b'-' && b[7] == b'-' && b[0].is_ascii_digit())
}

/// Renders a simple `chart` / `bar` fenced block (`Label: 42` or `Label | 42`) as proportional
/// horizontal bars with theme colours. Returns `None` if fewer than 2 numeric rows parse.
pub fn render_chart(body: &str, max_w: usize, theme: &Theme) -> Option<Vec<Line<'static>>> {
    let mut title: Option<String> = None;
    let mut rows: Vec<(String, f64, String)> = Vec::new();
    for raw in body.lines() {
        let line = raw.trim();
        if line.is_empty() || line.starts_with('#') {
            if let Some(t) = line.strip_prefix("# ") {
                title = Some(t.trim().to_string());
            }
            continue;
        }
        let split = line.rsplit_once(':').or_else(|| line.rsplit_once('|'));
        let Some((lhs, rhs)) = split else { continue };
        let label = lhs.trim();
        let rhs_clean = rhs.trim();
        // Extract leading numeric token plus optional unit suffix (e.g. `42.5ms`, `73.8%`, `$4.15`).
        let num_str = rhs_clean.trim_start_matches(['$', '€', '£', '+']);
        let num_end =
            num_str.find(|c: char| !c.is_ascii_digit() && c != '.' && c != '-' && c != ',').unwrap_or(num_str.len());
        let parsed = num_str[..num_end].replace(',', "").parse::<f64>().ok();
        if let Some(v) = parsed.filter(|v| v.is_finite() && *v >= 0.0) {
            if !label.is_empty() {
                rows.push((label.to_string(), v, rhs_clean.to_string()));
            }
        }
    }
    if rows.len() < 2 {
        return None;
    }
    let max_val = rows.iter().map(|(_, v, _)| *v).fold(0.0f64, f64::max);
    if max_val <= 0.0 {
        return None;
    }
    let palette = if theme.mono {
        [Color::Reset; 6]
    } else {
        [theme.accent, theme.info, theme.accent2, theme.h1, theme.success, theme.inline]
    };
    let label_w = rows.iter().map(|(l, _, _)| width(l)).max().unwrap_or(4).min(max_w / 3).max(4);
    let val_w = rows.iter().map(|(_, _, s)| width(s)).max().unwrap_or(2).min(12);
    let bar_w = max_w.saturating_sub(label_w + val_w + 4).clamp(6, 36);
    let mut out = Vec::new();
    if let Some(t) = title {
        out.push(Line::from(Span::styled(truncate(&t, max_w), theme.heading(3))));
    }
    for (i, (label, val, raw_val)) in rows.iter().enumerate() {
        let lbl = truncate(label, label_w);
        let pad = " ".repeat(label_w.saturating_sub(width(&lbl)));
        let share = (*val / max_val).clamp(0.0, 1.0);
        let (fill, rest) = crate::ui::gauge_cells(share, bar_w);
        let color = palette[i % palette.len()];
        let v_pad = " ".repeat(val_w.saturating_sub(width(raw_val)));
        out.push(Line::from(vec![
            Span::styled(format!("{lbl}{pad} "), Style::default().fg(theme.fg)),
            Span::styled(fill, theme.style(color)),
            Span::styled("░".repeat(rest), theme.dim2()),
            Span::styled(format!(" {v_pad}{raw_val}"), theme.dim()),
        ]));
    }
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::render::markdown::text_of;

    #[test]
    fn parses_fence_info_variants() {
        assert_eq!(parse_fence_info("rust"), ("rust", None));
        assert_eq!(parse_fence_info("rust title=\"src/main.rs\""), ("rust", Some("src/main.rs")));
        assert_eq!(parse_fence_info("ts:src/api.ts"), ("ts", Some("src/api.ts")));
        assert_eq!(parse_fence_info("python app.py"), ("python", Some("app.py")));
        assert_eq!(parse_fence_info(""), ("", None));
    }

    #[test]
    fn detects_and_styles_directory_trees() {
        let tree = "src/\n├── render/\n│   └── theme.rs  # palette\n└── main.rs";
        assert!(looks_like_tree(tree));
        let lines = render_tree(tree, &Theme::nexo());
        assert_eq!(lines.len(), 4);
        assert_eq!(text_of(&lines[0]), "src/");
        assert_eq!(lines[0].spans[0].style.fg, Some(Theme::nexo().info));
        assert!(lines[2]
            .spans
            .iter()
            .any(|s| s.content.contains("# palette") && s.style.fg == Some(Theme::nexo().dim)));
    }

    #[test]
    fn diff_fence_emphasizes_exact_changed_word() {
        let t = Theme::nexo();
        let diff = "@@ -1,1 +1,1 @@\n-let count = old_value;\n+let count = new_value;";
        let lines = render_diff_fence(diff, &t);
        assert_eq!(lines.len(), 3);
        assert_eq!(lines[0].spans[0].style.fg, Some(t.hunk));
        // Changed word gets bold emphasis while unchanged prefix stays plain diff style.
        assert!(lines[1]
            .spans
            .iter()
            .any(|s| s.content.contains("old_value") && s.style.add_modifier.contains(Modifier::BOLD)));
        assert!(lines[2]
            .spans
            .iter()
            .any(|s| s.content.contains("new_value") && s.style.add_modifier.contains(Modifier::BOLD)));
    }

    #[test]
    fn renders_http_and_chart_blocks() {
        let t = Theme::nexo();
        let http = "POST /v1/chat HTTP/1.1\nAuthorization: Bearer ***\n\n{\"ok\": true}";
        let hlines = render_http(http, &t);
        assert_eq!(hlines.len(), 4);
        assert_eq!(hlines[0].spans[0].style.fg, Some(t.success));
        assert_eq!(hlines[1].spans[0].style.fg, Some(t.accent2));

        let chart = "# Tokens\nnexo: 18.7M\ncodex: 33.7M";
        let clines = render_chart(chart, 50, &t).expect("chart");
        assert_eq!(clines.len(), 3);
        assert!(text_of(&clines[1]).contains("nexo") && text_of(&clines[1]).contains("18.7M"));
    }
}
