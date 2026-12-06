use super::*;

/// Poll one source. A source that panics gives nothing this round and the others carry on.
pub(crate) fn poll_source(s: &mut dyn Source, now: Secs) -> Polled {
    let kind = s.kind();
    let (program, obs) = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| (s.program(), s.poll(now))))
        .unwrap_or_else(|_| (crate::source::EXTERNAL.to_string(), Vec::new()));
    (kind, program, obs)
}

/// Whether a card has run its course.
pub(super) fn leaves(key: &str, e: &Entry, now: Secs, window: Secs, ask: &[String], own_id: bool) -> bool {
    let t = &e.track;
    if e.state == State::Done {
        return now - e.since > DONE_KEEP;
    }
    if let Some(dead) = t.dead_since() {
        return now - dead > DEAD_KEEP;
    }
    let quiet = t.idle_secs(now).map_or(now - e.since, |s| s as Secs);
    match e.source {
        SourceKind::Nexo => key == LOCAL_KEY && own_id && quiet > GHOST_KEEP,
        SourceKind::External => {
            let finished = t.turn_end.as_ref().is_some_and(|(_, tail)| !ends_in_question(tail, ask));
            quiet > if finished { window.min(FINISHED_KEEP) } else { window }
        }
    }
}

/// What a change of a row would show, to tell whether anything moved.
pub(super) type Print = (
    Option<String>,
    Option<String>,
    Option<f64>,
    Option<(Secs, crate::EvKind, u32)>,
    usize,
    Option<(u16, u16)>,
    Option<(u32, u32, Secs)>,
    Option<Secs>,
    Option<(Secs, u32)>,
    (Option<u8>, Option<String>, Option<LaneInfo>),
);

pub(super) fn fingerprint(t: &AgentTrack) -> Print {
    (
        t.last_step.clone(),
        t.name.clone(),
        t.cost_usd,
        t.ribbon.back().map(|e| (e.at, e.kind, e.n)),
        t.inbox.len() * 2 + t.inbox.iter().filter(|m| m.1).count(),
        t.todo,
        t.tests,
        t.retry_until,
        t.tokens.back().copied(),
        (t.ctx_pct, t.goal.clone(), t.lane.clone()),
    )
}

/// Per-minute tokens of the last 24 minutes; events per minute when the session reports no usage.
pub(super) fn spark(t: &AgentTrack, now: Secs) -> Vec<u32> {
    let minute = now.div_euclid(60);
    let mut v = vec![0u32; 24];
    if !t.tokens.is_empty() {
        for (m, n) in &t.tokens {
            let back = minute - m;
            if (0..24).contains(&back) {
                v[(23 - back) as usize] = *n;
            }
        }
    } else {
        for e in &t.ribbon {
            let back = minute - e.at.div_euclid(60);
            if (0..24).contains(&back) {
                v[(23 - back) as usize] += e.n;
            }
        }
    }
    if v.iter().all(|n| *n == 0) {
        v.clear();
    }
    v
}

/// Fold the mail observations of one source into the mail table; true when a row changed.
pub(super) fn fold_mail(mails: &mut BTreeMap<String, MailRow>, o: &crate::Observation) -> bool {
    let (id, stage, bytes) = match &o.kind {
        ObsKind::MsgOut { mail, summary, bytes, to } => {
            (mail.clone().unwrap_or_else(|| external_id(mails, summary, o.at, to)), Stage::Sent, *bytes)
        }
        ObsKind::MsgIn { mail, summary, held, from } => (
            mail.clone().unwrap_or_else(|| external_id(mails, summary, o.at, from)),
            if mail.is_none() {
                Stage::Delivered
            } else if *held {
                Stage::Held
            } else {
                Stage::Sent
            },
            0,
        ),
        ObsKind::MsgStage { mail, stage } => (mail.clone(), *stage, 0),
        _ => return false,
    };
    let is_stage = matches!(o.kind, ObsKind::MsgStage { .. });
    let row = mails.entry(id.clone()).or_insert_with(|| MailRow {
        id: id.clone(),
        from: String::new(),
        to: String::new(),
        summary: String::new(),
        stage,
        at: o.at,
        bytes: 0,
        n: 0,
    });
    let before = row.clone();
    match &o.kind {
        ObsKind::MsgOut { to, summary, .. } => {
            row.from = o.agent_key.clone();
            if row.to.is_empty() || !row.to.contains(['-', '.']) {
                row.to = to.clone();
            }
            row.summary = summary.clone();
        }
        ObsKind::MsgIn { from, summary, .. } => {
            row.to = o.agent_key.clone();
            if row.from.is_empty() {
                row.from = from.clone();
            }
            if row.summary.is_empty() {
                row.summary = summary.clone();
            }
        }
        _ => {}
    }
    if bytes > 0 {
        row.bytes = bytes;
    }
    if !is_stage || row.at == 0 {
        row.at = row.at.min(o.at);
    }
    if row.stage.advances_to(stage) {
        row.stage = stage;
    }
    let changed = *row != before;
    if changed {
        row.n = row.n.saturating_add(1);
    }
    while mails.len() > MAIL_KEEP {
        let Some(oldest) = mails.values().min_by_key(|m| m.at).map(|m| m.id.clone()) else { break };
        mails.remove(&oldest);
    }
    changed
}

/// An id for a mail another program's log tells of: the out and the in of one message, seen within 30 s with
/// the same summary, get the same id.
pub(super) fn external_id(mails: &BTreeMap<String, MailRow>, summary: &str, at: Secs, _peer: &str) -> String {
    let h = input_hash(summary);
    if let Some(m) =
        mails.values().find(|m| m.id.starts_with("x-") && input_hash(&m.summary) == h && (m.at - at).abs() <= 30)
    {
        return m.id.clone();
    }
    format!("x-{h:x}-{at}")
}

/// The name a card shows: the session's name, else its folder, else the start of its key.
pub fn display_name(t: &AgentTrack) -> String {
    if let Some(n) = t.name.as_deref().filter(|n| !n.is_empty()) {
        return n.to_string();
    }
    if let Some(f) = t.cwd.as_deref().and_then(|c| Path::new(c).file_name()).and_then(|f| f.to_str()) {
        return f.to_string();
    }
    t.key.chars().take(8).collect()
}

/// Nexo sessions first, then by name; a sub-agent follows its parent.
pub fn order(rows: &mut Vec<AgentRow>) {
    rows.sort_by(|a, b| {
        (a.source, a.program.to_lowercase(), a.name.to_lowercase(), &a.key).cmp(&(
            b.source,
            b.program.to_lowercase(),
            b.name.to_lowercase(),
            &b.key,
        ))
    });
    let mut out: Vec<AgentRow> = Vec::with_capacity(rows.len());
    let mut rest: Vec<AgentRow> = std::mem::take(rows);
    let (kids, tops): (Vec<AgentRow>, Vec<AgentRow>) = rest.drain(..).partition(|r| r.parent.is_some());
    let mut kids = kids;
    for top in tops {
        let key = top.key.clone();
        out.push(top);
        let (mine, other): (Vec<AgentRow>, Vec<AgentRow>) =
            kids.drain(..).partition(|k| k.parent.as_deref() == Some(&key));
        out.extend(mine);
        kids = other;
    }
    out.extend(kids);
    *rows = out;
}
