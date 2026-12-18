use super::*;

impl Run {
    /// The report, or why there is none. `say` gets a line per step. When the task did not fit the model's
    /// window and was cut, the report (or the failure) ends with that fact, as the sub-agent's first message has it.
    /// `parent`: the conversation that sent it, as it stood then, which it may `recall` from (none: none to read).
    pub(in crate::subagent) async fn go(
        &self,
        prompt: &str,
        brief: Option<&Brief>,
        parent: Option<Arc<Vec<Message>>>,
        ctx: &ToolContext,
        say: &(dyn Fn(String) + Send + Sync),
    ) -> Result<String, String> {
        let mut cut = None;
        // a long tool call keeps the lease alive: one beat every 15 s, stopped when the rounds end
        let beating = Arc::new(std::sync::atomic::AtomicBool::new(true));
        if let (Some((proj, nid, _)), Some(token)) = (&self.bound_node, &self.lease) {
            let (proj, nid, token, beating) = (proj.clone(), nid.clone(), token.clone(), beating.clone());
            tokio::spawn(async move {
                while beating.load(std::sync::atomic::Ordering::Relaxed) {
                    tokio::time::sleep(std::time::Duration::from_secs(15)).await;
                    if !beating.load(std::sync::atomic::Ordering::Relaxed) {
                        break;
                    }
                    let (p, n, t) = (proj.clone(), nid.clone(), token.clone());
                    let _ = tokio::task::spawn_blocking(move || {
                        let store = nexo_core::projects::ProjectStore::open_default();
                        let _ = nexo_core::projects::work::heartbeat(&store, &p, &n, &t);
                    })
                    .await;
                }
            });
        }
        let res = self.rounds(prompt, brief, parent, ctx, say, &mut cut).await;
        beating.store(false, std::sync::atomic::Ordering::Relaxed);
        if let (Some((proj, nid, _)), Some(_)) = (&self.bound_node, &self.lease) {
            let (proj, nid) = (proj.clone(), nid.clone());
            let _ = tokio::task::spawn_blocking(move || {
                let _ = nexo_core::projects::work::set_job(
                    &nexo_core::projects::ProjectStore::open_default(),
                    &proj,
                    &nid,
                    None,
                );
            })
            .await;
        }
        // Layer A fallback: if a node-bound worker exited without calling `node_report` (crash, cancel,
        // budget/round limit, or model failure), mark the node Blocked so no zombie Working node remains.
        if let Some((ref proj, ref nid, ref recorded)) = self.bound_node {
            let reported = recorded.lock().unwrap_or_else(|e| e.into_inner()).is_some();
            if !reported {
                let reason = match &res {
                    Err(e) => e.clone(),
                    Ok(_) => "worker exited without calling node_report".to_string(),
                };
                let (proj, nid) = (proj.clone(), nid.clone());
                let _ = tokio::task::spawn_blocking(move || {
                    let store = nexo_core::projects::ProjectStore::open_default();
                    let _ = store.fail_or_wait_node(&proj, &nid, nexo_core::projects::NodeStatus::Blocked, &reason);
                })
                .await;
            }
        }
        match (res, cut) {
            (Ok(report), Some(c)) => Ok(format!("{report}\n\n{c}")),
            (Err(e), Some(c)) => Err(format!("{e}\n\n{c}")),
            (res, None) => res,
        }
    }

    /// [`ContextPolicy::view`] off the runtime: `BuiltIn` runs all serialization, hashing, RACE curation
    /// and deserialization in a single `spawn_blocking` hop, while `Plain`/`Compact` run directly.
    pub(super) async fn view_off_runtime(
        &self,
        policy: &mut Box<dyn crate::context::ContextPolicy>,
        system_tokens: u64,
        messages: &[Message],
    ) -> anyhow::Result<crate::context::View> {
        if !policy.uses_values() || policy.name() == "curator" {
            return policy.view(system_tokens, messages).await;
        }
        let fresh = policy.fresh_tail(messages).to_vec();
        let values = if fresh.is_empty() {
            Vec::new()
        } else {
            tokio::task::spawn_blocking(move || fresh.iter().map(serde_json::to_value).collect::<Result<Vec<_>, _>>())
                .await
                .map_err(|e| anyhow::anyhow!("context view worker failed: {e}"))??
        };
        policy.view_with(system_tokens, messages, values).await
    }
}
