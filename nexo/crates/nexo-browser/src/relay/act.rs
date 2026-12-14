//! Pointer, keyboard and form verbs, the page-side `act.js` round trips, and recording.

use super::*;

impl RelayBrowser {
    /// Where the target is on screen after scrolling it into view; `NotFound` when nothing matches.
    async fn locate(&self, tab: i64, target: &str) -> Result<Located> {
        let js = format!("({LOCATE_JS})({ACT_JS}, {})", serde_json::to_string(target)?);
        let found: Located = serde_json::from_str(&self.inner.eval_string(tab, &js).await?)?;
        if found.found {
            Ok(found)
        } else {
            Err(Error::NotFound(target.to_string()))
        }
    }

    async fn mouse(&self, tab: i64, kind: &str, x: f64, y: f64, pressed: bool) -> Result<()> {
        let mut p = json!({"type": kind, "x": x, "y": y});
        if pressed {
            p["button"] = json!("left");
            p["clickCount"] = json!(1);
        }
        self.inner.cdp(tab, "Input.dispatchMouseEvent", p).await.map(drop)
    }

    async fn click_at(&self, tab: i64, x: f64, y: f64) -> Result<()> {
        self.mouse(tab, "mouseMoved", x, y, false).await?;
        self.mouse(tab, "mousePressed", x, y, true).await?;
        self.mouse(tab, "mouseReleased", x, y, true).await
    }

    /// Clicks the element: a ref (`e3`), a CSS selector or its visible text.
    pub async fn click(&self, target: &str) -> Result<()> {
        let tab = self.tab()?;
        let at = self.locate(tab, target).await?;
        if at.file {
            // A click would open the system file picker on the person's screen, which nobody can answer.
            return Err(Error::Unusable {
                target: target.to_string(),
                reason: "a file input; use upload to give it a file".to_string(),
            });
        }
        self.click_at(tab, at.x, at.y).await
    }

    pub async fn fill(&self, target: &str, value: &str) -> Result<()> {
        self.act_one("fill", target, value).await
    }

    /// Fills a whole form in one round trip; the report says which fields took their value.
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

    pub async fn select(&self, target: &str, option: &str) -> Result<()> {
        self.act_one("select", target, option).await
    }

    pub async fn set_checkbox(&self, target: &str, checked: bool) -> Result<()> {
        self.act_one("check", target, if checked { "true" } else { "false" }).await
    }

    /// Presses keys on whatever has the focus: `"Enter"`, `"Tab Tab Enter"`, `"Ctrl+A"`.
    pub async fn press(&self, keys: &str) -> Result<()> {
        let tab = self.tab()?;
        // Every token is checked first, so a typo does not leave half the keys pressed.
        let mut events = Vec::new();
        for token in keys.split_whitespace() {
            events.extend(keys::events_for(token)?);
        }
        for e in events {
            self.inner.cdp(tab, "Input.dispatchKeyEvent", e).await?;
        }
        Ok(())
    }

    pub async fn hover(&self, target: &str) -> Result<()> {
        let tab = self.tab()?;
        let at = self.locate(tab, target).await?;
        self.mouse(tab, "mouseMoved", at.x, at.y, false).await
    }

    pub async fn scroll(&self, target_or_dir: &str) -> Result<()> {
        self.act_one("scroll", target_or_dir, "").await
    }

    /// Waits for a target to appear or for a fixed time, both capped at [`WAIT_CAP_MS`].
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

    /// Starts recording the active tab; frames are captured as the page changes until [`Self::record_stop_gif`].
    pub async fn record_start(&self, opts: RecordOptions) -> Result<()> {
        let tab = self.tab()?;
        {
            let mut st = lock(&self.inner.state);
            if st.sink.is_some() {
                return Err(Error::Unusable { target: "recording".into(), reason: "already recording".into() });
            }
            st.sink = Some(Sink { tab, cap: opts.max_frames.max(1), began: Instant::now(), frames: Vec::new() });
        }
        let params = json!({
            "format": "png", "maxWidth": opts.max_width.max(1), "maxHeight": opts.max_height.max(1),
            "everyNthFrame": opts.every_nth_frame.max(1),
        });
        if let Err(e) = self.inner.cdp(tab, "Page.startScreencast", params).await {
            lock(&self.inner.state).sink = None;
            return Err(e);
        }
        Ok(())
    }

    /// Stops the recording and writes it to `path` as a looping animated GIF.
    pub async fn record_stop_gif(&self, path: impl AsRef<Path>) -> Result<RecordSummary> {
        let (tab, sink) = {
            let mut st = lock(&self.inner.state);
            let sink = st.sink.take().ok_or_else(|| Error::Unusable {
                target: "recording".into(),
                reason: "no recording in progress".into(),
            })?;
            (sink.tab, sink)
        };
        let stopped = self.inner.cdp(tab, "Page.stopScreencast", json!({})).await;
        // Frames already on their way still count; the pump keeps no sink, so they are dropped here.
        let frames = sink.frames;
        let path = path.as_ref().to_path_buf();
        let summary = tokio::task::spawn_blocking(move || {
            export::render_gif(&frames, &[], None, None, &ExportOptions::plain(), &path)
        })
        .await
        .map_err(|e| Error::Encode(e.to_string()))?;
        stopped.and(summary)
    }

    /// Sends mouse events in order to the active tab.
    async fn pointer(&self, events: &[pointer::Mouse]) -> Result<()> {
        let tab = self.tab()?;
        for e in events {
            self.inner.cdp(tab, "Input.dispatchMouseEvent", e.params()).await?;
        }
        Ok(())
    }

    /// Clicks at viewport coordinates, for canvases and anything without an element to target, with these
    /// modifier keys held.
    pub async fn click_xy(&self, x: f64, y: f64, mods: Modifiers) -> Result<()> {
        self.pointer(&pointer::click((x, y), pointer::Button::Left, 1, mods)?).await
    }

    /// Double-clicks at viewport coordinates.
    pub async fn double_click(&self, x: f64, y: f64, mods: Modifiers) -> Result<()> {
        self.pointer(&pointer::click((x, y), pointer::Button::Left, 2, mods)?).await
    }

    /// Right-clicks at viewport coordinates.
    pub async fn right_click(&self, x: f64, y: f64, mods: Modifiers) -> Result<()> {
        self.pointer(&pointer::click((x, y), pointer::Button::Right, 1, mods)?).await
    }

    /// Drags with the mouse events only (sliders, canvases, sortable lists that follow the pointer); the answer is
    /// always `false`: the extension does not pass on the browser's own drag-and-drop event, so an HTML5 drag and
    /// drop is not carried out here. The browser's own drags are held back meanwhile, so one started by the press
    /// cannot swallow the rest of the moves.
    pub async fn drag(&self, from: (f64, f64), to: (f64, f64), mods: Modifiers) -> Result<bool> {
        let mut events = pointer::drag_moves(from, to, mods)?;
        events.push(pointer::drag_release(to, mods));
        let tab = self.tab()?;
        self.inner.cdp(tab, "Input.setInterceptDrags", json!({"enabled": true})).await?;
        let done = self.pointer(&events).await;
        // If the press started a drag of the browser's own (selected text, a link), it is called off, not left
        // hanging in the person's browser; with none going on this is refused, which is fine.
        let cancel =
            json!({"type": "dragCancel", "x": to.0, "y": to.1, "data": {"items": [], "dragOperationsMask": 0}});
        let _ = self.inner.cdp(tab, "Input.dispatchDragEvent", cancel).await;
        let off = self.inner.cdp(tab, "Input.setInterceptDrags", json!({"enabled": false})).await;
        done?;
        off.map(|_| false)
    }

    /// Moves the mouse to viewport coordinates.
    pub async fn hover_xy(&self, x: f64, y: f64) -> Result<()> {
        self.pointer(&pointer::hover((x, y), Modifiers::default())?).await
    }

    /// Turns the mouse wheel at viewport coordinates by `dx`, `dy` CSS pixels.
    pub async fn scroll_xy(&self, x: f64, y: f64, dx: f64, dy: f64) -> Result<()> {
        self.pointer(&pointer::wheel((x, y), (dx, dy), Modifiers::default())?).await
    }

    /// Elements by what a person would call them, as [`crate::Browser::find`].
    pub async fn find(&self, query: &str, limit: usize) -> Result<(Vec<crate::Element>, usize)> {
        let snap = self.snapshot().await?;
        let (hits, total) = snap.search(query, limit);
        Ok((hits.into_iter().cloned().collect(), total))
    }

    /// One request of [`RelayBrowser::network`]: what the extension passes on (method, address, status, type,
    /// failure). Its headers are never sent from the person's browser and its body is not read from it.
    pub async fn network_detail(&self, seq: u64) -> Result<crate::NetDetail> {
        self.flush().await;
        let entry = self.inner.buffers.request(seq).ok_or_else(|| Error::NotFound(format!("request {seq}")))?;
        let note = "not read from the person's own browser (headers neither)".to_string();
        Ok(crate::NetDetail { entry, body: None, body_note: Some(note) })
    }

    /// Types text into whatever has the focus.
    pub async fn type_text(&self, text: &str) -> Result<()> {
        self.inner.cdp(self.tab()?, "Input.insertText", json!({"text": text})).await.map(drop)
    }

    pub(super) async fn step_history(&self, what: &str, delta: i64) -> Result<()> {
        let tab = self.tab()?;
        let history = self.inner.cdp(tab, "Page.getNavigationHistory", json!({})).await?;
        let wanted = history["currentIndex"].as_i64().unwrap_or(0) + delta;
        let entry = usize::try_from(wanted)
            .ok()
            .and_then(|i| history["entries"].get(i))
            .and_then(|e| e.get("id").and_then(Value::as_i64))
            .ok_or_else(|| Error::Unusable {
                target: what.to_string(),
                reason: "no such page in the history".to_string(),
            })?;
        let before = self.inner.loads(tab);
        self.inner.cdp(tab, "Page.navigateToHistoryEntry", json!({"entryId": entry})).await?;
        let deadline = Instant::now() + Duration::from_millis(WAIT_CAP_MS);
        while Instant::now() < deadline {
            let at = self
                .inner
                .cdp(tab, "Page.getNavigationHistory", json!({}))
                .await
                .ok()
                .and_then(|h| h["currentIndex"].as_i64());
            let ready = self.inner.evaluate(tab, "document.readyState", true, false).await.ok();
            let loaded = ready.is_some_and(|r| str_of(&r, "value") == "complete");
            // A restored page may come from the back-forward cache and fire no load event.
            if at == Some(wanted) && (loaded || self.inner.loads(tab) > before) {
                break;
            }
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
        Ok(())
    }

    /// Runs one verb of `act.js` over `(target, value)` pairs in a single page call.
    async fn act(&self, op: &str, items: &[(&str, &str)]) -> Result<Vec<crate::Outcome>> {
        let js = format!("({ACT_JS})({}, {})", serde_json::to_string(op)?, serde_json::to_string(items)?);
        let tab = self.tab()?;
        let outcomes: Vec<crate::Outcome> = serde_json::from_str(&self.inner.eval_string(tab, &js).await?)?;
        if op == "fill" && outcomes.iter().any(|o| o.ok) {
            // A hint for the tab we filled. Never wait for the drawing or try to attach again for it.
            let inner = Arc::clone(&self.inner);
            tokio::spawn(async move {
                let hint = json!({"tab": tab, "method": "Nexo.pointAtFocus", "params": {}});
                let _ = inner.req("cdp", hint).await;
            });
        }
        Ok(outcomes)
    }

    async fn act_one(&self, op: &str, target: &str, value: &str) -> Result<()> {
        let out = self.act(op, &[(target, value)]).await?.into_iter().next();
        match out {
            Some(crate::Outcome { ok: true, .. }) => Ok(()),
            Some(crate::Outcome { error: Some(reason), .. }) => {
                Err(Error::Unusable { target: target.to_string(), reason })
            }
            _ => Err(Error::NotFound(target.to_string())),
        }
    }
}
