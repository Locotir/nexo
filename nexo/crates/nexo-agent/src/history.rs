//! The conversation the loop keeps, with what is asked of it on every request kept as it changes.
//!
//! Every change other than an append (a cut, a clear, a replacement, an edit through
//! [`History::edit`]) takes a new `version` from a counter shared by all histories, so
//! `(len, version)` equal to what a reader saw before means only appends happened since.
//! The size of each message is stored, so the token and byte totals of the whole history or of a
//! tail are sums of numbers, not a serialization of the messages. Any doubt: recompute.

use std::ops::Deref;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;

use nexo_core::message::{latest_person, message_tokens, reasoning_tokens, Message};

static VERSIONS: AtomicU64 = AtomicU64::new(1);

fn next_version() -> u64 {
    VERSIONS.fetch_add(1, Ordering::Relaxed)
}

/// The bytes of a message as the model API sees it (its JSON).
pub fn size_of(m: &Message) -> u64 {
    // Don't materialize a second copy of every image on each replay worker.
    struct Count(u64);
    impl std::io::Write for Count {
        fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
            self.0 += buf.len() as u64;
            Ok(buf.len())
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }
    let mut count = Count(0);
    serde_json::to_writer(&mut count, m).map(|()| count.0).unwrap_or(0)
}

fn sizes(m: &Message) -> (u64, u64, u64) {
    (size_of(m), message_tokens(m), reasoning_tokens(m))
}

/// The messages of the last request with the JSON length of each, to tell how much of the next one
/// repeats it (the provider's cache) and to count the bytes of the next without serializing what repeats.
#[derive(Default)]
pub struct Sent {
    messages: Vec<Message>,
    sizes: Vec<u64>,
}

impl Sent {
    pub fn messages(&self) -> &[Message] {
        &self.messages
    }

    pub fn is_empty(&self) -> bool {
        self.messages.is_empty()
    }

    pub fn clear(&mut self) {
        self.messages.clear();
        self.sizes.clear();
    }

    /// Compare a prospective view without changing the last request.
    pub fn compare(&self, view: &[Message]) -> (usize, u64) {
        let same = self.messages.iter().zip(view).take_while(|(a, b)| a == b).count();
        let bytes = self.sizes[..same].iter().sum::<u64>() + view[same..].iter().map(size_of).sum::<u64>();
        (same, bytes)
    }

    /// Takes `view` as the request just made. Returns how many of its first messages equal those of the
    /// request before, and the JSON bytes of all of `view`. Only the messages after that part are copied
    /// and measured; each size was taken from a message equal to the one in `view` now.
    pub fn follow(&mut self, view: &[Message]) -> (usize, u64) {
        let same = self.messages.iter().zip(view).take_while(|(a, b)| a == b).count();
        self.messages.truncate(same);
        self.sizes.truncate(same);
        for m in &view[same..] {
            self.sizes.push(size_of(m));
            self.messages.push(m.clone());
        }
        (same, self.sizes.iter().sum())
    }
}

#[derive(Default)]
pub struct History {
    messages: Arc<Vec<Message>>,
    /// The JSON length, the `message_tokens` and the `reasoning_tokens` of each message.
    sizes: Vec<(u64, u64, u64)>,
    bytes: u64,
    /// The sum of each message's `message_tokens`; `estimate_tokens` adds the opaque reasoning that
    /// follows the latest person message (see `tokens_from`).
    tokens: u64,
    version: u64,
}

impl Deref for History {
    type Target = Vec<Message>;
    fn deref(&self) -> &Vec<Message> {
        &self.messages
    }
}

impl History {
    #[cfg(test)]
    pub fn new(messages: Vec<Message>) -> History {
        let mut h = History::default();
        h.replace(messages);
        h
    }

    /// Changes whenever the history changed in any way other than appends.
    pub fn version(&self) -> u64 {
        self.version
    }

    pub fn push(&mut self, m: Message) {
        let s = sizes(&m);
        self.sizes.push(s);
        self.bytes += s.0;
        self.tokens += s.1;
        Arc::make_mut(&mut self.messages).push(m);
    }

    pub fn truncate(&mut self, len: usize) {
        if len >= self.messages.len() {
            return;
        }
        Arc::make_mut(&mut self.messages).truncate(len);
        self.sizes.truncate(len);
        self.version = next_version();
        self.totals();
    }

    pub fn clear(&mut self) {
        self.replace(Vec::new());
    }

    pub fn replace(&mut self, messages: Vec<Message>) {
        self.replace_shared(Arc::new(messages));
    }

    pub fn replace_shared(&mut self, messages: Arc<Vec<Message>>) {
        // Each size serializes a whole message. Keep the order, but share long replays
        // across a bounded number of workers before publishing the new totals.
        let workers = std::thread::available_parallelism().map_or(1, |n| n.get().min(8));
        self.sizes = if messages.len() < 4096 || workers == 1 {
            messages.iter().map(sizes).collect()
        } else {
            std::thread::scope(|scope| {
                let chunks: Vec<_> = messages
                    .chunks(messages.len().div_ceil(workers))
                    .map(|part| scope.spawn(|| part.iter().map(sizes).collect::<Vec<_>>()))
                    .collect();
                chunks.into_iter().flat_map(|h| h.join().unwrap()).collect()
            })
        };
        self.messages = messages;
        self.version = next_version();
        self.totals();
    }

    /// Any other change, made on the messages themselves.
    #[cfg(test)]
    pub fn edit<R>(&mut self, f: impl FnOnce(&mut Vec<Message>) -> R) -> R {
        let r = f(Arc::make_mut(&mut self.messages));
        self.sizes = self.messages.iter().map(sizes).collect();
        self.version = next_version();
        self.totals();
        r
    }

    fn totals(&mut self) {
        self.bytes = self.sizes.iter().map(|s| s.0).sum();
        self.tokens = self.sizes.iter().map(|s| s.1).sum();
    }

    /// Same as `estimate_tokens(&history)`.
    pub fn tokens(&self) -> u64 {
        self.tokens + self.reasoning_from(0)
    }

    /// Same as `estimate_tokens(&history[from..])`.
    pub fn tokens_from(&self, from: usize) -> u64 {
        let from = from.min(self.sizes.len());
        self.sizes[from..].iter().map(|s| s.1).sum::<u64>() + self.reasoning_from(from)
    }

    /// The opaque reasoning tokens of `history[from..]` that follow its latest person message.
    fn reasoning_from(&self, from: usize) -> u64 {
        let from = from.min(self.sizes.len());
        let start = from + latest_person(&self.messages[from..]).map_or(0, |i| i + 1);
        self.sizes[start..].iter().map(|s| s.2).sum()
    }

    /// The `message_tokens` of message `i`, as stored when it came in.
    pub fn message_tokens_at(&self, i: usize) -> u64 {
        self.sizes[i].1
    }

    /// The JSON bytes of the whole history.
    pub fn bytes(&self) -> u64 {
        self.bytes
    }

    /// The messages, shared so a caller copies them after dropping the session lock. A later
    /// mutation copies the vec for itself; this Arc keeps the messages as they are now.
    pub fn shared(&self) -> Arc<Vec<Message>> {
        Arc::clone(&self.messages)
    }

    /// The shared messages together with `version`, so caches can tell append-only growth from rewrites.
    pub fn shared_versioned(&self) -> (Arc<Vec<Message>>, u64) {
        (Arc::clone(&self.messages), self.version)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use nexo_core::message::estimate_tokens;

    #[test]
    fn byte_count_includes_escapes_and_inline_media() {
        use nexo_core::{ImageSource, Part};
        let mut m = Message::user("é\n\t\"\\");
        m.content.push(Part::Image {
            source: ImageSource::Base64 { media_type: "image/png".into(), data: "AAAA".repeat(65536).into() },
        });
        assert_eq!(size_of(&m), serde_json::to_vec(&m).unwrap().len() as u64);
    }

    fn msg(i: usize) -> Message {
        Message::user("x".repeat(i % 37 + i))
    }

    /// A message with a picture, one with signed reasoning and one whose output is masked: what is not plain text.
    fn not_text() -> [Message; 3] {
        use nexo_core::{ImageSource, Part, Role};
        let mut picture = Message::user("what is this");
        picture.content.push(Part::Image {
            source: ImageSource::Base64 { media_type: "image/png".into(), data: "AAAA".repeat(4096).into() },
        });
        let thought = Message::new(
            Role::Assistant,
            vec![
                Part::Reasoning {
                    text: "look at it".into(),
                    signature: Some("sig".repeat(400)),
                    encrypted: None,
                    model: Some("m1".into()),
                },
                Part::RedactedReasoning { data: "data".repeat(400), model: Some("m1".into()) },
                Part::ToolCall { id: "c1".into(), name: "read".into(), args: serde_json::json!({"path": "a"}) },
            ],
        );
        let stub = "[curator] m00002 (read a, ~1200t, older tool output; recall m00002)";
        let masked = Message::tool_results(vec![Part::tool_result("c1", stub, false)]);
        assert!(reasoning_tokens(&thought) > 0, "the reasoning counts apart");
        [picture, thought, masked]
    }

    fn exact(h: &History) {
        assert_eq!(h.tokens(), estimate_tokens(h));
        assert_eq!(h.bytes(), h.iter().map(size_of).sum::<u64>());
        for (i, m) in h.iter().enumerate() {
            assert_eq!(h.message_tokens_at(i), message_tokens(m));
        }
        for from in 0..=h.len() + 3 {
            assert_eq!(h.tokens_from(from), estimate_tokens(&h[from.min(h.len())..]));
        }
    }

    #[test]
    fn totals_follow_every_kind_of_change() {
        let mut h = History::new((0..10).map(msg).collect());
        exact(&h);
        let v = h.version();
        h.push(msg(11));
        assert_eq!(h.version(), v, "an append keeps the version");
        exact(&h);
        not_text().into_iter().for_each(|m| h.push(m));
        exact(&h);
        h.truncate(h.len() - 1);
        exact(&h);
        h.replace(not_text().into_iter().chain((0..10).map(msg)).chain(not_text()).collect());
        exact(&h);
        h.truncate(4);
        assert_ne!(h.version(), v);
        exact(&h);
        let v = h.version();
        h.truncate(40);
        assert_eq!(h.version(), v, "a cut past the end changes nothing");
        h.edit(|m| m[1] = msg(300));
        assert_ne!(h.version(), v);
        exact(&h);
        h.clear();
        exact(&h);
    }

    #[test]
    fn two_histories_never_share_a_version() {
        assert_ne!(History::new(Vec::new()).version(), History::new(Vec::new()).version());
    }

    fn next(s: &mut u64) -> u64 {
        *s = s.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
        *s >> 33
    }

    /// A reader that trusts `(len, version)` must never take as unchanged a prefix that changed.
    #[test]
    fn a_thousand_random_edits_are_all_detected() {
        let mut s = 7u64;
        let mut h = History::new((0..50).map(|i| Message::user(format!("m{i}"))).collect());
        let (mut snap, mut seen_version) = (h.to_vec(), h.version());
        let mut detected = [0usize; 3];
        for round in 0..1000 {
            let kind = next(&mut s) % 3;
            match kind {
                0 => {
                    for _ in 0..next(&mut s) % 4 + 1 {
                        h.push(Message::user(format!("new{round}")));
                    }
                }
                1 => {
                    let at = next(&mut s) as usize % h.len().max(1);
                    h.edit(|m| m[at] = Message::user(format!("edit{round}")));
                }
                _ => {
                    let to = next(&mut s) as usize % h.len().max(1);
                    h.truncate(to);
                    // after a cut, appends may bring the length back past the old one
                    for _ in 0..next(&mut s) % 60 {
                        h.push(Message::user(format!("again{round}")));
                    }
                }
            }
            let only_appends = h.version() == seen_version && h.len() >= snap.len();
            if only_appends {
                assert_eq!(&h[..snap.len()], &snap[..], "round {round}: a change was taken for appends");
                assert_eq!(kind, 0, "round {round}: a non-append went undetected");
            } else {
                detected[kind as usize] += 1;
            }
            snap = h.to_vec();
            seen_version = h.version();
        }
        assert!(detected[1] > 100 && detected[2] > 100, "{detected:?}");
    }
}

#[cfg(test)]
mod sent_preview_tests {
    use super::*;

    #[test]
    fn prospective_view_does_not_replace_last_request() {
        let mut sent = Sent::default();
        let actual = vec![Message::user("actual"), Message::assistant("response")];
        let preview = vec![Message::user("preview")];
        sent.follow(&actual);
        assert_eq!(sent.compare(&preview), (0, size_of(&preview[0])));
        assert_eq!(sent.messages(), actual);
        assert_eq!(sent.compare(&actual).0, 2);
        assert_eq!(sent.follow(&actual).0, 2);
    }
}
