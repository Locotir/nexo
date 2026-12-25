//! Session, history, script, capture and tab verbs.

use super::*;

impl RelayBrowser {
    /// Ends the session: untouched blank tabs are closed; pages stay open for the person.
    pub async fn close(self) -> Result<()> {
        let recording = lock(&self.inner.state).sink.take();
        if let (Some(sink), Ok(tab)) = (recording, self.tab()) {
            let _ = self.inner.cdp(tab, "Page.stopScreencast", json!({})).await;
            drop(sink);
        }
        Ok(())
    }

    /// Goes one page back in the history of the active tab.
    pub async fn back(&self) -> Result<()> {
        self.step_history("back", -1).await
    }

    pub async fn forward(&self) -> Result<()> {
        self.step_history("forward", 1).await
    }

    pub async fn reload(&self) -> Result<()> {
        let tab = self.tab()?;
        let before = self.inner.loads(tab);
        self.inner.cdp(tab, "Page.reload", json!({})).await?;
        self.inner.settled(tab, before).await;
        Ok(())
    }

    /// Runs JavaScript in the page (top-level `await` works, promises are awaited) and returns the result as JSON
    /// text, `undefined` when there is none. A script that throws is an error.
    pub async fn eval(&self, js: &str) -> Result<String> {
        let result = self.inner.evaluate(self.tab()?, js, true, true).await?;
        Ok(match (result.get("value"), result.get("unserializableValue").and_then(Value::as_str)) {
            (Some(v), _) => v.to_string(),
            (None, Some(u)) => u.to_string(),
            (None, None) => "undefined".to_string(),
        })
    }

    pub async fn console(&self, filter: Option<&str>) -> Result<Vec<crate::ConsoleEntry>> {
        self.flush().await;
        self.inner.buffers.console(filter)
    }

    pub async fn network(&self, filter: Option<&str>) -> Result<Vec<crate::NetEntry>> {
        self.flush().await;
        self.inner.buffers.network(filter)
    }

    /// Starts API capture; see [`crate::Browser::capture_start`]. From the person's own browser it records address,
    /// method, resource type, status and mime type only: the extension keeps headers, bodies and cookies in the
    /// browser and forwards no `loadingFinished`, so there are no headers or bodies in a relay capture.
    pub fn capture_start(&self) {
        self.inner.buffers.capture_start();
    }

    /// Stops API capture and says what was kept.
    pub async fn capture_stop(&self) -> crate::CaptureStats {
        self.flush().await;
        self.inner.buffers.capture_stop().await
    }

    pub fn capture_stats(&self) -> crate::CaptureStats {
        self.inner.buffers.capture_stats()
    }

    pub fn captured(&self) -> Vec<crate::CapturedRequest> {
        self.inner.buffers.captured()
    }

    /// The capture as a HAR 1.2 file (JSON text).
    pub fn export_har(&self) -> String {
        crate::export_har(&self.inner.buffers.captured())
    }

    /// Lets events the browser already sent reach the buffers before they are read.
    pub(super) async fn flush(&self) {
        if let Ok(tab) = self.tab() {
            let _ = self.inner.evaluate(tab, "0", true, false).await;
        }
        for _ in 0..4 {
            tokio::task::yield_now().await;
        }
        tokio::time::sleep(Duration::from_millis(5)).await;
    }

    /// The tabs nexo opened, in order, with the active one flagged.
    pub async fn tabs(&self) -> Result<Vec<TabInfo>> {
        let listed = self.refresh().await?;
        let (order, current) = {
            let st = lock(&self.inner.state);
            (st.tabs.clone(), st.current)
        };
        Ok(order
            .iter()
            .enumerate()
            .map(|(index, id)| {
                let (title, url) =
                    listed.iter().find(|t| t.0 == *id).map(|t| (t.1.clone(), t.2.clone())).unwrap_or_default();
                TabInfo { index, title, url, active: Some(*id) == current }
            })
            .collect())
    }

    pub async fn tab_new(&self, url: &str) -> Result<usize> {
        self.open_tab(url).await
    }

    /// The tab `n` names: its index in `tabs`, or its id from `all_tabs` when it is one of the session's tabs (the
    /// list is asked again first, so the tabs of the "nexo" group are adopted).
    async fn named(&self, n: usize) -> Result<i64> {
        if let Some(tab) = pick(&lock(&self.inner.state).tabs, n) {
            return Ok(tab);
        }
        self.refresh().await?;
        pick(&lock(&self.inner.state).tabs, n).ok_or_else(|| bad_index(n))
    }

    pub async fn tab_switch(&self, index: usize) -> Result<()> {
        let tab = self.named(index).await?;
        self.inner.req("tabs.activate", json!({"tab": tab})).await?;
        lock(&self.inner.state).current = Some(tab);
        Ok(())
    }

    /// Closes a tab nexo opened. Closing the last one leaves the session without a tab (`tab_new` opens another).
    pub async fn tab_close(&self, index: usize) -> Result<()> {
        let tab = self.named(index).await?;
        // The prompt reaches nexo only through the Page domain, which an adopted tab gets on first use.
        let _ = self.inner.enable(tab).await;
        {
            let _closing = begin_close(&self.inner.state, tab)?;
            self.inner.req("tabs.close", json!({"tab": tab})).await?;
        }
        let mut st = lock(&self.inner.state);
        let was = st.tabs.iter().position(|t| *t == tab).unwrap_or(0);
        forget(&mut st, tab);
        if st.current.is_some() && st.tabs.get(was.saturating_sub(1)).is_some() && was > 0 {
            // The tab before the closed one is the natural neighbour.
            st.current = st.tabs.get(was - 1).copied();
        }
        Ok(())
    }

    /// Every tab of the browser's normal windows (title and address only). The extension answers only when the
    /// person turned on "Allow nexo to see and close all tabs" in its options.
    pub async fn all_tabs(&self) -> Result<Vec<AnyTab>> {
        let reply = self.inner.req("tabs.all", json!({})).await?;
        Ok(parse_all_tabs(&reply))
    }

    /// Closes tabs by the ids `all_tabs` gave. Pinned tabs, another session's tabs and the last tab of a window
    /// stay open; the answer says which and why. Same option as [`RelayBrowser::all_tabs`].
    pub async fn close_tabs(&self, ids: &[i64]) -> Result<Closed> {
        let reply = self.inner.req("tabs.closeAny", json!({"tabs": ids})).await?;
        let closed: Vec<i64> =
            reply["closed"].as_array().map(|a| a.iter().filter_map(Value::as_i64).collect()).unwrap_or_default();
        let skipped = reply["skipped"]
            .as_array()
            .map(|a| a.iter().filter_map(|s| Some((s["tab"].as_i64()?, str_of(s, "why").to_string()))).collect())
            .unwrap_or_default();
        let mut st = lock(&self.inner.state);
        for tab in &closed {
            forget(&mut st, *tab);
        }
        Ok(Closed { closed, skipped })
    }

    /// Sets the files of an `<input type=file>` (ref, CSS selector or label), or the folder of one that takes a folder,
    /// as if picked in the dialog; the dialog never opens. Returns how many files the page got; none is an error, and
    /// a folder can end so: the person's browser may not list it for the page.
    pub async fn upload(&self, target: &str, paths: &[PathBuf]) -> Result<u64> {
        let paths = paths.iter().map(|p| platform::existing(p)).collect::<std::io::Result<Vec<_>>>()?;
        let unusable = |reason: &str| Error::Unusable { target: target.to_string(), reason: reason.to_string() };
        let tab = self.tab()?;
        let js = format!("({FIND_JS})({ACT_JS}, {})", serde_json::to_string(target)?);
        let el = self.inner.evaluate(tab, &js, false, false).await?;
        let object = el.get("objectId").and_then(Value::as_str).ok_or_else(|| Error::NotFound(target.to_string()))?;
        let input = upload::Input::read(self.call_on(tab, object, upload::BEFORE_JS).await?.pointer("/result/value"));
        if let Some(why) = input.ok_or_else(|| unusable("not a file input"))?.refuses(&paths) {
            let _ = self.call_on(tab, object, upload::DONE_JS).await;
            return Err(unusable(why));
        }
        let files: Vec<_> = paths.iter().map(|p| p.to_string_lossy()).collect();
        let set = json!({"files": files, "objectId": object});
        if let Err(e) = self.inner.cdp(tab, "DOM.setFileInputFiles", set).await {
            let _ = self.call_on(tab, object, upload::DONE_JS).await;
            return Err(e);
        }
        let since = std::time::Instant::now();
        let got = loop {
            let answer = self.call_on(tab, object, upload::AFTER_JS).await;
            let count = answer.and_then(|v| {
                v.pointer("/result/value").and_then(Value::as_u64).ok_or_else(|| Error::Page(v.to_string()))
            });
            match upload::taken(since, count) {
                Some(got) => break got?,
                None => tokio::time::sleep(upload::AGAIN).await,
            }
        };
        if got.is_some() {
            let _ = self.call_on(tab, object, upload::DONE_JS).await;
        }
        match got {
            Some(0) if paths.iter().any(|p| p.is_dir()) => Err(Error::Unsupported {
                what: "uploading this folder".into(),
                why: format!("{}. Use an input that takes files, or the headless browser", upload::NO_FILE),
            }),
            Some(0) => Err(unusable(upload::NO_FILE)),
            n => Ok(n.unwrap_or(paths.len() as u64)),
        }
    }

    /// Calls the function `js` on an element of the page.
    async fn call_on(&self, tab: i64, object: &str, js: &str) -> Result<Value> {
        let params = json!({"objectId": object, "returnByValue": true, "functionDeclaration": js});
        self.inner.cdp(tab, "Runtime.callFunctionOn", params).await
    }

    /// Resizes the browser window (outer size, in pixels) the active tab is in.
    pub async fn resize(&self, width: u32, height: u32) -> Result<()> {
        self.inner.req("window.resize", json!({"tab": self.tab()?, "width": width, "height": height})).await.map(drop)
    }
}

/// The tab `n` names in `tabs`: an index first, else a tab id.
pub(crate) fn pick(tabs: &[i64], n: usize) -> Option<i64> {
    tabs.get(n).copied().or_else(|| i64::try_from(n).ok().filter(|id| tabs.contains(id)))
}

/// The list `tabs.all` answers, skipping entries without an id.
pub(crate) fn parse_all_tabs(reply: &Value) -> Vec<AnyTab> {
    reply["tabs"]
        .as_array()
        .map(|list| {
            list.iter()
                .filter_map(|t| {
                    Some(AnyTab {
                        id: t["tab"].as_i64()?,
                        window: t["window"].as_i64().unwrap_or(0),
                        title: str_of(t, "title").to_string(),
                        url: str_of(t, "url").to_string(),
                        active: t["active"].as_bool().unwrap_or(false),
                        pinned: t["pinned"].as_bool().unwrap_or(false),
                        nexo: t["nexo"].as_bool().unwrap_or(false),
                    })
                })
                .collect()
        })
        .unwrap_or_default()
}
