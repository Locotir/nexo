//! Process-wide values the binary sets once and the interface reads: the mailbox, the
//! supervision options and the `[voice]` settings.

static SUPERVISE: std::sync::OnceLock<nexo_supervise::Options> = std::sync::OnceLock::new();
static MAILBOX: std::sync::OnceLock<std::sync::Arc<nexo_core::mailbox::Mailbox>> = std::sync::OnceLock::new();
static VOICE: std::sync::OnceLock<nexo_core::config::VoiceConfig> = std::sync::OnceLock::new();

/// The mailbox of this process: the interface polls it, hands its deliveries to the agent and shows what
/// it brings. Unset (as in tests, or with mail off), nothing is polled.
/// The session file is written by a thread of its own from then on: the thread that draws never waits on the disk.
pub fn set_mailbox(m: std::sync::Arc<nexo_core::mailbox::Mailbox>) {
    let _ = m.write_behind();
    let _ = MAILBOX.set(m);
}

pub(crate) fn mailbox() -> Option<std::sync::Arc<nexo_core::mailbox::Mailbox>> {
    MAILBOX.get().cloned()
}

/// Where `/panel` keeps its audit log and listens for hooks. Unset (as in tests), it writes nothing and
/// listens nowhere.
pub fn set_supervise_options(o: nexo_supervise::Options) {
    let _ = SUPERVISE.set(o);
}

pub(crate) fn supervise_options() -> nexo_supervise::Options {
    SUPERVISE.get().cloned().unwrap_or_default()
}

/// The `[voice]` settings `/voice` uses. Unset (as in tests), no model is known.
pub fn set_voice(c: nexo_core::config::VoiceConfig) {
    let _ = VOICE.set(c);
}

pub(crate) fn voice() -> nexo_core::config::VoiceConfig {
    VOICE.get().cloned().unwrap_or_default()
}
