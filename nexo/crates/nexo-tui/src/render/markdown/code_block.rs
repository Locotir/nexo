//! Fenced and indented code blocks: a labelled box of highlighted lines, diagrams, math, diffs,
//! directory trees, HTTP exchanges, logs, or charts.

use ratatui::text::{Line, Span};

use super::super::code;
use super::super::wrap::{clip_spans, truncate, width};
use super::{math, mermaid, visuals, Renderer};
use crate::regions::{Kind, Region};
use crate::theme::mix;

impl<'t> Renderer<'t> {
    pub(super) fn code_block(&mut self, info: &str, text: &str) {
        self.block_start();
        let (_, rest) = self.prefixes();
        let prefix_w: usize = rest.iter().map(|s| width(&s.content)).sum();
        let inner = self.width.saturating_sub(prefix_w + 2).max(8);
        let (lang, title) = visuals::parse_fence_info(info);
        let lower = lang.to_ascii_lowercase();
        let body = text.strip_suffix('\n').unwrap_or(text);

        // Specialized visual renderers for content LLMs emit beyond plain source code. Each parses free text a model
        // wrote: one that fails on it leaves the block as highlighted source instead of ending nexo.
        let (theme, interpreted) = (self.theme, self.interpreted);
        let drawn = crate::terminal::contained(|| match lower.as_str() {
            "mermaid" => match mermaid::render(body, inner, theme) {
                Some(rendered) => (rendered, true, Some(mermaid::diagram_kind(body))),
                None => (code::highlight(body, lang, theme), false, None),
            },
            "math" | "latex" | "tex" => (math::render_display(body, inner, theme), true, Some("math")),
            "diff" | "patch" => (visuals::render_diff_fence(body, theme), false, None),
            "tree" => (visuals::render_tree(body, theme), false, None),
            "http" => (visuals::render_http(body, theme), false, None),
            "log" | "logs" => (visuals::render_log(body, theme), false, None),
            "chart" | "bar" => match visuals::render_chart(body, inner, theme) {
                Some(rendered) => (rendered, true, Some("chart")),
                None => (code::highlight(body, lang, theme), false, None),
            },
            "" | "text" | "txt" | "plain" if visuals::looks_like_tree(body) => {
                (visuals::render_tree(body, theme), false, Some("tree"))
            }
            _ => {
                let (l, s) = code::view(lang, body, inner, theme, interpreted);
                (l, s, s.then_some("view"))
            }
        });
        let (lines, shown, badge_tag): (Vec<Line<'static>>, bool, Option<&str>) =
            drawn.unwrap_or_else(|| (code::highlight(body, lang, theme), false, None));

        let mut label = if lang.is_empty() { badge_tag.unwrap_or("code").to_string() } else { lang.to_string() };
        if let Some(t) = title {
            let cap = inner.saturating_sub(width(&label) + 10).max(6);
            label.push_str(" · ");
            label.push_str(&truncate(t, cap));
        } else if let Some(tag) = badge_tag.filter(|t| *t != label) {
            label.push_str(" · ");
            label.push_str(tag);
        }

        let src_line_count = if body.is_empty() { 0 } else { body.split('\n').count() };
        let count_tag = (src_line_count >= 6 && !shown).then(|| format!(" {src_line_count} lines "));
        // The tag leads in a muted language tint (never bold, never italic, never a status icon):
        // a tool card starts with a status icon and a bold name, so text a model wrote as a fence
        // (even a ```bash one) cannot pass for a call that ran. The rule stops one column short
        // of the scrollbar.
        let accent = visuals::lang_accent(if lang.is_empty() { badge_tag.unwrap_or("") } else { lang }, self.theme);
        let label_style = if self.theme.mono {
            self.theme.dim()
        } else {
            self.theme.style(self.theme.adapt(mix(self.theme.dim, accent, 0.55)))
        };
        let rule_len = (inner + 1).saturating_sub(width(&label) + 1);
        let mut head = rest.clone();
        head.push(Span::styled(label, label_style));
        if let Some(ct) = count_tag.filter(|ct| rule_len >= width(ct) + 6) {
            let lead = rule_len - width(&ct) - 2;
            head.push(Span::styled(format!(" {}", "─".repeat(lead)), self.theme.dim2()));
            head.push(Span::styled(ct, self.theme.dim2()));
            head.push(Span::styled("──", self.theme.dim2()));
        } else {
            let bar = "─".repeat(rule_len);
            head.push(Span::styled(format!(" {bar}"), self.theme.dim2()));
        }
        self.out.push(Line::from(head));

        let first_row = self.out.len();
        let bg = self.theme.code_block();
        let rail = if self.theme.mono {
            self.theme.dim()
        } else {
            self.theme.style(self.theme.adapt(mix(self.theme.border, accent, 0.45)))
        };
        for l in lines {
            let mut spans = rest.clone();
            spans.push(Span::styled("▎", rail));
            spans.push(Span::styled(" ", bg));
            let mut used = 0;
            for s in clip_spans(l.spans, inner) {
                used += width(&s.content);
                // Keep a span's own background (e.g. diff add/del tint) when present.
                let st = if s.style.bg.is_some() { s.style } else { s.style.patch(bg) };
                spans.push(Span::styled(s.content.to_string(), st));
            }
            if used < inner {
                spans.push(Span::styled(" ".repeat(inner - used), bg));
            }
            self.out.push(Line::from(spans));
        }
        if self.out.len() > first_row {
            let mut r = Region::new(Kind::Code, first_row, self.out.len() - 1, prefix_w + 2);
            let mut src: Vec<String> = body.split('\n').map(str::to_string).collect();
            if let Some((raw, at)) = &mut self.raw {
                // the same lines as written, tabs and all
                let n = src.len();
                let hit = (*at..(raw.len() + 1).saturating_sub(n))
                    .find(|&i| raw[i..i + n].iter().zip(&src).all(|(a, b)| a.replace('\t', "    ") == *b));
                if let Some(i) = hit {
                    src = raw[i..i + n].to_vec();
                    *at = i + n;
                }
            }
            if !shown && src.len() == self.out.len() - first_row {
                r.src = Some(std::sync::Arc::new(src));
            }
            self.meta.regions.push(r);
        }
    }
}
