//! Files the model already has: a `read` of a file it read (or that was attached), or a shell
//! command that only prints part of one (`cat`, `sed -n`, `head`, `tail`), when the file has not
//! changed since and every line asked for is in an earlier result still in what the model sees,
//! gets a short note instead of the same lines again. Asked again right after the note, it gets
//! the lines.

use std::collections::hash_map::DefaultHasher;
use std::collections::{HashMap, HashSet};
use std::hash::{Hash, Hasher};
use std::path::{Path, PathBuf};

use nexo_core::message::{Message, Part};
use nexo_core::tool::{ToolDisplay, ToolOutput};

/// Line prefix a context policy uses where it left something out.
const OMITTED_PREFIX: &str = "[curator] ";

/// True when `text` contains an actual curator omission/pointer line (starting at column 0),
/// rather than source code or documentation that merely mentions `[curator]` inline.
fn has_omitted_marker(text: &str) -> bool {
    text.lines().any(|line| line.starts_with(OMITTED_PREFIX))
}
/// The ends of the lines that head a file put whole in a request: the person's `@path` attachment, and a project
/// file nexo included by itself.
pub(crate) use nexo_core::agent::{headed_file, ATTACHED, INCLUDED};
/// The fixed phrases of the note a repeated read gets (see `is_unchanged_note`).
const UNCHANGED: &str = ": unchanged since shown above";
const ASK_AGAIN: &str = "If that is no longer in the conversation, ask again and you get it in full.";

/// Whether `text` is only the note a repeated read gets (or several, one per line, with the `[hook]` lines the
/// session adds): it points at lines shown earlier, holds none. A chained shell command puts notes among output
/// that is not a note (grep matches, git output), and that result is real content the curator must keep.
pub(crate) fn is_unchanged_note(text: &str) -> bool {
    let mut lines = text.lines().map(str::trim).filter(|l| !l.is_empty() && !l.starts_with("[hook] ")).peekable();
    lines.peek().is_some() && lines.all(|l| l.contains(UNCHANGED) && l.contains(ASK_AGAIN))
}

/// The largest file whose lines are matched against what the model already has; a bigger one, or anything that
/// is not a regular file (a device, a pipe), is never read here.
const MAX_FILE: u64 = 8 << 20;

/// The bytes of the regular file at `path`, None for anything else or a file over `MAX_FILE`. The type is
/// looked at before the file is opened, so a pipe cannot block it, and the read itself is capped.
fn read_regular(path: &Path) -> Option<Vec<u8>> {
    use std::io::Read;
    let meta = std::fs::metadata(path).ok()?;
    if !meta.is_file() || meta.len() > MAX_FILE {
        return None;
    }
    let mut bytes = Vec::with_capacity(meta.len() as usize);
    std::fs::File::open(path).ok()?.take(MAX_FILE + 1).read_to_end(&mut bytes).ok()?;
    (bytes.len() as u64 <= MAX_FILE).then_some(bytes)
}

/// The line that heads a file the person attached whole to a request with `@path`.
pub fn attached_header(shown: &str) -> String {
    format!("@{shown} {ATTACHED}")
}

/// The line that heads a project file nexo put whole in a request by itself: no `@`, and it names nexo, so it
/// does not read as something the person attached.
pub fn included_header(shown: &str) -> String {
    format!("{shown} {INCLUDED}")
}

/// The lines asked for, 1-based: `From(a, Some(b))` is lines a to b, `From(a, None)` from a to
/// the end, `Last(n)` the last n.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Span {
    From(usize, Option<usize>),
    Last(usize),
}

/// Lines `start..=end` of a file, in the result of `anchor` (a call, or an attachment's header).
#[derive(Clone)]
struct Piece {
    start: usize,
    end: usize,
    anchor: String,
}

struct Seen {
    hash: u64,
    pieces: Vec<Piece>,
    /// The last ask for lines it had was answered with a note.
    noted: bool,
}

#[derive(Default)]
pub struct Reads {
    seen: HashMap<PathBuf, Seen>,
    /// The anchors whose content the last model call saw whole.
    in_view: HashSet<String>,
    /// The files `edit` and `write` changed: what the file held then, the call that did it, and whether that
    /// call holds the whole file (a `write`) or only the change (an `edit`).
    wrote: HashMap<PathBuf, (u64, String, bool)>,
}

/// The key a file is kept under: its canonical path, so the same file reached by a symlink, a short Windows
/// name, a `\\?\` prefix or another drive letter case is one entry. A path that cannot be resolved is kept as given.
fn key(path: &Path) -> PathBuf {
    path.canonicalize().unwrap_or_else(|_| path.to_path_buf())
}

fn digest(bytes: &[u8]) -> u64 {
    let mut h = DefaultHasher::new();
    bytes.hash(&mut h);
    h.finish()
}

/// Whether `pieces` together hold every line of `bytes` (a part of a file is not the file); with `view`, only
/// the pieces whose anchor is in it count.
fn covers(pieces: &[Piece], bytes: &[u8], view: Option<&HashSet<String>>) -> bool {
    let total = String::from_utf8_lossy(bytes).lines().count();
    let mut at = 1;
    while at <= total {
        let next = pieces
            .iter()
            .filter(|p| p.start <= at && at <= p.end && view.is_none_or(|v| v.contains(&p.anchor)))
            .map(|p| p.end)
            .max();
        match next {
            Some(e) => at = e + 1,
            None => return false,
        }
    }
    true
}

/// One file's part of the answer to a `read` of several: its name, where its body sits in the answer, and, when
/// the body shows numbered lines from the first line asked for, that line, how many it shows, and their size
/// (the text of the lines and a newline each, as the tool counts it).
struct Section {
    name: String,
    body: (usize, usize),
    shown: Option<(usize, usize, usize)>,
    /// The text of those numbered lines, one entry each (without the number).
    texts: Vec<String>,
}

/// The one file a `read` call names, however it is spelled (`path`, or `paths` with a single entry, whose answer
/// has no `=== name ===` header either); None when it names none or several.
pub(crate) fn one_read_path(args: &serde_json::Value) -> Option<String> {
    let mut named = nexo_core::tool::call_paths(args);
    if named.len() == 1 {
        named.pop()
    } else {
        None
    }
}

/// How many of the lines `shown`, taken as the lines of `file` from line `start` (1-based) on, are the file's own
/// lines word for word. The tool shortens a line over its length limit, and that line, with those after it, is
/// not what the file holds, so it ends the run.
fn intact_lines<'a>(file: &str, start: usize, shown: impl Iterator<Item = &'a str>) -> usize {
    file.lines().skip(start.max(1) - 1).zip(shown).take_while(|(a, b)| a == b).count()
}

/// The `=== name ===` sections of the answer to a `read` of several files. A section that failed or was not
/// read shows nothing.
fn sections(content: &str) -> Vec<Section> {
    let mut out: Vec<Section> = Vec::new();
    let mut at = 0;
    for line in content.split_inclusive('\n') {
        let t = line.trim_end();
        if t.starts_with("=== ") && t.ends_with(" ===") && t.len() > 8 {
            if let Some(s) = out.last_mut() {
                s.body.1 = at;
            }
            let name = t[4..t.len() - 4].to_string();
            let name = name.trim_end_matches(" (failed)").trim_end_matches(" (not read)").to_string();
            out.push(Section { name, body: (at + line.len(), content.len()), shown: None, texts: Vec::new() });
        } else if let Some(s) = out.last_mut() {
            // the numbered lines, in order from the first one; the first line that breaks the run ends it
            let numbered = line
                .trim_end_matches('\n')
                .split_once("│ ")
                .and_then(|(n, text)| n.trim().parse::<usize>().ok().map(|n| (n, text)));
            match (numbered, &mut s.shown) {
                (Some((n, text)), None) if s.body.0 == at => {
                    s.shown = Some((n, 1, text.chars().count() + 1));
                    s.texts.push(text.to_string());
                }
                (Some((n, text)), Some((first, lines, printed))) if n == *first + *lines => {
                    *lines += 1;
                    *printed += text.chars().count() + 1;
                    s.texts.push(text.to_string());
                }
                _ => {}
            }
        }
        at += line.len();
    }
    out
}

impl Reads {
    pub fn clear(&mut self) {
        self.seen.clear();
        self.in_view.clear();
        self.wrote.clear();
    }

    /// Notes what the model call about to be made carries whole.
    pub fn note_view(&mut self, messages: &[Message]) {
        self.in_view.clear();
        for m in messages {
            for p in &m.content {
                match p {
                    Part::ToolResult { call_id, content, is_error: false, .. } => {
                        if !content.iter().any(|c| matches!(c, Part::Text { text } if has_omitted_marker(text))) {
                            self.in_view.insert(call_id.clone());
                        }
                    }
                    Part::Text { text } if !has_omitted_marker(text) => {
                        for line in text.lines().filter(|l| headed_file(l).is_some()) {
                            self.in_view.insert(line.to_string());
                        }
                    }
                    _ => {}
                }
            }
        }
    }

    /// Whether the model already met `path` as it is now: it read, wrote or was given it in this session
    /// and the file has not changed since. Such a file is not attached again by the token budget.
    pub fn met_unchanged(&self, path: &Path) -> bool {
        let Some(s) = self.seen.get(&key(path)) else { return false };
        let Ok(b) = std::fs::read(path) else { return false };
        if digest(&b) != s.hash {
            return false;
        }
        covers(&s.pieces, &b, None)
    }

    /// Why the model holds the whole of `path`, as it is now (`bytes`), in what it sees: a `write` of it, whose
    /// result is still in view, with the file unchanged since; or, for a file its own commands made (`made`),
    /// an output of it in full that is still in view. None for a file only `edit`ed (the view holds the change,
    /// not the file) and for anything changed since.
    pub fn held_whole(&self, path: &Path, bytes: &[u8], made: bool) -> Option<String> {
        let hash = digest(bytes);
        if let Some((_, call, whole)) = self.wrote.get(&key(path)).filter(|w| w.0 == hash) {
            return (*whole && self.in_view.contains(call)).then(|| format!("the file you wrote in call {call}"));
        }
        let s = self.seen.get(&key(path)).filter(|s| made && s.hash == hash)?;
        covers(&s.pieces, bytes, Some(&self.in_view))
            .then(|| "a file your own commands made, shown in full above".into())
    }

    /// Whether `bytes` (the file as it is now) sit in what the model sees: an earlier attachment or a whole `read`
    /// of exactly this text, still in view. False for a file changed since, or one a cut left out.
    pub fn shown_unchanged(&self, path: &Path, bytes: &[u8]) -> bool {
        let Some(s) = self.seen.get(&key(path)).filter(|s| s.hash == digest(bytes)) else { return false };
        // the result of an `edit` or a `write` shows a change, not the file: only a header or a `read` counts
        let changed = self.wrote.get(&key(path)).map(|w| w.1.as_str());
        let shown: Vec<Piece> = s.pieces.iter().filter(|p| Some(p.anchor.as_str()) != changed).cloned().collect();
        covers(&shown, bytes, Some(&self.in_view))
    }

    /// A file attached whole to a request, under `header`. The message was just pushed to the history, so the
    /// next call carries it whole: it is in view from now, before `note_view` runs, as for a second message
    /// of the same drain.
    pub fn attached(&mut self, path: PathBuf, bytes: &[u8], header: String) {
        let end = String::from_utf8_lossy(bytes).lines().count();
        self.in_view.insert(header.clone());
        let pieces = vec![Piece { start: 1, end, anchor: header }];
        self.seen.insert(key(&path), Seen { hash: digest(bytes), pieces, noted: false });
    }

    /// After `edit` or `write` changed `path`: what the model knew of it is gone, and when the result of
    /// call `call_id` holds the file whole (a short one) the model has all of it. `whole`: the call itself
    /// holds the whole file (a `write`), not only a change.
    pub fn after_change(&mut self, path: &Path, call_id: &str, whole: bool) {
        let Ok(bytes) = std::fs::read(path) else { return };
        let text = String::from_utf8_lossy(&bytes);
        let pieces = match nexo_tools::edit::whole(&text) {
            Some(_) => vec![Piece { start: 1, end: text.lines().count(), anchor: call_id.to_string() }],
            None => Vec::new(),
        };
        self.wrote.insert(key(path), (digest(&bytes), call_id.to_string(), whole));
        self.seen.insert(key(path), Seen { hash: digest(&bytes), pieces, noted: false });
    }

    /// After a successful `read` of `path` (lines from `offset`, `limit` of them):
    /// the note the model gets instead of the output when it has those lines already.
    pub fn after_read(
        &mut self,
        path: &Path,
        shown: &str,
        offset: Option<u64>,
        limit: u64,
        call_id: &str,
        printed: usize,
    ) -> Option<String> {
        let start = offset.unwrap_or(1).max(1) as usize;
        let end = start + limit.max(1) as usize - 1;
        self.after_lines(path, shown, Span::From(start, Some(end)), call_id, printed)
    }

    /// After a `read` of one file that went well, `out` being its result: `after_read` for what the result shows.
    /// The lines come from its `ToolDisplay::File` (where the first one is, and which they are), not from the
    /// arguments: a `symbol` read shows lines from the item's first line with no `offset`, and a notebook shows
    /// its cells as text, whose lines are not the file's, so that one registers nothing. `symbol` says the read
    /// had one.
    #[allow(clippy::too_many_arguments)]
    pub fn after_read_result(
        &mut self,
        path: &Path,
        shown: &str,
        offset: Option<u64>,
        limit: u64,
        symbol: bool,
        call_id: &str,
        out: &ToolOutput,
    ) -> Option<String> {
        if path.extension().is_some_and(|e| e.eq_ignore_ascii_case("ipynb")) {
            return None;
        }
        match &out.display {
            ToolDisplay::File { text, start_line, .. } => {
                // a symbol read asks for no span: what it shows is the span
                let limit = if symbol { text.lines().count().max(1) as u64 } else { limit };
                self.after_read_shown(path, shown, (*start_line).max(1), limit, call_id, printed(out), text)
            }
            _ if symbol => None,
            _ => self.after_read(path, shown, offset, limit, call_id, printed(out)),
        }
    }

    /// `after_read` for a read that shows the file's lines (the `ToolDisplay::File` of its result): `text` is what
    /// it shows from line `start`, `limit` the lines it was asked for. A read the tool cut (at its size cap, or a
    /// line over its length) still leaves the lines it did show with the model, so those are registered even
    /// though `printed` falls short of the lines asked for, up to the first line that is not the file's own.
    #[allow(clippy::too_many_arguments)]
    pub fn after_read_shown(
        &mut self,
        path: &Path,
        shown: &str,
        start: usize,
        limit: u64,
        call_id: &str,
        printed: usize,
        text: &str,
    ) -> Option<String> {
        let start = start.max(1);
        let end = start + limit.max(1) as usize - 1;
        let bytes = read_regular(path)?;
        let lines = intact_lines(&String::from_utf8_lossy(&bytes), start, text.lines());
        self.lines_gated(path, &bytes, shown, Span::From(start, Some(end)), call_id, printed, None, Some(lines))
    }

    /// After a `read` of several files (`paths`), `content` being its answer: each file under a `=== name ===`
    /// header with its lines numbered. Every section that shows lines is registered like a single `read` of the
    /// file (from `offset`, `limit` of them), and one that repeats lines the model has in view is replaced by the
    /// note a single read gets. The answer with those notes, None when no section was repeated.
    pub fn after_paths(
        &mut self,
        cwd: &Path,
        paths: &[String],
        offset: Option<u64>,
        limit: u64,
        content: &str,
        call_id: &str,
    ) -> Option<String> {
        let secs = sections(content);
        if secs.len() != paths.len() {
            return None;
        }
        let start = offset.unwrap_or(1).max(1) as usize;
        let span = Span::From(start, Some(start + limit.max(1) as usize - 1));
        let mut out = String::with_capacity(content.len());
        let mut last = 0;
        for (sec, p) in secs.iter().zip(paths) {
            let Some((first, _, printed)) = sec.shown else { continue };
            if first != start {
                continue;
            }
            let path = if Path::new(p).is_absolute() { PathBuf::from(p) } else { cwd.join(p) };
            let Some(bytes) = read_regular(&path) else { continue };
            // a line the tool shortened is not registered: the model holds only its cut text
            let lines = intact_lines(&String::from_utf8_lossy(&bytes), start, sec.texts.iter().map(String::as_str));
            if let Some(note) = self.lines_gated(&path, &bytes, &sec.name, span, call_id, printed, None, Some(lines)) {
                out.push_str(&content[last..sec.body.0]);
                out.push_str(&note);
                out.push('\n');
                last = sec.body.1;
            }
        }
        if last == 0 {
            return None;
        }
        out.push_str(&content[last..]);
        Some(out)
    }

    /// After a call that printed `span` of `path`, in an output of `printed` characters: the note
    /// the model gets instead of the output when it has those lines already. An output shorter than
    /// the lines it was to hold was cut by the tool, and does not count as holding them.
    pub fn after_lines(
        &mut self,
        path: &Path,
        shown: &str,
        span: Span,
        call_id: &str,
        printed: usize,
    ) -> Option<String> {
        let bytes = read_regular(path)?;
        self.lines_gated(path, &bytes, shown, span, call_id, printed, None, None)
    }

    /// `after_lines`, where `gate` (when given) says whether the last ask for lines of this file was answered
    /// with a note, in place of what the file remembers: the prints of one chained command are all one ask.
    #[allow(clippy::too_many_arguments)]
    fn lines_gated(
        &mut self,
        path: &Path,
        bytes: &[u8],
        shown: &str,
        span: Span,
        call_id: &str,
        printed: usize,
        gate: Option<bool>,
        cut: Option<usize>,
    ) -> Option<String> {
        let hash = digest(bytes);
        let text = String::from_utf8_lossy(bytes);
        let total = text.lines().count();
        let (start, end) = bounds(span, total);
        if start > end {
            return None;
        }
        let in_view = &self.in_view;
        let seen = self.seen.entry(key(path)).or_insert(Seen { hash, pieces: Vec::new(), noted: false });
        if seen.hash != hash {
            *seen = Seen { hash, pieces: Vec::new(), noted: false };
        }
        // walk from `start`, each time through the piece in view that reaches furthest
        let mut used: Vec<&Piece> = Vec::new();
        let mut at = start;
        while at <= end {
            let best = seen
                .pieces
                .iter()
                .filter(|p| p.start <= at && at <= p.end && in_view.contains(&p.anchor))
                .max_by_key(|p| p.end);
            match best {
                Some(p) => {
                    used.push(p);
                    at = p.end + 1;
                }
                None => break,
            }
        }
        if at > end && !gate.unwrap_or(seen.noted) {
            let whence = if used.iter().any(|p| p.anchor.ends_with(ATTACHED)) {
                "it was attached in full to a message above".to_string()
            } else if used.iter().any(|p| p.anchor.ends_with(INCLUDED)) {
                "nexo included it in full in a message above".to_string()
            } else {
                let parts: Vec<String> = used.iter().map(|p| format!("{}-{}", p.start, p.end)).collect();
                format!("lines {start}-{end} are inside your earlier output of lines {} above", parts.join(", "))
            };
            seen.noted = true;
            return Some(format!(
                "{shown}{UNCHANGED} ({}); not repeated: {whence}. {ASK_AGAIN}",
                nexo_core::count(end + 1 - start, "line")
            ));
        }
        seen.noted = false;
        let need: usize = text.lines().skip(start - 1).take(end + 1 - start).map(|l| l.chars().count()).sum::<usize>()
            + (end - start);
        let short = cut.is_some_and(|n| n < end + 1 - start);
        if printed < need || short {
            // the tool cut the output (a size cap, a line over its length): the lines it did show are in the
            // result, so those, not the unseen tail, are what gets registered. A line it shortened by a single
            // character leaves `printed` at `need`, so the lines held are counted too.
            let shown_end = (start + cut.unwrap_or(0)).saturating_sub(1).min(end);
            if shown_end >= start {
                seen.pieces.retain(|p| !(p.start == start && p.end == shown_end));
                seen.pieces.push(Piece { start, end: shown_end, anchor: call_id.to_string() });
            }
            return None;
        }
        seen.pieces.retain(|p| !(p.start == start && p.end == end));
        seen.pieces.push(Piece { start, end, anchor: call_id.to_string() });
        None
    }

    /// After a `bash` call that was not one print but several commands chained with `;` or `&&`, with
    /// `output` as the model would get it: `output` with a note in place of each print that repeats lines
    /// the model has already (see `after_lines`), None when no piece was repeated. A print counts only when
    /// the bytes it prints from the file as it is now stand in the output as whole lines exactly as many
    /// times as the command has prints of those bytes (any other command that writes the same lines, or a
    /// print that did not run, would make the place a guess), and in the order of the prints; any other
    /// print is left as it is. The pieces not repeated are registered like a single print.
    pub fn after_chain(&mut self, cwd: &Path, cmd: &str, output: &str, call_id: &str) -> Option<String> {
        let prints = shell_chain(cmd).filter(|p| p.len() <= 16)?;
        // what each print writes from the file as it is now; the files are read once, each capped
        let mut items: Vec<(Print, PathBuf, Vec<u8>, String)> = Vec::new();
        for p in prints {
            let abs = if p.path.is_absolute() { p.path.clone() } else { cwd.join(&p.path) };
            let Some(bytes) = read_regular(&abs) else { continue };
            let Some(want) = print_bytes(&bytes, &p) else { continue };
            items.push((p, abs, bytes, want));
        }
        let mut places: HashMap<&str, Vec<(usize, usize)>> = HashMap::new();
        for (_, _, _, want) in &items {
            places.entry(want).or_insert_with(|| all_lines(output, want));
        }
        // whether the last ask for each file was answered with a note, as of before this command
        let mut gates: HashMap<PathBuf, bool> = HashMap::new();
        let mut nth: HashMap<&str, usize> = HashMap::new();
        let mut at = 0;
        let mut edits: Vec<(usize, usize, String)> = Vec::new();
        for (p, abs, bytes, want) in &items {
            let n = nth.entry(want).or_insert(0);
            let i = *n;
            *n += 1;
            let found = &places[want.as_str()];
            let prints_of_it = items.iter().filter(|it| it.3 == *want).count();
            if found.len() != prints_of_it {
                continue;
            }
            let (from, to) = found[i];
            if from < at {
                continue;
            }
            at = to;
            let k = key(abs);
            let gate = *gates.entry(k.clone()).or_insert_with(|| self.seen.get(&k).is_some_and(|s| s.noted));
            let shown = p.path.to_string_lossy();
            if let Some(note) =
                self.lines_gated(abs, bytes, &shown, p.span, call_id, want.chars().count(), Some(gate), None)
            {
                edits.push((from, to, note));
            }
        }
        if edits.is_empty() {
            return None;
        }
        let mut out = String::with_capacity(output.len());
        let mut last = 0;
        for (from, to, note) in edits {
            out.push_str(&output[last..from]);
            out.push_str(&note);
            last = to;
        }
        out.push_str(&output[last..]);
        Some(out)
    }
}

/// How many characters of the lines asked for `out` holds: a `read` counts the lines it shows,
/// without their numbers, and an output the tool cut in the middle holds none for sure (what was
/// added to each line, such as `cat -n` numbers, can outweigh what the cut took out).
pub fn printed(out: &ToolOutput) -> usize {
    match &out.display {
        ToolDisplay::File { text, .. } => text.chars().count(),
        _ if out.content.contains(" characters omitted] …") => 0,
        _ => out.content.chars().count(),
    }
}

mod shell;
use shell::{all_lines, bounds, print_bytes};
pub use shell::{shell_chain, shell_print, Print};

#[cfg(test)]
mod tests;
#[cfg(test)]
mod tests_lines;
