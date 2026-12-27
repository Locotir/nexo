//! The context policy's state saved next to the session (`context::saved`): read before the first view of a
//! resumed session, and written when a turn ends and at the exit, so that entering an old session does not
//! rebuild that state from the whole history.

use super::*;

use crate::context::saved;

/// The session's file, when this nexo writes it: not for a session kept nowhere or one another nexo took over.
fn session_file(st: &State) -> Option<PathBuf> {
    let p = st.session.path();
    (!p.as_os_str().is_empty() && !st.session.is_lost()).then(|| p.to_path_buf())
}

/// Messages from which rebuilding the curator's state takes seconds (about 2,000 of them a second).
const LONG_REBUILD: usize = 10_000;

/// What the person is told before a long session is read again, or `None` when it is short or its state fits the
/// curator's settings `spec`.
fn rebuild_notice(messages: usize, spec: &str, saved: Option<&[u8]>) -> Option<String> {
    if messages < LONG_REBUILD || saved.is_some_and(|b| nexo_race::snapshot::Header::fits(b, spec, messages)) {
        return None;
    }
    Some(format!(
        "reading this long session again ({messages} messages): no saved state fits it · this can take a minute"
    ))
}

/// Said before the first view of a session that starts from `saved`, or from its history alone (a fork).
pub(super) fn tell_rebuild(st: &State, saved: Option<&[u8]>) {
    if st.policy.name() != "curator" {
        return;
    }
    let spec = st.policy.spec().unwrap_or_default();
    if let Some(n) = rebuild_notice(st.history.len(), &spec, saved) {
        notice(&st.events, Level::Info, n);
    }
}

/// Before the first view of a resumed session: the policy starts from the state saved with it, when there is one.
pub(super) fn load(st: &mut State) {
    if let Some(p) = session_file(st) {
        saved::sweep(&p);
    }
    if let Some(path) = session_file(st) {
        if st.policy.name() != "curator" {
            if let Some(bytes) = saved::read(&path) {
                st.policy.restore(bytes);
            }
            return;
        }
        let mut candidates = saved::read(&path).into_iter().collect::<Vec<_>>();
        candidates.extend(saved::compaction_candidates(&path).into_iter().rev());
        // With no competing compaction, the first view already validates the snapshot
        // against the history and falls back to replay. Don't restore it twice.
        if candidates.len() <= 1 {
            let only = candidates.pop();
            tell_rebuild(st, only.as_deref());
            if let Some(bytes) = only {
                st.policy.restore(bytes);
            }
            return;
        }
        // A late background writer may have replaced the ordinary snapshot with an older one.
        // Prefer the compatible state that covers most of the current history; on a tie the
        // prepared compaction state wins because it contains the rules from the removed prefix.
        let best = candidates
            .into_iter()
            .filter(|b| st.policy.accepts_snapshot(b, &st.history))
            .max_by_key(|b| nexo_race::snapshot::Header::read(b).map(|h| h.covered).unwrap_or(0));
        tell_rebuild(st, best.as_deref());
        if let Some(bytes) = best {
            st.policy.restore(bytes);
        }
    }
}

/// When a turn has ended: the policy's state is copied under the lock and written on a thread of its own, at
/// most one at a time, and only when the history grew since the last one.
pub(super) fn save_in_background(st: &mut State, writing: &mut Option<std::thread::JoinHandle<std::io::Result<()>>>) {
    if writing.as_ref().is_some_and(|h| !h.is_finished()) {
        return;
    }
    if let Some(h) = writing.take() {
        if !matches!(h.join(), Ok(Ok(()))) {
            st.policy.save_failed();
        }
    }
    let Some(path) = session_file(st) else { return };
    if let Some(job) = st.policy.save() {
        *writing = saved::write_in_background(path, job);
        if writing.is_none() {
            st.policy.save_failed();
        }
    }
}

/// At the exit: the write a turn left running ends first, then the last state is written.
pub(super) fn save_now(st: &mut State, writing: &mut Option<std::thread::JoinHandle<std::io::Result<()>>>) {
    if let Some(h) = writing.take() {
        if !matches!(h.join(), Ok(Ok(()))) {
            st.policy.save_failed();
        }
    }
    let Some(path) = session_file(st) else { return };
    if let Some(job) = st.policy.save() {
        if saved::write(&path, job).is_err() {
            st.policy.save_failed();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use nexo_core::message::Message;

    fn state_of(messages: &[Message]) -> Vec<u8> {
        let mut cur = nexo_race::Race::new("").unwrap();
        let values: Vec<_> = messages.iter().map(|m| serde_json::to_value(m).unwrap()).collect();
        cur.view_with_prefix(0, &values, 0, 0.0).unwrap();
        let hashes: Vec<_> = values.iter().map(nexo_race::snapshot::message_hash).collect();
        cur.save(1, nexo_race::snapshot::history_hash(&hashes[..cur.covered()])).encode()
    }

    #[test]
    fn only_a_long_session_without_a_usable_state_is_announced() {
        let good = state_of(&[Message::user("one"), Message::assistant("two")]);
        let mut other = good.clone();
        other[8] ^= 1; // the build that saved it
        assert!(rebuild_notice(LONG_REBUILD, "", Some(&good)).is_none(), "its state can be read");
        assert!(rebuild_notice(LONG_REBUILD - 1, "", Some(&other)).is_none(), "a short one takes no time");
        assert!(rebuild_notice(LONG_REBUILD - 1, "", None).is_none());
        assert!(rebuild_notice(LONG_REBUILD, "protect_turns=3", Some(&good)).is_some(), "saved with other settings");
        let cut = &good[..good.len() - 1];
        for saved in [None, Some(other.as_slice()), Some(b"cut".as_slice()), Some(cut)] {
            let said = rebuild_notice(LONG_REBUILD, "", saved).expect("the wait is announced");
            assert!(said.contains("10000 messages"), "{said}");
        }
    }
}
