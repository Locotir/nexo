//! Sending: the limits checked, then the mail written into the peer's inbox.

use super::*;

impl Mailbox {
    /// Writes `text` into the inbox of the session `to` names. `summary` None: the first line of the text.
    /// The error is written for the model to read. Only a failed send of the person's (`/msg`) is also an
    /// event for the screen: a model's comes back to it as its tool result.
    pub fn send(&self, to: &str, text: &str, summary: Option<&str>, kind: FromKind) -> Result<Mail, String> {
        let r = self.send_inner(to, text, summary, kind);
        if let (Err(reason), FromKind::Person) = (&r, kind) {
            let mut s = self.lock();
            Mailbox::push_event(&mut s, AgentEvent::MailFailed { to: to.to_string(), reason: reason.clone() });
        }
        r
    }

    fn send_inner(&self, to: &str, text: &str, summary: Option<&str>, kind: FromKind) -> Result<Mail, String> {
        if self.id().is_empty() {
            return Err("Not sent: this session is not ready yet".into());
        }
        if text.trim().is_empty() {
            return Err("Not sent: the message is empty".into());
        }
        if text.len() > MAIL_MAX_BYTES {
            return Err(format!("Not sent: too big ({} > {MAIL_MAX_BYTES} bytes)", text.len()));
        }
        let peer = self.resolve(to)?;
        let now = self.now();
        let inbox = self.root.join(&peer.id).join("inbox");
        let waiting = fs::read_dir(&inbox)
            .map(|rd| rd.flatten().filter(|e| e.path().extension().is_some_and(|x| x == "json")).count())
            .unwrap_or(0);
        if waiting >= INBOX_MAX {
            return Err(format!("Not sent: inbox of \"{}\" is full", peer.name));
        }
        let clean = redact(text).into_owned();
        // masking can make a text longer, and the receiver drops what is over the cap: judge what travels
        if clean.len() > MAIL_MAX_BYTES {
            return Err(format!(
                "Not sent: too big once secrets are masked ({} > {MAIL_MAX_BYTES} bytes)",
                clean.len()
            ));
        }
        let th = text_hash(&clean);
        let mut reply_to = None;
        {
            let mut s = self.lock();
            if kind == FromKind::Agent {
                // identical text to the same session within a minute
                s.repeats.retain(|_, t| now - *t < REPEAT_MS);
                if s.repeats.contains_key(&(peer.id.clone(), th)) {
                    return Err(format!("Not sent: the same message went to \"{}\" less than a minute ago", peer.name));
                }
                // 20 sends an hour
                while s.hourly.front().is_some_and(|t| now - *t >= 3_600_000) {
                    s.hourly.pop_front();
                }
                if s.hourly.len() >= HOURLY_MAX {
                    let wait = (s.hourly.front().map_or(0, |t| 3_600_000 - (now - *t)) + 999) / 1000;
                    return Err(format!(
                        "Not sent: {HOURLY_MAX} messages in the last hour, retry in {wait} s; batch your messages"
                    ));
                }
                // reply chains: back and forth with this session
                if let Some((last, at)) = s.last_from.get(&peer.id).cloned() {
                    if now - at < CHAIN_MS {
                        let mut depth = 1;
                        let mut cur = last.clone();
                        while let Some((Some(prev), at2)) = s.chain.get(&cur).cloned() {
                            if now - at2 >= CHAIN_MS || depth > CHAIN_MAX + 2 {
                                break;
                            }
                            depth += 1;
                            cur = prev;
                        }
                        if depth > CHAIN_MAX {
                            return Err(format!(
                                "Not sent: this is a long back and forth with \"{}\" ({depth} replies in a row); wait for the person",
                                peer.name
                            ));
                        }
                        reply_to = Some(last);
                    }
                }
                // the bucket for this recipient
                let b = s.buckets.entry(peer.id.clone()).or_default();
                if !b.started {
                    b.tokens = BURST;
                    b.started = true;
                } else {
                    b.tokens = (b.tokens + (now - b.at).max(0) as f64 / 60_000.0 * PER_MIN).min(BURST);
                }
                b.at = now;
                if b.tokens < 1.0 {
                    let wait = ((1.0 - b.tokens) / PER_MIN * 60.0).ceil() as i64;
                    return Err(format!("Not sent: rate limit, retry in {wait} s; batch your messages"));
                }
                b.tokens -= 1.0;
                s.hourly.push_back(now);
                s.repeats.insert((peer.id.clone(), th), now);
            }
        }
        let mail = Mail {
            v: MAIL_VERSION,
            id: new_id(now),
            from: self.me(),
            from_kind: kind,
            to: peer.id.clone(),
            summary: summary_of(&clean, summary),
            text: clean,
            at: now,
            reply_to,
        };
        let body = serde_json::to_vec(&mail).map_err(|e| format!("Not sent: {e}"))?;
        let path = inbox.join(format!("{now:013}-{}.json", mail.id));
        write_atomic(&path, &body).map_err(|e| format!("Not sent: {e}"))?;
        let rec = SentRec {
            id: mail.id.clone(),
            from: self.id(),
            from_name: mail.from.name.clone(),
            to: peer.id.clone(),
            to_name: peer.name.clone(),
            summary: mail.summary.clone(),
            bytes: mail.text.len(),
            at: now,
            reply_to: mail.reply_to.clone(),
        };
        self.append_ledger(&rec);
        let mut s = self.lock();
        s.sent.insert(mail.id.clone(), (peer.id.clone(), Stage::Sent));
        s.chain.insert(mail.id.clone(), (mail.reply_to.clone(), now));
        Mailbox::push_event(
            &mut s,
            AgentEvent::MailSent {
                id: mail.id.clone(),
                to: peer.id,
                to_name: peer.name,
                summary: mail.summary.clone(),
                bytes: mail.text.len(),
            },
        );
        Ok(mail)
    }
}
