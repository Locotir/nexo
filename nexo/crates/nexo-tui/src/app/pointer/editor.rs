//! Copying, and the pointer and pastes in the editor.

use super::super::*;

impl App {
    /// The plain text of absolute line `line` of the laid-out transcript.
    pub fn line_text(&mut self, line: usize) -> Option<String> {
        let i = self.block_at_line(line)?;
        let off = self.offsets[i];
        let width = self.last_width;
        self.lines(i, width).get(line - off).map(crate::render::markdown::text_of)
    }

    /// Starts the warm glow over a copied range (only with the motion on).
    pub fn glow_copy(&mut self, mut sel: crate::select::Selection) {
        if self.fx_on() {
            sel.dragging = false;
            self.copy_glow = Some((sel, self.now()));
        }
    }

    pub fn copy_selection(&mut self) {
        let Some(sel) = self.selection.clone() else { return };
        let text = self.selection_text().unwrap_or_default();
        let n = sel.lines();
        self.glow_copy(sel.clone());
        // a selection is also the PRIMARY one, which a middle click pastes
        crate::clipboard::copy_primary(&text);
        match crate::clipboard::copy(&text) {
            Ok(how) => self.flash_toast(&format!("copied {n} line{} ({how})", if n == 1 { "" } else { "s" })),
            Err(e) => self.notice(Level::Warn, format!("copy failed: {e}")),
        }
    }

    /// A press in the editor's text: the cursor goes there and a drag selects.
    pub fn editor_press(&mut self, x: u16, y: u16) {
        let a = self.editor_area;
        let pos = crate::input::cell_at(
            &self.input,
            a.width as usize,
            self.editor_top + (y - a.y) as usize,
            (x - a.x) as usize,
        );
        let now = self.now();
        let n = match self.editor_click {
            Some((t, p, n))
                if now.duration_since(t) < Duration::from_millis(400) && p.0 == pos.0 && p.1.abs_diff(pos.1) <= 1 =>
            {
                n % 3 + 1
            }
            _ => 1,
        };
        self.editor_click = Some((now, pos, n));
        match n {
            2 => self.input.select_word(pos),
            3 => self.input.select_line(pos.0),
            _ => self.input.press_at(pos),
        }
        self.editor_drag = true;
        self.dirty = true;
    }

    pub fn editor_drag_to(&mut self, x: u16, y: u16) {
        let a = self.editor_area;
        let (x, y) = (x.clamp(a.x, a.x + a.width.saturating_sub(1)), y.clamp(a.y, a.y + a.height.saturating_sub(1)));
        let pos = crate::input::cell_at(
            &self.input,
            a.width as usize,
            self.editor_top + (y - a.y) as usize,
            (x - a.x) as usize,
        );
        self.input.drag_to(pos);
        self.dirty = true;
    }

    /// The button comes up after a drag in the editor: what it selected is copied.
    pub fn editor_release(&mut self) {
        self.editor_drag = false;
        if let Some(text) = self.input.release_selection() {
            let n = text.lines().count().max(1);
            crate::clipboard::copy_primary(&text);
            match crate::clipboard::copy(&text) {
                Ok(how) => self.flash_toast(&format!("copied {n} line{} ({how})", if n == 1 { "" } else { "s" })),
                Err(e) => self.notice(Level::Warn, format!("copy failed: {e}")),
            }
        }
        self.dirty = true;
    }

    /// Text pasted into the draft: typed fast, `/help` arrives as a paste, so a command is still a command while
    /// the model setup is locked. Long text becomes a chip. Both a terminal paste and a middle click come here.
    pub fn paste_text(&mut self, s: &str) {
        let command = self.input.full_text().starts_with('/') || s.trim_start().starts_with('/');
        if self.locked && !command {
            self.open_setup();
            // a request waits in the draft for the model; anything else can be a key and is the setup's
            if s.trim().contains(char::is_whitespace) {
                self.input.clear();
                self.input.insert_paste(s);
            } else if let Some(crate::modal::Modal::Setup(st)) = &mut self.modal {
                let out = st.paste(s);
                self.modal_out(out.into());
            }
            return;
        }
        self.input.insert_paste(s);
        self.refresh_palette();
    }

    /// A middle click in the editor: the cursor goes to the cell, as a terminal does, and the PRIMARY selection is
    /// pasted there. An empty or unreachable selection leaves the draft as it was.
    pub fn paste_primary_at(&mut self, x: u16, y: u16) {
        let Ok(text) = crate::clipboard::paste_primary() else { return };
        let a = self.editor_area;
        if !self.input.is_empty() {
            let pos = crate::input::cell_at(
                &self.input,
                a.width as usize,
                self.editor_top + (y - a.y) as usize,
                (x - a.x) as usize,
            );
            // a press that selects nothing: only the cursor moves
            self.input.press_at(pos);
            let _ = self.input.release_selection();
        }
        self.paste_text(&text);
        self.dirty = true;
    }
}
