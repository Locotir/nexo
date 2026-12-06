//! The transcript scroll: the glide and the scrollbars.

use super::super::*;

impl App {
    /// The first transcript line in sight: where the glide is now, else `scroll`.
    pub fn view_top(&self) -> usize {
        let now = self.now();
        let v = if self.scroll_fx.is_moving(now) {
            self.scroll_fx.value_at(now).round().max(0.0) as usize
        } else {
            self.scroll
        };
        v.min(self.max_scroll(self.transcript_area.height as usize))
    }

    /// One frame of the glide towards `scroll` (the draw calls it once the scroll is
    /// settled): the first line to show. A jump while following the end that is
    /// longer than the view (a session loaded, a resize) lands at once, and so does
    /// everything with the animations off.
    pub fn glide(&mut self, height: usize) -> usize {
        let now = self.now();
        let target = self.scroll as f64;
        let far = (self.scroll_fx.value_at(now) - target).abs() > height as f64;
        let wished = std::mem::take(&mut self.wished);
        if !self.opts.animations || (far && !wished) {
            self.scroll_fx.snap(target);
        } else {
            self.scroll_fx.retarget(target, now);
        }
        let unseen = self.unseen();
        if unseen > self.unseen_before && self.opts.animations {
            self.unseen_at = Some(now);
        }
        if unseen == 0 {
            self.pill_in = None;
        } else if self.unseen_before == 0 && self.fx_on() {
            self.pill_in = Some(now);
        }
        self.unseen_before = unseen;
        (self.scroll_fx.value_at(now).round().max(0.0) as usize).min(self.max_scroll(height))
    }

    /// Puts transcript line `off` at the top: gliding there, or at once (a dragged thumb
    /// follows the pointer one to one).
    pub fn scroll_to_line(&mut self, off: usize, glide: bool) {
        let max = self.max_scroll(self.transcript_area.height as usize);
        let off = off.min(max);
        self.scroll = off;
        self.follow = off >= max;
        if self.follow {
            self.mark_seen();
        }
        if glide {
            self.wished = true;
        } else {
            self.scroll_fx.snap(off as f64);
        }
        self.dirty = true;
    }

    /// The bar a press or a drag goes to: the dialog's while one is open.
    pub(in crate::app) fn live_bar(&self, target: Option<scrollbar::Target>) -> Option<Bar> {
        let bar = match target {
            Some(scrollbar::Target::Modal) => self.modal_bar,
            Some(scrollbar::Target::Transcript) => self.transcript_bar,
            None if self.modal.is_some() => self.modal_bar,
            None => self.transcript_bar,
        };
        bar.filter(|b| b.scrollable())
    }

    /// The left button went down at `(x, y)`: on a scrollbar, its thumb is held (a
    /// press on the track jumps there first). True when a bar took the press.
    pub fn bar_press(&mut self, x: u16, y: u16) -> bool {
        let Some(bar) = self.live_bar(None) else { return false };
        let Some((off, grab)) = bar.press(x, y) else { return false };
        let on_thumb = matches!(bar.hit(x, y), Some(Hit::Thumb { .. }));
        self.bar_drag = Some(scrollbar::Drag { target: bar.target, grab });
        self.press = None;
        if bar.target == scrollbar::Target::Transcript {
            self.selection = None;
        }
        self.set_bar_offset(bar, off, !on_thumb);
        self.dirty = true;
        true
    }

    /// The pointer moved with a thumb held: the scroll follows it. True when a thumb is held.
    pub fn bar_drag_to(&mut self, y: u16) -> bool {
        let Some(d) = self.bar_drag else { return false };
        if let Some(bar) = self.live_bar(Some(d.target)) {
            let off = bar.drag(y, d.grab);
            self.set_bar_offset(bar, off, false);
        }
        true
    }

    /// The button came up: a held thumb is let go. True when one was held.
    pub fn bar_release(&mut self) -> bool {
        if self.bar_drag.take().is_some() {
            self.dirty = true;
            return true;
        }
        false
    }

    pub(in crate::app) fn set_bar_offset(&mut self, bar: Bar, off: usize, glide: bool) {
        match bar.target {
            scrollbar::Target::Transcript => self.scroll_to_line(off, glide),
            scrollbar::Target::Modal => {
                let first = self.modal_list_first;
                if let Some(m) = &mut self.modal {
                    m.set_scroll(off, bar.viewport, first);
                }
                self.sync_theme_preview();
                self.dirty = true;
            }
        }
    }

    /// Whether the scrollbar of `target` is lit: under the pointer or held.
    pub fn bar_hot(&self, target: scrollbar::Target) -> bool {
        self.hover == Hover::Bar(target) || self.bar_drag.is_some_and(|d| d.target == target)
    }
}
