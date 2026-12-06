//! Part of the agent loop; see the parent module.
//!
//! What a request names. The words of a message that are paths, file names or identifiers are looked up on disk
//! (the project, the folders the message names, the top level of the home folder), and what they find reaches the
//! model as data: a small file whole, a large or ambiguous one as its path, size and head, a folder as its listing,
//! an identifier as the line that defines it. The same lookup says whether the message is about code at all, which
//! is what lets the project's check run at the start. Nothing here knows a language, a task or a benchmark: only
//! words, paths, sizes and counts.
//!
//! [`find`] touches the file system only and holds no lock; [`admit`] applies the conversation's state (what the
//! model holds already, the read policy, the budget) and runs under the lock.

use super::*;

use nexo_tools::postcheck::is_source;

/// The largest file a request attaches by naming it.
pub(super) const NAMED_FILE_BYTES: u64 = 24_000;
/// The most files one request attaches whole by naming them (what defines a named identifier counts too).
pub(super) const NAMED_FILES: usize = 3;
/// How long the walks and the definition search of one request may take.
pub(super) const FIND_TIME: Duration = Duration::from_millis(250);
/// How long [`find`] may take for a message that joins a running turn (it walks nothing).
pub(super) const DIRECT_TIME: Duration = Duration::from_millis(50);

/// The path and file-name words resolved per message.
const WORDS: usize = 6;
/// The identifiers looked up per message.
const IDENTS: usize = 4;
/// The matches kept per file name.
const MATCHES: usize = 5;
/// The entries of a folder listing, and its characters.
const FOLDER_ENTRIES: usize = 40;
const FOLDER_CHARS: usize = 1_500;
/// What a walk under a named folder looks at: entries and depth.
const NAMED_WALK: usize = 5_000;
const NAMED_DEPTH: usize = 3;
/// The head of a file: lines and bytes; the lines of a file are counted up to `COUNT_BYTES`.
const HEAD_LINES: usize = 20;
const HEAD_BYTES: usize = 1_200;
const COUNT_BYTES: u64 = 1_000_000;
/// The definition search: files read, bytes read in all, definitions kept per word.
const DEF_FILE_BYTES: u64 = 256_000;
const DEF_READ_BYTES: u64 = 32_000_000;
const DEFS_PER_WORD: usize = 3;
/// The excerpt at a definition: lines and bytes.
const EXCERPT_LINES: usize = 40;
const EXCERPT_BYTES: usize = 2_000;
/// All the lines and heads of one message, in characters.
const LINES_CHARS: usize = 6_000;
/// What a source count says when it was stopped or the project has more.
const SOURCES_PAST: usize = 201;
/// The deepest a project folder is looked at for a folder named by an identifier.
const IDENT_DEPTH: usize = 3;
/// The most entries one listing reads.
const LISTING_READ: usize = 20_000;

/// How far a lookup goes.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) enum Reach {
    /// Walks, folder listings and the definition search.
    Search,
    /// The paths the message writes and nothing else: no walk, no listing, no search (a message that joins a turn).
    Direct,
}

/// How a file was found.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum How {
    /// The message wrote its path.
    Path,
    /// The message wrote its name and it matched exactly.
    Exact,
    /// The message wrote its name and it matched without case.
    NoCase,
}

/// The first lines of a file.
#[derive(Clone, Debug)]
struct Head {
    /// Its lines, when it is small enough to count them.
    lines: Option<usize>,
    text: String,
    /// The head stops before the end of the file.
    cut: bool,
}

#[derive(Clone, Debug)]
struct FoundFile {
    shown: String,
    real: PathBuf,
    size: u64,
    how: How,
    /// How many files the name matched (1 for a path).
    matches: usize,
    project: bool,
    head: Option<Head>,
}

impl FoundFile {
    /// Whether the message pointed at this file alone: the whole file may come.
    fn single(&self) -> bool {
        self.how == How::Path || self.matches == 1
    }
}

#[derive(Clone, Debug)]
struct FoundFolder {
    shown: String,
    /// Every entry, folders first, as the listing shows them.
    entries: Vec<String>,
}

#[derive(Clone, Debug)]
struct Def {
    shown: String,
    size: u64,
    line: usize,
}

#[derive(Clone, Debug)]
struct FoundDef {
    word: String,
    real: PathBuf,
    defs: Vec<Def>,
    /// Lines a to b of the first definition's file, from the definition line.
    excerpt: Option<(usize, usize, String)>,
}

/// What a message names.
#[derive(Default, Debug)]
pub(super) struct Found {
    files: Vec<FoundFile>,
    folders: Vec<FoundFolder>,
    defs: Vec<FoundDef>,
    /// The lines for the words that matched nothing.
    missing: Vec<String>,
    /// The message is about code (see `find`).
    pub(super) code: bool,
    /// Source files in the project, counted up to 201; 0 when `code` is false.
    pub(super) sources: usize,
}

/// What [`admit`] lets into the request.
#[derive(Default, Debug)]
pub(super) struct Admitted {
    /// Files included whole, under nexo's header.
    pub whole: Vec<Attachment>,
    /// Lines for the start note: heads, listings, definitions, files the model holds already.
    pub lines: Vec<String>,
    /// The tokens the lines take (the whole files are counted where they are included).
    pub spent: u64,
}

mod words;
pub(super) use words::refused;
use words::*;
mod walk;
use walk::*;
mod definitions;
use definitions::*;
mod find;
pub(super) use find::*;
mod admit;
pub(super) use admit::*;
#[cfg(test)]
mod tests;
