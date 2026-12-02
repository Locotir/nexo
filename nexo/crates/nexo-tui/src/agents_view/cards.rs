//! The card page of `/panel`: one card per filtered row, newest step bright, earlier steps dim. `c` opens it.

use std::collections::VecDeque;

use nexo_core::mail::Stage;
use nexo_supervise::{AgentRow, EvDetail, State};
use ratatui::layout::Rect;
use ratatui::style::Modifier;
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, Borders, Paragraph, Wrap};
use ratatui::Frame;

use super::chips::age;
use super::view::{Group, Kind};
use super::AgentsView;
use crate::render::markdown::inline_md;
use crate::render::wrap::{one_line, truncate, width};
use crate::theme::Theme;

const STEP_KEEP: usize = 4;
const STEP_SHOWN: usize = 3;

impl AgentsView {
    /// Remember a new latest step, and seed a row from its ribbon the first time it is seen.
    pub(super) fn note_steps(&mut self) {
        self.steps.retain(|k, _| self.rows.iter().any(|r| r.key == *k));
        for r in &self.rows {
            let q = self.steps.entry(r.key.clone()).or_insert_with(|| {
                let mut q = VecDeque::new();
                for ev in r.ribbon.iter().rev().take(STEP_SHOWN) {
                    if let EvDetail::Text(t) = &ev.detail {
                        let t = one_line(t);
                        if !t.is_empty() {
                            q.push_front(t);
                        }
                    }
                }
                q
            });
            if let Some(step) = r.last_step.as_deref().map(one_line).filter(|s| !s.is_empty()) {
                if q.back().is_none_or(|last| last != &step) {
                    q.push_back(step);
                    while q.len() > STEP_KEEP {
                        q.pop_front();
                    }
                }
            }
        }
    }

    /// `c` opens the cards and closes them. A page that already covers the body stays as it is.
    pub(super) fn cards_toggle(&mut self) {
        if self.policy_page || self.observing.is_some() {
            return;
        }
        self.cards_auto = true;
        self.cards_page = !self.cards_page;
        self.cards_scroll = 0;
    }

    /// The first view: once, on the first non-empty list, the cards open when two or more sessions, lanes or
    /// other programs' sessions are listed. After this (or after `c`) the person's choice stands.
    pub(super) fn show_first_view(&mut self) {
        if self.cards_auto || self.rows.is_empty() {
            return;
        }
        self.cards_auto = true;
        let many = self
            .rows
            .iter()
            .filter(|r| matches!(Kind::of(r), Kind::Lane | Kind::This | Kind::Peer | Kind::Other))
            .count()
            >= 2;
        if many && !self.policy_page && self.observing.is_none() {
            self.cards_page = true;
            self.cards_scroll = 0;
        }
    }

    /// The words of the first request waiting on a session: a held mail first, else the oldest open one.
    fn first_request(&self, row: &AgentRow) -> Option<String> {
        let to_row =
            |to: &str| to == row.key || row.key.strip_prefix("nexo:") == Some(to) || to.eq_ignore_ascii_case(&row.name);
        self.live
            .mails
            .values()
            .filter(|i| matches!(i.row.stage, Stage::Held | Stage::Sent) && to_row(&i.row.to))
            .min_by_key(|i| (i.row.stage != Stage::Held, i.row.at))
            .map(|i| one_line(&i.row.summary))
            .filter(|s| !s.is_empty())
    }

    /// Makes the row of `key` visible in the tree: its group unfolds and its ancestors leave `collapsed`.
    fn reveal(&mut self, key: &str) {
        let listed = self.ensure_tree().listed.clone();
        let mut at = listed.iter().find(|r| r.key == key);
        let mut hops = 0;
        while let Some(r) = at {
            let g: Group = Group::of(Kind::of(r), r);
            if self.group_folded(&g) {
                let id = g.id();
                if !self.flipped.remove(&id) {
                    self.flipped.insert(id);
                }
            }
            hops += 1;
            at = r.parent.as_deref().filter(|_| hops <= listed.len()).and_then(|p| listed.iter().find(|x| x.key == p));
            if let Some(parent) = at {
                self.collapsed.remove(&parent.key);
            }
        }
    }

    /// The keys of the card page. Esc and `c` return to the tree; the wheel and arrows move the list.
    pub(super) fn cards_key(&mut self, key: crossterm::event::KeyEvent) -> crate::modal::ModalOut {
        use crossterm::event::KeyCode;
        match key.code {
            KeyCode::Esc | KeyCode::Char('c') | KeyCode::Char('q') => {
                self.cards_auto = true;
                self.cards_page = false;
                self.cards_scroll = 0;
            }
            KeyCode::Up | KeyCode::Char('k') => self.cards_scroll = self.cards_scroll.saturating_sub(1),
            KeyCode::Down | KeyCode::Char('j') => self.cards_scroll = self.cards_scroll.saturating_add(1),
            KeyCode::PageUp => self.cards_scroll = self.cards_scroll.saturating_sub(4),
            KeyCode::PageDown => self.cards_scroll = self.cards_scroll.saturating_add(4),
            KeyCode::Enter | KeyCode::Char('n') | KeyCode::Char('z') | KeyCode::Char('Z') => {
                let cache = self.ensure_tree();
                if let Some(row) = cache.listed.get(self.cards_scroll) {
                    let find = |c: &super::tree::TreeCache| {
                        c.items.iter().position(|item| item.row().is_some_and(|r| r.key == row.key))
                    };
                    let mut index = find(&cache);
                    if index.is_none() {
                        // a folded row: unfold what hides it, then look again
                        self.reveal(&row.key);
                        index = find(&self.ensure_tree());
                    }
                    if let Some(index) = index {
                        self.move_to(index as i64);
                        self.cards_page = false;
                        if key.code == KeyCode::Enter {
                            self.open = true;
                            self.focus = true;
                        } else {
                            return self.key(key);
                        }
                    } else {
                        self.note = Some("Open this row in the tree first".into());
                    }
                }
            }
            _ => {}
        }
        crate::modal::ModalOut::Nothing
    }

    pub(super) fn draw_cards(&mut self, f: &mut Frame, body: Rect, theme: &Theme) {
        let cols = if body.width >= 100 { 2 } else { 1 };
        let cache = self.ensure_tree();
        let rows = &cache.listed;
        let card_h = 7u16;
        let gap = 1u16;
        // the last row of the body is the hint, so a card never covers it
        let list_h = body.height.saturating_sub(1);
        let per_col = ((list_h.saturating_add(gap)) / card_h.saturating_add(gap)).max(1) as usize;
        let page = per_col.saturating_mul(cols);
        let max = rows.len().saturating_sub(1);
        self.cards_scroll = self.cards_scroll.min(max);
        // the list stops once the last card is on show; the selection goes on to the end
        let start = self.cards_scroll.min(rows.len().saturating_sub(page));
        let shown: Vec<&AgentRow> = rows.iter().skip(start).take(page).collect();
        let col_w = body.width.saturating_sub(gap.saturating_mul(cols as u16 - 1)) / cols as u16;
        for (i, row) in shown.iter().enumerate() {
            let col = (i % cols) as u16;
            let line = (i / cols) as u16;
            let x = body.x + col * col_w.saturating_add(gap);
            let y = body.y + line * card_h.saturating_add(gap);
            let height = card_h.min(list_h.saturating_sub(line * card_h.saturating_add(gap)));
            let area = Rect { x, y, width: col_w, height };
            if area.height < 3 || area.width < 12 {
                continue;
            }
            self.draw_card(f, area, row, theme, start + i == self.cards_scroll);
        }
        let hint =
            if rows.is_empty() { "no sessions" } else { "j/k select   Enter details   n message   z pause   c tree" };
        let foot = Rect { x: body.x, y: body.bottom().saturating_sub(1), width: body.width, height: 1 };
        f.render_widget(Paragraph::new(Line::from(Span::styled(hint, theme.dim()))), foot);
    }

    fn draw_card(&self, f: &mut Frame, area: Rect, row: &AgentRow, theme: &Theme, selected: bool) {
        let done = row.state == State::Done;
        let title = truncate(&format!(" {} ", row.name), area.width.saturating_sub(4) as usize);
        let border = if selected { theme.bold(theme.accent) } else { theme.dim() };
        let block = Block::default().borders(Borders::ALL).border_style(border).title(Span::styled(title, border));
        let inner = block.inner(area);
        f.render_widget(block, area);
        if inner.height == 0 || inner.width < 4 {
            return;
        }
        let dim = if done { theme.dim2() } else { theme.dim() };
        let bright = if done { theme.dim() } else { theme.style(theme.fg).add_modifier(Modifier::BOLD) };
        let mut lines = vec![Line::from(self.card_meta(row, inner.width as usize, theme, done))];
        let conclusion = row.last_conclusion.as_deref().map(one_line).filter(|s| !s.is_empty());
        if let Some(conclusion) = conclusion {
            let prefix = "Result: ";
            let mut spans = vec![Span::styled(truncate(prefix, inner.width as usize), bright)];
            spans.extend(inline_md(&conclusion, (inner.width as usize).saturating_sub(width(prefix)), theme, bright));
            lines.push(Line::from(spans));
        }
        if let Some((done, total)) = row.todo {
            lines.push(Line::from(Span::styled(format!("To-do: {done}/{total}"), dim)));
        }
        let request = self.first_request(row);
        if row.held > 0 || request.is_some() {
            let head = format!("Approval requests: {}", row.held);
            let prefix = if request.is_some() { format!("{head} · ") } else { head };
            let mut spans = vec![Span::styled(truncate(&prefix, inner.width as usize), dim)];
            if let Some(r) = &request {
                spans.extend(inline_md(r, (inner.width as usize).saturating_sub(width(&prefix)), theme, dim));
            }
            lines.push(Line::from(spans));
        }
        let steps = self.steps.get(&row.key);
        let latest = steps.and_then(|q| q.back().map(String::as_str)).or(row.last_step.as_deref());
        let older: Vec<&str> = steps
            .map(|q| {
                let n = q.len();
                q.iter()
                    .skip(n.saturating_sub(STEP_SHOWN + 1))
                    .take(n.saturating_sub(1).min(STEP_SHOWN))
                    .map(String::as_str)
                    .collect()
            })
            .unwrap_or_default();
        // the newest step always shows: earlier steps give way first, then the top lines
        let room = (inner.height as usize).saturating_sub(1);
        lines.truncate(room);
        let keep = room.saturating_sub(lines.len());
        for step in older.iter().skip(older.len().saturating_sub(keep)) {
            lines.push(Line::from(inline_md(step, inner.width as usize, theme, dim)));
        }
        lines.push(Line::from(inline_md(latest.unwrap_or("no step yet"), inner.width as usize, theme, bright)));
        f.render_widget(Paragraph::new(lines).wrap(Wrap { trim: false }), inner);
    }

    fn card_meta(&self, row: &AgentRow, w: usize, theme: &Theme, done: bool) -> Vec<Span<'static>> {
        let dim = if done { theme.dim2() } else { theme.dim() };
        let state = theme.style(super::chips::chip_color(theme, row.state));
        let model = row.model.as_deref().unwrap_or("-");
        let elapsed = age((self.clock - row.since).max(0) as u64);
        let mut parts = vec![
            Span::styled(format!("{} {}", super::chips::chip(row.state).0, row.state.label()), state),
            Span::styled(format!("  {model}"), dim),
            Span::styled(format!("  {elapsed}"), dim),
        ];
        let used: usize = parts.iter().map(|s| width(&s.content)).sum();
        if used > w {
            parts = vec![Span::styled(
                truncate(&format!("{}  {elapsed}", row.state.label()), w),
                if done { dim } else { state },
            )];
        }
        parts
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use nexo_supervise::{Ev, EvKind, SourceKind};

    const NOW: i64 = 1_800_000_000;

    fn row(key: &str, step: &str) -> AgentRow {
        AgentRow {
            key: key.into(),
            name: key.into(),
            source: SourceKind::Nexo,
            program: "nexo".into(),
            state: State::Working,
            since: NOW - 90,
            last_step: Some(step.into()),
            last_conclusion: None,
            idle_secs: Some(1),
            cost_usd: None,
            model: Some("grok".into()),
            cwd: None,
            permission_mode: None,
            parent: None,
            last_action: None,
            paused: false,
            ribbon: vec![Ev {
                at: NOW - 10,
                kind: EvKind::Tool,
                n: 1,
                detail: EvDetail::Text("seeded from the ribbon".into()),
            }],
            spark: vec![],
            todo: None,
            tests: None,
            subs: vec![],
            unread: 0,
            held: 0,
            retry_secs: None,
            ctx_pct: None,
            goal: None,
            lane: None,
        }
    }

    #[test]
    fn card_result_renders_markdown_within_width() {
        use ratatui::backend::TestBackend;
        use ratatui::Terminal;

        let mut r = row("session", "step");
        r.last_conclusion = Some("**Done**: fixed `a.rs`".into());
        let v = AgentsView::with_rows(vec![r.clone()], NOW, true);
        let mut terminal = Terminal::new(TestBackend::new(40, 8)).unwrap();
        terminal.draw(|f| v.draw_card(f, Rect::new(0, 0, 32, 7), &r, &Theme::dark(), true)).unwrap();
        let buffer = terminal.backend().buffer();
        let line: String = (1..31).map(|x| buffer[(x, 2)].symbol().to_string()).collect();
        assert_eq!(line.trim(), "Result: Done: fixed a.rs");
        assert!((32..40).all(|x| buffer[(x, 2)].symbol() == " "));

        let mut narrow = Terminal::new(TestBackend::new(24, 8)).unwrap();
        narrow.draw(|f| v.draw_card(f, Rect::new(0, 0, 20, 7), &r, &Theme::dark(), true)).unwrap();
        let buffer = narrow.backend().buffer();
        let result: String = (1..19).map(|x| buffer[(x, 2)].symbol().to_string()).collect();
        assert!(result.starts_with("Result: Done"), "{result}");
        assert!(!result.contains(['*', '`']), "{result}");
        assert!((20..24).all(|x| buffer[(x, 2)].symbol() == " "));
    }

    #[test]
    fn card_selection_opens_details() {
        use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
        let mut v = AgentsView::with_rows(vec![row("first", "step"), row("second", "step")], NOW, true);
        v.cards_toggle();
        let start = std::time::Instant::now();
        v.cards_key(KeyEvent::new(KeyCode::Down, KeyModifiers::NONE));
        v.cards_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
        eprintln!("card interaction: {:.3} ms", start.elapsed().as_secs_f64() * 1000.0);
        assert_eq!(v.selected_key().as_deref(), Some("second"));
        assert!(v.open && v.focus && !v.cards_page);
    }

    fn external(key: &str) -> AgentRow {
        let mut r = row(key, "step");
        r.source = SourceKind::External;
        r.program = "other".into();
        r
    }

    #[test]
    fn enter_on_a_card_of_a_folded_group_unfolds_and_opens_it() {
        use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
        let mut v = AgentsView::with_rows(vec![external("ext-a"), external("ext-b")], NOW, true);
        assert!(v.items_ref().iter().all(|i| i.row().is_none()), "other programs start folded");
        v.cards_toggle();
        v.cards_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
        assert!(v.selected_key().is_some(), "{:?}", v.said());
        assert!(v.open && v.focus && !v.cards_page);
    }

    #[test]
    fn enter_on_a_card_whose_parent_is_collapsed_selects_the_child() {
        use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
        let mut child = row("child", "step");
        child.parent = Some("parent".into());
        let mut v = AgentsView::with_rows(vec![row("parent", "step"), child], NOW, true);
        v.collapsed.insert("parent".into());
        v.cards_toggle();
        v.cards_key(KeyEvent::new(KeyCode::Down, KeyModifiers::NONE));
        v.cards_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
        assert_eq!(v.selected_key().as_deref(), Some("child"), "{:?}", v.said());
        assert!(v.collapsed.is_empty());
    }

    #[test]
    fn the_cards_open_once_by_themselves_when_two_sessions_are_listed() {
        let mut v = AgentsView::with_rows(vec![row("first", "step"), row("second", "step")], NOW, true);
        v.show_first_view();
        assert!(v.cards_page);
        v.cards_toggle();
        assert!(!v.cards_page);
        v.show_first_view();
        assert!(!v.cards_page, "the person's choice stands");
        let mut one = AgentsView::with_rows(vec![row("only", "step")], NOW, true);
        one.show_first_view();
        assert!(!one.cards_page, "one session opens on the tree");
    }

    #[test]
    fn the_first_open_request_is_found_for_a_session_by_its_key() {
        use nexo_supervise::MailRow;
        let mut r = row("nexo:abc", "step");
        r.held = 1;
        let mut v = AgentsView::with_rows(vec![r.clone()], NOW, true);
        let mail = |id: &str, stage: Stage, at: i64, text: &str| MailRow {
            id: id.into(),
            from: "other".into(),
            to: "abc".into(),
            summary: text.into(),
            stage,
            at,
            bytes: 1,
            n: 0,
        };
        v.fly_new_mail(
            vec![mail("m1", Stage::Sent, NOW - 50, "plain note"), mail("m2", Stage::Held, NOW - 5, "may I\ndeploy")],
            &[r.clone()],
        );
        assert_eq!(v.first_request(&r).as_deref(), Some("may I deploy"));
    }

    #[test]
    fn a_row_keeps_four_steps_and_drops_the_oldest() {
        let mut rows = vec![row("k", "step 0")];
        let mut v = AgentsView::with_rows(rows.clone(), NOW, true);
        let seeded = v.steps.get("k").unwrap();
        assert_eq!(seeded.front().map(String::as_str), Some("seeded from the ribbon"));
        assert_eq!(seeded.back().map(String::as_str), Some("step 0"));
        for i in 1..8 {
            rows[0].last_step = Some(format!("step {i}"));
            v.set_rows(rows.clone());
        }
        let q = v.steps.get("k").unwrap();
        assert_eq!(q.len(), 4, "{q:?}");
        assert_eq!(q.iter().map(String::as_str).collect::<Vec<_>>(), ["step 4", "step 5", "step 6", "step 7"]);
        rows[0].last_step = Some("step 7".into());
        v.set_rows(rows);
        assert_eq!(v.steps.get("k").unwrap().len(), 4, "the same step is not stored twice");
    }
}
