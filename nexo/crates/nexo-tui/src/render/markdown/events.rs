//! The pulldown-cmark event loop: each start, end and text event as renderer state and lines.

use pulldown_cmark::{CodeBlockKind, Event, Tag, TagEnd};
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};

use super::super::wrap::width;
use super::{callout_look, inline_code_style, math, Cell, ListCtx, Renderer, TableCtx};

impl<'t> Renderer<'t> {
    pub(super) fn event(&mut self, ev: Event<'_>) {
        match ev {
            Event::Start(tag) => match tag {
                Tag::Paragraph => {
                    self.block_start();
                    self.in_paragraph = true;
                }
                Tag::Heading { level, .. } => {
                    self.block_start();
                    // a heading reads by its weight and colour; the # marks are never shown
                    self.heading = Some(level);
                }
                Tag::BlockQuote(kind) => {
                    self.block_start();
                    self.quotes.push(kind);
                    if let Some(k) = kind {
                        let (_, rest) = self.prefixes();
                        let (icon, label, color) = callout_look(k, self.theme);
                        let mut spans = rest;
                        let title_st = if self.theme.mono {
                            Style::default().add_modifier(Modifier::BOLD)
                        } else {
                            self.theme.bold(color)
                        };
                        spans.push(Span::styled(format!("{icon} {label}"), title_st));
                        let line = match self.theme.surface_tint(color, 0.14) {
                            Some(bg) => self.paint_callout_line(Line::from(spans), bg),
                            None => Line::from(spans),
                        };
                        self.out.push(line);
                        self.callout_just_opened = true;
                    }
                }
                Tag::FootnoteDefinition(label) => {
                    self.flush();
                    self.block_start();
                    self.footnote = Some((label.to_string(), true));
                }
                Tag::CodeBlock(kind) => {
                    let lang = match kind {
                        CodeBlockKind::Fenced(l) => l.to_string(),
                        CodeBlockKind::Indented => String::new(),
                    };
                    self.flush();
                    self.code = Some((lang, String::new()));
                }
                Tag::List(start) => {
                    self.flush();
                    if self.lists.is_empty() {
                        self.block_start();
                    }
                    let count = self.list_sizes.pop_front().unwrap_or(1).max(1);
                    let digits = start.map(|s| (s + count as u64 - 1).to_string().len()).unwrap_or(1);
                    self.lists.push(ListCtx { next: start, marker_pending: false, digits, task: None });
                }
                Tag::Item => {
                    self.flush();
                    if let Some(l) = self.lists.last_mut() {
                        l.marker_pending = true;
                        l.task = None;
                    }
                }
                Tag::Emphasis => self.italic += 1,
                Tag::Strong => self.bold += 1,
                Tag::Strikethrough => self.strike += 1,
                Tag::Link { dest_url, .. } => self.link = Some(dest_url.to_string()),
                Tag::Image { dest_url, .. } => {
                    if let Some(c) = &mut self.cell {
                        c.push("[image: ", self.theme.dim());
                    } else {
                        self.runs.push(("[image: ".to_string(), self.theme.dim()));
                    }
                    self.link = Some(dest_url.to_string());
                }
                Tag::Table(aligns) => {
                    self.flush();
                    self.table = Some(TableCtx {
                        rows: Vec::new(),
                        head: Vec::new(),
                        in_head: false,
                        current: Vec::new(),
                        aligns: aligns.to_vec(),
                    });
                }
                Tag::TableHead => {
                    if let Some(t) = &mut self.table {
                        t.in_head = true;
                        t.current.clear();
                    }
                }
                Tag::TableRow => {
                    if let Some(t) = &mut self.table {
                        t.current.clear();
                    }
                }
                Tag::TableCell => self.cell = Some(Cell::default()),
                _ => {}
            },
            Event::End(tag) => match tag {
                TagEnd::Paragraph => {
                    self.flush();
                    self.in_paragraph = false;
                }
                TagEnd::Heading(_) => {
                    self.flush();
                    self.heading = None;
                }
                TagEnd::BlockQuote(_) => {
                    self.flush();
                    self.quotes.pop();
                    self.callout_just_opened = false;
                }
                TagEnd::FootnoteDefinition => {
                    self.flush();
                    self.footnote = None;
                }
                TagEnd::CodeBlock => {
                    if let Some((lang, text)) = self.code.take() {
                        self.code_block(&lang, &text);
                    }
                }
                TagEnd::List(_) => {
                    self.flush();
                    self.lists.pop();
                }
                TagEnd::Item => {
                    self.flush();
                    if let Some(l) = self.lists.last_mut() {
                        if l.marker_pending {
                            // an empty item still shows its marker
                            l.marker_pending = true;
                            self.runs.push((String::new(), Style::default()));
                            self.flush();
                        }
                    }
                }
                TagEnd::Emphasis => self.italic = self.italic.saturating_sub(1),
                TagEnd::Strong => self.bold = self.bold.saturating_sub(1),
                TagEnd::Strikethrough => self.strike = self.strike.saturating_sub(1),
                TagEnd::Link => {
                    if let Some(url) = self.link.take() {
                        if let Some(c) = &mut self.cell {
                            // a cell's text is not in the runs: the address goes after it, inside the cell
                            if !c.plain.contains(&url) {
                                c.push(&format!(" ({url})"), self.theme.dim());
                            }
                            return;
                        }
                        let label: Vec<_> = self
                            .runs
                            .iter()
                            .rev()
                            .take_while(|(_, s)| s.add_modifier.contains(Modifier::UNDERLINED))
                            .map(|(t, _)| t.as_str())
                            .collect();
                        let shown: String = label.into_iter().rev().collect();
                        // Only an exact address is interactive without the suffix. A label
                        // containing its address still needs it for the other label cells,
                        // and the plain suffix separates it from an adjacent link's underline.
                        if shown != url {
                            self.runs.push((format!(" ({url})"), self.theme.dim()));
                        }
                    }
                }
                TagEnd::Image => {
                    self.link = None;
                    if let Some(c) = &mut self.cell {
                        c.push("]", self.theme.dim());
                    } else {
                        self.runs.push(("]".to_string(), self.theme.dim()));
                    }
                }
                TagEnd::Table => {
                    if let Some(t) = self.table.take() {
                        self.table(t);
                    }
                }
                TagEnd::TableHead => {
                    if let Some(t) = &mut self.table {
                        t.head = std::mem::take(&mut t.current);
                        t.in_head = false;
                    }
                }
                TagEnd::TableRow => {
                    if let Some(t) = &mut self.table {
                        let row = std::mem::take(&mut t.current);
                        t.rows.push(row);
                    }
                }
                TagEnd::TableCell => {
                    let c = self.cell.take().unwrap_or_default();
                    if let Some(t) = &mut self.table {
                        t.current.push(c);
                    }
                }
                _ => {}
            },
            Event::Text(t) => self.push_text(&t),
            Event::Code(c) => {
                if self.code.is_some() {
                    self.push_text(&c);
                } else if self.cell.is_some() {
                    let s = inline_code_style(&c, self.cell_inline_style(), self.theme);
                    if let Some(cell) = &mut self.cell {
                        cell.push(&c, s);
                    }
                } else {
                    let s = inline_code_style(&c, self.base_style(), self.theme);
                    self.runs.push((c.to_string(), s));
                }
            }
            Event::Html(h) | Event::InlineHtml(h) => self.push_text(&h),
            Event::InlineMath(m) => {
                if math::looks_like_math(&m) {
                    let rendered = math::inline_tex(&m);
                    let st = if self.theme.mono {
                        Style::default().add_modifier(Modifier::BOLD)
                    } else {
                        self.base_style().fg(self.theme.accent2)
                    };
                    if let Some(c) = &mut self.cell {
                        c.push(&rendered, st);
                    } else {
                        self.runs.push((rendered, st));
                    }
                } else {
                    // Reconstruct literal `$...$` when pulldown-cmark caught prose between prices.
                    self.push_text(&format!("${m}$"));
                }
            }
            Event::DisplayMath(m) => {
                if self.cell.is_some() {
                    let rendered = math::inline_tex(&m);
                    let st = if self.theme.mono {
                        Style::default().add_modifier(Modifier::BOLD)
                    } else {
                        self.theme.style(self.theme.accent2)
                    };
                    if let Some(c) = &mut self.cell {
                        c.push(&rendered, st);
                    }
                } else {
                    self.flush();
                    self.block_start();
                    let (_, rest) = self.prefixes();
                    let pw: usize = rest.iter().map(|s| width(&s.content)).sum();
                    let room = self.width.saturating_sub(pw + 2).max(8);
                    let rail = if self.theme.mono { self.theme.dim() } else { self.theme.style(self.theme.accent2) };
                    let bg = self.theme.surface_tint(self.theme.accent2, 0.07);
                    for ml in math::render_display(&m, room, self.theme) {
                        let mut spans = rest.clone();
                        spans.push(Span::styled("▎ ", rail));
                        spans.extend(ml.spans);
                        let line = match bg {
                            Some(b) => self.paint_callout_line(Line::from(spans), b),
                            None => Line::from(spans),
                        };
                        self.out.push(line);
                    }
                }
            }
            Event::FootnoteReference(r) => {
                let tag = format!("[^{r}]");
                let st = if self.theme.mono {
                    Style::default().add_modifier(Modifier::BOLD)
                } else {
                    self.theme.style(self.theme.accent2)
                };
                if let Some(c) = &mut self.cell {
                    c.push(&tag, st);
                } else {
                    self.runs.push((tag, st));
                }
            }
            Event::SoftBreak => self.push_text(" "),
            Event::HardBreak => self.push_text("\n"),
            Event::Rule => {
                self.flush();
                self.block_start();
                let (_, rest) = self.prefixes();
                let pw: usize = rest.iter().map(|s| width(&s.content)).sum();
                let mut spans = rest;
                let rule_st = if self.theme.mono { self.theme.dim() } else { self.theme.style(self.theme.border) };
                spans.push(Span::styled("─".repeat(self.width.saturating_sub(pw).max(3)), rule_st));
                self.out.push(Line::from(spans));
            }
            Event::TaskListMarker(done) => {
                if let Some(l) = self.lists.last_mut() {
                    l.task = Some(done);
                }
            }
        }
    }
}
