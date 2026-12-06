//! What lights up under the pointer, and status bar hits.

use super::super::*;

impl App {
    /// Transcript blocks highlight together, every row of them. The model's replies stay plain to read,
    /// and the welcome screen is not a message.
    pub(crate) fn block_hoverable(&self, i: usize) -> bool {
        self.blocks.get(i).is_some_and(|b| !matches!(b, Block::Welcome { .. } | Block::Assistant { .. }))
    }

    /// What is under `(x, y)`, topmost first.
    pub fn hover_at(&mut self, x: u16, y: u16) -> Hover {
        use crate::modal::contains;
        if self.modal.is_some() {
            if self.modal_bar.is_some_and(|b| b.scrollable() && b.contains(x, y)) {
                return Hover::Bar(scrollbar::Target::Modal);
            }
            if let Some((_, i)) = self.picker_rows.iter().find(|(r, _)| contains(*r, x, y)) {
                return Hover::Picker(*i);
            }
            return Hover::Nothing;
        }
        if self.palette.is_some() {
            if let Some((_, i)) = self.palette_rows.iter().find(|(r, _)| contains(*r, x, y)) {
                return Hover::Palette(*i);
            }
        }
        if self.transcript_bar.is_some_and(|b| b.scrollable() && b.contains(x, y)) {
            return Hover::Bar(scrollbar::Target::Transcript);
        }
        if self.unseen() > 0 && contains(self.pill, x, y) {
            return Hover::Pill;
        }
        if y == self.status_row {
            if let Some((_, h)) = self.status_hits.iter().find(|(r, _)| contains(*r, x, y)) {
                return Hover::Status(*h);
            }
        }
        if let Some((_, h)) = self.hint_hits.iter().find(|(r, _)| contains(*r, x, y)) {
            return Hover::Hint(*h);
        }
        let a = self.transcript_area;
        if contains(a, x, y) {
            if let Some(h) = self.link_hit(x, y) {
                return Hover::Link { y: h.y, from: h.from, to: h.to };
            }
            let line = self.view_top() + (y - a.y) as usize;
            if let Some(i) = self.block_at_line(line) {
                if self.block_hoverable(i) {
                    return Hover::Head(i);
                }
            }
        }
        Hover::Nothing
    }

    /// The pointer moved to `(x, y)` with no button down: what it is over lights up.
    pub fn pointer_moved(&mut self, x: u16, y: u16) {
        self.pointer_pos = Some((x, y));
        let h = self.hover_at(x, y);
        if h != self.hover {
            self.hover = h;
            self.dirty = true;
        }
    }

    /// The status bar's piece at column `x`, when it answers a click.
    pub fn status_hit(&self, x: u16) -> Option<StatusHit> {
        let y = self.status_row;
        self.status_hits.iter().find(|(r, _)| crate::modal::contains(*r, x, y)).map(|(_, h)| *h)
    }
}
