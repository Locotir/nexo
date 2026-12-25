//! Acting on the page: clicks, typing, forms, keys, scrolling, waiting, uploads and raw pointer input.

use chromiumoxide::cdp::browser_protocol::dom::SetFileInputFilesParams;
use chromiumoxide::cdp::browser_protocol::emulation::SetDeviceMetricsOverrideParams;
use chromiumoxide::cdp::browser_protocol::input::InsertTextParams;
use std::path::PathBuf;
use std::time::{Duration, Instant};

use crate::*;

impl Browser {
    /// Clicks the element with this ref (`e3`), or else the first visible element whose text equals the
    /// target, falling back to the first that contains it.
    pub async fn click(&self, target: &str) -> Result<()> {
        let selector = if is_ref(target) {
            format!("[data-nexo-ref=\"{target}\"]")
        } else {
            let text = serde_json::to_string(target)?;
            let js = format!("({MARK_BY_TEXT_JS})({text})");
            if !self.eval_as::<bool>(&js).await? {
                return Err(Error::NotFound(target.to_string()));
            }
            MARKED_SELECTOR.to_string()
        };
        let found = self.page().find_element(selector).await;
        let result = match found {
            Ok(el) => el.click().await.map(drop).map_err(Error::from),
            Err(_) => Err(Error::NotFound(target.to_string())),
        };
        if !is_ref(target) {
            // The mark is only a handle for this click; the page may already be gone.
            let _ = self.eval_as::<bool>(UNMARK_JS).await;
        }
        result
    }

    /// Sets a field and fires `input` and `change` so page scripts notice. The target is a ref (`e3`), a CSS
    /// selector or the label, placeholder or name of the field. Works on inputs, textareas, selects (by value or
    /// visible label), checkboxes (`"true"` ticks) and `contenteditable` elements. The field keeps the focus.
    pub async fn fill(&self, target: &str, value: &str) -> Result<()> {
        self.act_one("fill", target, value).await
    }

    /// Fills a whole form in one round trip. Fields that match nothing or cannot take the value do not stop the
    /// others; the report says which did what.
    pub async fn fill_batch(&self, pairs: &[(&str, &str)]) -> Result<FillReport> {
        let outcomes = self.act("fill", pairs).await?;
        let mut report = FillReport::default();
        for ((target, _), out) in pairs.iter().zip(outcomes) {
            let target = target.to_string();
            match (out.ok, out.error) {
                (true, _) => report.filled.push(target),
                (false, None) => report.missing.push(target),
                (false, Some(reason)) => report.failed.push((target, reason)),
            }
        }
        Ok(report)
    }

    /// Chooses an `<option>` of a `<select>` by value or visible label and fires `change`.
    pub async fn select(&self, target: &str, option: &str) -> Result<()> {
        self.act_one("select", target, option).await
    }

    /// Ticks or clears a checkbox (or selects a radio button) and fires `change`.
    pub async fn set_checkbox(&self, target: &str, checked: bool) -> Result<()> {
        self.act_one("check", target, if checked { "true" } else { "false" }).await
    }

    /// Presses keys on whatever has the focus, e.g. `"Enter"` or `"Tab Tab Enter"` (space separated). A key with
    /// modifiers is written `Ctrl+A`, `Shift+Tab` or `Ctrl+Shift+Z` (`Ctrl`, `Alt`, `Shift`, `Meta`).
    pub async fn press(&self, keys: &str) -> Result<()> {
        let page = self.page();
        let root = page.find_element("html").await?;
        for key in keys.split_whitespace() {
            if !input::press_combo(&page, key).await? {
                root.press_key(key).await?;
            }
        }
        Ok(())
    }

    /// Moves the mouse over the target (ref, CSS selector or visible text) so hover styles and menus react.
    pub async fn hover(&self, target: &str) -> Result<()> {
        self.act_one("mark", target, "").await?;
        let found = self.page().find_element(MARKED_SELECTOR).await;
        let _ = self.eval_as::<bool>(UNMARK_JS).await;
        match found {
            Ok(el) => el.hover().await.map(drop).map_err(Error::from),
            Err(_) => Err(Error::NotFound(target.to_string())),
        }
    }

    /// Scrolls one screen `"up"` or `"down"`, to the `"top"` or `"bottom"`, or brings the target into view.
    pub async fn scroll(&self, target_or_dir: &str) -> Result<()> {
        self.act_one("scroll", target_or_dir, "").await
    }

    /// Waits for a target to appear or for a fixed time. Both are capped at [`WAIT_CAP_MS`]; a target that
    /// does not appear in time is [`Error::NotFound`].
    pub async fn wait(&self, what: Wait<'_>) -> Result<()> {
        match what {
            Wait::Millis(ms) => {
                tokio::time::sleep(Duration::from_millis(ms.min(WAIT_CAP_MS))).await;
                Ok(())
            }
            Wait::Selector(target, ms) => {
                let deadline = Instant::now() + Duration::from_millis(ms.min(WAIT_CAP_MS));
                loop {
                    if self.act("exists", &[(target, "")]).await?[0].ok {
                        return Ok(());
                    }
                    if Instant::now() >= deadline {
                        return Err(Error::NotFound(target.to_string()));
                    }
                    tokio::time::sleep(Duration::from_millis(50)).await;
                }
            }
        }
    }

    /// Sets the files of an `<input type=file>` (ref, CSS selector or label), or the folder of one that takes a folder,
    /// as if picked in the dialog. Returns how many files the page got; none is an error.
    pub async fn upload(&self, target: &str, paths: &[PathBuf]) -> Result<u64> {
        let paths = paths.iter().map(|p| platform::existing(p)).collect::<std::io::Result<Vec<_>>>()?;
        let unusable = |reason: &str| Error::Unusable { target: target.to_string(), reason: reason.to_string() };
        self.act_one("mark", target, "").await?;
        let found = self.page().find_element(MARKED_SELECTOR).await;
        let _ = self.eval_as::<bool>(UNMARK_JS).await;
        let el = found.map_err(|_| Error::NotFound(target.to_string()))?;
        let input = upload::Input::read(el.call_js_fn(upload::BEFORE_JS, false).await?.result.value.as_ref());
        if let Some(why) = input.ok_or_else(|| unusable("not a file input"))?.refuses(&paths) {
            let _ = el.call_js_fn(upload::DONE_JS, false).await;
            return Err(unusable(why));
        }
        let params = SetFileInputFilesParams::builder()
            .files(paths.iter().map(|p| p.to_string_lossy()))
            .backend_node_id(el.backend_node_id)
            .build()
            .map_err(Error::Config)?;
        if let Err(e) = self.page().execute(params).await {
            let _ = el.call_js_fn(upload::DONE_JS, false).await;
            return Err(e.into());
        }
        let since = Instant::now();
        let got = loop {
            let answer = el.call_js_fn(upload::AFTER_JS, false).await.map_err(Error::from);
            let count = answer.and_then(|r| {
                let v = r.result.value;
                v.as_ref().and_then(|v| v.as_u64()).ok_or_else(|| Error::Page(format!("{v:?}")))
            });
            match upload::taken(since, count) {
                Some(got) => break got?,
                None => tokio::time::sleep(upload::AGAIN).await,
            }
        };
        if got.is_some() {
            let _ = el.call_js_fn(upload::DONE_JS, false).await;
        }
        match got {
            Some(0) => Err(unusable(upload::NO_FILE)),
            n => Ok(n.unwrap_or(paths.len() as u64)),
        }
    }

    /// Resizes the viewport of the active tab, in CSS pixels.
    pub async fn resize(&self, width: u32, height: u32) -> Result<()> {
        self.page().execute(SetDeviceMetricsOverrideParams::new(width, height, 1.0, false)).await?;
        Ok(())
    }

    /// Clicks at viewport coordinates, for canvases and anything without a DOM element to target, with these
    /// modifier keys held.
    pub async fn click_xy(&self, x: f64, y: f64, mods: Modifiers) -> Result<()> {
        pointer::send(&self.page(), &pointer::click((x, y), pointer::Button::Left, 1, mods)?).await
    }

    /// Double-clicks at viewport coordinates.
    pub async fn double_click(&self, x: f64, y: f64, mods: Modifiers) -> Result<()> {
        pointer::send(&self.page(), &pointer::click((x, y), pointer::Button::Left, 2, mods)?).await
    }

    /// Right-clicks at viewport coordinates, which opens the page's context menu if it has one.
    pub async fn right_click(&self, x: f64, y: f64, mods: Modifiers) -> Result<()> {
        pointer::send(&self.page(), &pointer::click((x, y), pointer::Button::Right, 1, mods)?).await
    }

    /// Presses the left button at `from`, moves to `to` in steps and releases it, as a person drags. Pages that
    /// follow the pointer (sliders, canvases) react to the mouse events. When the press was on something the
    /// browser lets be dragged (a `draggable` element, a link, selected text) the HTML5 drag and drop is carried
    /// out too, with a drop at `to`, and the answer is `true`.
    pub async fn drag(&self, from: (f64, f64), to: (f64, f64), mods: Modifiers) -> Result<bool> {
        pointer::drag(&self.page(), from, to, mods).await
    }

    /// Moves the mouse to viewport coordinates so hover styles and menus react.
    pub async fn hover_xy(&self, x: f64, y: f64) -> Result<()> {
        pointer::send(&self.page(), &pointer::hover((x, y), Modifiers::default())?).await
    }

    /// Turns the mouse wheel at viewport coordinates by `dx`, `dy` CSS pixels (positive `dy` scrolls down), which
    /// scrolls whatever is under the pointer.
    pub async fn scroll_xy(&self, x: f64, y: f64, dx: f64, dy: f64) -> Result<()> {
        pointer::send(&self.page(), &pointer::wheel((x, y), (dx, dy), Modifiers::default())?).await
    }

    /// Finds elements by what a person would call them (`search box`, `submit button`, `Sign in`): up to `limit`
    /// matches of the page, best first, each with the ref that [`Browser::click`] and the like accept, and how
    /// many matched in all. A cheap word match over names and roles, not a model.
    pub async fn find(&self, query: &str, limit: usize) -> Result<(Vec<Element>, usize)> {
        let snap = self.snapshot().await?;
        let (hits, total) = snap.search(query, limit);
        Ok((hits.into_iter().cloned().collect(), total))
    }

    /// Types text into whatever has the focus, as the keyboard would.
    pub async fn type_text(&self, text: &str) -> Result<()> {
        self.page().execute(InsertTextParams::new(text)).await?;
        Ok(())
    }
}
