//! Glyphs whose width moved in newer Unicode tables (the trigram U+2630 became wide in Unicode 16),
//! drawn on a terminal that uses those tables: what the screen shows is what the frame holds, the
//! right-aligned time stays in place and the scrollbar column keeps only its track and its thumb,
//! frame after frame while the view scrolls.

use std::io;
use std::path::PathBuf;
use std::time::{Duration, Instant};

use nexo_core::agent::{AgentCommand, AgentEvent, CommandRx, TurnEnd};
use nexo_core::message::Message;
use nexo_core::tool::{TodoItem, TodoStatus, ToolDisplay, ToolOutput};
use nexo_tui::select::{Pos, Selection};
use nexo_tui::{draw_frame, App, TuiOptions};
use ratatui::backend::{Backend, WindowSize};
use ratatui::buffer::{Buffer, Cell};
use ratatui::layout::{Position, Rect, Size};
use ratatui::Terminal;
use tokio::sync::mpsc;
use unicode_width::{UnicodeWidthChar, UnicodeWidthStr};

/// A terminal on Unicode 16 tables, as alacritty 0.17 is: it writes each cell the frame diff sends
/// where its own cursor is (the backend moves the cursor only when the next cell is not the one
/// after the last), wraps at the right edge and scrolls at the bottom. `frame` keeps what the
/// layout believes is on screen.
struct Screen {
    w: u16,
    h: u16,
    /// One symbol per cell; "" is the second cell of a wide glyph.
    grid: Vec<Vec<String>>,
    frame: Buffer,
    cursor: (u16, u16),
}

/// The width a Unicode 16 terminal draws: the trigrams, the digram marks and the hexagrams are wide.
fn term_width(s: &str) -> usize {
    s.chars()
        .map(|c| match c {
            '\u{2630}'..='\u{2637}' | '\u{268A}'..='\u{268F}' | '\u{4DC0}'..='\u{4DFF}' => 2,
            c => c.width().unwrap_or(0),
        })
        .sum()
}

impl Screen {
    fn new(w: u16, h: u16) -> Self {
        let grid = vec![vec![" ".to_string(); w as usize]; h as usize];
        Screen { w, h, grid, frame: Buffer::empty(Rect::new(0, 0, w, h)), cursor: (0, 0) }
    }

    fn line_feed(&mut self, y: usize) -> usize {
        if y + 1 < self.h as usize {
            return y + 1;
        }
        self.grid.remove(0);
        self.grid.push(vec![" ".to_string(); self.w as usize]);
        y
    }

    fn put(&mut self, x: &mut usize, y: &mut usize, pending: &mut bool, sym: &str) {
        let w = term_width(sym).max(1);
        if *pending {
            *pending = false;
            *x = 0;
            *y = self.line_feed(*y);
        }
        if *x + w > self.w as usize {
            self.grid[*y][*x] = " ".into();
            *x = 0;
            *y = self.line_feed(*y);
        }
        let row = &mut self.grid[*y];
        // writing over half of a wide glyph blanks the other half
        if row[*x].is_empty() && *x > 0 {
            row[*x - 1] = " ".into();
        }
        if *x + w < row.len() && row[*x + w].is_empty() {
            row[*x + w] = " ".into();
        }
        row[*x] = sym.to_string();
        if w == 2 {
            row[*x + 1] = String::new();
        }
        *x += w;
        if *x >= self.w as usize {
            *x = self.w as usize - 1;
            *pending = true;
        }
    }

    /// Each column of row `y` as the layout believes it is and as the terminal shows it.
    fn row(&self, y: u16) -> (Vec<String>, Vec<String>) {
        let mut believed = Vec::new();
        let mut hidden = 0;
        for x in 0..self.w {
            let s = self.frame[(x, y)].symbol();
            believed.push(if hidden > 0 { String::new() } else { s.to_string() });
            hidden = if hidden > 0 { hidden - 1 } else { s.width().saturating_sub(1) };
        }
        (believed, self.grid[y as usize].clone())
    }
}

impl Backend for Screen {
    fn draw<'a, I>(&mut self, content: I) -> io::Result<()>
    where
        I: Iterator<Item = (u16, u16, &'a Cell)>,
    {
        let (mut x, mut y) = (self.cursor.0 as usize, self.cursor.1 as usize);
        let mut pending = false;
        let mut last: Option<(u16, u16)> = None;
        for (cx, cy, cell) in content {
            if !matches!(last, Some((lx, ly)) if cx == lx + 1 && cy == ly) {
                (x, y, pending) = (cx as usize, cy as usize, false);
            }
            last = Some((cx, cy));
            self.frame[(cx, cy)] = cell.clone();
            self.put(&mut x, &mut y, &mut pending, cell.symbol());
        }
        self.cursor = (x as u16, y as u16);
        Ok(())
    }
    fn hide_cursor(&mut self) -> io::Result<()> {
        Ok(())
    }
    fn show_cursor(&mut self) -> io::Result<()> {
        Ok(())
    }
    fn get_cursor_position(&mut self) -> io::Result<Position> {
        Ok(Position::new(self.cursor.0, self.cursor.1))
    }
    fn set_cursor_position<P: Into<Position>>(&mut self, position: P) -> io::Result<()> {
        let p = position.into();
        self.cursor = (p.x, p.y);
        Ok(())
    }
    fn clear(&mut self) -> io::Result<()> {
        *self = Screen::new(self.w, self.h);
        Ok(())
    }
    fn size(&self) -> io::Result<Size> {
        Ok(Size::new(self.w, self.h))
    }
    fn window_size(&mut self) -> io::Result<WindowSize> {
        Ok(WindowSize { columns_rows: Size::new(self.w, self.h), pixels: Size::new(0, 0) })
    }
    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

fn app() -> (App, CommandRx) {
    let (tx, rx) = mpsc::unbounded_channel();
    let opts = TuiOptions {
        cwd: PathBuf::from("/tmp/project"),
        provider: "deepseek".into(),
        model: "deepseek-chat".into(),
        timestamps: true,
        animations: false,
        ..Default::default()
    };
    let mut a = App::new(opts, tx);
    a.root = false;
    a.handle_agent(AgentEvent::Ready {
        session_id: "20261214-084200-ab12".into(),
        provider: "deepseek".into(),
        model: "deepseek-chat".into(),
        cwd: PathBuf::from("/tmp/project"),
        permission_mode: nexo_core::permission::PermissionMode::Ask,
    });
    a.fx.wall = Some("08:42".into());
    a.drop_banner();
    (a, rx)
}

/// What the screen shows matches the frame, cell by cell, and the scrollbar column holds only the
/// track and the thumb.
fn check(t: &Terminal<Screen>, a: &App, when: &str) {
    let s = t.backend();
    for y in 0..s.h {
        let (believed, shown) = s.row(y);
        assert_eq!(shown, believed, "{when}: row {y} on screen differs from the frame");
    }
    let bar = a.transcript_bar.expect("the transcript scrolls");
    for y in bar.y..bar.y + bar.len {
        let cell = &s.grid[y as usize][bar.x as usize];
        assert!(matches!(cell.as_str(), "│" | "┃" | "█"), "{when}: row {y} of the scrollbar holds {cell:?}");
    }
}

#[test]
fn a_trigram_in_a_message_or_the_plan_shifts_nothing_and_leaves_the_scrollbar_clean() {
    let (mut a, mut rx) = app();
    for i in 0..30 {
        a.handle_agent(AgentEvent::History { index: i, message: Message::user(format!("line {i}")) });
    }
    let t0 = Instant::now();
    a.fx.clock = Some(t0);
    let pasted = "\u{2630} Plan 8/13 · ≈$0.1158 API ▸ what is left?";
    a.input.set_text(pasted);
    let mut t = Terminal::new(Screen::new(80, 20)).unwrap();
    draw_frame(&mut t, &mut a).unwrap();
    assert_eq!(a.input.text(), pasted);
    a.submit();
    assert!(std::iter::from_fn(|| rx.try_recv().ok())
        .any(|cmd| matches!(cmd, AgentCommand::Submit { text, .. } if text == pasted)));
    a.handle_agent(AgentEvent::History { index: 30, message: Message::user(pasted) });
    a.handle_agent(AgentEvent::TurnStart { turn: 1 });
    a.handle_agent(AgentEvent::ToolCall {
        id: "t1".into(),
        name: "todo".into(),
        args: serde_json::json!({}),
        summary: "2 tasks".into(),
    });
    a.handle_agent(AgentEvent::ToolDone {
        id: "t1".into(),
        output: ToolOutput::ok("2 tasks").with_display(ToolDisplay::Todo {
            items: vec![
                TodoItem { text: "read the test \u{268A}".into(), status: TodoStatus::Done },
                TodoItem { text: "fix it".into(), status: TodoStatus::Pending },
            ],
        }),
        elapsed_ms: 1,
    });
    a.handle_agent(AgentEvent::TextDelta { text: "Two left. \u{4DC0}".into() });
    a.fx.clock = Some(t0 + Duration::from_secs(4));
    a.handle_agent(AgentEvent::AssistantDone { message: Message::assistant("Two left. \u{4DC0}") });
    a.handle_agent(AgentEvent::TurnEnd { reason: TurnEnd::Done });

    draw_frame(&mut t, &mut a).unwrap();
    check(&t, &a, "at the end");
    let bar_x = a.transcript_bar.expect("the transcript scrolls").x as usize;
    let row = (0..20u16)
        // the text left of the scrollbar's column
        .map(|y| t.backend().grid[y as usize][..bar_x].concat())
        .find(|r| r.contains("Plan 8/13"))
        .expect("the message is on screen");
    assert!(row.trim_end().ends_with("08:42"), "the time keeps its place: {row:?}");
    assert!(!row.contains("Plann"), "{row:?}");
    let line = (0..a.total_lines).find(|&i| a.line_text(i).is_some_and(|s| s.contains("Plan 8/13"))).unwrap();
    let mut selection = Selection::new(Pos { line, col: 0 });
    selection.head.col = 79;
    a.selection = Some(selection);
    assert!(a.selection_text().unwrap().contains(pasted), "copy uses the original transcript");
    a.selection = None;
    for (step, delta) in [-3, -5, -8, 4, 6, 20].into_iter().enumerate() {
        a.scroll_by(delta);
        draw_frame(&mut t, &mut a).unwrap();
        check(&t, &a, &format!("after scroll {step} by {delta}"));
    }
}
