//! Console and network: messages, requests, capture to HAR and one request in full.

use chromiumoxide::cdp::browser_protocol::network::GetResponseBodyParams;

use crate::*;

impl Browser {
    /// Console messages of every tab since launch (the last 1000), optionally only those whose text or level
    /// matches the regex.
    pub async fn console(&self, filter: Option<&str>) -> Result<Vec<ConsoleEntry>> {
        self.flush_events().await;
        self.buffers.console(filter)
    }

    /// Network requests of every tab since launch (the last 1000), optionally only those whose URL or method
    /// matches the regex.
    pub async fn network(&self, filter: Option<&str>) -> Result<Vec<NetEntry>> {
        self.flush_events().await;
        self.buffers.network(filter)
    }

    /// Starts API capture: from now on every request is also kept with its resource type, headers, request body
    /// and (for `XHR`, `Fetch` and `Other` calls answering JSON or text) response body, with every secret turned
    /// into a [`marker`]. A fresh capture replaces the previous one. Off until this is called.
    pub fn capture_start(&self) {
        self.buffers.capture_start();
    }

    /// Stops API capture (waiting briefly for response bodies still being read) and says what was kept and
    /// skipped. What was captured stays readable until the next [`Browser::capture_start`].
    pub async fn capture_stop(&self) -> CaptureStats {
        self.flush_events().await;
        self.buffers.capture_stop().await
    }

    /// What the capture has seen and left out so far.
    pub fn capture_stats(&self) -> CaptureStats {
        self.buffers.capture_stats()
    }

    /// The captured requests in the order they were sent.
    pub fn captured(&self) -> Vec<CapturedRequest> {
        self.buffers.captured()
    }

    /// The capture as a HAR 1.2 file (JSON text); see [`export_har`].
    pub fn export_har(&self) -> String {
        export_har_with(&self.buffers.captured(), &self.buffers.capture_stats())
    }

    /// Everything known about one request of [`Browser::network`] (its `seq`): headers both ways, status, timing
    /// and the response body, which is read from the browser now and cut at [`BODY_CAP`] characters.
    pub async fn network_detail(&self, seq: u64) -> Result<NetDetail> {
        self.flush_events().await;
        let entry = self.buffers.request(seq).ok_or_else(|| Error::NotFound(format!("request {seq}")))?;
        let page = lock(&self.tabs).pages.iter().find(|p| p.target_id().inner() == &entry.source).cloned();
        let (body, body_note) = match page {
            _ if entry.status.is_none() => (None, Some("no response yet".to_string())),
            None => (None, Some("the tab of this request is closed".to_string())),
            Some(page) => match page.execute(GetResponseBodyParams::new(entry.id.clone())).await {
                Ok(r) if r.result.base64_encoded => {
                    (None, Some(format!("binary ({}, about {} bytes)", entry.mime, r.result.body.len() / 4 * 3)))
                }
                Ok(r) => cap_body(r.result.body),
                Err(e) => (None, Some(format!("not available: {e}"))),
            },
        };
        Ok(NetDetail { entry, body, body_note })
    }
}
