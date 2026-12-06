//! Clicks outside an open window and how far popups have opened.

use super::super::*;

impl App {
    /// Notes a palette or a dialog that came up since the last frame: it pops in.
    /// A left click outside the open window closes it as Esc would (nothing picked or saved).
    /// A dialog whose closing is a decision stays. True when the click was used up.
    pub fn modal_outside_click(&mut self, x: u16, y: u16) -> bool {
        use crate::modal::Modal;
        // the diff view fills the screen: outside it means off both of its panes (header, footer, empty ground)
        if self.modal.is_none() {
            let Some(v) = &self.diffview else { return false };
            if crate::modal::contains(v.list_area, x, y) || crate::modal::contains(v.body_area, x, y) {
                return false;
            }
            self.diffview = None;
            self.force_clear = true;
            return true;
        }
        let drawn = self.dialog_size.modal.drawn;
        let Some(md) = &mut self.modal else { return false };
        if matches!(md, Modal::Permission(_) | Modal::Question(_) | Modal::Trust(_)) {
            return false;
        }
        if drawn.width == 0 || drawn.height == 0 || crate::modal::contains(drawn, x, y) {
            return false;
        }
        let out = md
            .key(crossterm::event::KeyEvent::new(crossterm::event::KeyCode::Esc, crossterm::event::KeyModifiers::NONE));
        self.modal_out(out);
        true
    }

    pub fn note_popups(&mut self) {
        let now = self.now();
        let (p, m) = (self.palette.is_some(), self.modal.is_some());
        // a dialog that just came up starts from its own size, not the last one's
        if p && !self.palette_was {
            self.dialog_size.palette.forget();
        }
        if m && !self.modal_was {
            // "Esc again to ..." was about the draft and the transcript: in a window Esc only closes it
            if self.status.as_ref().is_some_and(|(t, _)| t.starts_with("Esc again")) {
                self.status = None;
            }
            self.dialog_size.modal.forget();
        }
        if self.opts.animations {
            if p && !self.palette_was {
                self.palette_at = Some(now);
            }
            if m && !self.modal_was {
                self.modal_at = Some(now);
            }
            if (p && !self.palette_was) || (m && !self.modal_was) {
                self.moving = true;
            }
        }
        if self.opts.animations && self.fx.ghost.is_some() {
            if (self.palette_was && !p) || (self.modal_was && !m) {
                self.fx.ghost_at = Some(now);
                // the leaving is drawn frame by frame: the loop must not rest on its first frame
                self.moving = true;
            } else if p || m {
                self.fx.ghost_at = None;
            }
        }
        if !p {
            self.fx.pal_sel.clear();
            self.dialog_size.palette.forget();
        }
        if !m {
            self.dialog_size.modal.forget();
        }
        if !m {
            self.fx.pick_sel.clear();
        }
        if !m {
            self.modal_bar = None;
            if self.bar_drag.is_some_and(|d| d.target == scrollbar::Target::Modal) {
                self.bar_drag = None;
            }
        }
        (self.palette_was, self.modal_was) = (p, m);
    }

    /// 0..1: how far the dialog on top has popped open.
    pub fn modal_pop(&self) -> f64 {
        anim::ease_out(anim::progress(self.modal_at, self.now(), anim::POP_MS))
    }

    /// 0..1: how far the palette has risen.
    pub fn palette_pop(&self) -> f64 {
        anim::ease_out(anim::progress(self.palette_at, self.now(), anim::POP_MS))
    }
}
