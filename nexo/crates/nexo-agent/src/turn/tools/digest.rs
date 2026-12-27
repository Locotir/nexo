//! The reader's notes on a long tool output.

use super::*;

/// With `[context] reader_at`, the notes a separate reader request takes from a long output (from the
/// whole file, when the call printed part of one), in the form the session gets them; None when the
/// output is short, too long for one request, or the reader failed (then the output goes as it is).
pub(super) async fn digest(
    state: &Shared,
    events: &EventTx,
    name: &str,
    args: &Value,
    file: Option<(PathBuf, String)>,
    out: &ToolOutput,
    cancel: &CancellationToken,
) -> Option<String> {
    let (ask, client, target, retries, temperature) = {
        let st = state.lock().await;
        let at = st.config.context.reader_at;
        if at == 0 || out.content.len() as u64 / 4 <= at {
            return None;
        }
        let whole = file.and_then(|(path, shown)| {
            let text = std::fs::read_to_string(&path).ok()?;
            let text = nexo_core::secrets::Carried::of(args).hide(&text).into_owned();
            let lines = text.lines().count();
            (text.len() <= reader::MATERIAL_CHARS)
                .then(|| (format!("{shown}, whole file, {lines} lines"), reader::numbered(&text, 1)))
        });
        let (label, material) = match whole {
            Some(w) => w,
            None if out.content.len() <= reader::MATERIAL_CHARS => {
                (format!("output of {}", summary_of(&st.tools, name, args)), reader::numbered(&out.content, 1))
            }
            None => return None,
        };
        let ask = reader::Ask::from_history(&st.history, label, material);
        if let Some(notes) = st.digests.get(&ask.key()) {
            return Some(reader::shown(&ask.label, notes));
        }
        let (retries, temperature) = (st.config.agent.retries, st.config.agent.temperature);
        (ask, st.client.clone(), st.target.clone(), retries, temperature)
    };
    let done = tokio::select! {
        r = reader::read(&*client, &target, retries, temperature, &ask) => r,
        _ = cancel.cancelled() => return None,
    };
    let mut st = state.lock().await;
    match done {
        Ok((notes, usage, model)) => {
            add_usage(&mut st, events, &model, usage, Usage::default(), UsageKind::Reader);
            st.digests.insert(ask.key(), notes.clone());
            Some(reader::shown(&ask.label, &notes))
        }
        Err(e) => {
            notice(events, Level::Warn, format!("{e}; the output goes as it is"));
            None
        }
    }
}
