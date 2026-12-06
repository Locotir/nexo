//! Receiving: receipts, held mail, and the housekeeping round that reads the inbox.

use super::*;

impl Mailbox {
    /// Tells the sender's side how far a mail got: an empty file `receipts/<mail id>.<stage>` in the sender's folder.
    pub fn receipt(&self, mail: &Mail, stage: Stage) {
        if !safe_id(&mail.from.id) || !safe_id(&mail.id) {
            return;
        }
        let d = self.root.join(&mail.from.id).join("receipts");
        if make_dir(&d).is_ok() {
            let _ = write_atomic(&d.join(format!("{}.{}", mail.id, stage.label())), b"");
        }
    }

    /// The loop accepted a delivery: receipts go out and the host hears `MailDelivered`.
    pub fn delivered(&self, mails: &[Mail]) -> AgentEvent {
        for m in mails {
            self.receipt(m, Stage::Delivered);
        }
        AgentEvent::MailDelivered { ids: mails.iter().map(|m| m.id.clone()).collect() }
    }

    /// The model began answering the turn that carried these mails.
    pub fn read(&self, mails: &[Mail]) -> AgentEvent {
        for m in mails {
            self.receipt(m, Stage::Read);
        }
        AgentEvent::MailRead { ids: mails.iter().map(|m| m.id.clone()).collect() }
    }

    /// Mails that wait for the person's approval.
    pub fn held(&self) -> Vec<Mail> {
        self.lock().held.iter().map(|(m, _, _)| m.clone()).collect()
    }

    /// Mails accepted and waiting for the session to be idle.
    pub fn waiting(&self) -> usize {
        self.lock().ready.len()
    }

    /// The person decides on a held mail (by id or id prefix): accepted ones join the queue, the others are refused.
    pub fn decide(&self, id: &str, accept: bool) -> bool {
        let mut s = self.lock();
        let Some(i) = s.held.iter().position(|(m, _, _)| m.id == id || (id.len() >= 4 && m.id.starts_with(id))) else {
            return false;
        };
        let (m, p, _) = s.held.remove(i);
        drop(s);
        if accept {
            self.lock().ready.push_back((m, p));
        } else {
            self.receipt(&m, Stage::Refused);
            self.archive(&p);
        }
        true
    }

    fn archive(&self, path: &Path) {
        if let Some(n) = path.file_name() {
            let _ = fs::rename(path, self.dir().join("done").join(n));
        }
    }

    /// One round of housekeeping, to run about once a second: beat, read the inbox (at most eight files),
    /// expire held mail, collect receipts for mail sent here, and, when the host said idle, take the mails to deliver.
    pub fn tick(&self) -> Tick {
        if self.id().is_empty() {
            return Tick::default();
        }
        let now = self.now();
        let (beat, purge) = {
            let s = self.lock();
            (now - s.last_beat >= BEAT_MS, now - s.last_purge >= 10 * 60_000)
        };
        if beat {
            self.write_session(now);
        }
        if purge {
            self.lock().last_purge = now;
            self.purge(now);
        }
        self.poll_inbox(now);
        self.expire(now);
        self.poll_receipts();
        let mut deliver = Vec::new();
        let dir = self.dir();
        {
            let mut s = self.lock();
            if s.idle && !s.ready.is_empty() {
                let mut bytes = 0;
                while let Some((m, _)) = s.ready.front() {
                    if deliver.len() >= DELIVER_MAX || (bytes > 0 && bytes + m.text.len() > DELIVER_BYTES) {
                        break;
                    }
                    bytes += m.text.len();
                    let Some((m, p)) = s.ready.pop_front() else { break };
                    // the file leaving the inbox is the claim: another process on the same session got it first
                    if !claim(&dir, &p) {
                        continue;
                    }
                    s.chain.insert(m.id.clone(), (m.reply_to.clone(), now));
                    s.last_from.insert(m.from.id.clone(), (m.id.clone(), now));
                    deliver.push(m);
                }
                if !deliver.is_empty() {
                    s.idle = false;
                }
            }
        }
        Tick { events: self.drain_events(), deliver }
    }

    fn poll_inbox(&self, now: i64) {
        let Ok(rd) = fs::read_dir(self.dir().join("inbox")) else { return };
        let mut names: Vec<(String, PathBuf)> = rd
            .flatten()
            .filter_map(|e| {
                let n = e.file_name().to_string_lossy().to_string();
                (n.ends_with(".json") && !n.starts_with('.')).then(|| (n, e.path()))
            })
            .collect();
        names.sort();
        let fresh: Vec<(String, PathBuf)> = {
            let s = self.lock();
            names.into_iter().filter(|(n, _)| !s.seen.contains(n)).take(POLL_MAX).collect()
        };
        for (name, path) in fresh {
            self.lock().seen.insert(name.clone());
            let mail = fs::read_to_string(&path).ok().and_then(|t| serde_json::from_str::<Mail>(&t).ok()).filter(|m| {
                m.v == MAIL_VERSION
                    && m.to == self.id()
                    && safe_id(&m.id)
                    && safe_id(&m.from.id)
                    && m.text.len() <= MAIL_MAX_BYTES
            });
            let Some(mut mail) = mail else {
                let _ = fs::rename(&path, self.dir().join("bad").join(&name));
                continue;
            };
            mail.summary = summary_of(&mail.text, Some(&mail.summary));
            let (bypass, policy) = {
                let s = self.lock();
                (s.bypass, s.inbound.unwrap_or_default())
            };
            let verdict = policy.verdict(bypass, mail.from.bypass, mail.from_kind);
            let mut s = self.lock();
            s.chain.insert(mail.id.clone(), (mail.reply_to.clone(), now));
            match verdict {
                Verdict::Refuse => {
                    drop(s);
                    self.receipt(&mail, Stage::Refused);
                    self.archive(&path);
                }
                Verdict::Hold => {
                    Mailbox::push_event(
                        &mut s,
                        AgentEvent::MailArrived {
                            id: mail.id.clone(),
                            from: mail.from.id.clone(),
                            from_name: mail.from.name.clone(),
                            summary: mail.summary.clone(),
                            held: true,
                        },
                    );
                    s.held.push((mail.clone(), path, now));
                    drop(s);
                    self.receipt(&mail, Stage::Held);
                }
                Verdict::Accept => {
                    Mailbox::push_event(
                        &mut s,
                        AgentEvent::MailArrived {
                            id: mail.id.clone(),
                            from: mail.from.id.clone(),
                            from_name: mail.from.name.clone(),
                            summary: mail.summary.clone(),
                            held: false,
                        },
                    );
                    s.ready.push_back((mail, path));
                }
            }
        }
    }

    fn expire(&self, now: i64) {
        let gone: Vec<(Mail, PathBuf)> = {
            let mut s = self.lock();
            let mut keep = Vec::new();
            let mut gone = Vec::new();
            for (m, p, at) in std::mem::take(&mut s.held) {
                if now - at >= HOLD_MS {
                    gone.push((m, p));
                } else {
                    keep.push((m, p, at));
                }
            }
            s.held = keep;
            gone
        };
        for (m, p) in gone {
            self.receipt(&m, Stage::Expired);
            self.archive(&p);
        }
    }

    /// Reads the receipts of mail sent from here; every step forward becomes a `MailStage` event.
    fn poll_receipts(&self) {
        let Ok(rd) = fs::read_dir(self.dir().join("receipts")) else { return };
        let mut found: HashMap<String, Stage> = HashMap::new();
        for e in rd.flatten() {
            let n = e.file_name().to_string_lossy().to_string();
            let Some((id, st)) = n.rsplit_once('.') else { continue };
            let Some(stage) = Stage::parse(st) else { continue };
            let slot = found.entry(id.to_string()).or_insert(stage);
            if stage.rank() > slot.rank() {
                *slot = stage;
            }
        }
        let mut s = self.lock();
        let mut ev = Vec::new();
        for (id, stage) in found {
            if let Some((_, cur)) = s.sent.get_mut(&id) {
                if cur.advances_to(stage) {
                    *cur = stage;
                    ev.push(AgentEvent::MailStage { id, stage });
                }
            }
        }
        ev.sort_by_key(|e| match e {
            AgentEvent::MailStage { id, .. } => id.clone(),
            _ => String::new(),
        });
        for e in ev {
            Mailbox::push_event(&mut s, e);
        }
    }

    pub(super) fn purge(&self, now: i64) {
        if let Ok(rd) = fs::read_dir(self.dir().join("done")) {
            for e in rd.flatten() {
                if age_ms(&e.path(), now) > KEEP_MS {
                    let _ = fs::remove_file(e.path());
                }
            }
        }
        if let Ok(rd) = fs::read_dir(self.dir().join("receipts")) {
            for e in rd.flatten() {
                if age_ms(&e.path(), now) > KEEP_MS {
                    let _ = fs::remove_file(e.path());
                }
            }
        }
        let live: HashSet<String> = self.peers().into_iter().map(|p| p.id).collect();
        if let Ok(rd) = fs::read_dir(&self.root) {
            for e in rd.flatten() {
                let sid = e.file_name().to_string_lossy().to_string();
                if live.contains(&sid) {
                    continue;
                }
                // A session that never closed cleanly leaves its heartbeat behind. Once it is a day old and
                // its process is gone it only costs every later scan a read and a parse; the mail stays and a
                // session that resumes writes the file again on its next beat.
                let beat = e.path().join("session.json");
                if age_ms(&beat, now) > KEEP_MS && !fs::read_to_string(&beat).is_ok_and(|t| beat_process_alive(&t)) {
                    let _ = fs::remove_file(&beat);
                }
                if let Ok(files) = fs::read_dir(e.path().join("inbox")) {
                    for f in files.flatten() {
                        if age_ms(&f.path(), now) > KEEP_MS {
                            let _ = fs::remove_file(f.path());
                        }
                    }
                }
            }
        }
    }
}

/// Whether the heartbeat text names a process that still exists; text that is not a heartbeat names none.
fn beat_process_alive(text: &str) -> bool {
    serde_json::from_str::<SessionFile>(text).is_ok_and(|f| pid_alive(f.pid))
}

/// An accepted mail leaves the inbox for `done/` when it is handed over. False when the file was already gone:
/// someone else (a second process on the same session) took it, and handing it over again would repeat it.
fn claim(dir: &Path, path: &Path) -> bool {
    let Some(n) = path.file_name() else { return true };
    match fs::rename(path, dir.join("done").join(n)) {
        Err(e) => e.kind() != std::io::ErrorKind::NotFound,
        Ok(()) => true,
    }
}
