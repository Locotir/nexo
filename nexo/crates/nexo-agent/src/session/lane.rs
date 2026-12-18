//! Sub-agent lanes: what one sub-agent run said and did, kept beside the session that started it.
//!
//! A lane is the file `<session>.agents/<lane>.jsonl` (`a1`, `a2`, ... in the order the runs start), written by
//! its run alone and only ever appended to. Its first line, `lane`, says which run it is and where it started
//! from; `message` lines follow, as a session writes them; `lane_closed` is the last, when the run ends. A
//! message line whose index the lane already holds replaces that message: a run adds to its last message between
//! rounds. The session never takes a lane into its own conversation: `recall a3:m00002` reads one when asked.
//! (A team lane, `nexo_core::team`, is another thing: a session a program runs.)

use std::fs::File;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

// A lane holds tool outputs, as its session does: its folder and files are the user's alone (on unix).
use nexo_core::fsmode::{create_private_dir, private_file};
use nexo_core::message::Message;
use serde::{Deserialize, Serialize};

/// The first line of a lane, written once and never changed.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct LaneHead {
    /// The lane's name beside its session: what `recall` takes before the colon (`a3:m00002`).
    pub id: String,
    /// The session that started the sub-agent, and where its file was then.
    pub parent: String,
    pub parent_path: PathBuf,
    /// How many messages that session held then: the sub-agent may read those (`recall p:m00042`), none after.
    pub seq_ceiling: usize,
    /// The lane of the sub-agent that started this one, when one did (a lead's worker).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub by: Option<String>,
    /// The run in the registry of sub-agents (`<call id>#<job>`).
    pub run: String,
    /// The kind of sub-agent.
    pub profile: String,
    /// What it runs on; empty when the run ended before that was settled.
    #[serde(default)]
    pub provider: String,
    #[serde(default)]
    pub model: String,
    /// When it started (RFC 3339).
    pub spawned: String,
}

/// How a run ended, as the last line of its lane says.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LaneEnd {
    Ok,
    Error,
    Cancelled,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
enum Line {
    Lane(LaneHead),
    /// The same line a session writes for a message.
    Message {
        index: usize,
        ts: String,
        message: Message,
    },
    LaneClosed {
        status: LaneEnd,
        /// How many messages the lane holds.
        messages: usize,
        ts: String,
    },
}

/// Where the lanes of the session at `session` are kept: `<id>.agents` beside `<id>.jsonl`.
pub fn dir_of(session: &Path) -> PathBuf {
    session.with_extension("agents")
}

/// The number in a lane's file name (`a12.jsonl` is 12); none for any other name.
fn number_of(file: &str) -> Option<u64> {
    let digits = file.strip_suffix(".jsonl")?.strip_prefix('a')?;
    (!digits.is_empty() && digits.bytes().all(|b| b.is_ascii_digit())).then(|| digits.parse().ok()).flatten()
}

/// The names of the lanes beside the session at `session`, in the order they started.
pub fn ids(session: &Path) -> Vec<String> {
    let Ok(rd) = std::fs::read_dir(dir_of(session)) else { return Vec::new() };
    let mut numbers: Vec<u64> = rd.flatten().filter_map(|e| number_of(e.file_name().to_str()?)).collect();
    numbers.sort_unstable();
    numbers.into_iter().map(|n| format!("a{n}")).collect()
}

/// Takes the next free lane name in `dir` by making its file, so two runs that start together never share one.
fn reserve(dir: &Path) -> std::io::Result<(String, PathBuf, File)> {
    create_private_dir(dir)?;
    let last = std::fs::read_dir(dir)?.flatten().filter_map(|e| number_of(e.file_name().to_str()?)).max();
    let mut n = last.map_or(1, |n| n + 1);
    loop {
        let id = format!("a{n}");
        let path = dir.join(format!("{id}.jsonl"));
        // default share modes: a reader may open the lane while its run writes it
        match private_file().create_new(true).append(true).open(&path) {
            Ok(file) => return Ok((id, path, file)),
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => n += 1,
            Err(e) => return Err(e),
        }
    }
}

/// How much of `bytes` is whole lines: up to the end of the last line that both ends and reads as JSON. What
/// follows it is a line a crash or a failed write cut, alone or with a later line written onto it.
fn whole_len(bytes: &[u8]) -> usize {
    let mut end = bytes.iter().rposition(|b| *b == b'\n').map_or(0, |i| i + 1);
    while end > 0 {
        let start = bytes[..end - 1].iter().rposition(|b| *b == b'\n').map_or(0, |i| i + 1);
        if serde_json::from_slice::<serde_json::Value>(&bytes[start..end - 1]).is_ok() {
            break;
        }
        end = start;
    }
    end
}

/// Opens the lane at `path` to append to it again, after cutting off a last line left half written.
fn reopen(path: &Path) -> std::io::Result<File> {
    let bytes = std::fs::read(path)?;
    let keep = whole_len(&bytes);
    if keep < bytes.len() {
        // a handle of its own: one opened to append may not shorten the file on Windows
        std::fs::OpenOptions::new().write(true).open(path)?.set_len(keep as u64)?;
    }
    private_file().append(true).open(path)
}

/// The writer of one lane: the run it records, and nobody else. Nothing here fails the run: a lane that cannot
/// be written is said once in the log, and the run goes on without it.
pub struct Lane {
    id: String,
    session: PathBuf,
    path: PathBuf,
    state: Mutex<Writer>,
}

struct Writer {
    /// None after a write failed: opened again, its cut last line removed, before the next one.
    file: Option<File>,
    /// The first line, until it is written.
    head: Option<LaneHead>,
    /// The messages on disk, and how many parts the last of them had when it was written.
    written: usize,
    last_parts: usize,
    closed: bool,
    warned: bool,
}

impl Lane {
    /// Takes the next lane beside the session at `session` for the run `head` describes (its `id` and `spawned`
    /// are set here). The file is made now and stays empty until the run knows what it runs on ([`Lane::begin`]).
    pub fn start(session: &Path, mut head: LaneHead) -> std::io::Result<Lane> {
        // a session saved nowhere has no file to lie beside
        if session.file_name().is_none() {
            return Err(std::io::ErrorKind::NotFound.into());
        }
        let (id, path, file) = reserve(&dir_of(session))?;
        (head.id, head.spawned) = (id.clone(), super::now());
        let state =
            Writer { file: Some(file), head: Some(head), written: 0, last_parts: 0, closed: false, warned: false };
        Ok(Lane { id, session: session.to_path_buf(), path, state: Mutex::new(state) })
    }

    pub fn id(&self) -> &str {
        &self.id
    }

    /// The session file this lane lies beside.
    pub fn session(&self) -> &Path {
        &self.session
    }

    /// The run has settled what it runs on: the first line is written.
    pub fn begin(&self, provider: &str, model: &str) {
        let mut w = self.state.lock().unwrap_or_else(|e| e.into_inner());
        if w.closed {
            return;
        }
        if let Some(h) = w.head.as_mut() {
            (h.provider, h.model) = (provider.to_string(), model.to_string());
            w.append(&self.path, Vec::new());
        }
    }

    /// Appends what `messages` holds that the lane does not: the new ones, and the last one written again when
    /// the run has added to it since.
    pub fn record(&self, messages: &[Message]) {
        let mut w = self.state.lock().unwrap_or_else(|e| e.into_inner());
        let from = match w.written.checked_sub(1) {
            Some(last) if messages.get(last).is_some_and(|m| m.content.len() != w.last_parts) => last,
            _ => w.written,
        };
        if w.closed || from >= messages.len() {
            return;
        }
        let ts = super::now();
        let lines = messages[from..].iter().enumerate();
        let lines = lines.map(|(k, m)| Line::Message { index: from + k, ts: ts.clone(), message: m.clone() }).collect();
        if w.append(&self.path, lines) {
            w.written = messages.len();
            w.last_parts = messages.last().map_or(0, |m| m.content.len());
        }
    }

    /// Appends the reply a run ends with, which is not among its messages, as message `index`. Only when the lane
    /// holds every message before it: a reply under a wrong name would be worse than none.
    pub fn add(&self, index: usize, message: Message) {
        let mut w = self.state.lock().unwrap_or_else(|e| e.into_inner());
        if w.closed || w.written != index {
            return;
        }
        let parts = message.content.len();
        if w.append(&self.path, vec![Line::Message { index, ts: super::now(), message }]) {
            w.written += 1;
            w.last_parts = parts;
        }
    }

    /// The run ended: the closing line, and the one flush to disk a lane gets. Returns how many messages the
    /// lane holds, none when that line could not be written.
    pub fn close(&self, status: LaneEnd) -> Option<usize> {
        let mut w = self.state.lock().unwrap_or_else(|e| e.into_inner());
        if std::mem::replace(&mut w.closed, true) {
            return None;
        }
        let messages = w.written;
        let done = w.append(&self.path, vec![Line::LaneClosed { status, messages, ts: super::now() }]);
        // nothing is written after this line, so the file is let go: an open file keeps its folder from moving
        // with the session on Windows (the trash, a restore)
        if let Some(f) = w.file.take() {
            let _ = f.sync_data();
        }
        done.then_some(messages)
    }
}

impl Writer {
    /// Appends `lines` in one write, after the first line when that is still to be written. A write that fails
    /// is cut back out and its lines are not counted, so the next call writes them again.
    fn append(&mut self, path: &Path, lines: Vec<Line>) -> bool {
        let done = self.try_append(path, &lines);
        if let Err(e) = &done {
            if !std::mem::replace(&mut self.warned, true) {
                tracing::warn!("the sub-agent lane {} cannot be written ({e}); its run goes on", path.display());
            }
        }
        done.is_ok()
    }

    fn try_append(&mut self, path: &Path, lines: &[Line]) -> std::io::Result<()> {
        let mut text = String::new();
        if let Some(head) = &self.head {
            text.push_str(&serde_json::to_string(&Line::Lane(head.clone()))?);
            text.push('\n');
        }
        for line in lines {
            text.push_str(&serde_json::to_string(line)?);
            text.push('\n');
        }
        // taken out for the write: after one that failed the lane is opened again, and what was cut removed
        let mut file = match self.file.take() {
            Some(f) => f,
            None => reopen(path)?,
        };
        let start = file.metadata()?.len();
        if let Err(e) = file.write_all(text.as_bytes()) {
            let _ = file.set_len(start);
            return Err(e);
        }
        self.file = Some(file);
        self.head = None;
        Ok(())
    }
}

/// What a lane holds, as far as its whole lines go.
#[derive(Debug, Default, PartialEq)]
pub struct LaneRead {
    /// None for a lane whose run has not written its first line yet.
    pub head: Option<LaneHead>,
    pub messages: Vec<Message>,
    /// How the run ended; none while it is at work, and for one whose process died first.
    pub closed: Option<LaneEnd>,
}

/// Reads the lane `id` beside the session at `session`. Only lines that end are read: a lane still being
/// written gives what it held a moment ago, and a last line cut by a crash is passed over.
pub fn read(session: &Path, id: &str) -> std::io::Result<LaneRead> {
    // a name is `a` and a number, never a path out of the folder
    if session.file_name().is_none() || number_of(&format!("{id}.jsonl")).is_none() {
        return Err(std::io::ErrorKind::NotFound.into());
    }
    Ok(parse(&std::fs::read(dir_of(session).join(format!("{id}.jsonl")))?))
}

fn parse(bytes: &[u8]) -> LaneRead {
    let mut out = LaneRead::default();
    let whole = &bytes[..bytes.iter().rposition(|b| *b == b'\n').map_or(0, |i| i + 1)];
    for line in whole.split(|b| *b == b'\n') {
        match serde_json::from_slice::<Line>(line) {
            Ok(Line::Lane(head)) if out.head.is_none() => out.head = Some(head),
            Ok(Line::Message { index, message, .. }) => match index.cmp(&out.messages.len()) {
                std::cmp::Ordering::Less => out.messages[index] = message,
                std::cmp::Ordering::Equal => out.messages.push(message),
                // a line is missing before this one: the names from here on would be wrong
                std::cmp::Ordering::Greater => break,
            },
            Ok(Line::LaneClosed { status, .. }) => out.closed = Some(status),
            _ => {}
        }
    }
    out
}

/// Gives the session at `to`, a fork of the one at `from`, the lanes its copied messages name: `recall a3:m00002`
/// still answers there, and a sub-agent the fork starts takes the next free name, not one of theirs. A link where
/// the file system makes one (a lane is only ever appended to, by its own run), a copy otherwise. Best effort.
pub(super) fn share(from: &Path, to: &Path) {
    let (a, b) = (dir_of(from), dir_of(to));
    let Ok(rd) = std::fs::read_dir(&a) else { return };
    let files: Vec<_> =
        rd.flatten().filter(|e| e.file_name().to_str().is_some_and(|n| number_of(n).is_some())).collect();
    if files.is_empty() || create_private_dir(&b).is_err() {
        return;
    }
    for e in files {
        let dest = b.join(e.file_name());
        if std::fs::hard_link(e.path(), &dest).is_err() {
            let _ = std::fs::copy(e.path(), &dest);
        }
    }
}

/// Moves the lanes of the session at `from` along with it to `to`. Best effort: a folder that cannot move stays,
/// and the sweep removes it once its session is gone from the trash too.
pub(super) fn move_with(from: &Path, to: &Path) {
    let (a, b) = (dir_of(from), dir_of(to));
    if a.is_dir() {
        let _ = std::fs::rename(a, b);
    }
}

/// Deletes the lanes of the session at `session` for good: each lane file, then their folder when nothing else is
/// in it. Returns how many bytes that freed.
pub fn remove_all(session: &Path) -> u64 {
    let dir = dir_of(session);
    let Ok(rd) = std::fs::read_dir(&dir) else { return 0 };
    let mut freed = 0;
    for e in rd.flatten().filter(|e| e.file_name().to_str().is_some_and(|n| number_of(n).is_some())) {
        let len = e.metadata().map_or(0, |m| m.len());
        if std::fs::remove_file(e.path()).is_ok() {
            freed += len;
        }
    }
    let _ = std::fs::remove_dir(&dir);
    freed
}

#[cfg(test)]
mod tests {
    use super::*;
    use nexo_core::message::{Part, Role};

    fn head() -> LaneHead {
        LaneHead {
            id: String::new(),
            parent: "20261101-000000-abcd".into(),
            parent_path: "/s/20261101-000000-abcd.jsonl".into(),
            seq_ceiling: 4,
            by: None,
            run: "c1#3".into(),
            profile: "general".into(),
            provider: String::new(),
            model: String::new(),
            spawned: String::new(),
        }
    }

    fn messages() -> Vec<Message> {
        vec![
            Message::user("Find the parser."),
            Message::new(Role::Assistant, vec![Part::tool_call("c1", "read", serde_json::json!({"path": "a.rs"}))]),
            Message::tool_results(vec![Part::ToolResult {
                call_id: "c1".into(),
                name: Some("read".into()),
                content: vec![Part::text("fn parse() {}\nline two é")],
                is_error: false,
            }]),
        ]
    }

    #[test]
    fn a_lane_is_its_head_its_messages_and_its_closing_line() {
        let d = tempfile::tempdir().unwrap();
        let session = d.path().join("20261101-000000-abcd.jsonl");
        let lane = Lane::start(&session, head()).unwrap();
        assert_eq!(lane.id(), "a1");
        assert_eq!(read(&session, "a1").unwrap(), LaneRead::default(), "made, and empty until the run begins");
        lane.begin("mock", "m1");
        let all = messages();
        lane.record(&all[..1]);
        lane.record(&all);
        lane.record(&all); // nothing new: nothing written
        lane.add(7, Message::assistant("never under a wrong name"));
        lane.add(3, Message::assistant("It is in a.rs."));
        assert_eq!(read(&session, "a1").unwrap().closed, None, "a lane at work has no closing line");
        assert_eq!(lane.close(LaneEnd::Ok), Some(4));
        assert_eq!(lane.close(LaneEnd::Error), None, "closed once");
        lane.record(&all); // and nothing after it

        let got = read(&session, "a1").unwrap();
        let spawned = got.head.as_ref().unwrap().spawned.clone();
        assert!(time::OffsetDateTime::parse(&spawned, &time::format_description::well_known::Rfc3339).is_ok());
        let want = LaneHead { id: "a1".into(), provider: "mock".into(), model: "m1".into(), spawned, ..head() };
        assert_eq!(got.head, Some(want));
        assert_eq!(got.messages[..3], all[..]);
        assert_eq!(got.messages[3], Message::assistant("It is in a.rs."));
        assert_eq!(got.closed, Some(LaneEnd::Ok));
        let text = std::fs::read_to_string(dir_of(&session).join("a1.jsonl")).unwrap();
        let lines: Vec<&str> = text.lines().collect();
        assert_eq!(lines.len(), 6, "{text}");
        assert!(lines[0].starts_with(r#"{"type":"lane","id":"a1","parent":"20261101-000000-abcd""#), "{}", lines[0]);
        assert!(lines[5].starts_with(r#"{"type":"lane_closed","status":"ok","messages":4,"#), "{}", lines[5]);
        // a message line is the session's own, byte for byte
        let ts = serde_json::from_str::<serde_json::Value>(lines[1]).unwrap()["ts"].as_str().unwrap().to_string();
        let same = super::super::Line::Message { index: 0, ts, message: all[0].clone(), looped: None };
        assert_eq!(lines[1], serde_json::to_string(&same).unwrap());
    }

    #[test]
    fn a_message_the_run_added_to_is_written_again_and_read_once() {
        let d = tempfile::tempdir().unwrap();
        let session = d.path().join("s.jsonl");
        let lane = Lane::start(&session, head()).unwrap();
        let mut all = vec![Message::user("task")];
        lane.record(&all);
        all[0].content.push(Part::text("a word from the person"));
        lane.record(&all);
        all.push(Message::assistant("ok"));
        lane.record(&all);
        assert_eq!(lane.close(LaneEnd::Cancelled), Some(2));
        let got = read(&session, "a1").unwrap();
        assert_eq!(got.messages, all);
        assert_eq!(got.closed, Some(LaneEnd::Cancelled));
    }

    #[test]
    fn a_run_that_ends_before_its_model_is_settled_still_leaves_head_and_closing_line() {
        let d = tempfile::tempdir().unwrap();
        let session = d.path().join("s.jsonl");
        let lane = Lane::start(&session, head()).unwrap();
        assert_eq!(lane.close(LaneEnd::Error), Some(0));
        let got = read(&session, "a1").unwrap();
        assert_eq!(got.head.map(|h| (h.id, h.model)), Some(("a1".to_string(), String::new())));
        assert_eq!((got.messages.len(), got.closed), (0, Some(LaneEnd::Error)));
    }

    #[test]
    fn lanes_are_named_in_the_order_they_start_and_a_name_is_never_a_path() {
        let d = tempfile::tempdir().unwrap();
        let session = d.path().join("s.jsonl");
        let ids: Vec<String> = (0..3).map(|_| Lane::start(&session, head()).unwrap().id().to_string()).collect();
        assert_eq!(ids, ["a1", "a2", "a3"]);
        // a later process goes on after the highest, also past a gap
        std::fs::remove_file(dir_of(&session).join("a2.jsonl")).unwrap();
        std::fs::write(dir_of(&session).join("a11.jsonl"), "").unwrap();
        std::fs::write(dir_of(&session).join("notes.txt"), "").unwrap();
        assert_eq!(Lane::start(&session, head()).unwrap().id(), "a12");
        assert_eq!(super::ids(&session), ["a1", "a3", "a11", "a12"]);
        std::fs::write(d.path().join("secret.jsonl"), "{}\n").unwrap();
        for bad in ["../secret", "a1/../a1", "", "a", "b1", "a1.jsonl", "a-1", "A1"] {
            assert_eq!(read(&session, bad).unwrap_err().kind(), std::io::ErrorKind::NotFound, "{bad:?}");
        }
    }

    #[cfg(unix)]
    #[test]
    fn the_folder_and_the_files_are_the_users_alone() {
        use std::os::unix::fs::PermissionsExt;
        let d = tempfile::tempdir().unwrap();
        let session = d.path().join("s.jsonl");
        Lane::start(&session, head()).unwrap();
        let mode = |p: &Path| std::fs::metadata(p).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode(&dir_of(&session)), 0o700);
        assert_eq!(mode(&dir_of(&session).join("a1.jsonl")), 0o600);
    }

    /// A small lane, serialized, and where each of its lines ends.
    fn small_lane() -> (Vec<u8>, Vec<usize>) {
        let d = tempfile::tempdir().unwrap();
        let session = d.path().join("s.jsonl");
        let lane = Lane::start(&session, head()).unwrap();
        lane.begin("mock", "m1");
        lane.record(&messages());
        lane.close(LaneEnd::Ok);
        let bytes = std::fs::read(dir_of(&session).join("a1.jsonl")).unwrap();
        let ends = bytes.iter().enumerate().filter(|(_, b)| **b == b'\n').map(|(i, _)| i + 1).collect();
        (bytes, ends)
    }

    #[test]
    fn a_lane_cut_anywhere_is_read_up_to_its_last_whole_line_and_reopened_there() {
        let (bytes, ends) = small_lane();
        assert_eq!(ends.len(), 5);
        let d = tempfile::tempdir().unwrap();
        let path = d.path().join("a1.jsonl");
        for cut in 0..=bytes.len() {
            // the lines that end at or before the cut are the ones that were written whole
            let whole = ends.iter().take_while(|e| **e <= cut).count();
            let keep = if whole == 0 { 0 } else { ends[whole - 1] };
            let got = parse(&bytes[..cut]);
            assert_eq!(got.head.is_some(), whole >= 1, "cut at {cut}");
            assert_eq!(got.messages.len(), whole.saturating_sub(1).min(3), "cut at {cut}");
            assert_eq!(got.closed.is_some(), whole == 5, "cut at {cut}");
            // the writer that opens it again removes the cut line, and what it appends is a line of its own
            std::fs::write(&path, &bytes[..cut]).unwrap();
            let mut f = reopen(&path).unwrap();
            assert_eq!(std::fs::metadata(&path).unwrap().len(), keep as u64, "cut at {cut}");
            f.write_all(b"{\"type\":\"lane_closed\",\"status\":\"error\",\"messages\":0,\"ts\":\"\"}\n").unwrap();
            let after = parse(&std::fs::read(&path).unwrap());
            assert_eq!(after.messages.len(), got.messages.len(), "cut at {cut}");
            assert_eq!((after.head.is_some(), after.closed), (whole >= 1, Some(LaneEnd::Error)), "cut at {cut}");
        }
    }

    #[test]
    fn a_line_written_onto_a_cut_one_is_removed_with_it() {
        let (bytes, ends) = small_lane();
        // the third line cut short, and the fourth written right after it
        let mut glued = bytes[..ends[2] - 9].to_vec();
        glued.extend_from_slice(&bytes[ends[2]..ends[3]]);
        assert_eq!(whole_len(&glued), ends[1]);
        assert_eq!(whole_len(b""), 0);
        assert_eq!(whole_len(b"{\"a\":1}"), 0, "a line that does not end is not whole");
        assert_eq!(whole_len(&bytes), bytes.len());
    }

    #[test]
    fn a_write_that_fails_is_tried_again_and_the_lane_holds_each_message_once() {
        let d = tempfile::tempdir().unwrap();
        let session = d.path().join("s.jsonl");
        let lane = Lane::start(&session, head()).unwrap();
        let all = messages();
        lane.record(&all[..1]);
        // a handle that cannot write stands in for a full disk
        lane.state.lock().unwrap().file = Some(File::open(dir_of(&session).join("a1.jsonl")).unwrap());
        lane.record(&all[..2]);
        assert_eq!(read(&session, "a1").unwrap().messages.len(), 1, "the failed write left nothing behind");
        lane.record(&all);
        assert_eq!(lane.close(LaneEnd::Ok), Some(3));
        let got = read(&session, "a1").unwrap();
        assert_eq!((got.messages, got.closed), (all, Some(LaneEnd::Ok)));
    }

    #[test]
    fn a_fork_is_given_the_lanes_and_deleting_them_takes_only_lane_files() {
        let d = tempfile::tempdir().unwrap();
        let (from, to) = (d.path().join("one.jsonl"), d.path().join("two.jsonl"));
        share(&from, &to);
        assert!(!dir_of(&to).exists(), "no lanes, no folder");
        let lane = Lane::start(&from, head()).unwrap();
        lane.record(&messages());
        share(&from, &to);
        assert_eq!(read(&to, "a1").unwrap().messages, messages());
        assert_eq!(Lane::start(&to, head()).unwrap().id(), "a2", "the fork's own lanes take the names after");
        // the lanes of one are deleted without the other's
        std::fs::write(dir_of(&from).join("keep.txt"), "x").unwrap();
        assert!(remove_all(&from) > 0);
        assert!(dir_of(&from).join("keep.txt").is_file(), "only lane files go, and the folder with them when empty");
        assert_eq!(read(&to, "a1").unwrap().messages, messages());
        remove_all(&to);
        assert!(!dir_of(&to).exists());
    }

    #[test]
    fn a_fork_a_rewind_and_the_trash_leave_the_lanes_of_a_session_whole() {
        use super::super::{restore_in, trash_in, Session};
        let d = tempfile::tempdir().unwrap();
        let mut s = Session::create_in(d.path(), Path::new("/p"), "mock", "m1").unwrap();
        for text in ["one", "two", "three"] {
            s.append(&Message::user(text)).unwrap();
        }
        let lane = Lane::start(s.path(), head()).unwrap();
        lane.record(&messages());
        lane.close(LaneEnd::Ok);
        let whole = read(s.path(), "a1").unwrap();
        assert_eq!(whole.messages, messages());
        // a fork reads the lanes its copied messages name, and names its own after them
        let fork = s.fork(2).unwrap();
        assert_eq!(read(fork.path(), "a1").unwrap(), whole);
        assert_eq!(Lane::start(fork.path(), head()).unwrap().id(), "a2");
        // a rewind leaves them where they are, and their names are not given out again
        s.rewind(1).unwrap();
        assert_eq!(read(s.path(), "a1").unwrap(), whole);
        assert_eq!(Lane::start(s.path(), head()).unwrap().id(), "a2");
        // the trash takes them along with the session, and gives them back with it
        let (id, path) = (s.id().to_string(), s.path().to_path_buf());
        drop(s);
        let trashed = trash_in(d.path(), &id).unwrap();
        assert!(!dir_of(&path).exists(), "no lane is left behind");
        assert_eq!(read(&trashed, "a1").unwrap(), whole);
        restore_in(d.path(), &id).unwrap();
        assert!(!dir_of(&trashed).exists());
        assert_eq!(read(&path, "a1").unwrap(), whole);
        assert_eq!(ids(fork.path()), ["a1", "a2"], "the fork's are its own");
    }
}
