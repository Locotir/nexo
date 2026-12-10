use super::*;

impl Inner {
    pub(super) fn new(name: &str, trust_read_only: bool, link: Link) -> Arc<Inner> {
        Arc::new(Inner {
            name: name.to_string(),
            trust_read_only,
            link,
            next_id: AtomicU64::new(1),
            pending: Mutex::new(HashMap::new()),
            caps: std::sync::OnceLock::new(),
            gone: std::sync::OnceLock::new(),
            lists: Mutex::new(Lists::default()),
            changes: tokio::sync::watch::channel(0).0,
            replies_waiting: AtomicUsize::new(0),
        })
    }

    pub(super) fn lists(&self) -> Lists {
        self.lists.lock().map(|l| l.clone()).unwrap_or_default()
    }

    pub(super) fn has_cap(&self, what: &str) -> bool {
        self.caps.get().is_some_and(|c| c.get(what).is_some())
    }

    /// `resources/list` and `resources/templates/list`. A server may not do the second.
    pub(super) async fn list_resources(self: &Arc<Self>) -> Result<(Vec<ResourceDef>, Vec<TemplateDef>), String> {
        let resources = paged(self, "resources/list", "resources")
            .await?
            .iter()
            .filter_map(|r| {
                Some(ResourceDef {
                    uri: r.get("uri").and_then(Value::as_str)?.to_string(),
                    name: text_of(r, "name").to_string(),
                    description: text_of(r, "description").to_string(),
                    mime_type: text_of(r, "mimeType").to_string(),
                })
            })
            .collect();
        let templates = paged(self, "resources/templates/list", "resourceTemplates")
            .await
            .unwrap_or_default()
            .iter()
            .filter_map(|r| {
                Some(TemplateDef {
                    uri_template: r.get("uriTemplate").and_then(Value::as_str)?.to_string(),
                    name: text_of(r, "name").to_string(),
                    description: text_of(r, "description").to_string(),
                })
            })
            .collect();
        Ok((resources, templates))
    }

    /// Lists one kind again and tells the watchers.
    pub(super) async fn refresh(self: &Arc<Self>, kind: Kind) -> Result<(), String> {
        match kind {
            Kind::Tools => {
                let t = list_tools(self).await.map_err(|e| e.to_string())?;
                if let Ok(mut l) = self.lists.lock() {
                    apply_refreshed_tools(&self.name, &mut l, t);
                }
            }
            Kind::Resources => {
                let (r, t) = self.list_resources().await?;
                if let Ok(mut l) = self.lists.lock() {
                    l.resources = r;
                    l.templates = t;
                }
            }
            Kind::Prompts => {
                let p = list_prompts(self).await?;
                if let Ok(mut l) = self.lists.lock() {
                    l.prompts = p;
                }
            }
        }
        self.changes.send_modify(|n| *n += 1);
        Ok(())
    }

    /// A notification of the server: a list changed, so it is read again (in a task, never in the
    /// reader that delivered the news).
    pub(super) fn on_notification(self: &Arc<Self>, method: &str) {
        let kind = match method {
            "notifications/tools/list_changed" => Kind::Tools,
            "notifications/resources/list_changed" => Kind::Resources,
            "notifications/prompts/list_changed" => Kind::Prompts,
            _ => return,
        };
        let me = self.clone();
        tokio::spawn(async move {
            if let Err(e) = me.refresh(kind).await {
                tracing::debug!(server = %me.name, "mcp: cannot refresh {kind:?}: {e}");
            }
        });
    }

    /// A request with the call timeout.
    pub(super) async fn call_timed(self: &Arc<Self>, method: &str, params: Value) -> Result<Value, String> {
        match tokio::time::timeout(CALL_TIMEOUT, self.request(method, params)).await {
            Ok(r) => r,
            Err(_) => Err(format!("{method} timed out after {} s", CALL_TIMEOUT.as_secs())),
        }
    }

    pub(super) async fn send(&self, msg: Value) -> anyhow::Result<()> {
        let mut line = serde_json::to_string(&msg)?;
        line.push('\n');
        let Link::Stdio(stdin) = &self.link else { return Err(anyhow!("not a stdio server")) };
        let mut stdin = stdin.lock().await;
        stdin.write_all(line.as_bytes()).await?;
        stdin.flush().await?;
        Ok(())
    }

    pub(super) fn needs_login(&self) -> bool {
        matches!(&self.link, Link::Http(h) if h.needs_login())
    }

    pub(super) async fn notify(&self, method: &str, params: Value) -> anyhow::Result<()> {
        if let Link::Http(h) = &self.link {
            return h.notify(method, params).await.map_err(|e| anyhow!(e));
        }
        self.send(json!({"jsonrpc": "2.0", "method": method, "params": params})).await
    }

    /// A request; the error is the server's message or the transport's.
    pub(super) async fn request(self: &Arc<Self>, method: &str, params: Value) -> Result<Value, String> {
        if let Link::Http(h) = &self.link {
            return h.request(method, params).await;
        }
        let id = self.next_id.fetch_add(1, Ordering::SeqCst);
        let (tx, rx) = oneshot::channel();
        if let Ok(mut p) = self.pending.lock() {
            p.insert(id, tx);
        }
        // A caller that gives up (call timeout, Esc) drops this future; the guard then frees the entry
        // and tells the server, so it does not go on working for nobody.
        let mut guard = PendingGuard { inner: self.clone(), id, method: method.to_string(), armed: true };
        if let Err(e) = self.send(json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params})).await {
            guard.armed = false;
            return Err(format!("cannot write to the server (it has probably exited): {e}"));
        }
        // the server's output may have ended just before the request was filed
        if let Some(why) = self.gone.get() {
            guard.armed = false;
            return Err(why.clone());
        }
        match rx.await {
            Ok(r) => {
                // dispatch() already took the entry
                guard.armed = false;
                r
            }
            Err(_) => {
                guard.armed = false;
                Err("the server closed the connection".into())
            }
        }
    }

    pub(super) async fn dispatch(self: &Arc<Self>, msg: Value) {
        if let Some(id) = msg.get("id").and_then(Value::as_u64) {
            if msg.get("method").is_some() {
                // a request from the server: answer ping, refuse the rest
                let reply = if msg["method"] == "ping" {
                    json!({"jsonrpc": "2.0", "id": id, "result": {}})
                } else {
                    json!({"jsonrpc": "2.0", "id": id, "error": {"code": -32601, "message": "not supported by this client"}})
                };
                // Answered from its own task: the reader must go on draining the server's output while a
                // write waits for the stdin lock or a full pipe, or both sides block on each other.
                if self.replies_waiting.fetch_add(1, Ordering::SeqCst) >= MAX_REPLIES_WAITING {
                    self.replies_waiting.fetch_sub(1, Ordering::SeqCst);
                    tracing::debug!(server = %self.name, "mcp: {MAX_REPLIES_WAITING} replies are waiting to be written; one was dropped");
                    return;
                }
                let me = self.clone();
                tokio::spawn(async move {
                    let _ = me.send(reply).await;
                    me.replies_waiting.fetch_sub(1, Ordering::SeqCst);
                });
                return;
            }
            let tx = self.pending.lock().ok().and_then(|mut p| p.remove(&id));
            if let Some(tx) = tx {
                let r = if let Some(err) = msg.get("error") {
                    Err(err.get("message").and_then(Value::as_str).unwrap_or("error").to_string())
                } else {
                    Ok(msg.get("result").cloned().unwrap_or(Value::Null))
                };
                let _ = tx.send(r);
            }
        } else if let Some(m) = msg.get("method").and_then(Value::as_str) {
            self.on_notification(m);
        }
    }
}

/// Frees a stdio request's `pending` entry when its future is dropped before the answer came, and
/// then asks the server to stop working on it with `notifications/cancelled`.
pub(super) struct PendingGuard {
    inner: Arc<Inner>,
    id: u64,
    method: String,
    /// False once the request ended by itself (answered, or the server is gone): nothing to cancel.
    armed: bool,
}

impl Drop for PendingGuard {
    fn drop(&mut self) {
        if let Ok(mut p) = self.inner.pending.lock() {
            p.remove(&self.id);
        }
        // the spec forbids cancelling `initialize`
        if !self.armed || self.method == "initialize" {
            return;
        }
        let Ok(rt) = tokio::runtime::Handle::try_current() else { return };
        let inner = self.inner.clone();
        let params = json!({"requestId": self.id, "reason": "client timeout/cancel"});
        rt.spawn(async move {
            let _ = inner.notify("notifications/cancelled", params).await;
        });
    }
}
