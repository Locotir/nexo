//! `nexo api watch`: repeats a call, compares each answer with the last one and saves it scrubbed.

use super::*;

/// The answer as it is compared and saved: the status and the body, secrets scrubbed. A body that is not JSON is
/// kept as its size and a fingerprint, so no text of it reaches the disk.
pub(super) fn answer_value(a: &Answer) -> Value {
    let body = match serde_json::from_str::<Value>(&a.text) {
        Ok(mut v) => {
            exchange::scrub_json(&mut v);
            v
        }
        Err(_) => {
            let fp: String = exchange::fingerprint(&a.text).iter().map(|b| format!("{b:02x}")).collect();
            json!({ "text_bytes": a.text.len(), "text_fingerprint": fp })
        }
    };
    json!({ "status": a.status, "body": body })
}

/// What one tick prints: nothing when the answer is the same, the changes otherwise.
pub(super) fn report(prev: Option<&Value>, now: &Value) -> String {
    match prev {
        None => format!("first answer: status {}\n", now["status"]),
        Some(old) => {
            let changes = diff::diff(old, now);
            if changes.is_empty() {
                String::new()
            } else {
                format!("# {} changes\n{}", changes.len(), diff::render_all(&changes, MAX_CHANGES))
            }
        }
    }
}

pub(super) fn read_state(path: &Path) -> Option<Value> {
    serde_json::from_str(&std::fs::read_to_string(path).ok()?).ok()
}

/// Writes a file only the owner can read, through a temporary file, so a cron never reads half of it.
pub(crate) fn write_private(path: &Path, text: &str) -> std::io::Result<()> {
    let tmp = format!("{}.tmp", path.display());
    {
        let mut opts = std::fs::OpenOptions::new();
        opts.write(true).create(true).truncate(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            opts.mode(0o600);
        }
        let mut f = opts.open(&tmp)?;
        f.write_all(text.as_bytes())?;
    }
    std::fs::rename(&tmp, path)
}

/// Where a watch writes: straight to the terminal, or into buffers for the agent tool.
pub(super) struct Sink {
    live: bool,
    text: String,
    notes: Vec<String>,
}

impl Sink {
    fn new(live: bool) -> Sink {
        Sink { live, text: String::new(), notes: Vec::new() }
    }

    fn out(&mut self, s: &str) {
        if s.is_empty() {
            return;
        }
        if self.live {
            print!("{s}");
            let _ = std::io::stdout().flush();
        } else {
            self.text.push_str(s);
        }
    }

    fn note(&mut self, s: &str) {
        if self.live {
            eprintln!("nexo api: {s}");
        } else {
            self.notes.push(s.to_string());
        }
    }
}

/// `nexo api watch`. `sel` is what `--select`, `--when` and `--on-change` asked for (or why they cannot run).
pub async fn watch(
    t: &Target,
    every: Option<&str>,
    times: Option<u32>,
    state: Option<&Path>,
    follow: Option<&str>,
    sel: Result<Option<crate::api_watch::Sel>, String>,
) -> i32 {
    let sel = match sel {
        Ok(s) => s,
        Err(e) => return exit_of(Err(usage(e))),
    };
    let mut sink = Sink::new(true);
    let r = watch_inner(t, every, times, state, follow, sel, false, &mut sink).await;
    exit_of(r.map(|code| Out { text: String::new(), notes: Vec::new(), code }))
}

/// `nexo api watch` as the agent's tool runs it: a bounded poll of a plain endpoint (never a channel), its text and
/// notes returned instead of printed. The caller has bounded `times` and `every` already.
pub async fn watch_out(
    t: &Target,
    every: Option<&str>,
    times: Option<u32>,
    state: Option<&Path>,
    sel: Option<crate::api_watch::Sel>,
) -> Result<Out, Fail> {
    let mut sink = Sink::new(false);
    let code = watch_inner(t, every, times, state, None, sel, true, &mut sink).await?;
    Ok(Out { text: sink.text, notes: sink.notes, code })
}

#[allow(clippy::too_many_arguments)]
pub(super) async fn watch_inner(
    t: &Target,
    every: Option<&str>,
    times: Option<u32>,
    state: Option<&Path>,
    follow: Option<&str>,
    sel: Option<crate::api_watch::Sel>,
    tool: bool,
    sink: &mut Sink,
) -> Result<i32, Fail> {
    if t.via_browser.is_some() {
        return Err(usage("--via-browser is for `call`; a watch cannot hold a browser".to_string()));
    }
    {
        let api = load_map(&t.map)?;
        let key = t.endpoint.trim();
        if let Some(c) = api.channels.iter().find(|c| c.id == key) {
            if tool {
                return Err(usage(
                    "a live channel cannot be watched from the tool: use `nexo api watch --for` yourself".to_string(),
                ));
            }
            return follow_channel(&api, c, t, follow.unwrap_or("60s"), sel.as_ref()).await;
        }
        if follow.is_some() {
            let ids: Vec<&str> = api.channels.iter().take(8).map(|c| c.id.as_str()).collect();
            let list = if ids.is_empty() {
                "the map has no channel".to_string()
            } else {
                format!("channels: {}", ids.join(", "))
            };
            return Err(usage(format!("--for follows a channel of the map, and {key:?} is not one ({list})")));
        }
    }
    let wait = match (every, times) {
        (Some(e), _) => {
            let d = call::duration(e).map_err(usage)?;
            if d < call::MIN_EVERY {
                return Err(usage(format!("--every {e} is too short: the least is {}s", call::MIN_EVERY.as_secs())));
            }
            d
        }
        (None, Some(1)) => Duration::ZERO,
        (None, _) => return Err(usage("--every DURATION is needed (or --times 1 for one call per run)".to_string())),
    };
    if times == Some(0) {
        return Err(usage("--times must be 1 or more".to_string()));
    }
    let p = prepare(t)?;
    let ep = &p.api.endpoints[p.ep];
    let mut s = session(&p, t)?;
    let mut prev = if sel.is_some() { None } else { state.and_then(read_state) };
    let mut prev_pick = sel.as_ref().and_then(|x| x.load());
    let mut n: u32 = 0;
    let mut last_failed: bool;
    loop {
        n += 1;
        match s.once(ep, &p.inputs).await {
            Ok(ans) => {
                if let Some(sl) = &sel {
                    let doc = if ans.status >= 400 {
                        Err(format!("HTTP {}", ans.status))
                    } else {
                        serde_json::from_str::<Value>(&ans.text).map_err(|_| "the answer is not JSON".to_string())
                    };
                    match doc {
                        Err(why) => {
                            last_failed = true;
                            sink.note(&format!("call {n} failed: {why}"));
                        }
                        Ok(mut doc) => {
                            last_failed = false;
                            exchange::scrub_json(&mut doc);
                            let step = sl.step(&doc, prev_pick.as_ref());
                            sink.out(&step.text);
                            for x in &step.notes {
                                sink.note(x);
                            }
                            if let Err(e) = sl.save(&step.picked) {
                                sink.note(&e);
                            }
                            if let Some(a) = &step.alert {
                                sink.out(&format!("{}\n", a.line));
                                if let Some(cmd) = &sl.on_change {
                                    let (cmd, aj, pk) = (cmd.clone(), a.json.clone(), step.picked.clone());
                                    let r = tokio::task::spawn_blocking(move || {
                                        crate::api_watch::run_on_change(&cmd, &aj, &pk)
                                    })
                                    .await
                                    .unwrap_or_else(|e| format!("on-change: {e}"));
                                    sink.out(&format!("{r}\n"));
                                }
                                return Ok(crate::api_watch::EXIT_ALERT);
                            }
                            prev_pick = Some(step.picked);
                        }
                    }
                } else {
                    last_failed = false;
                    let now = answer_value(&ans);
                    sink.out(&report(prev.as_ref(), &now));
                    if let Some(path) = state {
                        let text = serde_json::to_string_pretty(&now).unwrap_or_default();
                        if let Err(e) = write_private(path, &text) {
                            sink.note(&format!("cannot write {}: {e}", path.display()));
                        }
                    }
                    prev = Some(now);
                }
            }
            Err((code, msg)) if code == EXIT_USAGE => return Err((code, msg)),
            Err((_, msg)) => {
                last_failed = true;
                sink.note(&format!("call {n} failed: {msg}"));
            }
        }
        if times.is_some_and(|m| n >= m) {
            break;
        }
        tokio::time::sleep(wait).await;
    }
    Ok(if last_failed { 1 } else { 0 })
}
