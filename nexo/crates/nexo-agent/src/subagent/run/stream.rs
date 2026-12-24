use super::*;

impl Run {
    /// One request of a round: its text and calls, and what it spent (also when it failed).
    pub(in crate::subagent) async fn ask(
        &self,
        cfg: &ProviderConfig,
        req: &ModelRequest,
        ctx: &ToolContext,
    ) -> (Result<(String, Vec<(String, String, Value)>), Failure>, Usage) {
        let mut usage = Usage::default();
        let mut guard = uncapped(cfg).then(|| StreamGuard::new(req));
        let deadline = guard.as_ref().map(|g| g.deadline);
        let timed_out = async {
            match deadline {
                Some(at) => tokio::time::sleep_until(at).await,
                None => futures::future::pending::<()>().await,
            }
        };
        tokio::pin!(timed_out);
        let opened = tokio::select! {
            biased;
            _ = ctx.cancel.cancelled() => return (Err(Failure::Stopped), usage),
            _ = &mut timed_out => return (Err(Failure::Guarded("request deadline")), usage),
            // The round owns its retry budget, including failures after partial output. Disabling
            // client retries prevents multiplying attempts and resetting the server's delay policy.
            result = self.client.stream(cfg, req, 0) => result,
        };
        let mut stream = match opened {
            Ok(s) => s,
            Err(e) => return (Err(Failure::Model(e)), usage),
        };
        let mut text = String::new();
        let mut calls: Vec<(String, String, Value)> = Vec::new();
        // the reply hit the output limit, and how many calls it opened without closing
        let (mut cut, mut open) = (false, 0usize);
        loop {
            // biased: a stop that is already asked for wins over a reply that is ready
            let ev = tokio::select! {
                biased;
                _ = ctx.cancel.cancelled() => return (Err(Failure::Stopped), usage),
                _ = &mut timed_out => return (Err(Failure::Guarded("request deadline")), usage),
                ev = stream.next() => ev,
            };
            // Account every received bill BEFORE a resource guard can reject its event.
            // Never invent usage for events not received or a missing final remote bill.
            if let Some(StreamEvent::Usage(u) | StreamEvent::RetriedUsage(u)) = &ev {
                usage += *u;
            }
            if let Some(g) = &mut guard {
                if let Some(StreamEvent::Usage(u)) = &ev {
                    if u.output.max(u.reasoning) > u64::from(req.max_tokens) {
                        return (Err(Failure::Guarded("reported output exceeded local allowance")), usage);
                    }
                }
                if let Some(event) = &ev {
                    if let Err(reason) = g.observe(event) {
                        return (Err(Failure::Guarded(reason)), usage);
                    }
                }
            }
            match ev {
                Some(StreamEvent::TextDelta(d)) => {
                    if let Some(s) = &self.sub {
                        s.delta(&d);
                    }
                    text.push_str(&d);
                }
                Some(StreamEvent::ToolCallStart { .. }) => open += 1,
                Some(StreamEvent::Finish(FinishReason::Length)) => cut = true,
                Some(StreamEvent::ToolCallEnd { id, name, mut args }) => {
                    nexo_core::tool::rename_args(&name, &mut args);
                    open = open.saturating_sub(1);
                    calls.push((id, name, args));
                }
                Some(StreamEvent::Usage(_) | StreamEvent::RetriedUsage(_)) => {}
                Some(StreamEvent::Error(e)) => return (Err(Failure::Model(e)), usage),
                Some(StreamEvent::Done) | None => {
                    if cut {
                        // a call cut off is dropped by the parser: what is left would pass as the report
                        if open > 0 {
                            let e = ProviderError::new(ErrorKind::Parse, "the reply was cut off at the output limit");
                            return (Err(Failure::Model(e)), usage);
                        }
                        // text and no call: the round decides between asking again and keeping it as the report
                        if calls.is_empty() {
                            return (Err(Failure::Cut(text)), usage);
                        }
                    }
                    return (Ok((text, calls)), usage);
                }
                _ => {}
            }
        }
    }
}
